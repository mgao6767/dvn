mod alignment;
mod fields;

use super::*;
use super::{align::split, delimited::open};
use super::{print::changed, walk::search};
use crate::{
    DiffOptions,
    list::{Kept, Pick},
};
use crate::{
    diff::{Hashed, align},
    parallel::Spare,
    report,
    table::show::{Cell, VALUE},
};

use crate::format::id;

/// A version in memory, cut into pieces at the given places.
struct Mem {
    bytes: Vec<u8>,
    cuts: Vec<usize>,
    ids: Vec<Id>,
}

impl Mem {
    fn new(bytes: &[u8], cut: impl Fn(&[u8], usize) -> bool) -> Self {
        let mut cuts = vec![0];
        for at in 1..bytes.len() {
            if cut(bytes, at) {
                cuts.push(at)
            }
        }
        cuts.push(bytes.len());
        cuts.dedup();
        let ids = cuts
            .windows(2)
            .map(|w| id(b'B', &bytes[w[0]..w[1]]))
            .collect();
        Self {
            bytes: bytes.to_vec(),
            cuts,
            ids,
        }
    }
    fn index(&self, at: u64) -> usize {
        self.cuts.partition_point(|&c| c as u64 <= at) - 1
    }
}

impl Text for Mem {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let stop = self.cuts[self.index(at) + 1].min(end as usize);
        Ok(&self.bytes[at as usize..stop])
    }
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
        let from = self.cuts[self.index(at - 1)].max(begin as usize);
        Ok(&self.bytes[from..at as usize])
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let n = self.index(at);
        (
            self.ids[n],
            at - self.cuts[n] as u64,
            self.cuts[n + 1] as u64 - at,
        )
    }
}

#[test]
fn a_range_keeps_its_prefix_and_reports_short_reads() {
    struct Pieces {
        fail: bool,
    }
    impl Text for Pieces {
        fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
            match (at, end) {
                (10, 14) => Ok(b"ab"),
                (12, 14) if self.fail => Err(crate::bad("read failed")),
                (12, 14) => Ok(&[]),
                _ => unreachable!(),
            }
        }
        fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
            unreachable!()
        }
        fn piece(&self, _: u64) -> (Id, u64, u64) {
            unreachable!()
        }
    }

    let mut text = Pieces { fail: false };
    let mut into = b"first".to_vec();
    assert!(text.append_range(10..10, &mut into).unwrap());
    assert!(!text.append_range(10..14, &mut into).unwrap());
    assert_eq!(into, b"firstab");
    assert!(read(&mut text, 10..14, &mut into).is_err());
    assert_eq!(into, b"ab");
    text.fail = true;
    assert!(text.append_range(10..14, &mut into).is_err());
    assert_eq!(into, b"abab");
}

/// Stop on a second request so a regression fails instead of hanging.
#[derive(Default)]
struct Missing {
    named: std::cell::Cell<bool>,
    read: bool,
}

impl Missing {
    fn empty(&mut self) -> Result<&[u8]> {
        assert!(!self.read, "requested the same missing bytes twice");
        self.read = true;
        Ok(&[])
    }
}

impl Text for Missing {
    fn after(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        self.empty()
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        self.empty()
    }
    fn piece(&self, _: u64) -> (Id, u64, u64) {
        assert!(!self.named.replace(true), "asked for the same piece twice");
        ([0; 32], 0, 0)
    }
}

#[test]
fn missing_bytes_stop_forward_and_backward_scans() {
    assert!(records::line_end(&mut Missing::default(), 0, 1, &FRAME).is_err());
    assert!(records::line_start(&mut Missing::default(), 1, 0, &FRAME).is_err());
    assert!(records::inside(&mut Missing::default(), 0..1).is_err());
    let (mut a, mut b) = (Missing::default(), Missing::default());
    assert!(multiline(&mut a, &mut b, (1, 1), &[(0..1, 0..1)]).is_err());
}

#[test]
fn missing_bytes_stop_alignment() {
    let mut lines = Window::default();
    assert!(lines.fill(&mut Missing::default(), (0, 1), 1, 1).is_err());
    let (mut a, mut b) = (Missing::default(), Missing::default());
    assert!(lead(&mut a, &mut b, 0..1, 0..1).is_err());
    let (mut a, mut b) = (Missing::default(), Missing::default());
    let around = Around {
        floor: None,
        ceiling: None,
        size: 1,
    };
    assert!(super::align::shared_end(&mut a, &mut b, &(0..1, 0..1), around, &FRAME).is_err());
}

