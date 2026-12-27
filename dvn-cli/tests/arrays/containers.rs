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

pub(super) const MIXED: [(&str, &[u8]); 3] = [
    ("mixed.h5", include_bytes!("mixed.h5")),
    ("mixed.nc", include_bytes!("mixed.nc")),
    ("mixed.nc4", include_bytes!("mixed.nc4")),
];

#[test]
fn mixed_fields_are_included_in_the_table() {
    let s = Sandbox::new();
    for (name, bytes) in MIXED {
        fs::write(s.0.join(name), bytes).unwrap();
        let got = s.ok(&["show", name, "--limit", "100", "--json"]);
        let expected: &[&str] = if name.ends_with("h5") {
            &[
                r#"["/labels","2","two"]"#,
                r#"["/ok","1","true"]"#,
                r#"["/sample.code","2","B"]"#,
                r#"["/sample.count","1","-3"]"#,
                r#"["/sample.x","2,2","6"]"#,
                r#"["/signal.imag","2","-9"]"#,
                r#"["/ragged[2]","3","5"]"#,
                r#"["/links","2","/sample"]"#,
            ]
        } else {
            &[
                r#"["code","2","CD2"]"#,
                r#"["temp","1","14"]"#,
                r#"["temp","2",null]"#,
            ]
        };
        for value in expected {
            assert!(got.contains(value), "{name}: {value} missing from {got}");
        }
        if name.ends_with("nc4") {
            assert!(got.contains(r#"["site","1","one"]"#), "{got}")
        }
        assert!(got.contains(r#""complete":true"#), "{got}");
    }
}

#[test]
fn converting_a_classic_file_to_netcdf4_preserves_the_readings() {
    let s = Sandbox::new();
    let versions = [FILES[1].1.to_vec(), FILES[2].1.to_vec()];
    commit(&s, "run.nc", &versions, &[]);
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(diff.contains("0 added, 0 removed, 0 changed"), "{diff}");
}

#[test]
fn large_hdf5_datasets_read_only_the_requested_range() {
    let s = Sandbox::new();
    for (path, file, expected, missing) in [
        (
            "paged.h5",
            include_bytes!("paged.h5").as_slice(),
            r#"["/counts","400000,3","9007199254740993"]"#,
            r#"["/counts","399999,3","-1"]"#,
        ),
        (
            "paged.nc4",
            include_bytes!("paged.nc4").as_slice(),
            r#"["counts","400000,3","9007199254740993"]"#,
            r#"["counts","399999,3",null]"#,
        ),
        (
            "paged.mat",
            include_bytes!("paged.mat").as_slice(),
            r#"["counts","3,400000","9007199254740993"]"#,
            r#"["counts","3,399999","-1"]"#,
        ),
    ] {
        fs::write(s.0.join(path), file).unwrap();
        let got = s.ok(&[
            "--memory",
            "32",
            "show",
            path,
            "--rows",
            "1199997:1200001",
            "--json",
        ]);
        assert!(
            got.contains(expected) && got.contains(missing),
            "{path} {got}"
        );
        if path == "paged.h5" {
            assert!(got.contains(r#"["/label","1","sample"]"#), "{got}");
        }
    }
}
