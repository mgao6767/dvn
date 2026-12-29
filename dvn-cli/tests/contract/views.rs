use super::*;

#[test]
fn every_view_of_changes_stays_the_same() {
    changes(Record::new(false))
}

#[test]
fn every_view_of_changes_stays_the_same_in_colour() {
    changes(Record::new(true))
}
pub(super) fn changes(mut r: Record) {
    r.write("loans.csv", OLD.as_bytes());
    r.write("words.txt", b"one\ntwo\nthree\n");
    r.write("bytes.bin", &[0, 1, 2, 3]);
    r.write("same.csv", b"a,b\n1,2\n");
    let mut every: String = (0..150).map(|n| format!("{n},{n}\n")).collect();
    r.write("every.csv", format!("id,value\n{every}").as_bytes());
    let long = "x".repeat(70);
    r.write("long.csv", format!("id,text\n1,{long}1\n").as_bytes());
    r.run("init");
    r.run("add .");
    r.run("commit -m first");
    r.write("loans.csv", NEW.as_bytes());
    r.write("words.txt", b"one\n2\nthree");
    r.write("bytes.bin", &[0, 1, 9, 3, 4]);
    every = (0..150).map(|n| format!("{n},{}\n", n + 1)).collect();
    r.write("every.csv", format!("id,value\n{every}").as_bytes());
    r.write("long.csv", format!("id,text\n1,{long}2\n").as_bytes());
    r.write("new.csv", b"a\n1\n");
    r.run("add new.csv");
    r.run("diff");
    r.run("diff --json -- loans.csv words.txt bytes.bin long.csv new.csv same.csv");
    r.run("diff --limit 0");
    r.run("diff --limit 0 --json");
    for only in [
        "--limit 2",
        "--limit 2 --json",
        "--changes 2:3",
        "--changes 2: --limit 1",
        "--changes 4 --full",
        "--changes 90:",
        "--full",
        "--only added",
        "--only removed --json",
        "--only changed --limit 1",
        "--changed-in state",
        "--changed-in 3 --json",
        "--changed-in rate --only changed --columns loan,rate",
        "--columns loan,start --json",
        "--columns nothing",
        "--key loan",
        "--key loan --rename grade start --limit 1",
        "--key state",
        "--key Loan",
        "--key loan --tolerance 1 --json",
        "--width 40",
        "--stat",
        "--stat --json",
        "--regions",
        "--regions --json",
        "--bytes",
        "--bytes --json",
        "--exit-code",
        "--color always",
    ] {
        r.run(&format!("diff {only} -- loans.csv"))
    }
    r.run("diff --changes 6:8 -- every.csv");
    r.run("diff --full --limit 1 -- every.csv");
    r.run("diff --full -- long.csv words.txt");
    r.run("diff --color always -- words.txt");
    r.run("diff --exit-code -- same.csv");
    r.run("diff -- same.csv --json");
    r.run("diff --json -- same.csv");
    r.run("commit -a -m second");
    r.run("diff");
    r.run("diff --json");
    r.run("diff HEAD~1 HEAD -- loans.csv");
    r.run("diff HEAD~1 -- loans.csv");
    r.run("diff HEAD~1:loans.csv HEAD:loans.csv --limit 1");
    r.run("diff --files loans.csv same.csv");
    r.run("diff --files loans.csv loans.csv");
    r.run("diff --files loans.csv nothing.csv");
    r.run("diff loans.csv");
    r.run("diff loans.csv same.csv");
    r.run("diff -- nothing.csv");
    r.run("diff --stat --only added");
    r.check("diff")
}

/// Numbers of all kinds in every format of tables.
fn sample(edited: bool) -> Numbers {
    let column = |name: &str, cells: [f64; 5]| (name.to_string(), cells.to_vec());
    let price = if edited { 0.1 } else { 2.5 };
    vec![
        column("firm", [1.0, 2.0, 3.0, 4.0, 5.0]),
        column("price", [price, -0.25, 1e300, 1.0 / 3.0, 0.0]),
        column("volume", [1e15, 123_456_789.0, 0.0, -1.0, 1e-9]),
    ]
}

