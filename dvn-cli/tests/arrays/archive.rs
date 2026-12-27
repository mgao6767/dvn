use super::*;

pub(super) const RECORDS: &[u8] = include_bytes!("orders.npy");
pub(super) const ARCHIVE: &[u8] = include_bytes!("orders0.npz");

#[test]
fn structured_arrays_keep_their_fields_inside_an_archive() {
    let s = Sandbox::new();
    fs::write(s.0.join("orders"), RECORDS).unwrap();
    let got = s.ok(&["show", "orders", "--json"]);
    for v in [r#"["product","2","café"]"#, r#"["qty","1,2","4"]"#] {
        assert!(got.contains(v), "{got}")
    }
    let versions = [ARCHIVE.to_vec(), include_bytes!("orders1.npz").to_vec()];
    commit(&s, "shop.npz", &versions, &[]);
    let got = s.ok(&["show", "shop.npz", "--json", "--limit", "100"]);
    for v in [
        r#"["orders.product","2","cake"]"#,
        r#"["x","2,3","5"]"#,
        r#"["z.imag","1,3","2"]"#,
        r#"["date","1","2024-01-01"]"#,
        r#"["date","2",null]"#,
    ] {
        assert!(got.contains(v), "{got}")
    }
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        diff.contains("1 changed") && diff.contains("orders.product"),
        "{diff}"
    );
    restores(&s, "shop.npz", &versions);
}

#[test]
fn a_partial_archive_names_the_skipped_member_and_has_no_table_id() {
    let s = Sandbox::new();
    fs::write(s.0.join("mixed.npz"), include_bytes!("mixed.npz")).unwrap();
    let got = s.ok(&["show", "mixed.npz", "--json"]);
    assert!(
        got.contains("labels")
            && got.contains(r#"["reading","2","1"]"#)
            && got.contains(r#""complete":false"#),
        "{got}"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .current_dir(&s.0)
        .args(["show", "mixed.npz", "--table-id"])
        .output()
        .unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("no-table-id"));
}

#[test]
fn object_arrays_reject_bad_shapes_cycles_and_foreign_classes() {
    let s = Sandbox::new();
    let bytes = include_bytes!("values.npy");
    for (marker, replacement) in [
        (b"(2, 4)" as &[u8], b"(4, 2)" as &[u8]),
        (b"h\x13", b"h\x12"),
        (b"numpy", b"other"),
    ] {
        let mut changed = bytes.to_vec();
        let at = changed
            .windows(marker.len())
            .position(|v| v == marker)
            .unwrap();
        changed[at..at + marker.len()].copy_from_slice(replacement);
        fs::write(s.0.join("bad.npy"), changed).unwrap();
        let got = s.ok(&["show", "bad.npy", "--json"]);
        assert!(got.contains(r#""rows":null"#), "{got}");
    }
}

#[test]
fn object_arrays_keep_literal_types_and_missing_values() {
    let s = Sandbox::new();
    let old = include_bytes!("values.npy").to_vec();
    let mut new = old.clone();
    let at = new
        .windows(9)
        .position(|v| v == b"G@\x04\0\0\0\0\0\0")
        .unwrap();
    new[at + 1..at + 9].copy_from_slice(&2.75f64.to_be_bytes());
    let versions = [old, new];
    commit(&s, "values.npy", &versions, &[]);
    let got = s.ok(&["show", "values.npy", "--json"]);
    for expected in [
        r#"["value","1,2","one"]"#,
        r#"["value","1,3",null]"#,
        r#"["value","1,4","false"]"#,
        r#"["value","2,1","2.75"]"#,
        r#"["value","2,2","one"]"#,
        r#"["value","2,3","{\"scores\": [1, 2]}"]"#,
        r#"["value","2,4","9007199254740993"]"#,
    ] {
        assert!(got.contains(expected), "{got}");
    }
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        diff.contains("1 changed") && diff.contains("2.5->2.75"),
        "{diff}"
    );
    let diff = s.ok(&["diff", "HEAD~1", "HEAD", "--tolerance", "0.3"]);
    assert!(diff.contains("0 changed"), "{diff}");
    restores(&s, "values.npy", &versions);
    fs::write(s.0.join("labels.npz"), include_bytes!("labels.npz")).unwrap();
    let got = s.ok(&["show", "labels.npz", "--json"]);
    for expected in [
        r#"["labels","1","red"]"#,
        r#"["labels","2",null]"#,
        r#"["labels","3","red"]"#,
        r#"["labels","4",""]"#,
    ] {
        assert!(got.contains(expected), "{got}");
    }
    s.ok(&["show", "labels.npz", "--table-id"]);
}

#[test]
fn byte_strings_keep_every_byte() {
    let s = Sandbox::new();
    for bytes in [
        include_bytes!("legacy.npy").to_vec(),
        numpy("|S3", "3,", b"abc\xff\0\0abc"),
    ] {
        fs::write(s.0.join("labels.npy"), bytes).unwrap();
        let got = s.ok(&["show", "labels.npy", "--json"]);
        assert!(got.contains(r#"["value","2","0xff"]"#), "{got}");
    }
}
