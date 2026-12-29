use super::*;

#[test]
fn diff_compares_columns_by_name() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    // Names, content, and what is said below the line of the file.
    let files: [(&str, &str, &str, &str); 17] = [
        (
            "added",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,x,a,b\n1,0,2,3\n4,0,5,6\n",
            "0 added, 0 removed, 0 changed; columns: x added\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n           !        +++\n  #  line  @@   id  x    a  b\n",
        ),
        (
            "removed",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,b\n1,3\n4,6\n",
            "0 added, 0 removed, 0 changed; columns: a removed\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n           !        ---\n  #  line  @@   id  a    b\n",
        ),
        (
            "moved",
            "id,a,b\n1,2,3\n4,5,6\n",
            "b,id,a\n3,1,2\n6,4,5\n",
            "0 added, 0 removed, 0 changed\n  all values are unchanged\n           !    :\n  #  line  @@   b  id  a\n",
        ),
        (
            "renamed",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,c,b\n1,2,3\n4,5,6\n",
            "0 added, 0 removed, 0 changed; columns: c added; a removed\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n  to compare them as one column: --rename a c\n           !        ---  +++\n  #  line  @@   id  a    c    b\n",
        ),
        // The same bytes below names that traded places are other values.
        (
            "traded",
            "id,a,b\n1,2,2\n4,5,6\n",
            "id,b,a\n1,2,2\n4,5,6\n",
            "0 added, 0 removed, 1 changed\n  changed in: b (1), a (1)\n           !              :\n  #  line  @@   id  b     a\n  1     3  ->    4  6->5  5->6\n",
        ),
        // An edit, a new row and a removed one next to a new column.
        (
            "edited",
            "id,a,b\n1,2,3\n4,5,6\n7,8,9\n10,11,12\n",
            "id,x,a,b\n1,0,2,3\n4,0,5,-6\n99,0,1,1\n10,0,11,12\n",
            "1 added, 1 removed, 1 changed; columns: x added\n  changed in: b (1)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n           !        +++\n  #  line  @@   id    x  a  b\n  1     3  ->    4    0  5  6->-6\n  2     4  ---   7       8  9\n  3     4  +++  99    0  1  1\n",
        ),
        (
            "renamed and edited",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,c,b\n1,2,3\n4,5,7\n",
            "0 added, 0 removed, 1 changed; columns: c added; a removed\n  changed in: b (1)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  to compare them as one column: --rename a c\n           !        ---  +++\n  #  line  @@   id    a    c  b\n  1     3  ->    4    5    5  6->7\n",
        ),
        // A row without a field for every name is shown as it is.
        (
            "ragged",
            "id,a\n1,2\n3,4\n",
            "id,a,x\n1,2,0\n3,4\n",
            "0 added, 0 removed, 1 changed; columns: x added\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  1 changed row does not have these columns and is shown as a line\n           !           +++\n  #  line  @@   id  a  x\n  1     3  ->   3,4\n",
        ),
        (
            "breaks",
            "id,a\r\n1,2\r\n3,4\r\n",
            "id,a,x\n1,2,0\n3,4,0\n",
            "0 added, 0 removed, 3 changed; columns: x added\n  changed in: the line break only (3)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  3 changes are of the line break only and not listed: --full\n",
        ),
        // Names that are used twice cannot tell which column is which.
        (
            "twice",
            "id,a,a\n1,2,3\n",
            "id,a,a,a\n1,2,3,4\n",
            "0 added, 0 removed, 2 changed\n  the column names in line 1 differ, so whole lines were compared\n  #  line  @@\n  1     1  ->   id,a,a->id,a,a,a\n  2     2  ->   1,2,3->1,2,3,4\n",
        ),
        (
            "hostile",
            "id,a\n1,2\n",
            "id,a,\x1b[2J\n1,\x1b[2J,0\n",
            "0 added, 0 removed, 1 changed; columns: \\u{1b}[2J added\n  changed in: a (1)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n           !                            +++\n  #  line  @@   id  a             \\u{1b}[2J\n  1     2  ->    1  2->\\u{1b}[2J          0\n",
        ),
        // The third line of the file has three fields, but it is part of a longer one.
        (
            "quoted",
            "id,a,b\n1,2,\"x\n3,4,5\n6\"\n",
            "id,c,b\n1,2,\"x\n3,9,5\n6\"\n",
            "0 added, 0 removed, 1 changed; 1 row, 3 columns; columns: c added; a removed\n  changed in: b (1)\n  line 1 was taken as the column names\n  to compare them as one column: --rename a c\n           !        ---  +++\n  #  line  @@   id    a    c  b\n  1     2  ->    1    2    2  \"x\\n3,4,5\\n6\"->\"x\\n3,9,5\\n6\"\n",
        ),
        // A first line of data that looks like names is called what it was taken for.
        (
            "headerless",
            "ann,x,k\nbob,5,k\n",
            "eve,x,k\nbob,5,k\n",
            "0 added, 0 removed, 0 changed; columns: eve added; ann removed\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n  to compare them as one column: --rename ann eve\n           !    ---  +++\n  #  line  @@   ann  eve  x  k\n",
        ),
        (
            "latin",
            "id,a\n1,2\n2,\u{202e}\n",
            "id,a\n1,2\n2,\u{2066}\n",
            "0 added, 0 removed, 1 changed\n  changed in: a (1)\n  #  line  @@   id  a\n  1     3  ->    2  \\u{202e}->\\u{2066}\n",
        ),
        (
            "long",
            "id,a\n1,0123456789012345678901234567890123456789012345678901234567890\n",
            "id,a\n1,0123456789012345678901234567890123456789012345678901234567891\n",
            "0 added, 0 removed, 1 changed\n  changed in: a (1)\n  #  line  @@   id  a\n  1     2  ->    1  …45678901234567890->…45678901234567891\n  1 value shortened: --full\n",
        ),
        // Objects are no table, though commas are in them.
        (
            "json",
            "{\"a\":1,\"b\":2}\n{\"a\":3,\"b\":4}\n",
            "{\"a\":1,\"b\":2}\n{\"a\":3,\"b\":5}\n",
            "0 added, 0 removed, 1 changed\n  #  line  @@\n  1     2  ->   {\"a\":3,\"b\":4}->{\"a\":3,\"b\":5}\n",
        ),
        // Every row changed in the same column.
        (
            "every",
            "id,a\n1,2\n2,3\n3,4\n4,5\n5,6\n6,7\n",
            "id,a\n1,0\n2,0\n3,0\n4,0\n5,0\n6,0\n",
            "0 added, 0 removed, 6 changed\n  column a changed in all 6 rows\n  #  line  @@   id  a\n  1     2  ->    1  2->0\n  2     3  ->    2  3->0\n  3     4  ->    3  4->0\n  4     5  ->    4  5->0\n  5     6  ->    5  6->0\n  changes 1 to 5 of 6. Next: --changes 6\n",
        ),
    ];
    let expected = |(name, old, new, told): (&str, &str, &str, &str)| {
        let (counts, below) = told.split_once('\n').unwrap();
        let sizes = format!("({} -> {} bytes)", old.len(), new.len());
        format!("modified  {name}  rows: {counts} {sizes}\n{below}")
    };
    for (name, old, _, _) in files {
        s.write(name, old.as_bytes());
        s.ok(&["add", "--", name]);
    }
    s.ok(&["commit", "-a", "-m", "old"]);
    for file in files {
        s.write(file.0, file.2.as_bytes());
        assert_eq!(s.ok(&["diff", "--", file.0]), expected(file), "{}", file.0);
    }
    s.ok(&["commit", "-a", "-m", "new"]);
    for file in files {
        let found = s.ok(&["diff", "HEAD~1", "HEAD", "--", file.0]);
        assert_eq!(found, expected(file), "{}", file.0);
    }
}

