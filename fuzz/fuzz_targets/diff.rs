//! Whatever two files hold, `diff` answers or refuses, by rows and by a key.
//!
//! The input is two files: four bytes say how long the first one is.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rdv_core::{DiffOptions, Limits, diff_files};
use std::{fs, io, sync::OnceLock};

static FOLDER: OnceLock<tempfile::TempDir> = OnceLock::new();

fuzz_target!(|data: &[u8]| {
    let Some((len, files)) = data.split_first_chunk::<4>() else {
        return;
    };
    let len = u32::from_le_bytes(*len) as usize;
    let (old, new) = files.split_at(len.min(files.len()));
    let folder = FOLDER.get_or_init(|| tempfile::tempdir().unwrap());
    let paths = (folder.path().join("old"), folder.path().join("new"));
    fs::write(&paths.0, old).unwrap();
    fs::write(&paths.1, new).unwrap();
    let mut plain = DiffOptions::default();
    plain.json = true;
    plain.limit = Some(30);
    let mut keyed = DiffOptions::default();
    keyed.json = true;
    keyed.limit = Some(30);
    keyed.key = vec!["1".into()];
    keyed.tolerance = Some(0.5);
    for opts in [&plain, &keyed] {
        let limits = Limits::with_threads(1);
        let _ = diff_files(&paths.0, &paths.1, limits, opts, io::sink());
    }
});
