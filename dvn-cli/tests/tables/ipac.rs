//! Pipes and quotes in fixed-width fields must not select another
//! reader between revisions. Previously issued t1 IDs remain valid.
use super::{Sandbox, fs};
use std::process::Command;

pub(super) fn table(caption: &str) -> String {
    format!(
        "|id          |caption     |\n\
         |char        |char        |\n\
         |            |            |\n\
         |NA          |null        |\n 001004       {caption:<12} \n 001005       one|two|3|4  \n"
    )
}

fn failed(s: &Sandbox, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(args)
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn earlier_ids_keep_their_original_interpretation() {
    let s = Sandbox::new();
    for (text, id) in [
        (
            table("one|two|3|4"),
            "t1:136141b6437ac65ecd0a145051c9e129ac330d548b61154b41fee9668c155cbc",
        ),
        (
            format!("\\ comment\n{}", table("alpha")),
            "t1:fb2c55d099e47543d22b8d3e450af30a825e470b451ae97bcafc0059ee390eba",
        ),
        (
            table("\"a|b\"|c|d|e"),
            "t1:4eb502487081c4fc7c369ceae77f1e5b235796a8b27c15e3f36e811901b554ee",
        ),
    ] {
        fs::write(s.0.join("a.tbl"), text).unwrap();
        let result = s.ok(&["show", "a.tbl", "--table-id"]);
        assert!(result.contains(id), "{result}");
        assert!(result.contains("delimited"), "{result}");
        let shown = s.ok(&["show", "--json", "a.tbl"]);
        assert!(
            shown.contains("\"format\":\"ipac\"") && shown.contains("\"rows\":2"),
            "{shown}"
        );
    }
}

#[test]
fn pipes_inside_a_caption_do_not_break_the_history() {
    for args in [&["init"][..], &["init", "--profile", "fixed"]] {
        let s = Sandbox::new();
        s.ok(args);
        let file = s.0.join("a.tbl");
        let first = table("one|two|3|4");
        fs::write(&file, &first).unwrap();
        s.ok(&["add", "a.tbl"]);
        s.ok(&["commit", "-m", "first"]);
        fs::write(&file, table("alpha")).unwrap();
        let diff = s.ok(&["diff", "--json", "--key", "id"]);
        assert!(
            diff.contains("one|two|3|4") && diff.contains("alpha"),
            "{diff}"
        );
        let ordinary = s.ok(&["diff", "--json"]);
        assert!(
            ordinary.contains("one|two|3|4") && ordinary.contains("alpha"),
            "{ordinary}"
        );
        s.ok(&["commit", "-a", "-m", "correction"]);
        s.ok(&["switch", "-c", "review"]);
        fs::write(&file, table("one|two|3|5")).unwrap();
        s.ok(&["commit", "-a", "-m", "reviewed"]);
        s.ok(&["switch", "main"]);
        s.ok(&["merge", "--no-ff", "review"]);
        let log = s.ok(&["log", "--json", "--key", "id=001004", "--", "a.tbl"]);
        for caption in ["one|two|3|4", "alpha", "one|two|3|5"] {
            assert!(log.contains(caption), "{log}");
        }
        assert!(log.contains("\"shown\":3"), "{log}");
        s.ok(&["checkout", "HEAD~2", "--", "a.tbl"]);
        assert_eq!(fs::read(file).unwrap(), first.as_bytes());
        s.ok(&["fsck"]);
    }
}

#[test]
fn a_legacy_id_cannot_hide_a_change_in_the_null_marker() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let file = s.0.join("a.tbl");
    let original = format!("\\ comment\n{}", table("null"));
    let swapped = original.replace(
        "|            |            |\n|NA          |null        |",
        "|NA          |null        |\n|            |            |",
    );
    fs::write(&file, &original).unwrap();
    let id = || {
        s.ok(&["show", "a.tbl", "--json", "--table-id"])
            .lines()
            .nth(1)
            .unwrap()
            .to_string()
    };
    let before = id();
    assert!(
        s.ok(&["show", "a.tbl", "--json"])
            .contains("[\"001004\",null]")
    );
    s.ok(&["add", "a.tbl"]);
    s.ok(&["commit", "-m", "missing"]);
    fs::write(&file, &swapped).unwrap();
    assert_eq!(before, id());
    assert!(
        s.ok(&["show", "a.tbl", "--json"])
            .contains("[\"001004\",\"null\"]")
    );
    let diff = s.ok(&["diff", "--key", "id", "--json"]);
    assert!(diff.contains("\"changed\":1"), "{diff}");
    s.ok(&["commit", "-a", "-m", "literal"]);
    let log = s.ok(&["log", "--json", "--key", "id=001004", "--", "a.tbl"]);
    assert!(
        log.contains("\"old\":{\"caption\":null},\"new\":{\"caption\":\"null\"}"),
        "{log}"
    );
}