#[test]
fn diff_compares_long_tables_by_name() {
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        // Long enough to be compared in parts.
        let count = 400_000;
        let value = |i: usize| i * 7919 % 100_003;
        let mut old = String::from("id,name,amount,note\n");
        let mut new = String::from("name,id,extra,amount,note\n");
        for i in 0..count {
            old += &format!("{i},n{},{},steady-filler-of-a-row\n", i % 977, value(i));
            if i == 123_456 {
                new += "new,X1,0,1,came\n"
            }
            let amount = if i % 100_000 == 7 { 0 } else { value(i) };
            if i != 300_000 {
                new += &format!(
                    "n{},{i},{},{amount},steady-filler-of-a-row\n",
                    i % 977,
                    i % 9
                )
            }
        }
        s.write("t.csv", old.as_bytes());
        s.ok(&["add", "--", "t.csv"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        s.write("t.csv", new.as_bytes());
        let found = s.ok(&["diff"]);
        assert!(
            found.starts_with(
                "modified  t.csv  rows: 1 added, 1 removed, 4 changed; columns: extra added ("
            ),
            "{profile}: {found}"
        );
        let below: Vec<&str> = found.lines().skip(3).collect();
        let words = |n: usize| below[n].split_whitespace().collect::<Vec<_>>();
        assert_eq!(words(0), ["!", ":", "+++"]);
        assert_eq!(
            words(1),
            ["#", "line", "@@", "name", "id", "extra", "amount", "note"]
        );
        let amount = format!("{}->0", value(7));
        assert_eq!(
            words(2),
            [
                "1",
                "9",
                "->",
                "n7",
                "7",
                "7",
                &amount,
                "steady-filler-of-a-row"
            ]
        );
        assert_eq!(
            words(4),
            ["3", "123,458", "+++", "new", "X1", "0", "1", "came"]
        );
        assert_eq!(
            found.lines().nth(2).unwrap(),
            "  line 1 was taken as the column names; values in columns that came or went are not compared"
        );
        s.ok(&["commit", "-a", "-m", "new"]);
        for limits in [
            &["--threads", "1"][..],
            &["--threads", "4", "--memory", "32"],
        ] {
            let args = [limits, &["diff", "HEAD~1", "HEAD"]].concat();
            assert_eq!(s.ok(&args), found, "{profile} {limits:?}");
        }
        // One column computed anew, in a table that has rows of which nothing else changed.
        let rows = new.lines().skip(1).map(|row| {
            let (rest, note) = row.rsplit_once(',').unwrap();
            format!("{rest}!,{note}\n")
        });
        let every = format!("name,id,extra,amount,note\n{}", rows.collect::<String>());
        s.write("t.csv", every.as_bytes());
        let found = s.ok(&["diff"]);
        assert!(found.contains("rows: 0 added, 0 removed, 400,000 changed ("));
        assert!(
            found.contains("\n  column amount changed in all 400,000 rows\n"),
            "{found}"
        );
        assert!(
            found.contains("\n  changes 1 to 5 of 400,000. Next: --changes 6:105\n"),
            "{found}"
        );
        assert_eq!(found.lines().count(), 10, "{found}");
    }
}

#[test]
fn diff_says_why_a_table_is_not_compared() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    // The start of a SAS file, and a Stata file of version 114 without rows.
    let mut sas = vec![0; 4096];
    sas[12..16].copy_from_slice(&[0xc2, 0xea, 0x81, 0x60]);
    let mut stata = vec![114, 2, 1, 0, 1, 0, 0, 0, 0, 0];
    stata.extend([b' '; 81 + 18]);
    stata.push(255);
    stata.extend([&b"x"[..], &[0; 32]].concat());
    stata.extend([0; 4]);
    stata.extend([&b"%9.0g"[..], &[0; 44]].concat());
    stata.extend([0; 33 + 81 + 5]);
    let mut parquet = b"PAR1".to_vec();
    parquet.extend([0; 60]);
    for (name, bytes) in [("sas", &sas), ("stata", &stata), ("parquet", &parquet)] {
        s.write(name, bytes);
        s.ok(&["add", "--", name]);
    }
    s.ok(&["commit", "-a", "-m", "old"]);
    sas[3000] = 1;
    stata[20] = b'x';
    parquet[50] = 1;
    for (name, bytes, why) in [
        (
            "sas",
            &sas,
            "the old version is no table that diff can read: ",
        ),
        (
            "stata",
            &stata,
            "rows are not compared: neither version has rows\n",
        ),
        ("parquet", &parquet, "a Parquet footer cannot be read\n"),
    ] {
        s.write(name, bytes);
        let found = s.ok(&["diff", "--", name]);
        assert!(found.contains(why), "{name}: {found}");
        assert!(!found.contains("not lines of text"), "{found}");
        assert!(
            found.ends_with("\n  to list the edits: --bytes\n"),
            "{found}"
        );
    }
}

