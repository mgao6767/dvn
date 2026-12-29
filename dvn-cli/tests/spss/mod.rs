//! SPSS system files in `diff` and `show`. `make.py` wrote the files with pyreadstat, the
//! same tables in each way that SPSS packs rows: not at all, by commands (as it does unless
//! told otherwise) and with zlib on top of that (zsav).
use super::*;

const FILES: [(&str, &[u8]); 6] = [
    ("old.sav", include_bytes!("old.sav")),
    ("new.sav", include_bytes!("new.sav")),
    ("plain.sav", include_bytes!("plain.sav")),
    ("new.zsav", include_bytes!("new.zsav")),
    ("many.sav", include_bytes!("many.sav")),
    ("many2.zsav", include_bytes!("many2.zsav")),
];
fn sandbox() -> Sandbox {
    let s = Sandbox::new();
    for (name, bytes) in FILES {
        fs::write(s.0.join(name), bytes).unwrap()
    }
    s
}
/// What `show` or `diff` says below its first line, which names the file.
fn rows(text: &str) -> Vec<String> {
    text.lines().skip(1).map(String::from).collect()
}

#[test]
fn an_spss_file_shows_its_values() {
    let s = sandbox();
    let shown = s.ok(&["show", "old.sav", "--width", "400"]);
    let title = shown.lines().next().unwrap();
    assert!(
        title.contains("  spss  ") && title.contains("4 rows, 7 columns"),
        "{shown}"
    );
    // Names of more than 8 bytes, and what each column is.
    assert!(
        shown.contains("joined (date), share (number), seen (datetime), a_rather_long_variable_name (number), story (text)"),
        "{shown}"
    );
    // A day, a moment, a missing value, a number that takes all digits and a text that is
    // longer than the 8 bytes of a cell.
    for value in [
        "2021-07-15",
        "2024-02-29 13:05:09",
        "1999-12-31 23:59:59",
        "0.30000000000000004",
        "A name of more than eight bytes, to be exact",
        "Acme, Inc",
        "1000000000",
    ] {
        assert!(shown.contains(value), "{value}\n{shown}")
    }
    let third = shown.lines().find(|l| l.contains("  103  ")).unwrap();
    assert!(third.contains("  .  "), "a missing day: {third}");
    // However the rows are packed, they are the same rows.
    assert_eq!(
        rows(&shown),
        rows(&s.ok(&["show", "plain.sav", "--width", "400"]))
    );
    assert_eq!(
        rows(&s.ok(&["show", "new.sav", "--width", "400"])),
        rows(&s.ok(&["show", "new.zsav", "--width", "400"]))
    );
}

