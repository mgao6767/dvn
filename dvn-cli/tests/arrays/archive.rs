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