/// Text without the codes of its colours.
fn bare(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let first = parts.next().unwrap().to_string();
    parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
}

#[test]
fn an_option_after_the_dashes_is_told_from_a_file() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a.csv", b"a\n1\n");
    s.ok(&["add", "a.csv"]);
    s.ok(&["commit", "-a", "-m", "one"]);
    s.write("a.csv", b"a\n2\n");
    let told = |args: &[&str], code: i32| {
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(code), "{args:?}");
        assert!(out.stdout.is_empty());
        String::from_utf8(out.stderr).unwrap()
    };
    let read = "comes after --, so it was not read as an option\n";
    for (args, code, name, option, next) in [
        (
            &["diff", "--", "a.csv", "--json"][..],
            2,
            "unknown-path",
            "--json",
            "put options before --: dvn diff --json -- a.csv",
        ),
        (
            &["log", "--", "a.csv", "--limit", "1"],
            2,
            "unknown-path",
            "--limit",
            "put options before --: dvn log --limit 1 -- a.csv",
        ),
        (
            &["log", "--", "--limit=1", "a.csv"],
            2,
            "unknown-path",
            "--limit=1",
            "put options before --: dvn log --limit=1 -- a.csv",
        ),
        (
            &["commit", "--", "a.csv", "-m", "two words"],
            2,
            "usage",
            "-m",
            "put options before --: dvn commit -m \"two words\" -- a.csv",
        ),
        (
            &["add", "--", "a.csv", "--json"],
            3,
            "file-not-found",
            "--json",
            "put options before --: dvn add --json -- a.csv",
        ),
        (
            &["checkout", "HEAD", "--", "a.csv", "--force"],
            2,
            "unknown-path",
            "--force",
            "destroy changes, with options before --: dvn checkout HEAD --force -- a.csv",
        ),
    ] {
        let want = format!("error[{name}]: {option} {read}  {next}\n");
        assert_eq!(told(args, code), want)
    }
    // Without a file, the command would be about all of them, so none is suggested.
    let wrong = format!("error[usage]: -m {read}");
    assert_eq!(told(&["commit", "--", "-m", "two"], 2), wrong);
    assert_eq!(s.read("a.csv"), b"a\n2\n");
    // Other names are what they look like.
    assert!(told(&["log", "--", "-no.csv"], 2).contains("no commit has a file -no.csv"));
    s.write("--json", b"a\n1\n");
    s.ok(&["add", "--", "--json"]);
    s.ok(&["commit", "-m", "two", "--", "--json"]);
    assert!(s.ok(&["show", "--", "--json"]).starts_with("--json  "));
    assert!(told(&["diff", "--", "--json", "none"], 2).contains("none is in neither"));
}

