//! Read the header and dictionary in file order. Only then can we interpret
//! the extensions that refer to variables by their short names.
mod layout;

use super::{
    super::{
        layout::{COLUMNS, Kind, uint},
        r_stream::{Step, Stop},
    },
    CUT, DAMAGED, Feed, LONG, MOST, Table, Walk, blocks, starts,
};
use crate::rows::Text;

const HEADER: usize = 176;

struct Header {
    big: bool,
    packing: i32,
    bias: f64,
    cases: i32,
}

impl Header {
    fn read<T: Text>(feed: &mut Feed<T>) -> Step<Self> {
        let mut head = [0; HEADER];
        if !feed.fill(0, &mut head)? || !starts(&head) {
            return Err(Stop::Why("not an SPSS file"));
        }
        let big = match (
            head[64..68].try_into().map(u32::from_le_bytes),
            &head[64..68],
        ) {
            (Ok(2 | 3), _) => false,
            (_, [0, 0, 0, 2 | 3]) => true,
            _ => return Err(Stop::Why(DAMAGED)),
        };
        let int = |at: usize| uint(big, &head, at, 4).unwrap_or(0) as u32 as i32;
        let (packing, cases) = (int(72), int(80));
        if !(0..=2).contains(&packing) || (packing == 2) != head.starts_with(b"$FL3") {
            return Err(Stop::Why(
                "its rows are packed in a way that dvn does not know",
            ));
        }
        let bias = f64::from_bits(uint(big, &head, 84, 8).unwrap_or(0));
        Ok(Self {
            big,
            packing,
            bias,
            cases,
        })
    }

    /// Bound the row count using the unpacked command stream for a zsav.
    fn rows(&self, cells: usize, bytes: u64) -> Step<Option<u64>> {
        // Even packed, each cell needs at least one command byte.
        let least = cells as u64 * if self.packing == 0 { 8 } else { 1 };
        let most = bytes / least;
        match u64::try_from(self.cases) {
            Ok(n) if n > most => Err(Stop::Why(CUT)),
            Ok(n) => Ok(Some(n)),
            Err(_) if self.packing == 0 => Ok(Some(most)),
            Err(_) => Ok(None),
        }
    }
}

/// A variable as the dictionary first names it.
struct Var {
    /// Its name of 8 bytes at most, which later records refer to.
    short: [u8; 8],
    /// The first of its cells in a row.
    cell: usize,
    /// Bytes of a text. 0 for a number.
    width: usize,
    kind: Kind,
}

/// What a number is, by the format that SPSS prints it in.
fn kind(print: i32) -> Kind {
    match (print >> 16) & 0xff {
        20 | 23 | 24 | 28 | 29 | 30 | 38 | 39 => Kind::Date,
        22 | 41 => Kind::DateTime,
        21 | 25 | 40 => Kind::Time,
        _ => Kind::Double,
    }
}

#[derive(Default)]
struct Dictionary {
    vars: Vec<Var>,
    cells: usize,
    names: Vec<u8>,
    long: Vec<u8>,
}

impl Dictionary {
    fn variable<T: Text>(&mut self, walk: &mut Walk<'_, T>) -> Step<()> {
        let kind_of = walk.int()?;
        let (labelled, missing) = (walk.int()?, walk.int()?);
        let (print, _write) = (walk.int()?, walk.int()?);
        let mut name = [0; 8];
        walk.take(&mut name)?;
        if labelled != 0 {
            let len = walk.count()?;
            walk.skip(len.next_multiple_of(4))?
        }
        if missing.unsigned_abs() > 3 {
            return Err(Stop::Why(DAMAGED));
        }
        walk.skip(8 * u64::from(missing.unsigned_abs()))?;
        self.cells += 1;
        match kind_of {
            // One more cell of the text before it.
            -1 if self.vars.last().is_some_and(|v| v.width > 0) => {}
            0..=255 => self.vars.push(Var {
                short: name,
                cell: self.cells - 1,
                width: kind_of as usize,
                kind: match kind_of {
                    0 => kind(print),
                    _ => Kind::Text,
                },
            }),
            _ => return Err(Stop::Why(DAMAGED)),
        }
        if self.vars.len() > COLUMNS || self.cells as u64 * 8 > MOST {
            return Err(Stop::Why(LONG));
        }
        Ok(())
    }

    fn extension<T: Text>(&mut self, walk: &mut Walk<'_, T>) -> Step<()> {
        let subtype = walk.int()?;
        let (size, count) = (walk.count()?, walk.count()?);
        let len = size.checked_mul(count).ok_or(Stop::Why(DAMAGED))?;
        match subtype {
            13 => self.names = walk.bytes(len)?,
            14 => self.long = walk.bytes(len)?,
            // How many rows there are.
            16 => {
                walk.counts = false;
                walk.skip(len)?;
                walk.counts = true
            }
            _ => walk.skip(len)?,
        }
        Ok(())
    }

    fn read<T: Text>(walk: &mut Walk<'_, T>) -> Step<Self> {
        let mut dictionary = Self::default();
        loop {
            match walk.int()? {
                2 => dictionary.variable(walk)?,
                // Labels of values, and the variables that they are for.
                3 => {
                    for _ in 0..walk.count()? {
                        let mut start = [0; 9];
                        walk.take(&mut start)?;
                        let label = u64::from(start[8]);
                        walk.skip((label + 1).next_multiple_of(8) - 1)?
                    }
                }
                4 => {
                    let count = walk.count()?;
                    walk.skip(4 * count)?
                }
                // Lines of a document.
                6 => {
                    let lines = walk.count()?;
                    walk.skip(80 * lines)?
                }
                7 => dictionary.extension(walk)?,
                999 => {
                    walk.int()?;
                    return Ok(dictionary);
                }
                _ => return Err(Stop::Why(DAMAGED)),
            }
        }
    }
}

impl Table {
    /// Read the dictionary. The feed then gives the rows.
    pub(super) fn read<T: Text>(feed: &mut Feed<T>) -> Step<Self> {
        let header = Header::read(feed)?;
        let big = header.big;
        let mut walk = Walk {
            feed,
            at: HEADER as u64,
            big,
            digest: blake3::Hasher::new(),
            counts: true,
        };
        let dictionary = Dictionary::read(&mut walk)?;
        let (data, digest) = (walk.at, *walk.digest.finalize().as_bytes());
        let cells = dictionary.cells;
        let row = dictionary.row()?;
        if header.packing == 2 {
            feed.blocks = blocks(feed, data, feed.end, big)?;
            // The feed now holds bytes from blocks instead of the file.
            feed.held.clear();
            let last = feed.blocks.last();
            feed.end = last.map_or(data, |b| b.at + b.len)
        }
        let rows = header.rows(cells, feed.end - data)?;
        Ok(Self {
            big,
            bias: header.bias,
            packed: header.packing != 0,
            data,
            cells,
            rows,
            columns: row.columns,
            width: row.width,
            pieces: row.pieces,
            digest,
        })
    }
}
