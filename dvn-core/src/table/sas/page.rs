use super::{
    super::{
        layout::{Answer, COLUMNS, COMPRESSED, CUT, Column, HEADER, Head, Kind, named, uint},
        packed::Scheme,
    },
    Frame, MAGIC, NAME, Table,
};

/// How a file writes its numbers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::table) struct Numbers {
    pub big: bool,
    /// Bytes of a length or offset: 4 or 8.
    pub int: usize,
}

impl Numbers {
    pub fn short(self, d: &[u8], at: usize) -> Answer<u16> {
        uint(self.big, d, at, 2).map(|n| n as u16).ok_or(CUT)
    }
    pub fn int(self, d: &[u8], at: usize) -> Answer<u64> {
        uint(self.big, d, at, self.int).ok_or(CUT)
    }
    /// What the first bytes of a subheader say it is. Short signatures are long ones
    /// without the upper half.
    fn sign(self, d: &[u8]) -> Answer<i64> {
        let sign = self.int(d, 0)?;
        Ok(match self.int {
            4 => i64::from(sign as u32 as i32),
            _ => sign as i64,
        })
    }
    /// Whether a subheader describes the table. On the page that ends the description,
    /// only this tells it from a row that was stored as it is.
    pub fn describes(self, d: &[u8]) -> bool {
        self.sign(d).is_ok_and(|sign| {
            matches!(sign, -4..=-1 | -1024 | -1026)
                || has(sign, 0xf7f7_f7f7)
                || has(sign, 0xf6f6_f6f6)
        })
    }
    /// Bytes of a page before its pointers, and of a pointer.
    pub fn lead(self) -> usize {
        if self.int == 8 { 40 } else { 24 }
    }
    pub fn step(self) -> usize {
        3 * self.int
    }
}
pub(super) fn has(sign: i64, half: u32) -> bool {
    sign as u32 == half || (sign >> 32) as u32 == half
}

/// Text by the number of its block, and its offset and length there.
pub(super) type Text = [u16; 3];

impl Table {
    /// Take in the subheader `d`. Of an amendment only text is of use: what refers to it
    /// is changed where it was.
    pub(super) fn add(&mut self, n: Numbers, d: &[u8], amends: bool) -> Answer<()> {
        let int = n.int;
        if d.len() < int {
            return Ok(());
        }
        let sign = n.sign(d)?;
        let has = |half| has(sign, half);
        // Column names and places each end with 12 bytes that belong to no column.
        let list = d.len().saturating_sub(2 * int + 12);
        if amends && sign != -3 {
            return Ok(());
        }
        if has(0xf7f7_f7f7) {
            self.row = n.int(d, 5 * int)?;
            // This count includes deleted rows, which keep their place in the file.
            self.rows = n.int(d, 6 * int)?;
            self.deleted = n.int(d, 7 * int)?;
        } else if has(0xf6f6_f6f6) {
            self.count = n.int(d, int)?;
        } else if sign == -3 {
            let marked = |mark: &[u8; 8]| d[..d.len().min(200)].windows(8).any(|w| w == mark);
            let scheme = match self.blocks.is_empty() {
                true if marked(b"SASYZCRL") => Some(Scheme::Runs),
                true if marked(b"SASYZCR2") => Some(Scheme::Ross),
                _ => None,
            };
            if scheme.is_some() {
                self.packed.as_mut().ok_or(COMPRESSED)?.scheme = scheme
            }
            // Pointers to the same bytes over and over must not fill the memory.
            if self.words.len() + d.len() > HEADER as usize {
                return Err(CUT);
            }
            let start = self.words.len();
            self.words.extend_from_slice(&d[int..]);
            self.blocks.push((start, self.words.len()));
        } else if sign == -1 {
            for at in (0..list / 8).map(|i| int + 8 + 8 * i) {
                self.names
                    .push([n.short(d, at)?, n.short(d, at + 2)?, n.short(d, at + 4)?]);
                room(&self.names)?;
            }
        } else if sign == -4 {
            for at in (0..list / (int + 8)).map(|i| int + 8 + (int + 8) * i) {
                let width = uint(n.big, d, at + int, 4).ok_or(CUT)?;
                let kind = *d.get(at + int + 6).ok_or(CUT)?;
                self.places.push((n.int(d, at)?, width, kind));
                room(&self.places)?;
            }
        } else if sign == -1026 {
            let at = 3 * int + 22;
            self.formats
                .push([n.short(d, at)?, n.short(d, at + 2)?, n.short(d, at + 4)?]);
            room(&self.formats)?;
        }
        Ok(())
    }
    /// Whether a name or format is in a block that has not been seen.
    pub(super) fn lacks_text(&self) -> bool {
        self.names
            .iter()
            .chain(&self.formats)
            .any(|&[block, _, len]| len != 0 && usize::from(block) >= self.blocks.len())
    }
    fn text(&self, [block, at, len]: Text) -> Answer<&[u8]> {
        if len == 0 {
            return Ok(&[]);
        }
        let (start, end) = *self.blocks.get(usize::from(block)).ok_or(CUT)?;
        let start = start + usize::from(at);
        let stop = start + usize::from(len);
        if len > NAME || stop > end {
            return Err(CUT);
        }
        self.words.get(start..stop).ok_or(CUT)
    }
    pub(super) fn columns(&self) -> Answer<Vec<Column>> {
        let count = self.places.len();
        if count == 0 || self.count != count as u64 || self.names.len() != count {
            return Err("columns are missing");
        }
        let mut columns = Vec::with_capacity(count);
        for (i, &(start, width, kind)) in self.places.iter().enumerate() {
            if start.checked_add(width).is_none_or(|end| end > self.row) {
                return Err("column outside the row");
            }
            // Formats are only for show. Some 32-bit files name a block of text for them that
            // is nowhere, and such a column is shown as a plain number.
            let format = if self.formats.len() == count {
                self.text(self.formats[i]).unwrap_or(&[])
            } else {
                &[]
            };
            columns.push(Column {
                name: named(self.text(self.names[i])?),
                start: start as u32,
                width: width as u32,
                kind: match kind {
                    1 if (2..=8).contains(&width) => numeric(format),
                    2 => Kind::Text,
                    _ => return Err("unknown type of a column"),
                },
            });
        }
        Ok(columns)
    }
}
pub(super) fn room<T>(list: &[T]) -> Answer<()> {
    if list.len() > COLUMNS {
        Err("too many columns")
    } else {
        Ok(())
    }
}