#[test]
fn every_kind_of_file_is_shown_the_same() {
    kinds(Record::new(false))
}

#[test]
fn every_kind_of_file_is_shown_the_same_in_colour() {
    kinds(Record::new(true))
}
fn kinds(mut r: Record) {
    let trades = [false, true].map(|edited| {
        let mut trades = Trades::new(8);
        if edited {
            trades.venue[1] = "n";
            trades.remove(4)
        }
        trades.file(5, true)
    });
    let files = |edited: bool| {
        [
            ("t.sas7bdat", sas(&sample(edited))),
            ("packed.sas7bdat", sas_char(&sample(edited))),
            ("t.dta", stata(&sample(edited))),
            ("t.rds", rds(&sample(edited))),
            ("t.parquet", trades[usize::from(edited)].clone()),
        ]
    };
    files(false).iter().for_each(|(name, d)| r.write(name, d));
    let rows: String = (1..=30).map(|n| format!("{n},name {n}\n")).collect();
    r.write("rows.csv", format!("id,name\n{rows}").as_bytes());
    r.write("words.txt", b"no table\n\n\tat all\x1b[2J\n");
    r.write("latin.csv", b"id,name\n1,Jos\xe9\n2\n3,x,y\n");
    r.write("empty.csv", b"");
    r.write("bytes.bin", &[0, 1, 2, 3]);
    r.write("broken.parquet", b"PAR1\0\0\0\0PAR1");
    for name in [
        "rows.csv",
        "words.txt",
        "latin.csv",
        "empty.csv",
        "bytes.bin",
        "broken.parquet",
        "t.sas7bdat",
        "packed.sas7bdat",
        "t.dta",
        "t.rds",
        "t.parquet",
    ] {
        r.run(&format!("show {name}"));
        r.run(&format!("show {name} --json --limit 3"))
    }
    for more in [
        "--limit 0",
        "--limit 0 --json",
        "--rows 3:4",
        "--rows 30:",
        "--rows 1:2 --json",
        "--rows 31 --full",
        "--rows 40:50",
        "--rows 0:5",
        "--rows 5:4",
        "--columns name --limit 2",
        "--columns 2,id --limit 2 --json",
        "--columns nothing",
    ] {
        r.run(&format!("show rows.csv {more}"))
    }
    r.run("show t.dta --rows 2:3 --columns price --full");
    r.run("show t.parquet --rows 6: --json");
    r.run("show nothing.csv");
    r.run("show nothing.csv --json");
    r.run("init");
    r.run("add t.sas7bdat packed.sas7bdat t.dta t.parquet rows.csv");
    r.run("commit -m first");
    files(true).iter().for_each(|(name, d)| r.write(name, d));
    r.run("show HEAD:t.dta --limit 1");
    r.run("show HEAD:nothing.csv");
    r.run("show HEAD~4:t.dta");
    r.run("diff");
    r.run("diff --json");
    r.check("show")
}
type Row = Vec<Value>;
pub(super) fn lines(text: &str) -> Vec<Value> {
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let end = lines.last().unwrap();
    assert_eq!((&end["type"], &end["schema"]), (&"end".into(), &2.into()));
    lines
}
fn rows(lines: &[Value]) -> Vec<&Value> {
    lines.iter().filter(|line| line["type"] == "row").collect()
}
fn values(row: &Value) -> Row {
    row.as_array().unwrap().clone()
}

