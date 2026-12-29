//! Files that are damaged. A reader of a format meets files that were cut short, written
//! over or made by programs with other habits. Whatever a file holds:
//!
//! - no reader panics, hangs or asks for memory without end: it answers or it refuses;
//! - the answer is the same every time;
//! - a commit stores the file, and it comes back byte for byte.
//!
//! The damage is drawn from numbers that are fixed, so a failure names a case that can be
//! run again. More cases after a change to a reader:
//! `DVN_DAMAGED=1000-3000 cargo test --release -p dvn-cli --test tables more_damaged -- --ignored`
use super::{
    Random, Sandbox, Trades, arrays, csv, long_stata, numbers, packed_rds, panel, rds, sas,
    sas_binary, sas_char, stata, xlsx,
};
use dvn_core::{DiffOptions, Limits, ShowOptions, diff_files, show_file};
use std::{
    fs,
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

/// A small file of every format that has a reader.
fn formats() -> Vec<(&'static str, Vec<u8>)> {
    let table = numbers(700);
    let text = csv(&panel(400), "\n");
    let tabs = String::from_utf8(text.clone()).unwrap().replace(',', "\t");
    let mut files = vec![
        ("t.csv", text),
        ("t.tbl", super::ipac::table("alpha").into_bytes()),
        ("t.tsv", tabs.into_bytes()),
        ("t.npy", arrays::numpy("|u1", "3, 2", &[0, 1, 2, 3, 4, 5])),
        ("t.fits", arrays::fits(&[0, 1, 0, 2, 255, 254, 0, 4])),
        ("t.nii", arrays::volume()),
        ("t.mrc", arrays::density()),
        ("t.sas7bdat", sas(&table)),
        ("c.sas7bdat", sas_char(&table)),
        ("b.sas7bdat", sas_binary(&table)),
        ("t.dta", stata(&table)),
        ("long.dta", long_stata(&vec![b'x'; 3000], 1)),
        ("t.rds", rds(&table)),
        ("p.rds", packed_rds(&table)),
        ("t.xlsx", xlsx(&table)),
        ("t.xls", include_bytes!("../excel/old.xls").to_vec()),
        ("t.xlsb", include_bytes!("../excel/old.xlsb").to_vec()),
        (
            "t.feather",
            include_bytes!("../feather/old.feather").to_vec(),
        ),
        (
            "l.feather",
            include_bytes!("../feather/new.feather").to_vec(),
        ),
        (
            "z.feather",
            include_bytes!("../feather/old-zstd.feather").to_vec(),
        ),
        ("t.sav", include_bytes!("../spss/old.sav").to_vec()),
        ("p.sav", include_bytes!("../spss/plain.sav").to_vec()),
        ("t.zsav", include_bytes!("../spss/new.zsav").to_vec()),
        ("t.parquet", Trades::new(900).file(300, true)),
        ("d.parquet", Trades::new(900).file(900, false)),
        ("lists.parquet", super::lists(3)),
    ];
    files.extend(arrays::samples());
    files
}
/// One to three changes. Most are where a format keeps its sizes and offsets: at the start
/// and at the end.
fn damage(whole: &[u8], x: &mut Random) -> Vec<u8> {
    let mut d = whole.to_vec();
    for _ in 0..=x.next(3) {
        if d.is_empty() {
            break;
        }
        let len = d.len() as u64;
        let at = match x.next(10) {
            0..=3 => x.next(len.min(1024)),
            4..=5 => len - 1 - x.next(len.min(512)),
            _ => x.next(len),
        } as usize;
        let room = d.len() - at;
        let some = 1 + x.next(64.min(room as u64)) as usize;
        let numbers = [
            0,
            1,
            0x7f,
            0x80,
            0xff,
            0xffff,
            0x7fff_ffff,
            0xffff_ffff,
            len,
            len + 1,
        ];
        let number = match x.next(4) {
            0 => u64::MAX,
            1 => x.next(u64::MAX),
            _ => numbers[x.next(numbers.len() as u64) as usize],
        };
        match x.next(11) {
            0 => d[at] ^= 1 << x.next(8),
            1 => d[at] = number as u8,
            2 => d.truncate(at),
            3 => {
                d.drain(at..at + some);
            }
            4 => d[at..at + some].fill(number as u8),
            5 => {
                let copy = d[at..at + some].to_vec();
                d.splice(at..at, copy);
            }
            6 => {
                let noise: Vec<u8> = (0..some).map(|_| x.next(256) as u8).collect();
                d.splice(at..at, noise);
            }
            // A size or an offset of any width, in either order of bytes.
            wide => {
                let width = [2, 4, 8, 8][wide as usize - 7].min(room);
                let little = number.to_le_bytes();
                let big = number.to_be_bytes();
                match x.next(2) {
                    0 => d[at..at + width].copy_from_slice(&little[..width]),
                    _ => d[at..at + width].copy_from_slice(&big[8 - width..]),
                }
            }
        }
    }
    d
}
/// Run a reader. It may refuse, and it may not panic or take long.
fn answer(what: &str, f: impl FnOnce(&mut Vec<u8>) -> bool) -> (bool, Vec<u8>) {
    let mut out = Vec::new();
    let start = Instant::now();
    let done = catch_unwind(AssertUnwindSafe(|| f(&mut out)));
    let Ok(done) = done else {
        panic!("{what}: a reader panicked")
    };
    let took = start.elapsed();
    assert!(took < Duration::from_secs(60), "{what}: took {took:?}");
    (done, out)
}
/// Write a file of every format for the fuzzer to start from: into `show` as it is, and
/// into `diff` beside itself, as the target there takes two files.
#[test]
#[ignore = "writes the files that fuzzing starts from into DVN_SEEDS"]
fn write_the_seeds() {
    let to = std::path::PathBuf::from(std::env::var_os("DVN_SEEDS").expect("DVN_SEEDS"));
    for target in ["show", "diff"] {
        fs::create_dir_all(to.join(target)).unwrap()
    }
    for (name, bytes) in formats() {
        fs::write(to.join("show").join(name), &bytes).unwrap();
        let len = u32::try_from(bytes.len()).unwrap().to_le_bytes();
        let pair = [&len[..], &bytes, &bytes].concat();
        fs::write(to.join("diff").join(name), pair).unwrap()
    }
}
/// Read the damaged files of these numbers, alone and beside the whole file.
fn read(name: &str, whole: &[u8], cases: Range<u64>) {
    let s = Sandbox::new();
    let (old, new) = (s.0.join(format!("whole-{name}")), s.0.join(name));
    fs::write(&old, whole).unwrap();
    let limits = || Limits::with_threads(2);
    for case in cases {
        let mut x = Random(0x5eed_0000 + case * 2 + 1);
        fs::write(&new, damage(whole, &mut x)).unwrap();
        let what = format!("{name}, case {case}");
        let mut show = ShowOptions::default();
        show.json = true;
        show.limit = Some(30);
        let shown = || answer(&what, |out| show_file(&new, limits(), &show, out).is_ok());
        assert!(shown() == shown(), "{what}: two answers");
        let mut plain = DiffOptions::default();
        plain.json = true;
        plain.limit = Some(30);
        let mut keyed = DiffOptions::default();
        keyed.json = true;
        keyed.limit = Some(30);
        keyed.key = vec!["1".into()];
        keyed.tolerance = Some(0.5);
        for (opts, files) in [
            (&plain, [&old, &new]),
            (&plain, [&new, &old]),
            (&plain, [&new, &new]),
            (&keyed, [&old, &new]),
            (&keyed, [&new, &old]),
        ] {
            let compared = || {
                answer(&what, |out| {
                    diff_files(files[0], files[1], limits(), opts, out).is_ok()
                })
            };
            assert!(compared() == compared(), "{what}: two answers");
        }
    }
}
/// Commit damaged files as versions of the same names, and get every version back.
fn store(name: &str, whole: &[u8], cases: Range<u64>) {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("data")).unwrap();
    let mut versions = Vec::new();
    for round in 0..3 {
        let files: Vec<Vec<u8>> = cases
            .clone()
            .map(|case| damage(whole, &mut Random(0xface_0000 + (case * 3 + round) * 2 + 1)))
            .collect();
        for (n, file) in files.iter().enumerate() {
            fs::write(s.0.join(format!("data/{n}-{name}")), file).unwrap();
        }
        if round == 0 {
            s.ok(&["add", "data"]);
        }
        s.ok(&["commit", "-a", "-m", "damaged"]);
        versions.push(files);
    }
    s.ok(&["verify"]);
    for (rev, files) in ["HEAD~2", "HEAD~1", "HEAD"].iter().zip(&versions) {
        s.ok(&["checkout", "--force", rev, "--", "."]);
        for (n, file) in files.iter().enumerate() {
            let back = fs::read(s.0.join(format!("data/{n}-{name}"))).unwrap();
            assert!(back == *file, "{name}, {rev}, file {n} came back changed");
        }
    }
}
fn all(cases: Range<u64>, stored: Range<u64>) {
    let formats = formats();
    std::thread::scope(|scope| {
        for (name, whole) in &formats {
            let (cases, stored) = (cases.clone(), stored.clone());
            scope.spawn(move || {
                // A whole file is read without a refusal, or the cases below show little.
                let s = Sandbox::new();
                fs::write(s.0.join(name), whole).unwrap();
                let rows = s.ok(&["show", "--json", "--limit", "1", name]);
                assert!(rows.contains("\"columns\":[{"), "{name}: {rows}");
                read(name, whole, cases);
                store(name, whole, stored);
            });
        }
    });
}

#[test]
fn damaged_files_break_nothing() {
    all(0..150, 0..40);
}
/// Other cases, from DVN_DAMAGED=FROM-TO.
#[test]
#[ignore = "takes long"]
fn more_damaged_files_break_nothing() {
    let range = std::env::var("DVN_DAMAGED").unwrap_or("1000-2000".into());
    let (from, to) = range.split_once('-').expect("DVN_DAMAGED=FROM-TO");
    let (from, to): (u64, u64) = (from.parse().unwrap(), to.parse().unwrap());
    all(from..to, from..from + (to - from) / 10);
}
