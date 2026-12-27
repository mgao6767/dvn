//! Rows that are paired by a key, columns with two names, and numbers within a tolerance.
use super::{
    Numbers, Sandbox, Table, Trades, csv, numbers, packed_rds, panel, rds, sas, sas_binary, stata,
};
use std::{fs, process::Command};

/// Compare two files, and return the exit code, the output and the errors.
fn run(s: &Sandbox, files: [&str; 2], more: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args([&["diff", "--files"][..], &files, more].concat())
        .current_dir(&s.0)
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (out.status.code(), text(out.stdout), text(out.stderr))
}
/// The same for two texts. The line that names the files is without them and their sizes.
fn texts(old: &str, new: &str, more: &[&str]) -> (String, String) {
    let s = Sandbox::new();
    fs::write(s.0.join("a.csv"), old).unwrap();
    fs::write(s.0.join("b.csv"), new).unwrap();
    let (_, out, error) = run(&s, ["a.csv", "b.csv"], more);
    let (line, below) = out.split_once('\n').unwrap_or((&out, ""));
    let line = line.replace("modified  a.csv -> b.csv  ", "");
    let line = line.rfind(" (").map_or(&line[..], |at| &line[..at]);
    (format!("{line}\n{below}"), error)
}

#[test]
fn a_quoted_line_break_stays_in_its_column() {
    let s = Sandbox::new();
    let old = "note,id\r\n\"one\r\nsecond, \"\"4.89\"\"\nthree\",1\r\nplain,2";
    let new = old.replace("4.89", "4.98");
    fs::write(s.0.join("a.csv"), old).unwrap();
    fs::write(s.0.join("b.csv"), &new).unwrap();
    let show = |more: &[&str]| s.ok(&[&["show", "a.csv", "--json"][..], more].concat());
    let all = show(&[]);
    let row = r#""line":2,"values":["\"one\r\nsecond, \"\"4.89\"\"\nthree\"","1"]"#;
    assert!(all.contains(row), "{all}");
    assert!(all.contains(r#""line":5,"values":["plain","2"]"#));
    assert!(all.contains(r#""shown":2,"complete":true"#));
    let one = show(&["--limit", "1"]);
    assert!(one.contains(row) && one.contains(r#""shown":1,"complete":false"#));
    let last = show(&["--rows", "3:5", "--columns", "id"]);
    assert!(last.contains(r#""line":5,"values":["2"]"#));
    assert!(last.contains(r#""shown":1,"complete":false"#));
    // A table ID already in a lock stays good.
    assert!(
        show(&["--table-id"])
            .contains("t1:50c5499b599db19f7f69e092efc03eca9cc40109936e4e5d3ced51964610101b")
    );
    let compare = |more: &[&str]| run(&s, ["a.csv", "b.csv"], more).1;
    for more in [&["--json"][..], &["--json", "--key", "id"]] {
        let found = compare(more);
        assert!(
            found.contains(r#""old_line":2,"new_line":2,"differs":[0]"#),
            "{found}"
        );
        assert!(found.contains(r#""name":"note","old":0,"new":0,"changed":1"#));
    }
    s.ok(&["init"]);
    s.ok(&["add", "a.csv"]);
    s.ok(&["commit", "-m", "first"]);
    fs::write(s.0.join("a.csv"), new).unwrap();
    assert!(s.ok(&["show", "HEAD:a.csv", "--json"]).contains(row));
    let found = s.ok(&["diff", "--changed-in", "note", "--json"]);
    assert!(
        found.contains(r#""old_line":2,"new_line":2,"differs":[0]"#),
        "{found}"
    );
}

#[test]
fn a_quote_inside_a_word_does_not_join_two_rows() {
    let s = Sandbox::new();
    let text = "id,note\n1,6\" pipe\n2,3\" pipe\n3,\"unfinished\n4,last\n";
    fs::write(s.0.join("sizes.csv"), text).unwrap();
    let shown = s.ok(&["show", "sizes.csv", "--json"]);
    assert!(
        shown.contains(r#""line":3,"values":["2","3\" pipe"]"#),
        "{shown}"
    );
    assert!(shown.contains(r#""line":5,"values":["4","last"]"#));
    assert!(shown.contains(r#""shown":4,"complete":true"#));
}

#[test]
fn a_quoted_line_break_elsewhere_does_not_hide_edits_to_quotes() {
    for profile in ["fixed", "cdc"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        // The unchanged note starts beyond the first fixed chunk. A change
        // in the first row can then be compared by lines or by records.
        let mut data = String::from("id,a,b,note\n1,\"11\",22,n\n");
        data.push_str(&"34,12,17,ok\n".repeat(29_000));
        data.push_str("2,77,88,\"line one\nline two\"\n");
        let path = s.0.join("table.csv");
        fs::write(&path, &data).unwrap();
        s.ok(&["add", "table.csv"]);
        s.ok(&["commit", "-m", "first"]);
        fs::write(&path, data.replace("\"11\",22", "11,\"22\"")).unwrap();
        s.ok(&["commit", "-am", "move quotes"]);
        let found = s.ok(&["diff", "HEAD~1", "HEAD", "--json"]);
        assert!(
            found.contains(r#""old_line":2,"new_line":2,"differs":[1,2]"#),
            "{profile}: {found}"
        );
        let values = s.ok(&["diff", "HEAD~1", "HEAD", "--tolerance", "0", "--json"]);
        assert!(values.contains(r#""changed":0,"matching":0"#), "{values}");
    }
}

#[test]
fn a_record_keeps_its_own_line_break() {
    let old = "id,note\n1,\"a\nb\"\n2,same\r\n3,old\n4,last";
    let new = "id,note\n1,\"a\nb\"\r\n2,same\n3,new\r\n4,last\n";
    let (plain, _) = texts(old, new, &["--json"]);
    assert!(plain.contains(r#""changed":4,"matching":4"#), "{plain}");
    for row in [
        r#""old_line":2,"new_line":2,"differs":[],"line_break":["\n","\r\n"]"#,
        r#""old_line":4,"new_line":4,"differs":[],"line_break":["\r\n","\n"]"#,
        r#""old_line":5,"new_line":5,"differs":[1],"line_break":["\n","\r\n"]"#,
        r#""old_line":6,"new_line":6,"differs":[],"line_break":["","\n"]"#,
    ] {
        assert!(plain.contains(row), "{plain}");
    }
    let (short, _) = texts(old, new, &[]);
    assert!(
        short.contains("the last line of the old version has no line break"),
        "{short}"
    );
    assert!(
        short.contains("changed in: note (1), the line break only (3)"),
        "{short}"
    );
    assert!(
        short.contains("3 changes are of the line break only and not listed"),
        "{short}"
    );
    for more in [
        &["--json", "--key", "id"][..],
        &["--json", "--tolerance", "0"],
    ] {
        let (values, _) = texts(old, new, more);
        assert!(values.contains(r#""changed":1,"matching":1"#), "{values}");
        assert!(!values.contains("line_break"), "{values}");
    }
}

#[test]
fn quotes_around_a_long_value_matter_only_in_an_ordinary_diff() {
    let long = "x".repeat(90);
    let old = format!("id,note\n1,\"a\nb\"\n2,\"{long}\"\n");
    let new = format!("id,note\n1,\"a\nb\"\n2,{long}\n");
    let (plain, _) = texts(&old, &new, &["--json"]);
    assert!(
        plain.contains(r#""old_line":4,"new_line":4,"differs":[1]"#),
        "{plain}"
    );
    let (keyed, _) = texts(&old, &new, &["--key", "id", "--json"]);
    assert!(keyed.contains(r#""changed":0,"matching":0"#), "{keyed}");
}

#[test]
fn a_line_inside_a_quoted_field_can_be_the_only_chunk_that_changed() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "fixed"]);
    let mut old = String::from("id,note,group\n1,\"");
    // The two quotes fall in different blocks of the disk reader.
    old.push_str(&"a".repeat((256 << 10) - 1 - old.len()));
    old.push_str("\"\"\n");
    old.push_str(&"b".repeat(350_000));
    old.push_str("\n90,11,xyz\n");
    old.push_str(&"c".repeat(350_000));
    old.push_str("\nlast\",x\n2,none,z\n");
    let path = s.0.join("long.csv");
    fs::write(&path, &old).unwrap();
    let last = s.ok(&[
        "show",
        "long.csv",
        "--json",
        "--columns",
        "id",
        "--rows",
        "7",
    ]);
    assert!(last.contains(r#""line":7,"values":["2"]"#), "{last}");
    s.ok(&["add", "long.csv"]);
    s.ok(&["commit", "-m", "first"]);
    fs::write(path, old.replace("90,11,xyz", "90,18,xyz")).unwrap();
    s.ok(&["commit", "-am", "second"]);
    let found = s.ok(&[
        "diff",
        "HEAD~1",
        "HEAD",
        "--columns",
        "id",
        "--changed-in",
        "note",
        "--json",
    ]);
    assert!(found.contains(r#""old_line":2,"new_line":2"#), "{found}");
}

const OLD: &str = "loan id,\"year, month\",\"5\"\" rate\",a=b, lead,2019\n\
    1,\"2020, 1\",1.5,x,p,7\n1,\"2020, 2\",2.5,y,\"q\nr\",8\n2,\"2020, 1\",3.5,z,s,9\n";
/// Other rows first, one that went and one that came, and one new value.
const NEW: &str = "loan id,\"year, month\",\"5\"\" rate\",a=b, lead,2019\n\
    3,\"2020, 1\",0,n,n,1\n2,\"2020, 1\",3.5,z,s,9\n1,\"2020, 2\",2.75,y,\"q\nr\",8\n";

#[test]
fn a_key_takes_any_names() {
    let expected = "rows: 1 added, 1 removed, 1 changed; 3 rows, 6 columns\n\
        \x20 changed in: 5\" rate (1)\n\
        \x20 rows that both versions have are in another order\n\
        \x20 #  line  @@   loan id  year, month  5\" rate    a=b   lead   2019\n\
        \x20 1     2  +++        3  \"2020, 1\"    0          n    n          1\n\
        \x20 2     4  ->         1  \"2020, 2\"    2.5->2.75  y    \"q\\nr\"     8\n\
        \x20 3     2  ---        1  \"2020, 1\"    1.5        x    p          7\n";
    for key in [
        &["--key", "loan id,\"year, month\""][..],
        &["--key", "loan id", "--key", "\"year, month\""],
        &["--key", "\"loan id\",2"],
    ] {
        assert_eq!(texts(OLD, NEW, key), (expected.into(), String::new()));
    }
    // Only numbers do not tell that the first line has names. It is a row then.
    let (found, _) = texts(OLD, NEW, &["--key", "1,2", "--limit", "0"]);
    let expected = "rows: 1 added, 1 removed, 1 changed; 4 rows, 6 columns\n  changed in: 3 (1)\n";
    assert!(found.starts_with(expected), "{found}");
    // Names that look like something else.
    for name in ["a=b", " lead", "2019", "\"5\"\" rate\"", "5\" rate"] {
        let (found, _) = texts(OLD, NEW, &["--key", name, "--limit", "0"]);
        assert!(found.contains("; 3 rows, 6 columns"), "{name}: {found}")
    }
    // Every other option takes the same lists, also where nothing else shows the names.
    let lists = ["--columns", "\"5\"\" rate\", lead", "--limit", "1"];
    let (found, _) = texts(OLD, NEW, &[&["--key", "1,2"][..], &lists].concat());
    assert!(
        found.contains("  #  line  @@   5\" rate   lead\n"),
        "{found}"
    );
    assert!(
        found.contains("Next: --changes 2 --key \"1,2\"\n"),
        "{found}"
    );
    let changed = ["--key", "1,2", "--changed-in", "\"year, month\",a=b"];
    let (found, _) = texts(OLD, NEW, &changed);
    let expected = "0 of 3 changes match --changed-in '\"year, month\",a=b'\n";
    assert!(found.contains(expected), "{found}")
}
#[test]
fn a_name_that_is_not_there_is_told() {
    for (wanted, told) in [
        ("lead", "\"lead\". There is \" lead\"\n"),
        ("Loan ID", "\"Loan ID\". There is \"loan id\"\n"),
        (
            "year",
            "\"year\". A name with a comma goes between double quotes: \"year, month\"\n",
        ),
        ("nothing", "\"nothing\"\n"),
        ("12", "\"12\"\n"),
    ] {
        for option in ["--key", "--columns", "--changed-in"] {
            let (_, error) = texts(OLD, NEW, &[option, wanted]);
            let expected = format!("error[unknown-column]: no table has a column {told}");
            assert!(error.starts_with(&expected), "{option} {wanted}: {error}")
        }
    }
    for (list, told) in [
        ("a,\"b", "a double quote is not closed"),
        ("a,,b", "a name is missing beside a comma"),
        ("\"a\"b", "a comma is missing after a double quote"),
    ] {
        let (_, error) = texts(OLD, NEW, &["--key", list]);
        assert!(error.contains(told), "{error}")
    }
    let (_, error) = texts(OLD, NEW, &["--tolerance", "-1"]);
    assert!(error.contains("a number from 0 on"), "{error}");
    let (_, error) = texts(OLD, NEW, &["--stat", "--key", "1"]);
    assert!(error.contains("choose or pair rows or columns"), "{error}")
}
#[test]
fn a_key_that_repeats_compares_nothing() {
    let (found, error) = texts(OLD, NEW, &["--key", "loan id"]);
    assert_eq!(error, "");
    assert!(
        found.contains(
            "  rows are not compared: the key loan id does not tell the rows apart: lines 2 and 3 \
             of the old version have the same one. Add a column to --key\n"
        ),
        "{found}"
    );
    // Two columns with the same name, of which only a number can choose one.
    let (old, new) = ("a,a,b\n1,2,3\n2,2,4\n", "a,a,b\n2,2,4\n1,2,5\n");
    let (found, _) = texts(old, new, &["--key", "a"]);
    let told = "several columns are called \"a\", so give the number of one";
    assert!(found.contains(told), "{found}");
    let (found, _) = texts(old, new, &["--key", "1"]);
    assert!(
        found.starts_with("rows: 0 added, 0 removed, 1 changed;"),
        "{found}"
    );
    // A row without all its values belongs to nobody.
    let (found, _) = texts("id,v\n1,2\n2\n", "id,v\n1,3\n", &["--key", "id"]);
    let told = "in the old version, line 3 has 1 fields and line 1 has 2";
    assert!(found.contains(told), "{found}")
}
#[test]
fn a_column_is_compared_under_two_names() {
    let new = OLD
        .replacen("a=b", "\"a, b\"", 1)
        .replacen(",z,", ",zz,", 1);
    let rename = ["--rename", "a=b", "a, b"];
    let expected = "rows: 0 added, 0 removed, 1 changed; 3 rows, 6 columns\n\
        \x20 changed in: a, b (1)\n\
        \x20 compared under two names: a=b->a, b\n\
        \x20 line 1 was taken as the column names\n\
        \x20 #  line  @@   loan id  year, month  5\" rate  a=b->a, b   lead  2019\n\
        \x20 1     5  ->         2  \"2020, 1\"        3.5  z->zz      s         9\n";
    assert_eq!(texts(OLD, &new, &rename), (expected.into(), String::new()));
    assert_eq!(texts(OLD, &new, &["--rename", "4", "a, b"]).0, expected);
    // Both names mean it from then on.
    for name in ["a=b", "\"a, b\""] {
        let (found, error) = texts(OLD, &new, &[&rename[..], &["--columns", name]].concat());
        assert_eq!(error, "");
        assert!(found.contains("  #  line  @@   a=b->a, b\n"), "{found}")
    }
    // Without the option the way to it is told, if lines are read as values.
    let flat = |text: &str| text.replace("\"q\nr\"", "q");
    let (found, _) = texts(&flat(OLD), &flat(&new), &["--columns", "loan id"]);
    assert!(found.contains("--rename a=b \"a, b\"\n"), "{found}");
    let json = texts(OLD, &new, &[&rename[..], &["--json"]].concat()).0;
    assert!(
        json.contains("{\"name\":\"a, b\",\"old\":3,\"new\":3,\"changed\":1,\"old_name\":\"a=b\"}"),
        "{json}"
    );
    // A name that is hard to type is told as a number.
    for name in ["-x", "\"5\"\"\""] {
        let hard = OLD.replacen("a=b", name, 1);
        let (found, _) = texts(&flat(OLD), &flat(&hard), &["--columns", "loan id"]);
        assert!(found.contains("--rename a=b 4\n"), "{found}");
        let (found, _) = texts(OLD, &hard, &["--rename", "a=b", "4"]);
        assert!(
            found.starts_with("rows: 0 added, 0 removed, 0 changed;"),
            "{found}"
        )
    }
    let twice = [&rename[..], &["--rename", "a=b", " lead"]].concat();
    let (found, _) = texts(OLD, &new, &twice);
    assert!(
        found.contains("--rename takes the column \"a=b\" twice"),
        "{found}"
    );
    let (_, error) = texts(OLD, &new, &["--rename", "a, b", "a=b"]);
    assert!(error.starts_with("error[unknown-column]: "), "{error}")
}
#[test]
fn tolerance_preserves_the_last_decimal_place() {
    let old = "id,x\na,9007199254740993\nb,1.00000000000000001\nc,1e-400\nd,12345678901234567890123456789012345678\ne,4.50\n";
    let new =
        "id,x\na,9007199254740992.0\nb,1\nc,0\nd,12345678901234567890123456789012345679\ne,4.5\n";
    for opts in [
        &["--tolerance", "0"][..],
        &["--key", "id", "--tolerance", "0"],
    ] {
        let (found, _) = texts(old, new, opts);
        assert!(found.contains("4 changed"), "{found}");
        assert!(found.contains("x (4)"), "{found}");
    }
    let old = "id,x\na,1e16\nb,1\nc,1\nd,0\n";
    let new = "id,x\na,10000000000000002.0\nb,1.01\nc,1.01000000000000001\nd,0.010000000000000000000000000000000001\n";
    let (found, _) = texts(old, new, &["--tolerance", "0.01"]);
    assert!(found.contains("3 changed"), "{found}");
}
#[test]
fn numbers_within_a_tolerance_are_equal() {
    let old = "id,x,code\na,1,007\nb,2.5,7\nc,,1\nd,1e3,x\ne,5,5\n";
    let new = "id,x,code\na,1.01,7\nb,2.52,7.0\nc,0,1\nd,1000.0,x\ne,5,5\n";
    let (found, _) = texts(old, new, &["--tolerance", "0.01"]);
    // 007 is a code, and a missing value is no number.
    let expected = "rows: 0 added, 0 removed, 3 changed; 5 rows, 3 columns\n\
        \x20 changed in: x (2), code (1)\n\
        \x20 equal within the tolerance of 0.01: x (2), code (1)\n\
        \x20 1 row has no other difference and is not counted as changed\n\
        \x20 largest difference of a value: x 0.02\n\
        \x20 #  line  @@   id  x          code\n\
        \x20 1     2  ->   a   1.01       007->7\n\
        \x20 2     3  ->   b   2.5->2.52  7.0\n\
        \x20 3     4  ->   c   \"\"->0      1\n";
    assert_eq!(found, expected)
}

/// Firms and months, of which only both together are a key.
fn firms(rows: usize) -> Numbers {
    let column = |name: &str, f: &dyn Fn(usize) -> f64| {
        (name.to_string(), (0..rows).map(f).collect::<Vec<f64>>())
    };
    vec![
        column("firm", &|n| (n / 60) as f64),
        column("month", &|n| (n % 60) as f64),
        column("price", &|n| n as f64 / 8.0),
        column("volume", &|n| (n * 37 % 1000) as f64),
    ]
}
/// The rows in another order.
fn mixed(table: &Numbers) -> Numbers {
    let rows = table[0].1.len();
    let mix = |cells: &Vec<f64>| (0..rows).map(|n| cells[(n * 7919 + 5) % rows]).collect();
    table
        .iter()
        .map(|(name, c)| (name.clone(), mix(c)))
        .collect()
}
#[test]
fn a_key_works_in_every_format() {
    let rows = 20_000;
    let old = firms(rows);
    let mut new = old.clone();
    new[2].0 = "cost".into();
    // Close to what it was, except in one row.
    new[2].1.iter_mut().for_each(|v| *v += 0.001);
    new[2].1[12_345] += 3.0;
    let mut new = mixed(&new);
    for (_, cells) in &mut new {
        cells.remove(100);
    }
    type Write = fn(&Numbers) -> Vec<u8>;
    let writers: [(&str, Write); 5] = [
        ("t.sas7bdat", sas),
        ("packed.sas7bdat", sas_binary),
        ("t.dta", stata),
        ("t.rds", rds),
        ("packed.rds", packed_rds),
    ];
    let s = Sandbox::new();
    for (name, write) in writers {
        fs::write(s.0.join(format!("old.{name}")), write(&old)).unwrap();
        fs::write(s.0.join(format!("new.{name}")), write(&new)).unwrap()
    }
    let mut pairs: Vec<_> = writers.map(|(name, _)| (name, name)).to_vec();
    pairs.extend([("t.sas7bdat", "t.dta"), ("t.dta", "packed.sas7bdat")]);
    for (a, b) in pairs {
        let files = [format!("old.{a}"), format!("new.{b}")];
        let files = [&files[0][..], &files[1]];
        let options = "--key firm,month --rename price cost --tolerance 0.01";
        let options: Vec<&str> = options.split(' ').collect();
        let (code, found, error) = run(&s, files, &options);
        assert_eq!((code, &error[..]), (Some(0), ""), "{files:?}");
        for expected in [
            "rows: 0 added, 1 removed, 1 changed; 20,000 -> 19,999 rows, 4 columns (",
            "\n  changed in: cost (1)\n",
            "\n  compared under two names: price->cost\n",
            "\n  rows that both versions have are in another order\n",
            "\n  equal within the tolerance of 0.01: cost (19,998)\n",
            "\n  largest difference of a value: cost 3\n",
            "->    205     45  1543.125->1546.126",
        ] {
            assert!(found.contains(expected), "{files:?} {expected}: {found}")
        }
        // The places of the rows, and that nothing depends on the workers.
        let place = (0..rows)
            .position(|n| (n * 7919 + 5) % rows == 12_345)
            .unwrap();
        let gone = (100 * 7919 + 5) % rows;
        let json = run(&s, files, &[&options[..], &["--json"]].concat()).1;
        let line = place + usize::from(place < 100);
        let changed = format!("\"change\":\"changed\",\"old_row\":12346,\"new_row\":{line},");
        assert!(json.contains(&changed), "{changed} {json}");
        let removed = format!("\"change\":\"removed\",\"old_row\":{},", gone + 1);
        assert!(json.contains(&removed), "{removed} {json}");
        for threads in ["1", "7"] {
            let more = ["--json", "--threads", threads, "--memory", "64MiB"];
            assert_eq!(run(&s, files, &[&options[..], &more].concat()).1, json)
        }
        let (_, found, _) = run(&s, files, &["--key", "month"]);
        assert!(
            found.contains("the key month does not tell the rows apart: rows 1 and 61"),
            "{found}"
        )
    }
}
#[test]
fn a_key_is_read_as_numbers_if_asked() {
    // The same numbers written in other ways, and one text that is no number.
    let old = "id,v\n007,a\n8.0,b\n+9,c\n1e1,d\nx7,e\n\"0012\",f\n-0,g\n";
    let new = "id,v\n0,g\n12,f\nx7,e\n10,d\n9,c\n8,b\n7,a2\n";
    let (found, error) = texts(old, new, &["--key", "id"]);
    assert_eq!(error, "");
    assert!(
        found.starts_with("rows: 6 added, 6 removed, 0 changed;"),
        "{found}"
    );
    let (found, error) = texts(old, new, &["--key", "id", "--key-numbers"]);
    assert_eq!(error, "");
    // Each of the six is the same row, written otherwise, and one has a new value too.
    assert!(
        found.starts_with("rows: 0 added, 0 removed, 6 changed;"),
        "{found}"
    );
    assert!(found.contains("changed in: id (6), v (1)"), "{found}");
    // Numbers that are too long for the numbers of a machine keep every digit, also where
    // they are too long for a cell.
    let long = "0".repeat(40);
    let old = format!("id,v\n90071992547409930,a\n90071992547409931,b\n{long}42,c\n");
    let new = "id,v\n42.00,c\n90071992547409931.0,b\n90071992547409930.0,a\n";
    let (found, error) = texts(&old, new, &["--key", "id", "--key-numbers"]);
    assert_eq!(error, "");
    assert!(
        found.starts_with("rows: 0 added, 0 removed, 3 changed;"),
        "{found}"
    );
    assert!(found.contains("changed in: id (3)\n"), "{found}");
    // Two writings of one number in a version are the same key twice.
    let (found, _) = texts("id\n7\n07\n", "id\n7\n", &["--key", "id", "--key-numbers"]);
    let told = "the key id does not tell the rows apart: lines 2 and 3 of the old version";
    assert!(found.contains(told), "{found}");
    // It says how a key is read, so it needs one.
    let s = Sandbox::new();
    fs::write(s.0.join("a.csv"), "id\n1\n").unwrap();
    let (code, _, error) = run(&s, ["a.csv", "a.csv"], &["--key-numbers"]);
    assert_eq!(code, Some(2), "{error}");
    assert!(error.contains("--key"), "{error}");
    // A format that holds numbers as numbers has one writing of each, so nothing changes.
    let old = firms(600);
    let mut new = mixed(&old);
    new[3].1[5] += 1.0;
    fs::write(s.0.join("old.dta"), stata(&old)).unwrap();
    fs::write(s.0.join("new.dta"), stata(&new)).unwrap();
    fs::write(s.0.join("new.sas7bdat"), sas(&new)).unwrap();
    for other in ["new.dta", "new.sas7bdat"] {
        let plain = run(&s, ["old.dta", other], &["--key", "firm,month"]);
        let asked = run(
            &s,
            ["old.dta", other],
            &["--key", "firm,month", "--key-numbers"],
        );
        assert_eq!(plain, asked, "{other}");
        assert!(
            plain.1.contains("0 added, 0 removed, 1 changed;"),
            "{}",
            plain.1
        );
    }
}
#[test]
fn a_key_works_in_parquet_files() {
    let old = Trades::new(50_000);
    let mut new = old.clone();
    new.venue[70] = "east";
    new.price[80] = Some(1e9);
    new.tags[80] = 101;
    new.price.iter_mut().flatten().for_each(|v| *v += 0.0001);
    new.id.reverse();
    new.price.reverse();
    new.venue.reverse();
    new.tags.reverse();
    new.remove(0);
    let s = Sandbox::new();
    fs::write(s.0.join("a.parquet"), old.file(30_000, true)).unwrap();
    fs::write(s.0.join("b.parquet"), new.file(20_000, false)).unwrap();
    let options = ["--key", "id", "--tolerance", "0.001", "--width", "100"];
    let (_, found, error) = run(&s, ["a.parquet", "b.parquet"], &options);
    assert_eq!(error, "");
    for expected in [
        "rows: 0 added, 1 removed, 2 changed; 50,000 -> 49,999 rows, 4 columns (",
        "\n  1  49,919  ->      81",
        "\n  2  49,929  ->      71",
        "\n  3  50,000  ---  50000",
        "->east",
        "[80]->[101]",
        "rows that both versions have are in another order",
    ] {
        assert!(found.contains(expected), "{expected}: {found}")
    }
    // Without another order and without a value that differs, that is said.
    let (_, found, _) = run(&s, ["a.parquet", "a.parquet"], &["--key", "id"]);
    assert!(found.starts_with("identical"), "{found}");
    fs::write(s.0.join("c.parquet"), old.file(20_000, false)).unwrap();
    let (_, found, _) = run(&s, ["a.parquet", "c.parquet"], &["--key", "id"]);
    assert!(found.contains("0 added, 0 removed, 0 changed;"), "{found}");
    assert!(!found.contains("another order"), "{found}")
}
#[test]
fn a_long_file_is_paired_in_several_rounds() {
    let rows = 450_000;
    let table = panel(rows);
    let mut other: Table = table.clone();
    other[1 + 400_000][4] = "none".into();
    other.remove(1 + 300_000);
    // The names stay on top.
    other[1..].reverse();
    let s = Sandbox::new();
    fs::write(s.0.join("a.csv"), csv(&table, "\r\n")).unwrap();
    fs::write(s.0.join("b.csv"), csv(&other, "\n")).unwrap();
    let key = ["--key", "firm,month"];
    let ask = |more: &[&str]| run(&s, ["a.csv", "b.csv"], &[&key, more].concat());
    let (_, found, error) = ask(&["--memory", "2GiB"]);
    assert_eq!(error, "");
    assert!(
        found.contains(
            "  rows: 0 added, 1 removed, 1 changed; 450,000 -> 449,999 rows, 6 columns ("
        ),
        "{found}"
    );
    assert!(found.contains("\n  1   50,001  ->"), "{found}");
    assert!(found.contains("\n  2  300,002  ---"), "{found}");
    for more in [
        &["--memory", "32MiB"][..],
        &["--memory", "32MiB", "--threads", "1"],
    ] {
        assert_eq!(ask(more).1, found)
    }
}

/// A row before the last one went and a new one came at the end, so the table has as many
/// rows as before. Read row by row in place, the last two rows would each count as changed
/// in every column. The row that both versions hold says otherwise.
#[test]
fn a_row_that_went_and_one_that_came_are_not_two_changed_rows() {
    let s = Sandbox::new();
    let old = numbers(6);
    let mut new = old.clone();
    for (_, cells) in &mut new {
        cells.remove(4);
        cells.push(7777.0)
    }
    new[2].1[1] += 1.0;
    fs::write(s.0.join("old.dta"), stata(&old)).unwrap();
    fs::write(s.0.join("new.dta"), stata(&new)).unwrap();
    let told = s.ok(&["diff", "--files", "old.dta", "new.dta"]);
    assert!(
        told.contains("rows: 1 added, 1 removed, 1 changed; 6 rows"),
        "{told}"
    );
    assert!(told.contains("changed in: price (1)"), "{told}");
}
