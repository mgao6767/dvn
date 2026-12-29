use super::*;

/// The one file that a comparison in JSON tells about.
fn file_line(text: &str) -> serde_json::Value {
    let line = text.lines().next().unwrap();
    assert!(line.starts_with("{\"type\":\"file\","), "{text}");
    serde_json::from_str(line).unwrap()
}
// Rebuild the new bytes from the old ones and the reported edits alone.
fn replay(file: &serde_json::Value, old: &[u8], new: &[u8]) -> Vec<u8> {
    let bound = |v: &serde_json::Value, i: usize| v[i].as_u64().unwrap() as usize;
    let mut out = Vec::new();
    let (mut at, mut removed, mut inserted) = (0, 0, 0);
    for edit in file["byte_edits"].as_array().unwrap() {
        let (x, y) = (&edit["old"], &edit["new"]);
        out.extend_from_slice(&old[at..bound(x, 0)]);
        assert_eq!(out.len(), bound(y, 0));
        out.extend_from_slice(&new[bound(y, 0)..bound(y, 1)]);
        at = bound(x, 1);
        removed += at - bound(x, 0);
        inserted += bound(y, 1) - bound(y, 0);
    }
    out.extend_from_slice(&old[at..]);
    assert_eq!(file["edited_old_bytes"], removed);
    assert_eq!(file["edited_new_bytes"], inserted);
    assert_eq!(file["byte_edits_truncated"], false);
    out
}

#[test]
fn byte_edits_replay_to_the_new_file() {
    let old = noise(77, (3 << 20) + 129);
    let mut substitutions = old.clone();
    for at in [0, 262143, 262144, 1 << 20, old.len() - 1] {
        substitutions[at] ^= 255;
    }
    let mut inserted = vec![9];
    inserted.extend_from_slice(&old);
    let mut deleted = old.clone();
    deleted.drain(1_500_000..1_500_064);
    let mut mixed = old.clone();
    mixed.splice(400_000..400_000, *b"inserted text");
    mixed.drain(2_000_000..2_001_000);
    mixed[3_000_000] ^= 1;
    let mut appended = old.clone();
    appended.extend_from_slice(b"tail");
    // (new contents, most bytes the edit list may cover for Gear chunks)
    let cases = [
        (substitutions, 5),
        (inserted, 1),
        (deleted, 64),
        (mixed, 2 << 20),
        (appended, 4),
        (old[..1_000_001].to_vec(), old.len()),
        (vec![], old.len()),
        (noise(78, old.len()), old.len()),
    ];
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("x", &old);
        s.ok(&["add", "--", "x"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        let first = s.ok(&["log"])[7..19].to_owned();
        for (new, most) in &cases {
            s.write("x", new);
            let flags = ["--bytes", "--json", "--limit", "9999999"];
            let mut working = vec!["diff"];
            working.extend(flags);
            working.push(&first);
            working.push("HEAD");
            s.ok(&["commit", "-a", "-m", "new"]);
            let stored = file_line(&s.ok(&working));
            let file = &stored;
            assert!(replay(file, &old, new) == *new, "{profile}");
            if profile == "cdc" {
                let edited = file["edited_old_bytes"]
                    .as_u64()
                    .unwrap()
                    .max(file["edited_new_bytes"].as_u64().unwrap());
                assert!(edited <= *most as u64, "{edited} > {most}");
            }
            // The same comparison against working bytes gives the same edits.
            s.ok(&["checkout", "--force", &first, "--", "."]);
            s.ok(&["commit", "-a", "-m", "old again"]);
            s.write("x", new);
            let mut live = vec!["diff"];
            live.extend(flags);
            let live = file_line(&s.ok(&live));
            assert_eq!(live, stored);
        }
    }
}

#[test]
fn long_sparse_history_stays_small() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "fixed"]);
    let mut data = noise(5, 262144);
    s.write("x", &data);
    s.ok(&["add", "--", "x"]);
    s.ok(&["commit", "-a", "-m", "0"]);
    let mut versions = vec![data.clone()];
    for n in 1..=30 {
        data[(n * 7919) % 262144] ^= 255;
        s.write("x", &data);
        s.ok(&["commit", "-a", "-m", "next"]);
        versions.push(data.clone());
    }
    let stored = || -> u64 {
        fs::read_dir(s.0.join(".dvn/packs"))
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum()
    };
    assert!(stored() < 300_000, "{}", stored());
    s.ok(&["gc"]);
    s.ok(&["verify"]);
    for n in [0, 1, 2, 3, 17, 30] {
        let rev = format!("HEAD~{}", 30 - n);
        s.ok(&["checkout", &rev, "--output", "out", "--", "x"]);
        assert!(s.read("out") == versions[n], "generation {n}");
        s.remove("out");
    }
}

