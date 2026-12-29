//! Feather files in `diff` and `show`. `make.py` wrote the files with pyarrow: not packed,
//! packed with LZ4 as by default, and with Zstandard.
use super::*;

const FILES: [(&str, &[u8]); 5] = [
    ("old.feather", include_bytes!("old.feather")),
    ("new.feather", include_bytes!("new.feather")),
    ("old-zstd.feather", include_bytes!("old-zstd.feather")),
    ("many.feather", include_bytes!("many.feather")),
    ("many2.feather", include_bytes!("many2.feather")),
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
fn a_projected_key_uses_the_original_column_numbers() {
    let s = sandbox();
    s.ok(&["init"]);
    s.ok(&["add", "."]);
    s.ok(&["commit", "-m", "first"]);
    let lookup = |key: &str, fields: &str| {
        let log = s.ok(&[
            "log",
            "--json",
            "--key",
            key,
            "--columns",
            fields,
            "--",
            "old-zstd.feather",
        ]);
        let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        first["observation"]["new"].clone()
    };
    let row = lookup("big=-9007199254740993", "story,state,firm");
    assert_eq!(row["state"], "TX");
    assert_eq!(row["firm"], "102");
    assert_eq!(row["story"], "x".repeat(300) + "END");
    assert_eq!(lookup("name=null", "firm")["firm"], "104");
    assert_eq!(lookup("huge=18446744073709551615", "state")["state"], "NY");
    assert_eq!(lookup("state=NY,firm=103", "firm")["firm"], "103");
    let row = lookup("state=TX,name=007,big=-9007199254740993", "firm,story");
    assert_eq!(row["firm"], "102");
    assert_eq!(row["story"], "x".repeat(300) + "END");
    assert!(lookup("name=null,firm=103", "state").is_null());
    assert!(lookup("firm=0101", "name").is_null());
}

#[test]
fn a_key_in_a_later_batch_can_show_all_the_other_columns() {
    let s = sandbox();
    s.ok(&["init"]);
    s.ok(&["add", "many.feather"]);
    s.ok(&["commit", "-m", "first"]);
    let log = s.ok(&[
        "log",
        "--json",
        "--key",
        "big=6001999.5,zero=0",
        "--",
        "many.feather",
    ]);
    let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    let row = &first["observation"]["new"];
    assert_eq!(row["id"], "5999");
    assert_eq!(row["tag"], "row 82");
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args([
            "log",
            "--json",
            "--key",
            "zero=0,tag=row 0",
            "--",
            "many.feather",
        ])
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("duplicate-key"));
}