/// Where the words are the same, the colours still have to say what they mean.
#[test]
fn colours_mean_the_same_in_every_command() {
    let s = Sandbox::new();
    let paint = |args: &[&str]| s.ok(&[args, &["--color", "always"]].concat());
    let (green, red, yellow) = ("\x1b[32m", "\x1b[31m", "\x1b[33m");
    let good = "\x1b[1m\x1b[32m";
    assert!(paint(&["init"]).starts_with(&format!("{good}initialised\x1b[0m ")));
    for name in ["same.csv", "old.csv"] {
        s.write(name, b"a\n1\n")
    }
    assert!(paint(&["add", "."]).starts_with(good));
    let done = paint(&["commit", "-a", "-m", "first"]);
    assert!(done.starts_with(&format!("{good}committed\x1b[0m {yellow}")));
    assert!(done.contains(&format!("{green}2 added\x1b[0m, \x1b[2m0 modified\x1b[0m")));
    assert!(paint(&["status"]).contains(&format!("{good}clean:\x1b[0m 2 files")));
    assert!(paint(&["verify"]).starts_with(good));
    s.write("same.csv", b"a\n2\n");
    fs::remove_file(s.0.join("old.csv")).unwrap();
    s.write("new.csv", b"a\n1\n");
    paint(&["add", "new.csv"]);
    let status = paint(&["status"]);
    assert!(status.contains("\x1b[1m\x1b[33mnot staged:"), "{status}");
    for line in [
        format!("{good}staged:\x1b[0m 1 file"),
        format!("{green}added\x1b[0m  new.csv"),
        format!("{red}missing \x1b[0m  old.csv"),
        format!("{yellow}modified\x1b[0m  same.csv"),
    ] {
        assert!(status.contains(&line), "{status}")
    }
    // An error is red, and so is the advice that destroys something.
    let out = s.run(&["checkout", "HEAD", "--color", "always", "--", "."]);
    let told = String::from_utf8(out.stderr).unwrap();
    assert!(told.starts_with("\x1b[1m\x1b[31merror[pending-changes]:\x1b[0m "));
    assert!(told.contains("\x1b[1mdvn commit"), "{told}");
    assert!(told.contains(&format!("{red}dvn checkout --force")));
    // The option works before the command too, and nothing is coloured without it here.
    let first = s.ok(&["--color", "always", "status"]);
    assert_eq!(first, status);
    assert!(!s.ok(&["status"]).contains('\x1b'));
    let wrong = |color| s.run(&["log", "--limit", "few", color]).stderr;
    assert!(!wrong("--color=never").contains(&0x1b));
}