#[test]
fn any_two_files_are_compared() {
    let s = Sandbox::new();
    let rows: Vec<String> = (0..50_000)
        .map(|i| format!("{i},n{},{}", i * 7 % 1000, i * 37 % 1000))
        .collect();
    let text = |rows: &[String]| format!("id,name,amount\n{}\n", rows.join("\n"));
    let mut edit = rows.clone();
    edit[40_000] = "40000,changed,1".into();
    edit.remove(10);
    s.write("old.csv", text(&rows).as_bytes());
    fs::create_dir(s.0.join("sub")).unwrap();
    s.write("sub/new.csv", text(&edit).as_bytes());
    s.write("same.csv", text(&rows).as_bytes());
    s.write("empty.csv", b"");
    let rows = "rows: 0 added, 1 removed, 1 changed (";
    let fail = |args: &[&str], code: i32, part: &str| {
        let out = s.run(args);
        let message = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {message}");
        assert!(message.contains(part), "{args:?}: {message}");
        assert!(out.stdout.is_empty());
    };
    // There is no repository here.
    let two = ["diff", "--files", "old.csv", "sub/new.csv"];
    let found = s.ok(&two);
    let (title, below) = found.split_once('\n').unwrap();
    let start = format!("modified  old.csv -> sub/new.csv  {rows}");
    assert!(title.starts_with(&start), "{title}");
    assert!(below.contains("---     10  n70 ") && below.contains("n0->changed  0->1"));
    for limits in [["--threads", "1"], ["--memory", "32MiB"]] {
        assert_eq!(s.ok(&[&two[..], &limits].concat()), found);
    }
    let full = s.0.join("old.csv");
    let full = s.ok(&["diff", "--files", full.to_str().unwrap(), "sub/new.csv"]);
    assert_eq!(full.split_once('\n').unwrap().1, below);
    assert_eq!(
        s.run(&[&two[..], &["--exit-code"]].concat()).status.code(),
        Some(1)
    );
    let same = ["diff", "--exit-code", "--files", "old.csv", "same.csv"];
    assert_eq!(s.ok(&same), "identical: old.csv and same.csv\n");
    assert_eq!(
        s.ok(&[&same[..], &["--json"]].concat()),
        "{\"type\":\"end\",\"schema\":2,\"files\":0,\"compared\":1,\"different\":false,\"complete\":true}\n"
    );
    let stat = s.ok(&[&two[..], &["--stat"]].concat());
    assert!(
        stat.starts_with("modified  old.csv -> sub/new.csv  "),
        "{stat}"
    );
    assert!(stat.ends_with(" chunks not in the old version\n"), "{stat}");
    let json = s.ok(&[&two[..], &["--json", "--bytes"]].concat());
    assert!(json.contains("\"path\":\"sub/new.csv\"") && json.contains("\"old_path\":\"old.csv\""));
    assert!(json.contains("\"byte_edits\":[{") && !json.contains("repository_misses"));
    assert!(
        s.ok(&["diff", "--files", "empty.csv", "old.csv"])
            .starts_with("modified  empty.csv")
    );
    s.write("p.parquet", b"PAR1\0\0\0\0PAR1");
    for pair in [["old.csv", "p.parquet"], ["p.parquet", "old.csv"]] {
        let found = s.ok(&[&["diff", "--files"][..], &pair].concat());
        assert!(
            found.contains("\n  rows are not compared: the versions are in different formats\n"),
            "{found}"
        );
    }
    fail(&["diff", "--files", "old.csv", "gone.csv"], 5, "gone.csv: ");
    fail(
        &["diff", "--files", "old.csv", "sub"],
        2,
        "sub: this is no file",
    );
    fail(&["diff", "--files", "old.csv"], 2, "");
    fail(
        &["diff", "--files", "old.csv", "same.csv", "--", "a"],
        2,
        "",
    );
    fail(
        &["diff", "old.csv", "same.csv"],
        2,
        "dvn diff --no-index old.csv same.csv",
    );
    assert!(!s.0.join(".dvn").exists());

    s.ok(&["init"]);
    s.ok(&["add", "--", "old.csv", "sub/new.csv"]);
    s.ok(&["commit", "-a", "-m", "both"]);
    s.write("old.csv", b"id\n1\n");
    s.ok(&["commit", "-a", "-m", "other"]);
    let stored = s.ok(&["diff", "HEAD~1:old.csv", "HEAD:sub/new.csv"]);
    let start = format!("modified  HEAD~1:old.csv -> HEAD:sub/new.csv  {rows}");
    assert!(stored.starts_with(&start), "{stored}");
    assert_eq!(stored.split_once('\n').unwrap().1, below);
    assert!(
        s.ok(&["diff", "HEAD~1:sub/new.csv", "HEAD:sub/new.csv"])
            .starts_with("identical: ")
    );
    fail(&["diff", "HEAD:old.csv", "HEAD"], 2, "expected REV:PATH");
    fail(
        &["diff", "HEAD:old.csv", "HEAD:gone.csv"],
        2,
        "HEAD has no file gone.csv",
    );
    fail(
        &["diff", "HEAD:old.csv", "HEAD:old.csv", "--", "old.csv"],
        2,
        "already names",
    );
    fail(
        &["diff", "old.csv", "same.csv"],
        2,
        "dvn diff --no-index old.csv same.csv",
    );
}

