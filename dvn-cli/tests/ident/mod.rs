//! The ID of a table: the same for the same columns and values, and another one for
//! anything else.
use super::{Numbers, Sandbox, Trades, numbers, rds, sas, stata};
use std::{fs, process::Command};

/// The ID that `show --table-id` gives for a file.
fn id(s: &Sandbox, file: &str) -> String {
    let out = s.ok(&["show", file, "--table-id"]);
    let line = out.lines().find(|line| line.contains("table ID: "));
    let id = line.unwrap_or_else(|| panic!("{out}")).trim();
    id.strip_prefix("table ID: ").unwrap().to_string()
}
/// The ID of a table that is written as this text.
fn of(s: &Sandbox, text: &str) -> String {
    fs::write(s.0.join("t.csv"), text).unwrap();
    id(s, "t.csv")
}
/// The rows in another order.
fn mixed(table: &Numbers) -> Numbers {
    let rows = table[0].1.len();
    let mix = |cells: &Vec<f64>| (0..rows).map(|n| cells[(n * 7919 + 5) % rows]).collect();
    let mixed = table.iter().map(|(name, c)| (name.clone(), mix(c)));
    mixed.collect()
}

#[test]
fn paired_quotes_inside_a_field_keep_the_original_table_id() {
    let s = Sandbox::new();
    let text = "id,width,item\n1,a\"b,c\"d,first\n2,7 mm,second\n";
    assert_eq!(
        of(&s, text),
        "t1:87d6d82579493cb02a5a07d7f73d30a6fdc75363a1239fb6f0ecba35c8edc750"
    );
}

#[test]
fn quoted_bars_in_a_fixed_width_table_keep_the_delimited_id() {
    let s = Sandbox::new();
    // The first caption has four bars. The delimited reader counts
    // only three, so this file already has a published form of t1.
    let text = concat!(
        "|id          |caption     |\n",
        "|char        |char        |\n",
        "|            |            |\n",
        "|NA          |null        |\n",
        " 001004       \"a|b\"|c|d|e  \n",
        " 001005       one|two|3|4  \n",
    );
    assert_eq!(
        of(&s, text),
        "t1:4eb502487081c4fc7c369ceae77f1e5b235796a8b27c15e3f36e811901b554ee"
    );
}

#[test]
fn the_id_of_a_table_is_of_its_names_and_values_alone() {
    let s = Sandbox::new();
    let first = of(&s, "id,name,v\n1,a,2.5\n2,\"b, c\",\n3,d,7\n");
    // The scheme does not change, so neither does the ID of this table.
    assert_eq!(
        first,
        "t1:23b8e8ff66bbc739ec3ef4232d56f9cba2283e5e0790c8f117a1bfbbb1c8f1ba"
    );
    // Other orders of rows and of columns, other ends of lines and quotes that say nothing.
    for same in [
        "id,name,v\n3,d,7\n1,a,2.5\n2,\"b, c\",\n",
        "v,id,name\n2.5,1,a\n,2,\"b, c\"\n7,3,d\n",
        "id,name,v\r\n1,a,2.5\r\n2,\"b, c\",\r\n3,d,7\r\n",
        "\"id\",\"name\",\"v\"\n\"1\",\"a\",\"2.5\"\n\"2\",\"b, c\",\"\"\n\"3\",\"d\",\"7\"\n",
        "id\tname\tv\n1\ta\t2.5\n2\tb, c\t\n3\td\t7\n",
    ] {
        assert_eq!(of(&s, same), first, "{same}")
    }
    // Anything else is another table: a value, a name, a row more or less, a row twice,
    // and a value under another name.
    for other in [
        "id,name,v\n1,a,2.5\n2,\"b, c\",\n3,d,8\n",
        "id,name,w\n1,a,2.5\n2,\"b, c\",\n3,d,7\n",
        "id,name,v\n1,a,2.5\n2,\"b, c\",\n",
        "id,name,v\n1,a,2.5\n2,\"b, c\",\n3,d,7\n3,d,7\n",
        "id,name,v\n1,a,2.5\n2,\"b, c\",\n3,d,7\n4,e,9\n",
        "id,name,v\n1,a,2.5\n2,\"b, c\",\n3,7,d\n",
        "id,name,v\n1,a,2.50\n2,\"b, c\",\n3,d,7\n",
        "id,name,v\n1,a,2.5\n2,\"b, c\",\n03,d,7\n",
        "id,name,v\n1,A,2.5\n2,\"b, c\",\n3,d,7\n",
        "id,name,v\n1,a,2.5\n2,\"b,c\",\n3,d,7\n",
    ] {
        assert_ne!(of(&s, other), first, "{other}")
    }
    // Two rows that change places of their values are not the rows that they were.
    let (a, b) = ("x,y\n1,2\n3,4\n", "x,y\n1,4\n3,2\n");
    assert_ne!(of(&s, a), of(&s, b));
    // However many rows are the same, they do not add up to the same as other rows do.
    let many = |value: &str| format!("x\n{}", format!("{value}\n").repeat(1 << 16));
    assert_ne!(of(&s, &many("1")), of(&s, &many("2")));
    // A program gets the same ID on a line of its own.
    let line = format!("{{\"type\":\"table_id\",\"id\":\"{}\"}}", of(&s, b));
    let json = s.ok(&["--json", "show", "t.csv", "--table-id"]);
    assert!(json.lines().any(|found| found == line), "{json}");
    assert!(!json.contains("\"type\":\"row\""), "{json}")
}

