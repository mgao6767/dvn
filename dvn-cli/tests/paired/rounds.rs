use super::*;

#[test]
fn a_long_file_is_paired_across_sorted_runs() {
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

#[test]
fn repeats_in_different_batches_give_the_same_first_pair_and_count() {
    use std::fmt::Write;
    let s = Sandbox::new();
    let mut data = String::from("id,value\n");
    // At 32 MiB the two sets of row hashes cannot fit in one run.
    for id in 0..220_000 {
        writeln!(data, "{id},0").unwrap();
    }
    fs::write(s.0.join("a.csv"), &data).unwrap();
    data.push_str("1,1\n200000,2\n1,3\n");
    fs::write(s.0.join("b.csv"), data).unwrap();
    let ask = |files, memory, threads| {
        let (code, found, error) = run(
            &s,
            files,
            &["--key", "id", "--memory", memory, "--threads", threads],
        );
        assert_eq!(code, Some(0), "{error}");
        assert!(error.is_empty(), "{error}");
        found
    };
    for (files, side) in [(["a.csv", "b.csv"], "new"), (["b.csv", "a.csv"], "old")] {
        let expected = ask(files, "2GiB", "1");
        let why = format!(
            "lines 3 and 220,002 of the {side} version have the same one, and 2 more repeat one"
        );
        assert!(expected.contains(&why), "{expected}");
        assert_eq!(ask(files, "32MiB", "1"), expected);
        assert_eq!(ask(files, "32MiB", "4"), expected);
    }
}

#[test]
fn an_unavailable_temporary_folder_is_not_a_missing_input() {
    use std::fmt::Write;
    let s = Sandbox::new();
    let old = s.0.join("a.csv");
    let new = s.0.join("b.csv");
    let mut data = String::from("id,value\n");
    for id in 0..220_000 {
        writeln!(data, "{id},0").unwrap();
    }
    fs::write(&old, &data).unwrap();
    data.push_str("220000,1\n");
    fs::write(&new, &data).unwrap();
    let compare = |memory| {
        Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args([
                "--memory",
                memory,
                "diff",
                "--key",
                "id",
                "--no-index",
                "a.csv",
                "b.csv",
            ])
            .current_dir(&s.0)
            .env("TMPDIR", &old)
            .env("TEMP", &old)
            .env("TMP", &old)
            .output()
            .unwrap()
    };
    let refused = compare("32MiB");
    let error = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(5), "{error}");
    assert!(error.contains("temporary file"), "{error}");
    assert!(refused.stdout.is_empty());
    let result = compare("512MiB");
    assert!(result.status.success(), "{result:?}");
    assert!(
        String::from_utf8(result.stdout)
            .unwrap()
            .contains("1 added")
    );
    assert_eq!(fs::read_to_string(&new).unwrap(), data);
    assert_eq!(
        fs::read_to_string(&old).unwrap(),
        data.trim_end_matches("220000,1\n")
    );
}
