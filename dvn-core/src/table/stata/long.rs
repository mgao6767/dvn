use super::{END, RELEASE};
use crate::{
    Result,
    rows::Text,
    table::layout::{Column, Format, Kind, Layout, uint},
};

/// Stata keeps the text of a strL once, after the rows. Any number of cells can
/// refer to it, even in other columns. A reference has meaning only within one file.
pub(in crate::table) struct Long {
    pub columns: Vec<Column>,
    pub end: u64,
    pub batch: usize,
    bytes: Vec<u8>,
    places: Vec<([u8; 8], u32, u32)>,
}

impl Long {
    // Bound the section, its index and the text that one row can expand to. Where
    // the section cannot be read, leave the columns marked as not read throughout.
    const LIMIT: usize = 2 << 20;
    const RECORDS: usize = 1 << 16;

    pub fn read(layout: &Layout, text: &mut impl Text) -> Result<Option<Self>> {
        if layout.format != Format::Stata || !layout.columns.iter().any(|c| c.kind == Kind::Other) {
            return Ok(None);
        }
        // The layout has checked the closing tag of the rows.
        let Some(start) = layout
            .rows
            .checked_mul(u64::from(layout.row))
            .and_then(|rows| layout.start.checked_add(rows))
            .and_then(|at| at.checked_add(END.len() as u64))
            .filter(|&at| at <= layout.size)
        else {
            return Ok(None);
        };
        let end = layout.size.min(start.saturating_add(Self::LIMIT as u64));
        let release = RELEASE.len() as u64;
        let mut version = Vec::with_capacity(3);
        text.append_range(release..(release + 3).min(layout.size), &mut version)?;
        // A complete section suffices even if the following labels are cut short.
        let mut bytes = Vec::with_capacity((end - start) as usize);
        text.append_range(start..end, &mut bytes)?;
        Ok(Self::parse(layout, start, &version, bytes))
    }

    fn parse(layout: &Layout, start: u64, version: &[u8], mut bytes: Vec<u8>) -> Option<Self> {
        // In a row the column and observation numbers together take eight bytes.
        // In the section each has its own full width.
        let (width, obs) = match version {
            b"117" => (4, 4),
            b"118" => (2, 8),
            b"119" => (3, 8),
            _ => return None,
        };
        let big = layout.big_endian;
        let mut places = Vec::new();
        let mut longest = 0;
        let tag = b"<strls>";
        bytes.strip_prefix(tag)?;
        let mut at = tag.len();
        while bytes.get(at..)?.starts_with(b"GSO") {
            let header = bytes.get(at + 3..)?;
            let column = uint(big, header, 0, 4)?;
            let row = uint(big, header, 4, obs)?;
            // 129 holds arbitrary bytes. Only 130 is text ending in a zero.
            if header.get(4 + obs) != Some(&130)
                || column == 0
                || column >= 1 << (8 * width)
                || row == 0
                || row >= 1 << (8 * (8 - width))
                || places.len() == Self::RECORDS
            {
                return None;
            }
            let len = uint(big, header, 5 + obs, 4)? as usize;
            let from = at + 12 + obs;
            at = from.checked_add(len)?;
            let value = bytes.get(from..at)?.strip_suffix(&[0])?;
            if value.contains(&0) {
                return None;
            }
            longest = longest.max(value.len());
            let key = if big {
                (column << (8 * (8 - width)) | row).to_be_bytes()
            } else {
                (column | row << (8 * width)).to_le_bytes()
            };
            places.push((key, from as u32, (at - 1) as u32))
        }
        bytes.get(at..)?.strip_prefix(b"</strls>")?;
        // The value labels that may follow the section are of no use here.
        bytes.truncate(at);
        bytes.shrink_to_fit();
        places.sort_unstable_by_key(|p| p.0);
        if places.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        let mut columns = layout.columns.clone();
        let mut room = Self::LIMIT;
        for column in &mut columns {
            if column.kind == Kind::Other {
                room = room.checked_sub(longest)?;
                column.kind = Kind::Text;
            }
        }
        Some(Self {
            columns,
            bytes,
            places,
            end: start + (at + b"</strls>".len()) as u64,
            batch: Self::LIMIT / (Self::LIMIT - room).max(1),
        })
    }

    pub fn get(&self, cell: &[u8]) -> Option<&[u8]> {
        if cell == [0; 8] {
            return Some(b"");
        }
        let n = self
            .places
            .binary_search_by(|p| p.0.as_slice().cmp(cell))
            .ok()?;
        let (_, from, to) = self.places[n];
        self.bytes.get(from as usize..to as usize)
    }
}