/// A text of more than 255 bytes lies in several pieces with gaps between them.
#[test]
fn a_very_long_text_of_spss_is_whole() {
    let s = sandbox();
    let (long, longer) = ("x".repeat(300) + "END", "y".repeat(600) + "z");
    for (file, second) in [
        ("old.sav", &long),
        ("plain.sav", &long),
        ("new.zsav", &("x".repeat(300) + "end")),
    ] {
        let told = s.ok(&["show", file, "--full", "--columns", "story", "--json"]);
        let values: Vec<&str> = told
            .lines()
            .filter(|l| l.contains(r#""type":"row""#))
            .map(|l| l.split(r#""values":[""#).nth(1).unwrap())
            .map(|l| l.strip_suffix(r#""]}"#).unwrap())
            .collect();
        assert_eq!(values.len(), 4, "{told}");
        assert_eq!(
            (values[0], values[1], values[2]),
            ("short", &second[..], "")
        );
        if file != "new.zsav" {
            assert_eq!(values[3], longer)
        }
    }
}

#[test]
fn a_text_key_keeps_its_leading_zeros_and_ignores_padding() {
    let s = sandbox();
    s.ok(&["init"]);
    s.ok(&["add", "plain.sav", "old.sav", "new.zsav"]);
    s.ok(&["commit", "-m", "firms"]);
    for file in ["plain.sav", "old.sav", "new.zsav"] {
        let log = |key: &str| s.ok(&["log", "--key", key, "--columns", "firm", "--", file]);
        assert!(log("name=007").contains("firm: (absent) -> 102"));
        for other in ["name=7", "name=00", "name=0070"] {
            assert_eq!(log(other), "no changes for this key\n");
        }
    }
}

#[test]
fn two_spss_files_are_compared_by_rows_and_by_a_key() {
    let s = sandbox();
    let told = s.ok(&["diff", "--files", "old.sav", "new.sav", "--width", "300"]);
    assert!(
        told.contains("rows: 0 added, 0 removed, 3 changed; 4 rows, 7 columns"),
        "{told}"
    );
    assert!(
        told.contains("0.5->0.75") && told.contains("Delta->Echo"),
        "{told}"
    );
    assert!(told.contains("2019-01-01->2024-02-29"), "{told}");
    // By a key, and across the ways of packing.
    let keyed = |old: &str, new: &str| {
        s.ok(&[
            "diff", "--files", old, new, "--key", "firm", "--width", "300",
        ])
    };
    let told = keyed("plain.sav", "new.zsav");
    assert!(
        told.contains("rows: 1 added, 1 removed, 2 changed"),
        "{told}"
    );
    assert!(told.contains("changed in: share (1), story (1)"), "{told}");
    assert_eq!(rows(&told), rows(&keyed("old.sav", "new.sav")));
    // A file equals its twin that is packed in another way.
    let same = s.ok(&["diff", "--files", "old.sav", "plain.sav"]);
    assert!(
        same.contains("rows: 0 added, 0 removed, 0 changed"),
        "{same}"
    );
    let json = s.ok(&["diff", "--files", "old.sav", "new.sav", "--json"]);
    assert!(json.contains(r#""format":"spss""#), "{json}");
}

/// More rows than the reader keeps its place for, read forwards, from the middle and from
/// the end.
#[test]
fn an_impossible_row_count_is_refused_before_pairing_by_key() {
    let s = sandbox();
    for name in ["plain.sav", "new.sav", "new.zsav"] {
        let mut file = fs::read(s.0.join(name)).unwrap();
        // Even one byte per row would not fit. Keep the count small enough
        // that a regression does not exhaust memory in the test itself.
        file[80..84].copy_from_slice(&10_000i32.to_le_bytes());
        fs::write(s.0.join("short.sav"), file).unwrap();
        let told = s.ok(&["diff", "--files", "short.sav", name, "--key", "firm"]);
        assert!(
            told.contains(
                "the old version is an SPSS file that cannot be read: the file ends too early"
            ),
            "{name}: {told}"
        );
    }
}

#[test]
fn rows_far_into_a_packed_spss_file_are_found() {
    let s = sandbox();
    let told = s.ok(&[
        "diff",
        "--files",
        "many.sav",
        "many2.zsav",
        "--width",
        "200",
    ]);
    assert!(
        told.contains("rows: 0 added, 1 removed, 1 changed; 6,000 -> 5,999 rows, 4 columns"),
        "{told}"
    );
    let removed = told.lines().find(|l| l.contains("---")).unwrap();
    assert!(
        removed.contains("777388.5") && removed.contains("row 1"),
        "{told}"
    );
    let changed = told.lines().find(|l| l.contains("->-1")).unwrap();
    assert!(changed.contains("5434716->-1"), "{told}");
    let keyed = s.ok(&["diff", "--files", "many.sav", "many2.zsav", "--key", "id"]);
    assert!(
        keyed.contains("rows: 0 added, 1 removed, 1 changed"),
        "{keyed}"
    );
    for file in ["many.sav", "many2.zsav"] {
        let end = s.ok(&["show", file, "--rows", "5990:6000"]);
        assert!(end.contains("  5999     0  6001999.5  row 82"), "{end}");
        // Back to a row before the place that was read last.
        let start = s.ok(&["show", file, "--rows", "2:3"]);
        assert!(start.contains("  1     0  1000.5  row 1"), "{start}");
    }
}

/// In a repository the file is kept as it is, and its versions are compared.
#[test]
fn versions_of_an_spss_file_are_compared() {
    let s = Sandbox::new();
    let versions = [
        include_bytes!("old.sav").to_vec(),
        include_bytes!("new.sav").to_vec(),
    ];
    commit(&s, "firms.sav", &versions, &[]);
    let told = s.ok(&["diff", "HEAD~1", "HEAD", "--width", "300"]);
    assert!(
        told.contains("rows: 0 added, 0 removed, 3 changed"),
        "{told}"
    );
    restores(&s, "firms.sav", &versions);
}