#[test]
fn diff_draws_a_table_of_any_width_and_colour() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let old = "loan,state,grade,rate\n41,TX,A,3.5\n42,NY,B,4.16\n100,TX,C,3.95\n7,CA,A,2.5\n";
    let new =
        "loan,state,rate,start\n41,TX,3.5,2021-01-01\n42,NY,9.99,2021-03-01\n7,CA,2.5,2020-02-02\n";
    s.write("loans.csv", old.as_bytes());
    s.ok(&["add", "--", "loans.csv"]);
    s.ok(&["commit", "-a", "-m", "old"]);
    s.write("loans.csv", new.as_bytes());
    let head = format!(
        "modified  loans.csv  rows: 0 added, 1 removed, 1 changed; columns: start added; grade removed ({} -> {} bytes)\n",
        old.len(),
        new.len()
    );
    let note = "  line 1 was taken as the column names; values in columns that came or went are not compared\n  to compare them as one column: --rename grade start\n";
    let plain = s.ok(&["diff"]);
    assert_eq!(
        plain,
        format!(
            "{head}  changed in: rate (1)\n{note}\
             \x20          !                 ---                +++\n\
             \x20 #  line  @@   loan  state  grade  rate        start\n\
             \x20 1     3  ->     42  NY     B      4.16->9.99  2021-03-01\n\
             \x20 2     4  ---   100  TX     C      3.95\n"
        )
    );
    assert_eq!(
        s.ok(&["diff", "--width", "40"]),
        format!(
            "{head}  changed in: rate (1)\n{note}\
             \x20          !                 ---    ...\n\
             \x20 #  line  @@   loan  state  grade  ...\n\
             \x20 1     3  ->     42  NY     B      ...\n\
             \x20 2     4  ---   100  TX     C      ...\n\
             \x20 2 columns left out, 2 with changes: --full\n"
        )
    );
    // Colours add nothing but their codes.
    let painted = s.ok(&["diff", "--color", "always"]);
    assert!(painted.contains("\x1b[31m4.16\x1b[0m->\x1b[32m9.99\x1b[0m"));
    assert_eq!(bare(&painted), plain);
    assert_eq!(s.ok(&["diff", "--color", "never"]), plain);
    for view in ["--stat", "--regions", "--bytes", "--json"] {
        let painted = s.ok(&["diff", view, "--color", "always", "--width", "40"]);
        assert_eq!(bare(&painted), s.ok(&["diff", view]));
        assert_eq!(painted.contains('\x1b'), view != "--json");
    }
    assert_eq!(s.run(&["diff", "--width", "39"]).status.code(), Some(2));
}