/// What a number means, from the name of its format.
pub(in crate::table) fn numeric(format: &[u8]) -> Kind {
    let name = String::from_utf8_lossy(format).to_ascii_uppercase();
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ' ' | '\0'));
    match name {
        "DATETIME" | "DTWKDATX" | "DATEAMPM" | "MDYAMPM" | "DTDATE" | "DTMONYY" | "DTYEAR"
        | "DTYYQC" | "TOD" | "B8601DN" | "B8601DT" | "B8601DX" | "B8601DZ" | "B8601LX"
        | "E8601DN" | "E8601DT" | "E8601DX" | "E8601DZ" | "E8601LX" | "IS8601DN" | "IS8601DT"
        | "IS8601DZ" | "NLDATM" => Kind::DateTime,
        "TIME" | "TIMEAMPM" | "HHMM" | "HOUR" | "MMSS" | "B8601TM" | "B8601TZ" | "B8601LZ"
        | "E8601TM" | "E8601TZ" | "E8601LZ" | "IS8601TM" | "IS8601TZ" | "NLTIME" => Kind::Time,
        "DATE" | "DAY" | "DOWNAME" | "JULDAY" | "JULIAN" | "MONNAME" | "MONTH" | "MONYY"
        | "NENGO" | "WEEKDATE" | "WEEKDATX" | "WEEKDAY" | "WEEKU" | "WEEKV" | "WEEKW"
        | "WORDDATE" | "WORDDATX" | "YEAR" | "YYMON" | "QTR" | "QTRR" | "B8601DA" | "E8601DA"
        | "IS8601DA" | "NLDATE" | "PDJULG" | "PDJULI" => Kind::Date,
        _ => {
            // These may end with a letter for what stands between the parts.
            let stem = name
                .strip_suffix(['B', 'C', 'D', 'N', 'P', 'S'])
                .unwrap_or(name);
            let known = ["DDMMYY", "MMDDYY", "YYMMDD", "MMYY", "YYMM", "YYQ", "YYQR"];
            if known.contains(&name) || known.contains(&stem) {
                Kind::Date
            } else {
                Kind::Double
            }
        }
    }
}

/// Type, number of blocks and number of subheaders, from the last 8 bytes of a page header.
pub(in crate::table) fn page(n: Numbers, d: &[u8]) -> Answer<(u64, usize, usize)> {
    let short = |at| n.short(d, at);
    Ok((short(0)?.into(), short(2)?.into(), short(4)?.into()))
}
pub(super) fn frame(file: &mut Head<'_>) -> Answer<Frame> {
    // A file of another format may be shorter than the header of this one.
    if file.size < 16 || file.upto(16)?[..16] != MAGIC {
        return Err("not a SAS file");
    }
    let head = file.upto(288)?;
    let wide = head[32] == 0x33;
    let shift = if head[35] == 0x33 { 4 } else { 0 };
    let n = Numbers {
        big: head[37] != 1,
        int: if wide { 8 } else { 4 },
    };
    let start = uint(n.big, head, 196 + shift, 4).ok_or(CUT)?;
    let size = uint(n.big, head, 200 + shift, 4).ok_or(CUT)?;
    let pages = n.int(head, 204 + shift)?;
    if !(1024..=1 << 20).contains(&start) || !(1024..=16 << 20).contains(&size) {
        return Err("unknown sizes of header or pages");
    }
    // Without its last pages a file has fewer rows than it says, and no one knows which.
    if pages
        .checked_mul(size)
        .and_then(|n| n.checked_add(start))
        .is_none_or(|end| end > file.size)
    {
        return Err("file is cut short");
    }
    Ok(Frame {
        n,
        start,
        size,
        pages,
    })
}
