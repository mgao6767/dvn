mod merges;
mod transfers;

use super::*;

fn share(w: &World) -> Folder {
    let p = project(w);
    w.folder(".").ok(&["init", "--bare", "data.dvn"]);
    p.ok(&["remote", "add", "origin", "../data.dvn"]);
    p
}
fn reader(w: &World) -> Folder {
    w.folder(".").git(&["clone", "-q", "paper", "reader"]);
    let r = w.folder("reader");
    r.ok(&["git", "on"]);
    r.ok(&["remote", "add", "origin", "../data.dvn"]);
    r
}
// For these histories every Git commit has a corresponding data commit.
// Compare the drawing with Git, including lines between commits.
fn same_graph(p: &Folder) {
    let drawing = |text: &str| {
        text.lines()
            .map(|line| {
                let rest = line.trim_start_matches([' ', '*', '|', '/', '\\', '-', '.', '_']);
                line[..line.len() - rest.len()].trim_end().to_string()
            })
            .collect::<Vec<_>>()
    };
    let git = p.git(&["log", "--graph", "--format=%s", "--no-color"]).out;
    let dvn = p.ok(&["log", "--graph", "--oneline"]).out;
    assert_eq!(drawing(&dvn), drawing(&git), "dvn:\n{dvn}\nGit:\n{git}");
}

#[test]
fn one_fetch_serves_an_old_tag_and_the_current_branch() {
    let w = World::new();
    let p = share(&w);
    p.git(&["tag", "submitted"]);
    p.ok(&["push"]);
    assert_eq!(p.json(&["push"]).pop().unwrap()["bytes"], 0);
    p.write("data/a.csv", PRECIOUS);
    p.save("revision");
    p.ok(&["push"]);
    let r = reader(&w);
    r.git(&["switch", "--detach", "submitted"]);
    r.refused(&["log", "git:submitted"], "not-held");
    assert!(!r.exists("data/a.csv"));
    assert!(r.ok(&["status", "--lock"]).out.contains("dvn fetch"));
    let refused = r.refused(&["pull", "--all"], "follows-git");
    assert!(commands(&refused).contains(&"dvn fetch"));
    assert!(!r.held("data/a.csv"));
    assert_eq!(r.json(&["fetch"]).pop().unwrap()["chunks"], 3);
    assert_eq!(
        r.json(&["log", "git:submitted..git:main"])[0]["message"],
        "revision"
    );
    assert!(!r.exists("data/a.csv"));
    assert!(r.held("data/a.csv"));
    r.ok(&["gc"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A1);
    assert_eq!(r.read("data/b.csv"), B1);
    let fetched = r.json(&["fetch"]).pop().unwrap();
    assert_eq!(fetched["bytes"], 0);
    assert_eq!(
        fetched["data"],
        r.json(&["log", "git:submitted"])[0]["data"]
    );
    r.git(&["switch", "main"]);
    assert!(r.held("data/a.csv"));
    r.write("data/a.csv", A3);
    let fetched = r.json(&["fetch"]).pop().unwrap();
    assert_eq!(fetched["chunks"], 0);
    assert_eq!(fetched["data"], p.json(&["log"])[0]["data"]);
    r.refused(&["checkout", "--lock"], "pending-changes");
    assert_eq!(r.read("data/a.csv"), A3);
    r.remove("data/a.csv");
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), PRECIOUS);
    r.ok(&["verify"]);
    r.settled();
    r.write("data/b.csv", B2);
    r.save("the reader adds a fund");
    r.ok(&["push"]);
    r.settled();
    p.git(&["fetch", "../reader", "main"]);
    p.git(&["switch", "--detach", "FETCH_HEAD"]);
    p.ok(&["fetch"]);
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.read("data/b.csv"), B2);
}