/// Long comparisons of every format: the old rows and the changes give the new rows, and
/// what is shown in parts or with a filter is the same as in the whole.
fn parts_add_up(name: &str, old: Vec<u8>, new: Vec<u8>, column: &str) {
    let s = Sandbox::new();
    let files = [format!("old.{name}"), format!("new.{name}")];
    fs::write(s.0.join(&files[0]), old).unwrap();
    fs::write(s.0.join(&files[1]), new).unwrap();
    let diff = |more: &[&str]| s.ok(&[&["diff", "--files", &files[0], &files[1]], more].concat());
    let text = diff(&["--json"]);
    for limits in [["--threads", "1"], ["--memory", "32MiB"]] {
        assert_eq!(
            diff(&["--json", limits[0], limits[1]]),
            text,
            "{name} {limits:?}"
        )
    }
    let whole = lines(&text);
    let file = &whole[0];
    let all = rows(&whole);
    let count = |what: &str| file[what].as_u64().unwrap() as usize;
    let of = |what: &str| all.iter().filter(|r| r["change"] == what).count();
    assert!(all.len() > 1000, "{name}: {}", all.len());
    for what in ["added", "removed", "changed"] {
        assert_eq!(count(what), of(what), "{name} {what}")
    }
    assert_eq!((count("matching"), count("shown")), (all.len(), all.len()));
    assert!((1..).zip(&all).all(|(n, row)| row["n"] == n));

    // The changes are exact and complete.
    let show = |n: usize| lines(&s.ok(&["show", &files[n], "--json"]));
    let tables = [show(0), show(1)];
    let first = |n: usize| {
        let row = rows(&tables[n])[0];
        let unit = if row["line"].is_null() { "row" } else { "line" };
        (unit, row[unit].as_u64().unwrap() as usize)
    };
    let (unit, start) = first(0);
    let was: Vec<Row> = rows(&tables[0])
        .iter()
        .map(|r| values(&r["values"]))
        .collect();
    let now: Vec<Row> = rows(&tables[1])
        .iter()
        .map(|r| values(&r["values"]))
        .collect();
    let (mut made, mut at) = (Vec::new(), 0);
    let at_of = |row: &Value, side: &str| {
        let place = row[format!("{side}_{unit}")].as_u64();
        place.map(|n| n as usize - start)
    };
    for row in &all {
        match (at_of(row, "old"), at_of(row, "new")) {
            (Some(from), to) => {
                made.extend_from_slice(&was[at..from]);
                assert_eq!(values(&row["old"]), was[from], "{name} {row}");
                at = from + 1;
                if let Some(to) = to {
                    assert_eq!(made.len(), to, "{name} {row}");
                    made.push(values(&row["new"]))
                }
            }
            (None, to) => {
                let same = to.unwrap() - made.len();
                made.extend_from_slice(&was[at..at + same]);
                at += same;
                made.push(values(&row["new"]))
            }
        }
    }
    made.extend_from_slice(&was[at..]);
    assert!(made == now, "{name}: the changes do not give the new rows");

    // Parts and filters.
    let same = |more: &[&str], expected: Vec<&&Value>| {
        let some = lines(&diff(&[&["--json"], more].concat()));
        let found = rows(&some);
        assert!(found.iter().eq(expected), "{name} {more:?}");
        // The counts are always about everything.
        for what in ["added", "removed", "changed"] {
            assert_eq!(some[0][what], file[what])
        }
        assert_eq!(some[0]["shown"], found.len());
        let end = some.last().unwrap();
        assert_eq!(end["complete"], found.len() == all.len(), "{name} {more:?}");
    };
    for (from, to) in [(1, 1), (1, 100), (77, 1077), (all.len() - 3, all.len() + 9)] {
        let part = all.iter().skip(from - 1).take(to + 1 - from);
        same(&["--changes", &format!("{from}:{to}")], part.collect())
    }
    same(&["--changes", "500:"], all.iter().skip(499).collect());
    same(&["--limit", "7"], all.iter().take(7).collect());
    same(&["--limit", "0"], Vec::new());
    for what in ["added", "removed", "changed"] {
        let part = all.iter().filter(|r| r["change"] == what);
        same(&["--only", what], part.collect());
        let part = all.iter().filter(|r| r["change"] == what);
        let part = part.filter(|r| (200..=900).contains(&r["n"].as_u64().unwrap()));
        same(
            &["--only", what, "--changes", "200:900", "--limit", "9"],
            part.take(9).collect(),
        )
    }
    let columns = file["columns"].as_array().unwrap();
    let place = columns.iter().position(|c| c["name"] == column).unwrap();
    let differs = |row: &Value| {
        let differs = row["differs"].as_array();
        differs.is_some_and(|d| d.contains(&place.into()))
    };
    let part: Vec<_> = all.iter().filter(|r| differs(r)).collect();
    assert_eq!(columns[place]["changed"], part.len(), "{name}");
    assert!(!part.is_empty() && part.len() < all.len());
    same(&["--changed-in", column], part);
    // Some columns only.
    let some = lines(&diff(&["--json", "--columns", column]));
    let found = rows(&some);
    assert_eq!(found.len(), all.len());
    for (one, row) in found.iter().zip(&all) {
        for side in ["old", "new"] {
            let at = columns[place][side].as_u64().unwrap() as usize;
            if !row[side].is_null() {
                assert_eq!(values(&one[side]), [row[side][at].clone()], "{name}")
            }
        }
    }

    // The way through the text that each page names leads past every change once.
    let numbers = |text: &str| -> Vec<u64> {
        let number = |line: &str| {
            let mut words = line.strip_prefix("  ")?.split_whitespace();
            let number = words.next()?.replace(',', "").parse().ok()?;
            words.next()?.replace(',', "").parse::<u64>().ok()?;
            matches!(words.next()?, "->" | "+++" | "---").then_some(number)
        };
        text.lines().filter_map(number).collect()
    };
    let mut seen = Vec::new();
    let mut page = diff(&["--limit", "400"]);
    loop {
        seen.extend(numbers(&page));
        let Some((_, next)) = page.split_once("Next: ") else {
            break;
        };
        let next: Vec<&str> = next.lines().next().unwrap().split(' ').collect();
        page = diff(&next)
    }
    assert!(seen.into_iter().eq(1..=all.len() as u64), "{name}")
}

