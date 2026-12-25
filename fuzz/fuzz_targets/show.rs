//! Whatever a file holds, `show` answers or refuses: it does not panic, hang or take memory
//! without end.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rdv_core::{Limits, ShowOptions, show_file};
use std::{fs, io, sync::OnceLock};

static FOLDER: OnceLock<tempfile::TempDir> = OnceLock::new();

fuzz_target!(|data: &[u8]| {
    let folder = FOLDER.get_or_init(|| tempfile::tempdir().unwrap());
    let file = folder.path().join("file");
    fs::write(&file, data).unwrap();
    let mut opts = ShowOptions::default();
    opts.json = true;
    opts.limit = Some(30);
    let _ = show_file(&file, Limits::with_threads(1), &opts, io::sink());
});
