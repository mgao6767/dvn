use super::*;
use images::packed;

pub(super) fn volume2() -> Vec<u8> {
    let mut header = vec![0; 544];
    header[..4].copy_from_slice(&540u32.to_be_bytes());
    header[4..12].copy_from_slice(b"n+2\0\r\n\x1a\n");
    header[12..16].copy_from_slice(&[0, 32, 0, 64]);
    for (i, d) in [2u64, 2, 1].into_iter().enumerate() {
        header[16 + i * 8..24 + i * 8].copy_from_slice(&d.to_be_bytes());
    }
    header[168..176].copy_from_slice(&544u64.to_be_bytes());
    header[176..184].copy_from_slice(&2f64.to_be_bytes());
    header[184..192].copy_from_slice(&1f64.to_be_bytes());
    for v in [0f32, 1., 2., 3.] {
        header.extend(v.to_be_bytes());
    }
    header
}

#[test]
fn complex_volumes_keep_the_intercept_on_the_real_part() {
    let s = Sandbox::new();
    let old = volume2();
    let mut new = old.clone();
    new[556..].copy_from_slice(&4f32.to_be_bytes());
    let versions = [old, packed(&new)];
    commit(&s, "brain.nii", &versions, &[]);
    let got = s.ok(&["show", "brain.nii", "--json"]);
    assert!(
        got.contains(r#"["real","2,1","5"]"#) && got.contains(r#"["imag","2,1","8"]"#),
        "{got}"
    );
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        diff.contains("1 changed") && diff.contains("6->8"),
        "{diff}"
    );
    restores(&s, "brain.nii", &versions);
}

#[test]
fn colors_are_separate_channels() {
    let s = Sandbox::new();
    let mut v = volume();
    v.truncate(352);
    v[70..74].copy_from_slice(&[128, 0, 24, 0]);
    v.extend(0..24);
    fs::write(s.0.join("rgb"), v).unwrap();
    let got = s.ok(&["show", "rgb", "--json", "--limit", "30"]);
    assert!(got.contains(r#"["blue","2,2,2","23"]"#), "{got}");
}

#[test]
fn maps_read_half_precision_and_packed_samples() {
    let s = Sandbox::new();
    let mut map = density();
    map[15] = 12;
    map[1040..].copy_from_slice(&[0x3e, 0, 0xc0, 0]);
    fs::write(s.0.join("half"), packed(&map)).unwrap();
    let got = s.ok(&["show", "half", "--json"]);
    assert!(got.contains(r#"["1.5","-2"]"#), "{got}");
    map[15] = 101;
    map.truncate(1041);
    map[1040] = 0x73;
    fs::write(s.0.join("small"), map).unwrap();
    let got = s.ok(&["show", "small", "--json"]);
    assert!(got.contains(r#"["3","7"]"#), "{got}");
}

#[test]
fn half_precision_and_complex_numpy() {
    let s = Sandbox::new();
    for (dtype, bytes, expected) in [
        ("<f2", vec![0, 0x3e, 0, 0xc0], r#"["1.5","-2"]"#),
        (
            "<c8",
            [1f32, 2., 3., 4.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect(),
            r#"["imag","1,2","4"]"#,
        ),
    ] {
        fs::write(s.0.join("a"), numpy(dtype, "1,2", &bytes)).unwrap();
        let got = s.ok(&["show", "a", "--json"]);
        assert!(got.contains(expected), "{got}");
    }
}

#[test]
fn a_wide_grid_can_be_paged_by_coordinate() {
    let s = Sandbox::new();
    let mut data = vec![0; 70000];
    data[69999] = 42;
    fs::write(s.0.join("wide"), numpy("|u1", "1,70000", &data)).unwrap();
    let got = s.ok(&["show", "wide", "--json", "--rows", "70000:70000"]);
    assert!(got.contains(r#"["value","1,70000","42"]"#), "{got}");
    fs::write(s.0.join("empty"), numpy("|u1", "2,0", &[])).unwrap();
    let got = s.ok(&["show", "empty", "--json"]);
    assert!(
        got.contains(r#""rows":0"#) && got.contains("2 x 0"),
        "{got}"
    );
}
