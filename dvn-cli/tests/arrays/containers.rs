//! The files written by make.py, including a group, a compressed dataset
//! and an unlimited dimension interleaved with a coordinate variable.
use super::*;

#[test]
fn a_change_in_any_dataset_is_visible_in_history() {
    for (name, old, new) in FILES {
        let s = Sandbox::new();
        let versions = [old.to_vec(), new.to_vec()];
        commit(&s, name, &versions, &[]);
        let got = s.ok(&["diff", "HEAD~1", "HEAD", "--json"]);
        let changed = if name.ends_with("h5") {
            r#""new":["/run/counts","2,2","9007199254740994"]"#
        } else {
            r#""new":["signal","2,2","2.25"]"#
        };
        assert!(
            got.contains(r#""changed":1"#) && got.contains(changed),
            "{name} {got}"
        );
        restores(&s, name, &versions);
    }
}

pub(in crate::arrays) const FILES: [(&str, &[u8], &[u8]); 3] = [
    (
        "run.h5",
        include_bytes!("sample1.h5"),
        include_bytes!("sample2.h5"),
    ),
    (
        "run.nc",
        include_bytes!("sample1.nc"),
        include_bytes!("sample2.nc"),
    ),
    (
        "run.nc4",
        include_bytes!("sample1.nc4"),
        include_bytes!("sample2.nc4"),
    ),
];

#[test]
fn containers_name_their_arrays() {
    for (name, old, _) in FILES {
        let s = Sandbox::new();
        fs::write(s.0.join(name), old).unwrap();
        let got = s.ok(&["show", name, "--json"]);
        let names = if name.ends_with("h5") {
            ["baseline", "run/counts"]
        } else {
            ["time", "signal"]
        };
        assert!(names.iter().all(|n| got.contains(n)), "{name} {got}");
    }
}
