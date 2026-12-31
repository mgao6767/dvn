mod comparison;
mod decode;

use super::super::{
    layout::tests::put,
    sas::tests::{ROW, SAMPLE, Sample},
};

use super::reader::Reader;
use super::*;

use crate::{format::Id, table::test_data};

const SIZE: usize = 2048;

const PIECE: u64 = 700;

/// Bytes in pieces, and which of them were read.
struct Mem<'a>(&'a [u8], Vec<bool>);

impl Text for Mem<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let piece = at / PIECE;
        let stop = ((piece + 1) * PIECE).min(end) as usize;
        self.1[piece as usize] = true;
        Ok(&self.0[at as usize..stop])
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        test_data::piece(self.0, at, PIECE)
    }
}

fn mem(file: &[u8]) -> Mem<'_> {
    Mem(file, vec![false; file.len() / PIECE as usize + 1])
}

#[test]
fn a_short_header_or_io_error_is_not_a_format_refusal() {
    struct Partial(bool);
    impl Text for Partial {
        fn after(&mut self, at: u64, _: u64) -> Result<&[u8]> {
            match at {
                0 => Ok(b"abc"),
                3 if self.0 => Err(crate::bad("read failed")),
                3 => Ok(&[]),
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
    for (fail, reason) in [(false, "read outside a file"), (true, "read failed")] {
        let error = Laid::read(&mut Partial(fail), 4096).err().unwrap();
        assert_eq!(error.to_string(), reason);
    }
    assert!(Laid::read(&mut mem(&[0; 4096]), 4096).unwrap().is_err());
}

/// Bytes until one is repeated at least `least` times, and that run.
fn split(d: &[u8], least: usize) -> (&[u8], &[u8]) {
    let mut at = 0;
    while at < d.len() {
        let run = d[at..].iter().take_while(|b| **b == d[at]).count();
        if run >= least {
            return (&d[..at], &d[at..at + run]);
        }
        at += run
    }
    (d, &[])
}

fn pack_runs(mut d: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while !d.is_empty() {
        let (mut plain, mut run) = split(d, 3);
        d = &d[plain.len() + run.len()..];
        while !plain.is_empty() {
            let (head, n) = match plain.len() {
                n @ 1..=16 => (vec![(0x80 + n - 1) as u8], n),
                n @ 17..=32 => (vec![(0x90 + n - 17) as u8], n),
                n @ 33..=48 => (vec![(0xa0 + n - 33) as u8], n),
                n @ 49..=64 => (vec![(0xb0 + n - 49) as u8], n),
                n => {
                    let n = n.min(16_447);
                    (vec![((n - 64) >> 8) as u8, (n - 64) as u8], n)
                }
            };
            out.extend(head);
            out.extend(&plain[..n]);
            plain = &plain[n..]
        }
        while !run.is_empty() {
            let (byte, n) = (run[0], run.len());
            let short = match byte {
                b'@' => Some((13, 5)),
                b' ' => Some((14, 6)),
                0 => Some((15, 7)),
                _ => None,
            };
            let n = match short {
                Some((command, _)) if n <= 17 => {
                    out.push((command << 4 | (n - 2)) as u8);
                    n
                }
                Some((_, command)) => {
                    let n = n.min(4112);
                    out.extend([(command << 4 | (n - 17) >> 8) as u8, (n - 17) as u8]);
                    n
                }
                // A single byte that is left over.
                None if n < 3 => {
                    out.push((0x80 + n - 1) as u8);
                    out.extend(&run[..n]);
                    n
                }
                None if n <= 18 => {
                    out.extend([(0xc0 + n - 3) as u8, byte]);
                    n
                }
                None => {
                    let n = n.min(4113);
                    out.extend([(4 << 4 | (n - 18) >> 8) as u8, (n - 18) as u8, byte]);
                    n
                }
            };
            run = &run[n..];
            // The commands for these bytes take two at least.
            if let ([byte], Some(_)) = (run, short) {
                out.extend([0x80, *byte]);
                run = &[]
            }
        }
    }
    out
}

fn pack_ross(d: &[u8]) -> Vec<u8> {
    let (mut items, mut at) = (Vec::<(bool, Vec<u8>)>::new(), 0);
    while at < d.len() {
        let run = d[at..].iter().take_while(|b| **b == d[at]).count();
        if run >= 3 {
            let n = run.min(4114);
            items.push((
                true,
                match n {
                    ..=18 => vec![(n - 3) as u8, d[at]],
                    _ => vec![0x10 | ((n - 19) & 15) as u8, ((n - 19) >> 4) as u8, d[at]],
                },
            ));
            at += n;
            continue;
        }
        // The longest copy of what stands before, which must not reach here.
        let copy = (3..=at.min(4098))
            .map(|back| {
                let old = &d[at - back..at];
                let same = old.iter().zip(&d[at..]).take_while(|(a, b)| a == b);
                (same.take(271).count(), back)
            })
            .max_by_key(|&(n, back)| (n, std::cmp::Reverse(back)));
        match copy {
            Some((n @ 3.., back)) => {
                let far = back - 3;
                let (low, high) = ((far & 15) as u8, (far >> 4) as u8);
                items.push((
                    true,
                    match n {
                        ..=15 => vec![(n as u8) << 4 | low, high],
                        _ => vec![0x20 | low, high, (n - 16) as u8],
                    },
                ));
                at += n
            }
            _ => {
                items.push((false, vec![d[at]]));
                at += 1
            }
        }
    }
    let mut out = Vec::new();
    for group in items.chunks(16) {
        let bits = group.iter().enumerate();
        let bits = bits.fold(0u16, |b, (n, (command, _))| {
            b | u16::from(*command) << (15 - n)
        });
        out.extend(bits.to_be_bytes());
        group.iter().for_each(|(_, d)| out.extend(d))
    }
    out
}

fn unpacked(scheme: Scheme, d: &[u8], len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; len];
    let mut out = Row {
        bytes: &mut bytes,
        at: 0,
    };
    match scheme {
        Scheme::Runs => runs(d, &mut out)?,
        Scheme::Ross => ross(d, &mut out)?,
    }
    (out.at == len).then_some(bytes)
}

/// Which rows are stored as they are.
type Plainly = fn(usize) -> bool;

/// A compressed file with these rows. Pages are filled as far as they go, so a row that
/// takes another length moves all rows behind it.
fn file(s: &Sample, rows: &[[u8; ROW]], plainly: Plainly) -> Vec<u8> {
    let (big, int, lead) = (s.big, s.int(), s.lead());
    let s = Sample {
        rows: rows.len() as u64,
        ..*s
    };
    let pack = match s.mark {
        b"SASYZCRL" => pack_runs,
        _ => pack_ross,
    };
    let mut items: Vec<(u8, Vec<u8>)> = s.subs().into_iter().map(|d| (0, d)).collect();
    items.extend(rows.iter().enumerate().map(|(n, row)| {
        let packed = pack(row);
        match plainly(n) || packed.len() >= ROW {
            true => (0, row.to_vec()),
            false => (4, packed),
        }
    }));
    let mut pages: Vec<Vec<u8>> = Vec::new();
    let page = |kind: u64, items: &[(u8, Vec<u8>)]| {
        let mut d = vec![0; SIZE];
        put(&mut d, big, lead - 8, kind, 2);
        put(&mut d, big, lead - 6, items.len() as u64 + 1, 2);
        put(&mut d, big, lead - 4, items.len() as u64 + 1, 2);
        let mut end = SIZE;
        for (n, (packed, item)) in items.iter().enumerate() {
            end -= item.len();
            if *packed == 0 {
                end = end / 8 * 8
            }
            d[end..end + item.len()].copy_from_slice(item);
            let at = lead + 3 * int * n;
            put(&mut d, big, at, end as u64, int);
            put(&mut d, big, at + int, item.len() as u64, int);
            (d[at + 2 * int], d[at + 2 * int + 1]) = (*packed, 1);
        }
        // The room that is left.
        let at = lead + 3 * int * items.len();
        let free = at + 3 * int;
        put(&mut d, big, at, free as u64, int);
        put(&mut d, big, at + int, (end - free) as u64, int);
        (d[at + 2 * int], d[at + 2 * int + 1]) = (1, 1);
        d
    };
    let mut rest = &items[..];
    while !rest.is_empty() {
        let mut room = SIZE - lead - 3 * int;
        let fits = rest.iter().take_while(|(_, item)| {
            let need = item.len() + 7 + 3 * int;
            let fits = need <= room;
            room = room.saturating_sub(need);
            fits
        });
        let n = fits.count();
        pages.push(page(0, &rest[..n]));
        rest = &rest[n..];
        // An index, as SAS has it between the other pages.
        if pages.len() % 4 == 2 {
            let mut index = vec![0xa5; SIZE];
            put(&mut index, big, lead - 8, 0x9000, 2);
            pages.push(index)
        }
    }
    if s.amended {
        pages.push(page(0x400, &[(0, s.sign(-3, 80))]))
    }
    let shift = if s.wide { 4 } else { 0 };
    let mut out = vec![0; 1024];
    out[12..16].copy_from_slice(&[0xc2, 0xea, 0x81, 0x60]);
    out[32] = if s.wide { 0x33 } else { 0x22 };
    out[35] = out[32];
    out[37] = u8::from(!big);
    put(&mut out, big, 196 + shift, 1024, 4);
    put(&mut out, big, 200 + shift, SIZE as u64, 4);
    put(&mut out, big, 204 + shift, pages.len() as u64, int);
    out.extend(pages.concat());
    out
}

fn open(file: &[u8]) -> std::result::Result<Laid, &'static str> {
    Laid::open(file.len() as u64, |out, at| {
        out.copy_from_slice(&file[at as usize..][..out.len()]);
        Ok(())
    })
}

fn packed(file: &[u8]) -> Packed {
    match open(file).unwrap() {
        Laid::Packed(packed) => packed,
        Laid::Plain(_) => panic!("not compressed"),
    }
}

/// What `diff` says, and which pieces of the files it read.
#[allow(clippy::type_complexity)]
fn told(
    a: &[u8],
    b: &[u8],
    ranges: &[Span],
    limit: usize,
    most: u64,
) -> std::result::Result<(String, String, [Vec<bool>; 2]), &'static str> {
    let (old, new) = (open(a)?, open(b)?);
    let (mut x, mut y) = (mem(a), mem(b));
    let count = |which: bool, packed: &Packed, pages: &[Range<u64>]| {
        let mut text = mem(if which { b } else { a });
        let count = |pages: &Range<u64>| packed.count(&mut text, pages.clone());
        pages.iter().map(count).collect()
    };
    let (done, line, out) = crate::report::tests::told(limit as u64, 120, |report| {
        let (old, new) = ((&old, &mut x), (&new, &mut y));
        describe(old, new, ranges, (1 << 20, most, None), &count, report).unwrap()
    });
    assert!(done.is_ok() || (line.is_empty() && out.is_empty()));
    done.map(|()| (line, out, [x.1, y.1]))
}

/// The stretches between equal blocks of 64 bytes at the same places.
fn ranges(a: &[u8], b: &[u8]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let both = a.len().min(b.len());
    for at in (0..both).step_by(64) {
        let end = (at + 64).min(both);
        if a[at..end] != b[at..end] {
            match out.last_mut() {
                Some(last) if last.0.end == at as u64 => {
                    (last.0.end, last.1.end) = (end as u64, end as u64)
                }
                _ => out.push((at as u64..end as u64, at as u64..end as u64)),
            }
        }
    }
    if a.len() != b.len() {
        out.push((both as u64..a.len() as u64, both as u64..b.len() as u64))
    }
    out
}

fn all_kinds() -> impl Iterator<Item = Sample> {
    (0..16).map(|bits| Sample {
        big: bits & 1 != 0,
        wide: bits & 2 != 0,
        mark: if bits & 4 != 0 {
            b"SASYZCRL"
        } else {
            b"SASYZCR2"
        },
        amended: bits & 8 != 0,
        ..SAMPLE
    })
}

const MIXED: Plainly = |n| n % 7 == 3;