#[test]
fn the_id_of_a_table_is_the_same_in_every_format() {
    let s = Sandbox::new();
    let table = numbers(5_000);
    let mut other = table.clone();
    other[1].1[4_321] += 1.0;
    type Write = fn(&Numbers) -> Vec<u8>;
    let writers: [(&str, Write); 3] = [("sas7bdat", sas), ("dta", stata), ("rds", rds)];
    let mut ids = Vec::new();
    for (name, write) in writers {
        for (which, table) in [("a", &table), ("mixed", &mixed(&table)), ("other", &other)] {
            fs::write(s.0.join(format!("{which}.{name}")), write(table)).unwrap()
        }
        let found = id(&s, &format!("a.{name}"));
        assert_eq!(id(&s, &format!("mixed.{name}")), found, "{name}");
        assert_ne!(id(&s, &format!("other.{name}")), found, "{name}");
        ids.push(found)
    }
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
    // The number of threads changes nothing.
    for threads in ["1", "3", "16"] {
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["show", "a.dta", "--table-id"])
            .env("DVN_THREADS", threads)
            .current_dir(&s.0)
            .output()
            .unwrap();
        let out = String::from_utf8(out.stdout).unwrap();
        assert!(out.contains(&ids[0]), "{threads}: {out}")
    }
    // The same from a commit as from the disk.
    s.ok(&["init"]);
    s.ok(&["add", "a.dta"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    assert_eq!(id(&s, "HEAD:a.dta"), ids[0])
}

#[test]
fn a_file_without_a_whole_table_has_no_id() {
    let s = Sandbox::new();
    fs::write(s.0.join("t.csv"), "a,b\n1,2\n").unwrap();
    fs::write(s.0.join("bytes.bin"), [0u8, 159, 146, 150, 0, 1, 2]).unwrap();
    let refused = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .current_dir(&s.0)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    let said = refused(&["--json", "show", "bytes.bin", "--table-id"]);
    assert!(said.contains("\"error\":\"no-table-id\""), "{said}");
    // A part of a table is not the table.
    for part in [&["--rows", "1"][..], &["--limit", "1"], &["--columns", "a"]] {
        let args = [&["show", "t.csv", "--table-id"][..], part].concat();
        assert!(refused(&args).contains("--table-id"), "{part:?}")
    }
}

#[test]
fn a_list_is_part_of_the_table_id() {
    let s = Sandbox::new();
    let mut trades = Trades::new(100);
    let file = s.0.join("lists.parquet");
    fs::write(&file, trades.file(50, true)).unwrap();
    let first = id(&s, "lists.parquet");
    fs::write(&file, trades.file(33, false)).unwrap();
    assert_eq!(first, id(&s, "lists.parquet"));
    trades.tags[72] = 700;
    fs::write(&file, trades.file(33, false)).unwrap();
    assert_ne!(first, id(&s, "lists.parquet"));
}
