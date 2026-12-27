use super::*;
use flate2::{Compression, write::GzEncoder};
use std::io::Write;

pub(in crate::arrays) fn packed(bytes: &[u8]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(bytes).unwrap();
    gz.finish().unwrap()
}

#[test]
fn compressed_and_uncompressed_volumes_compare_by_measurement() {
    let s = Sandbox::new();
    let mut a = volume();
    a[112..116].copy_from_slice(&2f32.to_le_bytes());
    a[116..120].copy_from_slice(&10f32.to_le_bytes());
    let mut b = a.clone();
    b[112..116].copy_from_slice(&4f32.to_le_bytes());
    fs::write(s.0.join("a.nii"), &a).unwrap();
    fs::write(s.0.join("a.nii.gz"), packed(&a)).unwrap();
    fs::write(s.0.join("b.nii.gz"), packed(&b)).unwrap();
    let got = s.ok(&["show", "a.nii.gz", "--json", "--rows", "3:3"]);
    assert!(got.contains(r#""values":["19","21"]"#), "{got}");
    let got = s.ok(&["diff", "--files", "a.nii", "a.nii.gz"]);
    assert!(got.contains("0 changed"), "{got}");
    let got = s.ok(&["diff", "--files", "a.nii", "b.nii.gz", "--tolerance", "3"]);
    assert!(got.contains("3 changed") && got.contains("19->28"), "{got}");
}

#[test]
fn a_bad_checksum_refuses_even_a_short_preview() {
    let s = Sandbox::new();
    let mut bytes = packed(&volume());
    let crc = bytes.len() - 8;
    bytes[crc] ^= 1;
    fs::write(s.0.join("bad.nii.gz"), bytes).unwrap();
    let got = s.ok(&["show", "bad.nii.gz", "--limit", "1"]);
    assert!(
        got.contains("cannot be shown") && got.contains("gzip"),
        "{got}"
    );
}

fn cards(values: &[(&str, &str)]) -> Vec<u8> {
    let mut head = Vec::new();
    for (name, value) in values {
        head.extend(format!("{name:8}= {value:>20}{:50}", "").bytes());
    }
    head.extend(b"END");
    head.resize(2880, b' ');
    head
}

pub(in crate::arrays) fn images() -> Vec<u8> {
    let mut file = cards(&[
        ("SIMPLE", "T"),
        ("BITPIX", "8"),
        ("NAXIS", "0"),
        ("EXTEND", "T"),
    ]);
    for name in ["'SCI'", "'ERROR'"] {
        file.extend(cards(&[
            ("XTENSION", "'IMAGE   '"),
            ("BITPIX", "16"),
            ("NAXIS", "2"),
            ("NAXIS1", "2"),
            ("NAXIS2", "2"),
            ("PCOUNT", "0"),
            ("GCOUNT", "1"),
            ("EXTNAME", name),
            ("BSCALE", "5D-1"),
            ("BZERO", "10"),
            ("BLANK", "-1"),
        ]));
        file.extend([0, 2, 0, 3, 255, 255, 0, 8]);
        file.resize(file.len() + 2880 - 8, 0);
    }
    file
}

#[test]
fn a_zero_scale_still_distinguishes_blanks() {
    let s = Sandbox::new();
    for (name, values) in [("old", [0, 2, 255, 255]), ("new", [0, 3, 0, 4])] {
        let mut bytes = cards(&[
            ("SIMPLE", "T"),
            ("BITPIX", "16"),
            ("NAXIS", "1"),
            ("NAXIS1", "2"),
            ("BSCALE", "0"),
            ("BZERO", "10"),
            ("BLANK", "-1"),
        ]);
        bytes.extend(values);
        bytes.resize(5760, 0);
        fs::write(s.0.join(name), bytes).unwrap();
    }
    let got = s.ok(&["diff", "--files", "old", "new", "--json"]);
    for expected in [r#""changed":1"#, r#""old":[null],"new":["10"]"#] {
        assert!(got.contains(expected), "{got}");
    }
}

#[test]
fn integer_scaling_keeps_low_bits() {
    let s = Sandbox::new();
    for (name, v) in [("old", 9007199254740992i64), ("new", 9007199254740993)] {
        let mut bytes = cards(&[
            ("SIMPLE", "T"),
            ("BITPIX", "64"),
            ("NAXIS", "1"),
            ("NAXIS1", "1"),
            ("BSCALE", "2"),
            ("BZERO", "3"),
        ]);
        bytes.extend(v.to_be_bytes());
        bytes.resize(5760, 0);
        fs::write(s.0.join(name), bytes).unwrap();
    }
    let got = s.ok(&[
        "diff",
        "--files",
        "old",
        "new",
        "--tolerance",
        "0",
        "--json",
    ]);
    assert!(
        got.contains(r#""changed":1"#) && got.contains("18014398509481989"),
        "{got}"
    );
}

#[test]
fn skipped_extensions_leave_the_result_incomplete() {
    let mut bytes = images();
    bytes.extend(cards(&[
        ("XTENSION", "'UNKNOWN '"),
        ("BITPIX", "8"),
        ("NAXIS", "2"),
        ("NAXIS1", "4"),
        ("NAXIS2", "1"),
        ("PCOUNT", "0"),
        ("GCOUNT", "1"),
        ("TFIELDS", "1"),
        ("TFORM1", "'1J'"),
    ]));
    bytes.resize(bytes.len() + 2880, 0);
    let s = Sandbox::new();
    fs::write(s.0.join("sky"), bytes).unwrap();
    let got = s.ok(&["show", "sky", "--json"]);
    assert!(
        got.contains("skipped") && got.contains(r#""complete":false"#),
        "{got}"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .current_dir(&s.0)
        .args(["show", "sky", "--table-id"])
        .output()
        .unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("no-table-id"));
}

#[test]
fn a_fits_file_may_start_with_an_empty_image() {
    let s = Sandbox::new();
    fs::write(s.0.join("sky"), images()).unwrap();
    let got = s.ok(&["show", "sky", "--json"]);
    assert!(got.contains("SCI") && got.contains("ERROR"), "{got}");
    assert!(
        got.contains(r#""values":["SCI","2,1","11.5"]"#)
            && got.contains(r#""values":["ERROR","1,2",null]"#),
        "{got}"
    );
    let mut new = images();
    *new.get_mut(4 * 2880 + 7).unwrap() = 12;
    fs::write(s.0.join("new"), new).unwrap();
    let got = s.ok(&["diff", "--files", "sky", "new", "--json"]);
    assert!(
        got.contains(r#""changed":1"#) && got.contains(r#""new":["ERROR","2,2","16"]"#),
        "{got}"
    );
}

#[test]
fn compressed_images_and_tables_share_the_preview() {
    let s = Sandbox::new();
    let bytes = include_bytes!("sky.fits");
    for data in [bytes.to_vec(), packed(bytes)] {
        fs::write(s.0.join("sky"), data).unwrap();
        let got = s.ok(&["show", "sky", "--limit", "100", "--json"]);
        for value in [
            r#""name":"array""#,
            r#"["SCI","5,4","19"]"#,
            r#"["CAT.star","2","Sirius  "]"#,
            r#"["CAT.flux","1","2.75"]"#,
            r#"["RUN.id","1","9007199254740993"]"#,
            r#"["RUN.ok","2","true"]"#,
            r#"["RUN.pair","2,1","3"]"#,
            r#"["RUN.count","1","11.5"]"#,
            r#"["RUN.count","2",null]"#,
            r#"["RUN.values[2]","3","2"]"#,
            r#""complete":true"#,
        ] {
            assert!(got.contains(value), "{value} missing in {got}");
        }
    }
}