/// Pieces of a fixed length, which an insertion shifts.
fn blocks(_: &[u8], at: usize) -> bool {
    at.is_multiple_of(37)
}

#[test]
fn a_change_inside_a_record_is_found_at_every_chunk_boundary() {
    // The changed line closes one field and opens another. It has an even
    // number of quotes and looks like a complete row on its own.
    let before = "id,note,n,other\n1,\"a\"\"b\nold\",";
    let after = ",\"new\nlast\"\n2,x,7,y\n";
    for (was, now) in [("5", "6"), ("", "5"), ("5", "")] {
        let a = format!("{before}{was}{after}");
        let b = format!("{before}{now}{after}");
        let sizes = (a.len() as u64, b.len() as u64);
        let start = before.len() as u64;
        let x = start..start + was.len() as u64;
        let y = start..start + now.len() as u64;
        for width in 1..=a.len() {
            let cut = |_: &[u8], at: usize| at.is_multiple_of(width);
            let mut old = Mem::new(a.as_bytes(), cut);
            let mut new = Mem::new(b.as_bytes(), cut);
            let spans = [(x.clone(), y.clone())];
            assert!(
                multiline(&mut old, &mut new, sizes, &spans).unwrap(),
                "{width}"
            );
        }
    }
}

/// Pieces that end where the content says, so they survive an insertion.
fn content_cut(bytes: &[u8], at: usize) -> bool {
    at >= 3 && mix(&bytes[at - 3..at]).is_multiple_of(29)
}

const SMALL: Frame = Frame {
    first: 64,
    near: 128,
    most: 1024,
    lines: 24,
    stride: 600,
    needle: 80,
    reach: 300,
};

/// Pieces of a few lines each, as chunks are next to rows.
fn wide_cut(bytes: &[u8], at: usize) -> bool {
    at >= 3 && mix(&bytes[at - 3..at]).is_multiple_of(211)
}

type Cut = fn(&[u8], usize) -> bool;

type Found = Vec<(Range<u64>, Range<u64>)>;

/// The contract: what lies between the rows is equal, and every row is whole lines.
fn check(old: &[u8], new: &[u8], found: &Found) {
    let (mut p, mut q) = (0, 0);
    let lines = |bytes: &[u8], r: &Range<u64>| {
        let (start, end) = (r.start as usize, r.end as usize);
        // Where a side has no row, the place may be the end of a file that has no
        // line break there.
        let nothing = start == end && end == bytes.len();
        assert!(
            start == 0 || nothing || bytes[start - 1] == b'\n',
            "starts within a line"
        );
        assert!(
            end == bytes.len() || end == start || bytes[end - 1] == b'\n',
            "ends within a line"
        );
        assert!(bytes[start..end].iter().filter(|&&b| b == b'\n').count() <= 1);
    };
    for (x, y) in found {
        assert!(x.start >= p && y.start >= q, "out of order");
        assert!(
            old[p as usize..x.start as usize] == new[q as usize..y.start as usize],
            "a difference was left out before {x:?} {y:?}"
        );
        lines(old, x);
        lines(new, y);
        assert!(!x.is_empty() || !y.is_empty());
        (p, q) = (x.end, y.end);
    }
    assert!(
        old[p as usize..] == new[q as usize..],
        "a difference was left out at the end"
    );
}

/// Cut a range where that is easy, and what is left by looking at all of it.
fn cuts(a: &mut Mem, b: &mut Mem, job: Job, comma: Option<u8>, frame: &Frame) -> Vec<Job> {
    let mut jobs = Vec::new();
    let rest = split(a, b, job, comma, None, frame, |job| {
        jobs.push(job);
        Ok(())
    });
    if let Some(rest) = rest.unwrap() {
        let (cuts, _) = search(a, b, &rest, (comma, None), frame).unwrap();
        jobs.extend(guided(rest, cuts))
    }
    jobs
}

/// Run the jobs one after another. None if a line reached from one into the next.
fn run(a: &mut Mem, b: &mut Mem, jobs: Vec<Job>, frame: &Frame) -> Option<Option<Found>> {
    let mut found = Found::new();
    let mut stuck = false;
    for job in jobs {
        let (old, new) = (a.bytes.clone(), b.bytes.clone());
        let end = walk(
            a,
            b,
            job,
            Some(b','),
            None,
            (frame, &[], &Spare::default()),
            &mut |row| {
                assert_eq!(row.was, &old[row.old.start as usize..row.old.end as usize]);
                assert_eq!(row.now, &new[row.new.start as usize..row.new.end as usize]);
                found.push((row.old, row.new))
            },
        )
        .unwrap();
        match end {
            Walk::Done => {}
            Walk::NotText => return Some(None),
            Walk::Stuck => stuck = true,
            Walk::Open | Walk::Lost(..) => unreachable!("only rows compared by name"),
        }
    }
    (!stuck).then_some(Some(found))
}