/// A table and a later version of it: rows came, went and changed.
fn versions() -> [Numbers; 2] {
    let old = super::super::numbers(9_000);
    let mut new = old.clone();
    for (_, cells) in &mut new {
        cells.drain(2_000..2_300);
        cells.splice(5_000..5_000, (0..200).map(|n| f64::from(n) - 0.5));
    }
    for n in (0..8_900).step_by(7) {
        new[2].1[n] += 1.0
    }
    for n in (0..8_900).step_by(63) {
        new[4].1[n] = -1.0
    }
    [old, new]
}

#[test]
fn parts_of_text_add_up() {
    let text = |table: &Numbers| {
        let names: Vec<&str> = table.iter().map(|(name, _)| &name[..]).collect();
        let row = |n: usize| {
            let cells: Vec<String> = table.iter().map(|(_, c)| c[n].to_string()).collect();
            format!("{}\r\n", cells.join(","))
        };
        let rows: String = (0..table[0].1.len()).map(row).collect();
        format!("{}\r\n{rows}", names.join(",")).into_bytes()
    };
    let [old, new] = versions().map(|v| text(&v));
    parts_add_up("csv", old, new, "size")
}

#[test]
fn parts_of_stata_and_sas_files_add_up() {
    for (name, write) in [
        ("dta", stata as fn(&Numbers) -> Vec<u8>),
        ("sas7bdat", sas),
        ("sas7bdat", sas_char),
    ] {
        let [old, new] = versions().map(|v| write(&v));
        parts_add_up(name, old, new, "size")
    }
}

#[test]
fn parts_of_parquet_files_add_up() {
    let old = Trades::new(9_000);
    let mut new = old.clone();
    for n in (0..9_000).step_by(6) {
        new.price[n] = new.price[n].map_or(Some(1.0), |_| None)
    }
    for n in (0..9_000).step_by(50) {
        new.venue[n] = "new"
    }
    (0..40).for_each(|n| new.remove(n * 100));
    new.tags[500] = 123;
    parts_add_up(
        "parquet",
        old.file(4_000, true),
        new.file(3_000, false),
        "venue",
    )
}