#[test]
fn a_new_table_id_agrees_with_the_same_values_in_csv() {
    let s = Sandbox::new();
    fs::write(s.0.join("a.tbl"), table("alpha")).unwrap();
    fs::write(
        s.0.join("a.csv"),
        "id,caption\n001004,alpha\n001005,one|two|3|4\n",
    )
    .unwrap();
    let id = |path| {
        s.ok(&["show", path, "--json", "--table-id"])
            .lines()
            .nth(1)
            .unwrap()
            .to_string()
    };
    assert_eq!(id("a.tbl"), id("a.csv"));
}

#[test]
fn a_missing_revision_is_distinct_from_an_unreadable_one() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let file = s.0.join("a.tbl");
    let save = |text: &str, message: &str| {
        fs::write(&file, text).unwrap();
        s.ok(&["add", "a.tbl"]);
        s.ok(&["commit", "-m", message]);
    };
    save(&table("alpha"), "first");
    s.ok(&["rm", "a.tbl"]);
    s.ok(&["commit", "-m", "removed"]);
    save(&table("one|two|3|4"), "back");
    let args = ["--json", "log", "--key", "id=001004", "--", "a.tbl"];
    let log = s.ok(&args);
    assert!(
        log.contains("\"shown\":3") && log.contains("\"new\":null"),
        "{log}"
    );
    s.ok(&["switch", "-c", "review"]);
    save(&table("beta").replace(" one|two", "|one|two"), "damaged");
    s.ok(&["switch", "main"]);
    save(&table("gamma"), "ours");
    let merge = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(["merge", "review"])
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert_eq!(merge.status.code(), Some(1), "{merge:?}");
    // The merge changes a different observation. The selected row
    // belongs to parent one, so the damaged side need not be opened.
    save(
        &table("gamma").replace("one|two|3|4", "other      "),
        "resolved",
    );
    let log = s.ok(&args);
    assert!(
        log.contains("\"shown\":4") && !log.contains("resolved"),
        "{log}"
    );
    let error = failed(&s, &["--json", "log", "--key", "id=001005", "--", "a.tbl"]);
    assert!(error.contains("line 6"), "{error}");
}

#[test]
fn duplicates_and_bad_later_records_are_not_misses() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let file = s.0.join("a.tbl");
    fs::write(&file, table("alpha").replace("001005", "001004")).unwrap();
    s.ok(&["add", "a.tbl"]);
    s.ok(&["commit", "-m", "duplicate"]);
    let args = ["--json", "log", "--key", "id=001004", "--", "a.tbl"];
    let error = failed(&s, &args);
    assert!(error.contains("duplicate-key"), "{error}");
    // Replace the required space below the header bar, outside the ID.
    fs::write(&file, table("alpha").replace(" one|two", "|one|two")).unwrap();
    s.ok(&["commit", "-a", "-m", "broken"]);
    let error = failed(&s, &args);
    assert!(error.contains("line 6"), "{error}");
    let error = failed(&s, &["--json", "show", "--table-id", "a.tbl"]);
    assert!(error.contains("no-table-id"), "{error}");
}
