//! Numeric arrays are compared at the same positions, even when a row moves.
use super::*;
mod archive;
mod components;
mod containers;
mod images;
mod matlab;

pub(super) fn samples() -> Vec<(&'static str, Vec<u8>)> {
    let mut files = vec![
        ("orders.npy", archive::RECORDS.to_vec()),
        ("values.npy", include_bytes!("values.npy").to_vec()),
        ("handle.mat", include_bytes!("handle.mat").to_vec()),
        ("shop.npz", archive::ARCHIVE.to_vec()),
        ("t.nii.gz", images::packed(&volume())),
        ("v2.nii", components::volume2()),
        ("images.fits", images::images()),
        ("sky.fits", include_bytes!("sky.fits").to_vec()),
    ];
    files.extend(containers::FILES.map(|(name, bytes, _)| (name, bytes.to_vec())));
    files.extend(containers::MIXED.map(|(name, bytes)| (name, bytes.to_vec())));
    files.extend(matlab::FILES.map(|(name, bytes)| (name, bytes.to_vec())));
    files
}

pub(super) fn numpy(dtype: &str, shape: &str, data: &[u8]) -> Vec<u8> {
    let mut file = b"\x93NUMPY\x01\x00\x76\x00".to_vec();
    let header = format!("{{'descr': '{dtype}', 'fortran_order': False, 'shape': ({shape}), }}");
    file.extend(header.bytes());
    file.resize(127, b' ');
    file.push(b'\n');
    file.extend(data);
    file
}

pub(super) fn fits(data: &[u8]) -> Vec<u8> {
    let mut file = Vec::new();
    for (name, value) in [
        ("SIMPLE", "T"),
        ("BITPIX", "16"),
        ("NAXIS", "2"),
        ("NAXIS1", "2"),
        ("NAXIS2", "2"),
    ] {
        file.extend(format!("{name:8}= {value:>20}{:50}", "").bytes());
    }
    file.extend(b"END");
    file.resize(2880, b' ');
    file.extend(data);
    file.resize(5760, 0);
    file
}

pub(super) fn volume() -> Vec<u8> {
    let mut file = vec![0; 352];
    file[..4].copy_from_slice(&348i32.to_le_bytes());
    file[40..48].copy_from_slice(&[3, 0, 2, 0, 2, 0, 2, 0]);
    file[70] = 16;
    file[72] = 32;
    file[108..112].copy_from_slice(&352f32.to_le_bytes());
    file[344..348].copy_from_slice(b"n+1\0");
    for i in 0..8 {
        file.extend((i as f32 + 0.5).to_le_bytes());
    }
    file
}

#[test]
fn shifted_spectrum_changes_each_position() {
    let s = Sandbox::new();
    let versions = [
        numpy("|u1", "4,", &[1, 2, 3, 4]),
        numpy("|u1", "4,", &[2, 3, 4, 1]),
    ];
    commit(&s, "signal.npy", &versions, &[]);
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(diff.contains("0 added, 0 removed, 4 changed"), "{diff}");
    restores(&s, "signal.npy", &versions);
}

#[test]
fn a_large_reading_does_not_increase_the_tolerance() {
    let s = Sandbox::new();
    for (name, a, b) in [("old", 1e16_f64, 1.0_f64), ("new", 1e16 + 2.0, 1.01)] {
        let data = [a.to_le_bytes(), b.to_le_bytes()].concat();
        fs::write(s.0.join(name), numpy("<f8", "2,", &data)).unwrap();
    }
    let got = s.ok(&["diff", "--files", "old", "new", "--tolerance", "0.01"]);
    assert!(got.contains("1 changed") && got.contains("1e16->"), "{got}");
}