#[test]
fn diff_lists_the_rows_that_differ() {
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        let rows: Vec<String> = (0..60_000)
            .map(|i| format!("{i},n{},{}.{:02}", i * 7 % 1000, i * 37 % 1000, i % 100))
            .collect();
        let text = |head: &str, rows: &[String]| format!("{head}\n{}\n", rows.join("\n"));
        let old = text("id,name,amount", &rows);
        s.write("t.csv", old.as_bytes());
        s.write("b.bin", &[0, 1, 2, 3]);
        s.ok(&["add", "--", "t.csv", "b.bin"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        let mut edit = rows.clone();
        edit[45_000] = "45000,changed,1.00".into();
        edit.insert(30_000, "X,added,2.00".into());
        edit.remove(10);
        let new = text("id,name,amount", &edit);
        s.write("t.csv", new.as_bytes());
        s.write("b.bin", &[0, 1, 9, 3]);
        s.write("new.csv", b"a,b\n1,2\n");
        s.ok(&["add", "--", "new.csv"]);
        // The first line is row 1. A removed row has its number in the old version.
        let group = |n: usize| match n {
            0..1000 => n.to_string(),
            1000..1_000_000 => format!("{},{:03}", n / 1000, n % 1000),
            _ => format!("{},{:03},{:03}", n / 1_000_000, n / 1000 % 1000, n % 1000),
        };
        let expected = format!(
            "modified  b.bin  bytes: 4 replaced by 4 (4 -> 4 bytes)\n  \
             rows are not compared: the file is not lines of text\n  \
             to list the edits: --bytes\n\
             added  new.csv  8 bytes\n\
             modified  t.csv  rows: 1 added, 1 removed, 1 changed ({} -> {} bytes)\n  \
             changed in: name (1), amount (1)\n\
             \x20 #    line  @@   id     name         amount\n\
             \x20 1      12  ---  10     n70          370.10\n\
             \x20 2  30,001  +++  X      added        2.00\n\
             \x20 3  45,002  ->   45000  n0->changed  0.00->1.00\n",
            group(old.len()),
            group(new.len()),
        );
        // With HEAD, as the file that was added is staged and so no change to the index.
        assert_eq!(s.ok(&["diff", "HEAD"]), expected, "{profile}");
        assert_eq!(s.run(&["diff", "--exit-code"]).status.code(), Some(1));
        s.ok(&["commit", "-a", "-m", "new"]);
        assert_eq!(s.ok(&["diff"]), "identical: 3 files\n");
        // The same from the repository alone, whatever the workers and the memory.
        for limits in [
            &[][..],
            &["--threads", "1"],
            &["--threads", "3", "--memory", "32"],
        ] {
            let args = [limits, &["diff", "HEAD~1", "HEAD"]].concat();
            assert_eq!(s.ok(&args), expected, "{profile} {limits:?}");
        }
        let few = s.ok(&["diff", "--limit", "1", "HEAD~1", "HEAD", "--", "t.csv"]);
        assert!(
            few.ends_with(
                "\n  changed in: name (1), amount (1)\n\
                 \x20 #  line  @@   id  name  amount\n\
                 \x20 1    12  ---  10  n70   370.10\n\
                 \x20 change 1 of 3. Next: --changes 2\n"
            ),
            "{few}"
        );
        let stat = s.ok(&["diff", "--stat", "HEAD~1", "HEAD", "--", "t.csv"]);
        assert!(
            stat.contains(" unchanged, ") && stat.lines().count() == 1,
            "{stat}"
        );

        // Many edits in every chunk: the changed part is long and is compared in parts.
        let row = |i: usize| format!("{i},n{},{},steady-filler", i % 977, i * 31 % 100_000);
        let rows: Vec<String> = (0..600_000).map(row).collect();
        s.write("t.csv", text("id,name,amount,note", &rows).as_bytes());
        s.ok(&["commit", "-a", "-m", "long"]);
        let mut edit = Vec::with_capacity(rows.len());
        let (mut added, mut removed, mut changed) = (0, 0, 0);
        for (i, row) in rows.iter().enumerate() {
            match i % 900 {
                150 => {
                    changed += 1;
                    edit.push(format!("{i},other,1,steady-filler"))
                }
                450 => {
                    added += 1;
                    edit.extend([format!("N{i},new,2,steady-filler"), row.clone()])
                }
                750 => removed += 1,
                _ => edit.push(row.clone()),
            }
        }
        s.write("t.csv", text("id,name,amount,note", &edit).as_bytes());
        let found = s.ok(&["diff", "--limit", "3"]);
        let expected = format!(
            "rows: {added} added, {removed} removed, {changed} changed ({} -> {} bytes)\n\
             \x20 changed in: name ({changed}), amount ({changed})\n\
             \x20 #  line  @@   id    name         amount   note\n\
             \x20 1   152  ->   150   n150->other  4650->1  steady-filler\n\
             \x20 2   452  +++  N450  new          2        steady-filler\n\
             \x20 3   752  ---  750   n750         23250    steady-filler\n\
             \x20 changes 1 to 3 of {}. Next: --changes 4:6\n",
            group(text("id,name,amount,note", &rows).len()),
            group(text("id,name,amount,note", &edit).len()),
            group(added + removed + changed),
        );
        assert_eq!(found, format!("modified  t.csv  {expected}"), "{profile}");
        assert_eq!(
            s.ok(&["--threads", "1", "--memory", "32", "diff", "--limit", "3"]),
            found
        );
        // Rows are counted only on request once that reads much. Here it reads little.
        assert_eq!(s.ok(&["diff", "--numbers", "--limit", "3"]), found);
    }
}

#[test]
fn diff_tells_rows_from_other_content() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let files: [(&str, &[u8], &[u8], &str); 8] = [
        // No line break at the end, and one that is added.
        (
            "end",
            b"a,1\nb,2",
            b"a,1\nb,2\nc,3\n",
            "rows: 1 added, 0 removed, 1 changed (7 -> 12 bytes)\n  changed in: the line break only (1)\n  the last line of the old version has no line break\n  #  line  @@   1  2\n  2     3  +++  c  3\n  1 change is of the line break only and not listed: --full\n",
        ),
        (
            "crlf",
            b"a,1\r\nb,2\r\n",
            b"a,1\r\nb,3\r\n",
            "rows: 0 added, 0 removed, 1 changed (10 -> 10 bytes)\n  changed in: column 2 (1)\n  #  line  @@   1  2\n  1     2  ->   b  2->3\n",
        ),
        // Rows that only went from one kind of line break to the other are counted.
        (
            "breaks",
            b"a,1\r\nb,2\r\nc,3\r\n",
            b"a,1\nb,9\nc,3\n",
            "rows: 0 added, 0 removed, 3 changed (15 -> 12 bytes)\n  changed in: column 2 (1), the line break only (2)\n  #  line  @@   1  2\n  2     2  ->   b  2->9\n  2 changes are of the line break only and not listed: --full\n",
        ),
        // A separator between quotes belongs to its field, and a tab can separate too.
        (
            "quoted",
            b"k\tv\n1\t\"a\tb\"\n",
            b"k\tv\n1\t\"a\tc\"\n",
            "rows: 0 added, 0 removed, 1 changed (12 -> 12 bytes)\n  changed in: v (1)\n  #  line  @@   k  v\n  1     2  ->   1  \"a\\tb\"->\"a\\tc\"\n",
        ),
        // Lines without fields are compared as lines.
        (
            "words",
            b"one\ntwo\nthree\n",
            b"one\n2\nthree\n",
            "rows: 1 added, 1 removed, 0 changed (14 -> 12 bytes)\n  #  line  @@\n  1     2  ---  two\n  2     2  +++  2\n",
        ),
        // What would move the cursor of a terminal is written out.
        (
            "escape",
            b"a,1\n",
            b"a,\x1b[2J\n",
            "rows: 0 added, 0 removed, 1 changed (4 -> 7 bytes)\n  changed in: column 2 (1)\n  #  line  @@   1  2\n  1     1  ->   a  1->\\u{1b}[2J\n",
        ),
        (
            "empty",
            b"a,1\n",
            b"",
            "rows: 0 added, 1 removed, 0 changed (4 -> 0 bytes)\n  #  line  @@   1  2\n  1     1  ---  a  1\n",
        ),
        // A column that every row gained is named once.
        (
            "wider",
            b"id,v\n1,2\n",
            b"id,v,w\n1,2,3\n",
            "rows: 0 added, 0 removed, 0 changed; columns: w added (9 -> 13 bytes)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n           !           +++\n  #  line  @@   id  v  w\n",
        ),
    ];
    for (name, old, _, _) in files {
        s.write(name, old);
        s.ok(&["add", "--", name]);
    }
    s.ok(&["commit", "-a", "-m", "old"]);
    for (name, _, new, expected) in files {
        s.write(name, new);
        assert_eq!(
            s.ok(&["diff", "--", name]),
            format!("modified  {name}  {expected}"),
            "{name}"
        );
    }
    s.ok(&["commit", "-a", "-m", "new"]);
    for (name, _, _, expected) in files {
        let found = s.ok(&["diff", "HEAD~1", "HEAD", "--", name]);
        assert_eq!(found, format!("modified  {name}  {expected}"), "{name}");
    }
}