/// Compare two versions as one range of whole lines, or cut into parts.
fn compare(old: &[u8], new: &[u8], cut: Cut, frame: &Frame, parts: bool) -> Option<Found> {
    let (mut a, mut b) = (Mem::new(old, cut), Mem::new(new, cut));
    let size = old.len() as u64;
    let span = (0..size, 0..new.len() as u64);
    let whole = Around {
        floor: None,
        ceiling: None,
        size,
    };
    let mut jobs = vec![(span.clone(), whole)];
    if parts {
        jobs = cuts(&mut a, &mut b, (span, whole), Some(b','), frame);
        // The parts follow each other and cover both versions.
        let ends = jobs.iter().fold((0, 0), |at, ((x, y), around)| {
            assert_eq!((x.start, y.start), at);
            assert_eq!(*around, whole);
            (x.end, y.end)
        });
        assert_eq!(ends, (size, new.len() as u64));
    }
    let found = run(&mut a, &mut b, jobs, frame).expect("whole lines cannot be stuck")?;
    check(old, new, &found);
    Some(found)
}

thread_local! {
    /// How often the way through the chunks took each of its two routes.
    static ROUTES: std::cell::Cell<[u32; 2]> = const { std::cell::Cell::new([0; 2]) };
}

/// Compare two versions the way a repository does: where the pieces differ, each
/// range on its own, and all of them widened beforehand if that fails.
fn route(old: &[u8], new: &[u8], cut: Cut, frame: &Frame) -> Option<Found> {
    let (mut a, mut b) = (Mem::new(old, cut), Mem::new(new, cut));
    let items = |m: &Mem| -> Vec<(Id, usize)> {
        let lengths = m.cuts.windows(2).map(|w| w[1] - w[0]);
        m.ids.iter().copied().zip(lengths).collect()
    };
    let size = old.len() as u64;
    let ranges: Vec<Span> = crate::diff::gaps(&items(&a), &items(&b))
        .into_iter()
        .map(|(x, y)| {
            let at = |m: &Mem, n: usize| m.cuts[n] as u64;
            (
                at(&a, x.start)..at(&a, x.end),
                at(&b, y.start)..at(&b, y.end),
            )
        })
        .collect();
    for settled in [false, true] {
        let ranges = match settled {
            true => settle(&mut a, &ranges, size, frame).unwrap()?,
            false => ranges.clone(),
        };
        let mut jobs = Vec::new();
        let mut next = 0;
        loop {
            let ranges = (&ranges[..], next, size);
            let mut push = |job| {
                jobs.push(job);
                Ok(())
            };
            let rest = plan(
                &mut a,
                &mut b,
                ranges,
                settled,
                Some(b','),
                None,
                frame,
                &mut push,
            );
            let Some((after, job)) = rest.unwrap() else {
                break;
            };
            jobs.push(job);
            next = after
        }
        if let Some(found) = run(&mut a, &mut b, jobs, frame) {
            ROUTES.set({
                let mut routes = ROUTES.get();
                routes[usize::from(settled)] += 1;
                routes
            });
            let found = found?;
            check(old, new, &found);
            return Some(found);
        }
        assert!(!settled, "ranges of whole lines cannot be stuck");
    }
    unreachable!()
}

fn both(old: &[u8], new: &[u8]) -> Found {
    let found = compare(old, new, content_cut, &SMALL, false).unwrap();
    let cuts: [Cut; 3] = [blocks, content_cut, wide_cut];
    for cut in cuts {
        for frame in [&SMALL, &FRAME] {
            // The smallest report is not promised, the same contract is.
            compare(old, new, cut, frame, false).unwrap();
            compare(old, new, cut, frame, true).unwrap();
            route(old, new, cut, frame).unwrap();
        }
    }
    // Neither cutting the range into parts nor going by the pieces loses a row.
    let parts = compare(old, new, content_cut, &SMALL, true).unwrap();
    assert!(parts.len() >= found.len().min(1));
    found
}

fn table(rows: usize) -> Vec<Vec<u8>> {
    (0..rows)
        .map(|i| format!("{i},name{},{}\n", i * 7 % 13, i * 31 % 1000).into_bytes())
        .collect()
}