#[test]
fn a_feather_file_shows_its_values() {
    let s = sandbox();
    let shown = s.ok(&["show", "old.feather", "--width", "400"]);
    let title = shown.lines().next().unwrap();
    assert!(
        title.contains("  feather  ") && title.contains("4 rows, 14 columns"),
        "{shown}"
    );
    assert!(
        shown.contains("firm (number), name (text), joined (date), share (number), seen (datetime), at (datetime), open (boolean), state (text), big (number), huge (number), price (number), clock (time), story (text), tags (nested)"),
        "{shown}"
    );
    let line = |firm: &str| {
        let line = shown.lines().find(|l| l.contains(&format!("  {firm}  ")));
        line.unwrap().to_string()
    };
    // Parts of a second, a moment of a time zone, a category, the largest integers of 64
    // bits with every digit, and a number of fixed places with its zeros.
    for value in [
        "2020-03-01",
        "2024-02-29 13:05:09.25 ",
        "2024-02-29 13:05:09Z",
        "  true  ",
        "  NY  ",
        "  9223372036854775807  ",
        "  18446744073709551615  ",
        "  12.50  ",
        "  09:30:00  ",
    ] {
        assert!(line("101").contains(value), "{value}\n{shown}")
    }
    assert!(line("102").contains("-9007199254740993"), "{shown}");
    assert!(line("102").contains("  -0.05  "), "{shown}");
    // What is missing, and a text that reads the same.
    assert!(line("103").contains("  103  null  "), "{shown}");
    assert!(line("104").contains("  104  \"null\"  "), "{shown}");
    // A year that the nanoseconds of 64 bits do not reach.
    assert!(line("104").contains("9999-12-31  null"), "{shown}");
    assert!(line("104").contains("9999-12-31 00:00:00  "), "{shown}");
    // However the columns are packed, they are the same rows.
    assert_eq!(
        rows(&shown),
        rows(&s.ok(&["show", "old-zstd.feather", "--width", "400"]))
    );
    let told = s.ok(&[
        "show",
        "old.feather",
        "--full",
        "--columns",
        "story",
        "--json",
    ]);
    assert!(
        told.contains(&format!(r#""values":["{}END"]"#, "x".repeat(300))),
        "{told}"
    );
}

#[test]
fn two_feather_files_are_compared_by_rows_and_by_a_key() {
    let s = sandbox();
    let files = ["diff", "--files", "old.feather", "new.feather"];
    let told = s.ok(&[&files[..], &["--width", "400"]].concat());
    assert!(
        told.contains("rows: 0 added, 0 removed, 3 changed; 4 rows, 14 columns"),
        "{told}"
    );
    // Integers that became doubles are the same numbers.
    assert!(
        told.contains("changed in: firm (1), share (1), story (1)"),
        "{told}"
    );
    assert!(
        told.contains("columns of another type: firm (Int64 -> Float64)"),
        "{told}"
    );
    assert!(!told.contains("not compared"), "{told}");
    let tags = s.ok(&["show", "old.feather", "--columns", "tags", "--json"]);
    for value in ["\"[1,2]\"", "\"[]\"", "null", "\"[3]\""] {
        assert!(tags.contains(&format!(r#""values":[{value}]"#)), "{tags}")
    }
    assert!(
        told.contains("0.5->0.75") && told.contains("104->105"),
        "{told}"
    );
    let keyed = s.ok(&[&files[..], &["--key", "firm"]].concat());
    assert!(
        keyed.contains("rows: 1 added, 1 removed, 2 changed"),
        "{keyed}"
    );
    assert!(
        keyed.contains("changed in: share (1), story (1)"),
        "{keyed}"
    );
    // The same values, packed in another way.
    let same = s.ok(&["diff", "--files", "old.feather", "old-zstd.feather"]);
    assert!(
        same.contains("rows: 0 added, 0 removed, 0 changed"),
        "{same}"
    );
    assert!(same.contains("no value differs"), "{same}");
    let json = s.ok(&[&files[..], &["--json"]].concat());
    assert!(json.contains(r#""format":"feather""#), "{json}");
}

/// Rows in the middle of a file of many batches, whose batches end at other rows in the
/// other file.
#[test]
fn rows_of_any_batch_of_a_feather_file_are_found() {
    let s = sandbox();
    let files = ["diff", "--files", "many.feather", "many2.feather"];
    let told = s.ok(&[&files[..], &["--width", "200"]].concat());
    assert!(
        told.contains("rows: 0 added, 1 removed, 1 changed; 6,000 -> 5,999 rows, 4 columns"),
        "{told}"
    );
    let removed = told.lines().find(|l| l.contains("---")).unwrap();
    assert!(
        removed.contains("777388.5") && removed.contains("row 1"),
        "{told}"
    );
    assert!(told.contains("5434716->-1"), "{told}");
    let keyed = s.ok(&[&files[..], &["--key", "id"]].concat());
    assert!(
        keyed.contains("rows: 0 added, 1 removed, 1 changed"),
        "{keyed}"
    );
    let end = s.ok(&["show", "many.feather", "--rows", "5990:6000"]);
    assert!(end.contains("  5999     0  6001999.5  row 82"), "{end}");
    let start = s.ok(&["show", "many2.feather", "--rows", "2:3"]);
    assert!(start.contains("  1     0  1000.5  row 1"), "{start}");
}

/// In a repository the file is kept as it is, and its versions are compared.
#[test]
fn versions_of_a_feather_file_are_compared() {
    let s = Sandbox::new();
    let versions = [
        include_bytes!("old.feather").to_vec(),
        include_bytes!("new.feather").to_vec(),
    ];
    commit(&s, "firms.feather", &versions, &[]);
    let told = s.ok(&["diff", "HEAD~1", "HEAD", "--width", "300"]);
    assert!(
        told.contains("rows: 0 added, 0 removed, 3 changed"),
        "{told}"
    );
    restores(&s, "firms.feather", &versions);
}