#[test]
fn diff_compares_lines_longer_than_chunks() {
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        let mut x = 11u32;
        let mut bytes = |n: usize, letters: bool| -> Vec<u8> {
            (0..n)
                .map(|_| {
                    x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                    let byte = (x >> 24) as u8;
                    if letters { b'a' + byte % 26 } else { byte }
                })
                .collect()
        };
        // One line of 3 MiB between short ones. It changes in two places, with chunks
        // that stay as they were between them.
        let mut long = b"first\nsecond\n".to_vec();
        long.extend(bytes(3 << 20, true));
        long.extend(b"\nfourth\nfifth\n");
        let other = bytes(2 << 20, false);
        s.write("long", &long);
        s.write("other", &other);
        s.ok(&["add", "--", "long", "other"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        let (mut long, mut other) = (long, other);
        for at in [50 << 10, 2900 << 10] {
            long[13 + at] = b'A';
            other[at / 2] ^= 0x55;
        }
        s.write("long", &long);
        s.write("other", &other);
        let found = s.ok(&["diff"]);
        let lines: Vec<&str> = found.lines().collect();
        assert_eq!(long.len(), 3_145_755);
        let rows =
            "modified  long  rows: 1 added, 1 removed, 0 changed (3,145,755 -> 3,145,755 bytes)";
        assert_eq!(lines[0], rows, "{profile}");
        assert_eq!(lines[1], "  #  line  @@");
        for (line, start) in lines[2..4]
            .iter()
            .zip(["  1     3  ---  ", "  2     3  +++  "])
        {
            assert!(line.starts_with(start) && line.ends_with('…'), "{line}");
            assert_eq!(line.chars().count(), 120);
        }
        assert_eq!(lines[4], "  2 values shortened: --full");
        assert!(lines[5].starts_with("modified  other  bytes: "));
        assert!(lines[5].ends_with(" (2,097,152 -> 2,097,152 bytes)"));
        let why = "  rows are not compared: the file is not lines of text";
        assert_eq!(lines[6..], [why, "  to list the edits: --bytes"], "{found}");
        s.ok(&["commit", "-a", "-m", "new"]);
        for threads in ["1", "4"] {
            let stored = s.ok(&["--threads", threads, "diff", "HEAD~1", "HEAD"]);
            assert_eq!(stored, found, "{profile} {threads}");
        }
        // A zero byte in a changed row far from the first change, before or after a long
        // line that changed in two places: not lines of text, whichever worker is first.
        let rows: Vec<u8> = (0..20_000)
            .flat_map(|n| format!("{n},row,{}\n", n * 7).into_bytes())
            .collect();
        let zero = rows.len() - 9;
        let before = [rows.as_slice(), &long[13..]].concat();
        let after = [&long[..long.len() - 13], rows.as_slice()].concat();
        s.write("before", &before);
        s.write("after", &after);
        s.ok(&["add", "--", "before", "after"]);
        s.ok(&["commit", "-a", "-m", "mixed"]);
        let (mut before, mut after) = (before, after);
        before[4] = b'x';
        before[zero] = 0;
        let end = after.len() - rows.len();
        after[end + zero] = 0;
        for at in [50 << 10, 2900 << 10] {
            before[rows.len() + at] = b'B';
            after[13 + at] = b'B';
        }
        s.write("before", &before);
        s.write("after", &after);
        for threads in ["1", "4"] {
            let found = s.ok(&["--threads", threads, "diff"]);
            let lines: Vec<&str> = found.lines().collect();
            assert_eq!(lines.len(), 6, "{profile} {threads} {found}");
            for (part, name) in lines.chunks(3).zip(["after", "before"]) {
                assert!(
                    part[0].starts_with(&format!("modified  {name}  bytes: ")),
                    "{found}"
                );
                assert_eq!(part[1..], [why, "  to list the edits: --bytes"], "{found}");
            }
        }
    }
}