#[test]
fn a_push_follows_the_branch_and_a_merge_has_both_parents() {
    let w = World::new();
    let p = share(&w);
    let first = p.json(&["log"])[0]["id"].clone();
    p.git(&["switch", "-c", "review/rates"]);
    p.write("data/a.csv", A2);
    p.save("correct rate");
    let side = p.json(&["log"])[0]["id"].clone();
    p.git(&["switch", "main"]);
    p.write("data/b.csv", B2);
    p.save("new funds");
    let main = p.json(&["log"]);
    assert_eq!(main[0]["parent"], first);
    p.write("data/a.csv", PRECIOUS);
    p.ok(&["push", "origin", "main"]);
    let r = reader(&w);
    r.ok(&["fetch"]);
    assert_eq!(r.json(&["verify"]).pop().unwrap()["commits"], 2);
    assert_eq!(r.json(&["log"])[0]["id"], main[0]["id"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A1);
    p.write("data/a.csv", A1);
    p.git(&["switch", "review/rates"]);
    p.ok(&["push"]);
    r.ok(&["fetch"]);
    assert_eq!(r.json(&["log", "origin/review/rates"])[0]["id"], side);
    assert_eq!(r.json(&["log"])[0]["id"], main[0]["id"]);
    let both = r.json(&["log", "...origin/review/rates"]);
    assert_eq!(both[2]["commits"], 2);
    assert!(both.iter().any(|line| line["id"] == side));
    assert!(both.iter().any(|line| line["id"] == main[0]["id"]));
    assert_eq!(
        r.json(&["diff", "main...origin/review/rates"]),
        r.json(&["diff", "HEAD~", "origin/review/rates"])
    );
    p.git(&["switch", "main"]);
    p.git(&["merge", "--no-edit", "review/rates"]);
    let merged = p.json(&["log"]);
    assert_eq!(merged[0]["parent"], main[0]["id"]);
    assert_eq!(merged[0]["time"], "2026-01-02T03:04:05Z");
    assert_eq!(merged[0]["author"], "Test");
    assert_eq!(merged[0]["merged"][0], side);
    assert_eq!(merged[4]["commits"], 4);
    let short = &merged[0]["id"].as_str().unwrap()[..12];
    assert_eq!(p.json(&["log", &format!("{short}^2")])[0]["id"], side);
    assert_eq!(p.json(&["log", &format!("{short}^2~")])[0]["id"], first);
    assert_eq!(p.json(&["show", "HEAD"])[0]["id"], merged[0]["id"]);
    let stopped = p.with("DVN_TEST_STOP", "git-merge").run(&["push"]);
    assert_eq!(stopped.code, Some(86), "{}", stopped.all);
    p.ok(&["recover"]);
    p.ok(&["gc"]);
    assert_eq!(p.json(&["log"])[0]["id"], merged[0]["id"]);
    p.ok(&["push"]);
    r.ok(&["fetch"]);
    assert_eq!(r.read("data/a.csv"), A1);
    r.git(&["pull", "--ff-only"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A2);
    assert_eq!(r.json(&["log"])[0]["id"], merged[0]["id"]);
    assert_eq!(r.json(&["log", "HEAD^2"])[0]["id"], side);
    same_graph(&r);
    // Reviewing the incoming branch again after the merge is an empty range.
    let range = "HEAD..origin/review/rates";
    assert_eq!(r.ok(&["log", range]).out, "no commits in this range\n");
    assert_eq!(
        r.ok(&["log", range, "--key", "loan=2", "--", "data/a.csv"])
            .out,
        "no changes for this key\n"
    );
    let changes = r.json(&[
        "log",
        "--key",
        "loan=2",
        "--columns",
        "rate",
        "--",
        "data/a.csv",
    ]);
    // The merge inherited the correction. Credit it just once.
    assert_eq!(changes.last().unwrap()["commits"], 2);
    let correction = changes.iter().find(|line| line["id"] == side).unwrap();
    assert_eq!(correction["message"], "correct rate");
    assert_eq!(correction["observation"]["old"]["rate"], "4.0");
    assert_eq!(correction["observation"]["new"]["rate"], "9.25");
    let rates = [
        "log",
        "--graph",
        "--key",
        "loan=2",
        "--columns",
        "rate",
        "--",
        "data/a.csv",
    ];
    let graph = r.ok(&rates).out;
    assert!(graph.contains("|     correct rate"), "{graph}");
    assert_eq!(graph.matches("4.0 -> 9.25").count(), 1);
    assert!(!graph.contains("merge of:"));
    r.ok(&["gc"]);
    r.ok(&["verify"]);
    assert_eq!(r.json(&["log", "main"])[0]["id"], merged[0]["id"]);
    r.write("data/b.csv", B3);
    r.save("more funds");
    assert_eq!(r.json(&["log"])[0]["parent"], merged[0]["id"]);
    assert_eq!(r.ok(&rates).out, graph);
    r.ok(&["push"]);
}

#[test]
fn equal_data_does_not_join_histories_and_a_push_cannot_drop_a_coauthors_work() {
    let w = World::new();
    let p = share(&w);
    p.ok(&["push"]);
    let r = reader(&w);
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    p.write("data/a.csv", A2);
    p.save("ours");
    p.ok(&["push"]);
    r.write("data/a.csv", A2);
    r.save("theirs");
    r.refused(&["push"], "not-fast-forward");
    r.ok(&["fetch"]);
    assert_eq!(r.json(&["log"])[0]["message"], "theirs");
    assert_eq!(r.json(&["log", "origin/main"])[0]["message"], "ours");
    r.git(&["fetch"]);
    r.git(&["merge", "--no-edit", "origin/main"]);
    r.ok(&["push"]);
    assert_eq!(r.json(&["log", "HEAD^2"])[0]["message"], "ours");
    r.git(&["switch", "--detach", "HEAD~1"]);
    r.refused(&["push"], "follows-git");
}
fn record_old_lock(p: &Folder) {
    let old = p.read("dvn.lock");
    let lock = old
        .lines()
        .filter(|line| !line.starts_with("# dvn commit "))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    p.write("dvn.lock", &lock);
    p.record("as written before 0.8");
}

#[test]
fn a_merge_of_older_locks_needs_no_unpublished_parents() {
    let w = World::new();
    let p = share(&w);
    record_old_lock(&p);
    p.git(&["switch", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.ok(&["commit", "-m", "old rates"]);
    record_old_lock(&p);
    p.git(&["switch", "main"]);
    p.write("data/b.csv", B2);
    p.ok(&["commit", "-m", "old funds"]);
    record_old_lock(&p);
    p.git(&["merge", "--no-edit", "side"]);
    p.ok(&["status", "--exit-code", "git:HEAD"]);
    p.save("first shared version");
    p.ok(&["push"]);
    assert_eq!(p.commits(), 1);
}

#[test]
fn a_legacy_lock_starts_a_shareable_line_without_publishing_other_branches() {
    let w = World::new();
    let p = share(&w);
    p.write("data/a.csv", A2);
    p.save("once went on a single line");
    record_old_lock(&p);
    p.refused(&["log", "git:HEAD"], "unknown-revision");
    p.refused(&["push"], "unknown-revision");
    p.save("start sharing");
    let log = p.json(&["log"]);
    assert_eq!(log[1]["commits"], 1);
    assert_eq!(log[0]["message"], "start sharing");
    p.ok(&["push"]);
    assert_eq!(
        w.folder("data.dvn").json(&["verify"]).pop().unwrap()["commits"],
        1
    );
    p.ok(&["gc"]);
    p.ok(&["verify"]);
}

#[test]
fn a_script_can_check_the_committed_lock_even_if_the_working_one_changed() {
    let w = World::new();
    let p = project(&w);
    p.git(&["tag", "paper"]);
    p.write("data/a.csv", PRECIOUS);
    p.ok(&["commit", "-am", "other bytes"]);
    p.ok(&["status", "--exit-code"]);
    let check = ["status", "--exit-code", "git:paper"];
    assert_eq!(p.run(&check).code, Some(1));
    p.write("data/a.csv", A1);
    p.ok(&check);
    assert_eq!(p.run(&["status", "--exit-code"]).code, Some(1));
    p.refused(
        &["status", "--exit-code", "git:missing"],
        "unknown-revision",
    );
    w.folder(".").git(&["clone", "-q", "paper", "plain"]);
    let c = w.folder("plain");
    assert_eq!(c.run(&check).code, Some(1));
    c.write("data/a.csv", A1);
    c.write("data/b.csv", B1);
    c.remove("dvn.lock");
    c.ok(&check);
    assert!(!c.exists(".dvn"));
}

#[test]
fn the_log_follows_a_key_through_reordering_and_deletion() {
    let w = World::new();
    let p = project(&w);
    let log = [
        "log",
        "--key",
        "loan=2",
        "--columns",
        "rate",
        "--",
        "data/a.csv",
    ];
    p.write("data/a.csv", A2);
    p.save("correction");
    p.write("data/a.csv", "rate,loan\n9.25,2\n0,1\n");
    p.save("reordered");
    p.write("data/a.csv", "rate,loan\n0,1\n");
    p.save("removed");
    let lines = p.json(&log);
    assert_eq!(lines[3]["commits"], 3);
    assert_eq!(lines[0]["message"], "removed");
    assert_eq!(lines[0]["observation"]["old"]["rate"], "9.25");
    assert!(lines[0]["observation"]["new"].is_null());
    assert_eq!(lines[1]["message"], "correction");
    assert_eq!(lines[1]["observation"]["old"]["rate"], "4.0");
    assert_eq!(lines[1]["observation"]["new"]["rate"], "9.25");
    assert_eq!(lines[2]["observation"]["new"]["rate"], "4.0");
    let text = p.ok(&log).out;
    assert!(
        text.contains("rate") && text.contains("4.0 -> 9.25"),
        "{text}"
    );
    let range = p.json(&[&["log", "-n", "1", "HEAD~3.."][..], &log[1..]].concat());
    assert_eq!(range[1]["commits"], 2);
    assert_eq!(range[1]["shown"], 1);
    p.write("data/a.csv", "loan,rate\n2,7\n2,8\n");
    p.save("ambiguous");
    p.refused(&log, "duplicate-key");
}

#[test]
fn a_quote_in_a_measurement_does_not_hide_the_next_key() {
    let w = World::new();
    let p = w.folder("data");
    p.ok(&["init"]);
    p.write("sizes.csv", "id,width\n1,6\"\n2,8 mm\n");
    p.ok(&["add", "sizes.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.write("sizes.csv", "id,width\n1,6\"\n2,9 mm\n");
    p.ok(&["commit", "-am", "corrected"]);

    let args = [
        "log",
        "--key",
        "id=2",
        "--columns",
        "width",
        "--",
        "sizes.csv",
    ];
    let lines = p.json(&args);
    assert_eq!(lines[0]["observation"]["old"]["width"], "8 mm");
    assert_eq!(lines[0]["observation"]["new"]["width"], "9 mm");
    assert_eq!(lines[2]["commits"], 2);
    // The t1 definition still treats every quote as a delimiter.
    p.refused(&["show", "--table-id", "sizes.csv"], "no-table-id");
    p.write("sizes.csv", "id,width\n1,6\"\n2,9 mm\n2,12 mm\n");
    p.ok(&["commit", "-am", "twice"]);
    p.refused(&args, "duplicate-key");
}

#[test]
fn a_measurement_before_a_separator_keeps_the_following_column() {
    let w = World::new();
    let p = w.folder("data");
    p.ok(&["init"]);
    let name = "sizes.csv";
    p.write(name, "id,width,item\n1,6\",desk\n2,8 mm,table\n");
    p.ok(&["add", name]);
    p.ok(&["commit", "-m", "first"]);
    p.write(name, "id,width,item\n1,6\",chair\n2,8 mm,table\n");
    let shown = p.json(&["show", name]);
    assert_eq!(shown[0]["columns"][2]["name"], "item");
    assert_eq!(shown[1]["values"][1], "6\"");
    assert_eq!(shown[1]["values"][2], "chair");
    p.refused(&["show", "--table-id", name], "no-table-id");
    for args in [
        &["diff"][..],
        &["diff", "--key", "id"],
        &["diff", "--changed-in", "item"],
    ] {
        let lines = p.json(args);
        assert_eq!(lines[0]["changed"], 1);
        assert_eq!(lines[0]["columns"][2]["changed"], 1);
        assert_eq!(lines[1]["old"][2], "desk");
        assert_eq!(lines[1]["new"][2], "chair");
    }
    p.ok(&["commit", "-am", "changed"]);
    let args = ["log", "--key", "id=1", "--", name];
    let lines = p.json(&args);
    assert_eq!(lines[0]["observation"]["old"]["item"], "desk");
    assert_eq!(lines[0]["observation"]["new"]["item"], "chair");
    assert_eq!(lines[0]["observation"]["new"]["width"], "6\"");
    p.write(name, "id,width,item\n1,6\",chair\n1,8 mm,table\n");
    p.ok(&["commit", "-am", "twice"]);
    p.refused(&args, "duplicate-key");
}

#[test]
fn row_history_names_one_file_even_after_deletion() {
    let w = World::new();
    let p = w.folder("history");
    p.ok(&["init"]);
    let file = "data/panel.csv";
    p.write(file, "id,rate\n1,3\n");
    p.ok(&["add", file]);
    p.ok(&["commit", "-m", "one"]);
    for count in 1..=2 {
        if count == 2 {
            p.remove(file);
            p.ok(&["commit", "-am", "remove"]);
        }
        for (spec, error) in [
            ("data", "unknown-path"),
            ("data/", "unknown-path"),
            ("data/*.csv", "usage"),
            (".", "usage"),
        ] {
            assert_eq!(p.json(&["log", "--", spec])[count]["commits"], count);
            p.refused(&["log", "--key", "id=1", "--", spec], error);
        }
        let log = p.json(&["log", "--graph", "--key", "id=1", "--", file]);
        assert_eq!(log[count]["commits"], count);
        assert_eq!(log[count - 1]["observation"]["new"]["rate"], "3");
    }
}

#[test]
fn a_key_can_span_lines_and_the_last_row_can_be_a_duplicate() {
    let w = World::new();
    let p = w.folder("data");
    p.ok(&["init"]);
    let name = "a very long identifier with \"quotes\"\nand another line";
    let row = format!("7,\"{}\",42\n", name.replace('"', "\"\""));
    let mut text = format!("group,name,rate\n{row}");
    text.push_str(&"7,another,3\n".repeat(5000));
    p.write("a.csv", &text);
    p.ok(&["add", "a.csv"]);
    p.ok(&["commit", "-m", "one"]);
    let key = format!("name={name},group=7");
    let args = ["log", "--key", &key, "--columns", "rate", "--", "a.csv"];
    assert_eq!(p.json(&args)[0]["observation"]["new"]["rate"], "42");
    text.push_str(&row);
    p.write("a.csv", &text);
    p.ok(&["commit", "-am", "twice"]);
    p.refused(&args, "duplicate-key");
}

#[test]
fn a_composite_key_ignores_changes_to_other_rows_and_columns() {
    let w = World::new();
    let p = w.folder("data");
    p.ok(&["init"]);
    for (message, data) in [
        ("first", "\"007\",2025,3,yes\n007,2024,7,yes\n7,2025,1,no\n"),
        ("unrelated", "007,2025,3,no\n007,2024,2,no\n7,2025,0,no\n"),
        ("corrected", "007,2025,9,no\n"),
    ] {
        p.write("a.csv", &format!("loan,year,rate,flag\n{data}"));
        p.ok(&["add", "a.csv"]);
        p.ok(&["commit", "-m", message]);
    }
    let args = [
        "log",
        "--key",
        "loan=007,year=2025",
        "--columns",
        "rate",
        "--",
        "a.csv",
    ];
    let log = p.json(&args);
    assert_eq!(log[2]["commits"], 2);
    assert_eq!(log[0]["observation"]["old"]["rate"], "3");
    assert_eq!(log[0]["observation"]["new"]["rate"], "9");
    assert_eq!(log[1]["message"], "first");
    p.refused(
        &["log", "--key", "missing=x", "--", "a.csv"],
        "unknown-column",
    );
    p.refused(
        &["log", "--key", "loan=007", "--", "a.csv"],
        "duplicate-key",
    );
    p.refused(
        &["log", "--key", "loan=007", "--", "a.csv", "other.csv"],
        "usage",
    );
    let empty = p.json(&["log", "--key", "loan=999", "--", "a.csv"]);
    assert_eq!(empty[0]["commits"], 0);
    assert!(
        p.ok(&["log", "--key", "loan=999", "--", "a.csv"])
            .out
            .contains("no changes")
    );
}

#[test]
fn a_size_that_contradicts_the_file_id_never_passes_verification() {
    let w = World::new();
    let p = project(&w);
    let r = reader(&w);
    r.write("data/a.csv", A1);
    r.write("data/b.csv", B1);
    for d in [&p, &r] {
        let lock = d
            .read("dvn.lock")
            .replace(&format!("bytes = {}", A1.len()), "bytes = 1");
        d.write("dvn.lock", &lock);
        assert_ne!(d.run(&["status", "--exit-code"]).code, Some(0));
        d.ok(&["status", "--exit-code", "git:HEAD"]);
    }
}