#[test]
fn unsigned_counts_keep_all_their_digits() {
    let s = Sandbox::new();
    let data = [u64::MAX.to_be_bytes(), 9007199254740993u64.to_be_bytes()].concat();
    fs::write(s.0.join("counts"), numpy(">u8", "1, 2", &data)).unwrap();
    let got = s.ok(&["show", "counts", "--json"]);
    assert!(
        got.contains(r#""values":["18446744073709551615","9007199254740993"]"#),
        "{got}"
    );
}

#[test]
fn a_fits_image_starts_after_the_header_block() {
    let s = Sandbox::new();
    let old = fits(&[0, 1, 0, 2, 255, 254, 0, 4]);
    let mut new = old.clone();
    new[2887] = 9;
    let versions = [old, new];
    commit(&s, "sky.fits", &versions, &[]);
    let got = s.ok(&["show", "sky.fits", "--json"]);
    assert!(got.contains(r#""values":["-2","9"]"#), "{got}");
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        diff.contains("1 changed") && diff.contains("4->9"),
        "{diff}"
    );
    restores(&s, "sky.fits", &versions);
}

#[test]
fn a_volume_reports_its_shape_and_changes_outside_the_voxels() {
    let s = Sandbox::new();
    let old = volume();
    let mut new = old.clone();
    new[80..84].copy_from_slice(&2f32.to_le_bytes());
    let versions = [old, new];
    commit(&s, "slice.nii", &versions, &[]);
    let got = s.ok(&["show", "slice.nii", "--json", "--rows", "3:3"]);
    assert!(
        got.contains("2 x 2 x 2") && got.contains(r#""values":["4.5","5.5"]"#),
        "{got}"
    );
    let diff = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        diff.contains("0 changed") && diff.contains("header"),
        "{diff}"
    );
    restores(&s, "slice.nii", &versions);
}

pub(super) fn density() -> Vec<u8> {
    let mut map = vec![0u8; 1040];
    for (at, v) in [
        (0, 2u32),
        (4, 1),
        (8, 1),
        (12, 1),
        (64, 1),
        (68, 2),
        (72, 3),
        (92, 16),
    ] {
        map[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    map[208..214].copy_from_slice(b"MAP \x11\x11");
    map.extend([255, 254, 0, 3]);
    map
}

#[test]
fn a_density_map_starts_after_the_extended_header() {
    let mut map = density();
    let s = Sandbox::new();
    fs::write(s.0.join("a.map"), &map).unwrap();
    let got = s.ok(&["show", "a.map", "--json"]);
    assert!(got.contains(r#""values":["-2","3"]"#), "{got}");
    map[67] = 2;
    map[71] = 1;
    fs::write(s.0.join("b.map"), map).unwrap();
    let got = s.ok(&["diff", "--files", "a.map", "b.map"]);
    assert!(got.contains("axis order"), "{got}");
}

#[test]
fn incompatible_arrays_are_not_compared_as_the_same_grid() {
    let s = Sandbox::new();
    fs::write(s.0.join("a"), numpy("|i1", "2, 2, 2", &[0; 8])).unwrap();
    fs::write(s.0.join("b"), numpy("|i1", "4, 2", &[0; 8])).unwrap();
    let got = s.ok(&["diff", "--files", "a", "b"]);
    assert!(got.contains("shape"), "{got}");
}

#[test]
fn unreadable_arrays_explain_why() {
    let s = Sandbox::new();
    let mut scaled = volume();
    scaled[112..116].copy_from_slice(&f32::INFINITY.to_le_bytes());
    let mut broken = fits(&[0; 8]);
    broken.truncate(2886);
    for (bytes, reason) in [
        (numpy("|O", "1,", &[0]), "type"),
        (numpy("<f8", "18446744073709551615, 2", &[]), "size"),
        (numpy("<f8", "2, 3", &[0; 12]), "size"),
        (scaled, "scal"),
        (broken, "size"),
    ] {
        fs::write(s.0.join("bad"), bytes).unwrap();
        let got = s.ok(&["show", "bad"]);
        assert!(
            got.contains("cannot be shown") && got.contains(reason),
            "{got}"
        );
    }
}
