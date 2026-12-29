use super::*;

/// Rows one and three refer to the same string. The middle one is empty.
pub(super) fn long_stata(text: &[u8], at: u64) -> Vec<u8> {
    let mut strings = b"GSO".to_vec();
    strings.extend(2u32.to_le_bytes());
    strings.extend(at.to_le_bytes());
    strings.push(130);
    strings.extend((text.len() as u32 + 1).to_le_bytes());
    strings.extend(text);
    strings.push(0);
    let reference = f64::from_bits((at << 16) | 2);
    let table = vec![
        ("id".into(), vec![1., 2., 3.]),
        ("note".into(), vec![reference, 0., reference]),
    ];
    stata_with(&table, 32768, &strings)
}

#[test]
fn stata_compares_the_long_text_and_not_its_place() {
    let s = Sandbox::new();
    let save = |name: &str, data| fs::write(s.0.join(name), data).unwrap();
    let inline = f64::from_le_bytes(*b"original");
    let table = vec![
        ("id".into(), vec![1., 2., 3.]),
        ("note".into(), vec![inline, 0., inline]),
    ];
    save("inline.dta", stata_with(&table, 8, &[]));
    save("a.dta", long_stata(b"original", 1));
    save("b.dta", long_stata(b"original", 3));
    save("c.dta", long_stata(b"Original", 1));
    let id = |name: &str| {
        let said = s.ok(&["show", name, "--table-id"]);
        said[said.find("t1:").unwrap()..].trim().to_string()
    };
    let shown = s.ok(&["show", "a.dta", "--json"]);
    assert_eq!(shown.matches("original").count(), 2);
    assert!(shown.contains(r#""values":["2",""]"#));
    for name in ["inline.dta", "b.dta"] {
        assert_eq!(id("a.dta"), id(name));
        let same = s.ok(&["diff", "--files", "a.dta", name]);
        assert!(same.contains("0 added, 0 removed, 0 changed"), "{same}");
    }
    assert_ne!(id("a.dta"), id("c.dta"));
    for key in [false, true] {
        let mut args = vec!["diff", "--files", "a.dta", "c.dta", "--json"];
        if key {
            args.extend(["--key", "id"]);
        }
        let diff = s.ok(&args);
        assert!(diff.contains(r#""changed":2"#), "{diff}");
        assert_eq!(diff.matches(r#""differs":[1]"#).count(), 2, "{diff}");
        assert_eq!(diff.matches("Original").count(), 2, "{diff}");
        assert!(!diff.contains("not compared"), "{diff}");
    }
}

#[test]
fn unread_stata_strings_never_give_a_table_id() {
    let s = Sandbox::new();
    let mut binary = long_stata(b"abc", 1);
    let at = binary.windows(3).position(|v| v == b"GSO").unwrap();
    binary[at + 15] = 129;
    let mut broken = long_stata(b"abc", 1);
    broken[at + 7] = 3;
    for (name, file) in [
        ("binary.dta", binary),
        ("broken.dta", broken),
        ("large.dta", long_stata(&vec![b'x'; 2 << 20], 1)),
    ] {
        fs::write(s.0.join(name), file).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["show", name, "--table-id"])
            .current_dir(&s.0)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{name}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("no-table-id"));
    }
    let shown = s.ok(&["show", "binary.dta", "--json"]);
    assert!(shown.contains(r#""not_read":"long string""#), "{shown}");
    fs::write(s.0.join("text.dta"), long_stata(b"abc", 1)).unwrap();
    let skipped = s.ok(&["diff", "--no-index", "text.dta", "binary.dta"]);
    assert!(
        skipped.contains("long strings in column note are not compared"),
        "{skipped}"
    );
}

#[test]
fn an_unchanged_piece_still_counts_towards_a_duplicate_key() {
    // Walk backwards from a unique key. Both the first and last piece
    // must contribute their match even when one was already searched.
    for changed in [0, 99_999] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", "fixed"]);
        let mut table = vec![
            ("id".into(), (0..100_000).map(f64::from).collect::<Vec<_>>()),
            ("amount".into(), vec![50.0; 100_000]),
        ];
        table[0].1[0] = 99_999.0;
        for message in ["twice", "once"] {
            fs::write(s.0.join("a.dta"), stata(&table)).unwrap();
            s.ok(&["add", "a.dta"]);
            s.ok(&["commit", "-m", message]);
            table[0].1[changed] = 0.0;
        }
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["log", "--json", "--key", "id=99999", "--", "a.dta"])
            .current_dir(&s.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("duplicate-key"));
    }
}

#[test]
fn a_key_tracks_one_stata_string_across_saves() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for (word, at, message) in [
        ("original", 1, "first"),
        ("original", 3, "saved again"),
        ("edited", 1, "corrected"),
    ] {
        fs::write(s.0.join("notes.dta"), long_stata(word.as_bytes(), at)).unwrap();
        s.ok(&["add", "notes.dta"]);
        s.ok(&["commit", "-m", message]);
    }
    let text = s.ok(&[
        "log",
        "--key",
        "id=3",
        "--columns",
        "note",
        "--",
        "notes.dta",
    ]);
    assert!(
        text.contains("original -> edited") && !text.contains("saved again"),
        "{text}"
    );
}

#[test]
fn changes_after_the_last_stata_row_count_in_history() {
    let s = Sandbox::new();
    let mut text = vec![b'x'; 300_000];
    let save = |text: &[u8]| fs::write(s.0.join("notes.dta"), long_stata(text, 1)).unwrap();
    save(&text);
    s.ok(&["init"]);
    s.ok(&["add", "notes.dta"]);
    s.ok(&["commit", "-m", "before"]);
    text[290_000] = b'y';
    save(&text);
    s.ok(&["add", "notes.dta"]);
    let staged = s.ok(&["diff", "--staged"]);
    assert!(staged.contains("0 added, 0 removed, 2 changed"), "{staged}");
    s.ok(&["commit", "-m", "after"]);
    let history = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(history.contains("changed in: note (2)"), "{history}");
    s.ok(&["fsck"]);
}
