use super::{
    super::diff::Answer,
    Cells, DAMAGED, LARGE, Open, REPEATED,
    pages::{Feed, guarded},
    values::Raw,
};
use bytes::Bytes;
use parquet::{
    basic::{Encoding, Type as Physical},
    column::{
        page::Page,
        reader::{ColumnReader, ColumnReaderImpl, get_column_reader},
    },
    data_type::{ByteArray, DataType, FixedLenByteArray, Int96},
    errors::Result as Decoded,
};

/// Decoded values of one type.
pub(super) enum Values {
    Bool(Vec<bool>),
    Short(Vec<i32>),
    Long(Vec<i64>),
    Old(Vec<Int96>),
    Single(Vec<f32>),
    Double(Vec<f64>),
    Bytes(Vec<ByteArray>),
    Fixed(Vec<FixedLenByteArray>),
}

impl Values {
    pub(super) fn new(stored: Physical) -> Self {
        match stored {
            Physical::BOOLEAN => Self::Bool(Vec::new()),
            Physical::INT32 => Self::Short(Vec::new()),
            Physical::INT64 => Self::Long(Vec::new()),
            Physical::INT96 => Self::Old(Vec::new()),
            Physical::FLOAT => Self::Single(Vec::new()),
            Physical::DOUBLE => Self::Double(Vec::new()),
            Physical::BYTE_ARRAY => Self::Bytes(Vec::new()),
            Physical::FIXED_LEN_BYTE_ARRAY => Self::Fixed(Vec::new()),
        }
    }
    /// Decode the next rows. Returns how many there were and how many are not null.
    pub(super) fn read(
        &mut self,
        from: &mut ColumnReader,
        rows: usize,
        levels: &mut Vec<i16>,
        repeats: Option<&mut Vec<i16>>,
    ) -> Decoded<(usize, usize)> {
        fn typed<T: DataType>(
            from: &mut ColumnReaderImpl<T>,
            rows: usize,
            levels: &mut Vec<i16>,
            repeats: Option<&mut Vec<i16>>,
            into: &mut Vec<T::T>,
        ) -> Decoded<(usize, usize)> {
            into.clear();
            levels.clear();
            let (rows, values, _) = from.read_records(rows, Some(levels), repeats, into)?;
            Ok((rows, values))
        }
        use ColumnReader as R;
        match (from, self) {
            (R::BoolColumnReader(r), Self::Bool(v)) => typed(r, rows, levels, repeats, v),
            (R::Int32ColumnReader(r), Self::Short(v)) => typed(r, rows, levels, repeats, v),
            (R::Int64ColumnReader(r), Self::Long(v)) => typed(r, rows, levels, repeats, v),
            (R::Int96ColumnReader(r), Self::Old(v)) => typed(r, rows, levels, repeats, v),
            (R::FloatColumnReader(r), Self::Single(v)) => typed(r, rows, levels, repeats, v),
            (R::DoubleColumnReader(r), Self::Double(v)) => typed(r, rows, levels, repeats, v),
            (R::ByteArrayColumnReader(r), Self::Bytes(v)) => typed(r, rows, levels, repeats, v),
            (R::FixedLenByteArrayColumnReader(r), Self::Fixed(v)) => {
                typed(r, rows, levels, repeats, v)
            }
            _ => Ok((0, 0)),
        }
    }
    /// Bytes of all values, and whether each has the length that its type sets.
    pub(super) fn bytes(&self, length: usize) -> (usize, bool) {
        match self {
            Self::Bytes(v) => (v.iter().map(|v| v.len()).sum(), true),
            Self::Fixed(v) => (v.len() * length, v.iter().all(|v| v.len() == length)),
            _ => (0, true),
        }
    }
    /// Go through the rows that are not null.
    pub(super) fn each(&self, levels: &[i16], mut f: impl FnMut(usize, Raw<'_>)) {
        fn rows<'a, V>(
            values: &'a [V],
            levels: &[i16],
            raw: impl Fn(&'a V) -> Raw<'a>,
            f: &mut impl FnMut(usize, Raw<'_>),
        ) {
            if levels.is_empty() || values.len() == levels.len() {
                values.iter().enumerate().for_each(|(n, v)| f(n, raw(v)));
                return;
            }
            let defined = levels.iter().enumerate().filter(|(_, l)| **l == 1);
            defined.zip(values).for_each(|((n, _), v)| f(n, raw(v)))
        }
        match self {
            Self::Bool(v) => rows(v, levels, |v| Raw::Bool(*v), &mut f),
            Self::Short(v) => rows(v, levels, |v| Raw::Short(*v), &mut f),
            Self::Long(v) => rows(v, levels, |v| Raw::Long(*v), &mut f),
            Self::Old(v) => rows(v, levels, Raw::Old, &mut f),
            Self::Single(v) => rows(v, levels, |v| Raw::Single(*v), &mut f),
            Self::Double(v) => rows(v, levels, |v| Raw::Double(*v), &mut f),
            Self::Bytes(v) => rows(v, levels, |v| Raw::Bytes(v.data()), &mut f),
            Self::Fixed(v) => rows(v, levels, |v| Raw::Bytes(v.data()), &mut f),
        }
    }
}

/// The dictionary of a column in one row group. Its values are hashed once, and found again
/// by where they are: each one starts at least four bytes after the one before.
pub(super) struct Dictionary {
    page: Page,
    from: usize,
    slots: Vec<u32>,
    hashes: Vec<[u8; 32]>,
    size: usize,
}

impl Dictionary {
    pub(super) fn new(c: &Cells, bytes: Bytes, count: u32) -> Self {
        let hashed = match c.stored {
            Physical::BYTE_ARRAY => true,
            Physical::FIXED_LEN_BYTE_ARRAY => c.length >= 4,
            _ => false,
        };
        let slots = if hashed { bytes.len() / 4 + 1 } else { 0 };
        Self {
            from: bytes.as_ptr() as usize,
            slots: vec![0; slots],
            hashes: Vec::new(),
            size: bytes.len() + 4 * slots + (32 + 32 * usize::from(hashed)) * count as usize,
            page: Page::DictionaryPage {
                buf: bytes,
                num_values: count,
                encoding: Encoding::PLAIN,
                is_sorted: false,
            },
        }
    }
    pub(super) fn hash(&mut self, bytes: &[u8], hash: impl FnOnce() -> [u8; 32]) -> [u8; 32] {
        let slot = (bytes.as_ptr() as usize).wrapping_sub(self.from) / 4;
        match self.slots.get_mut(slot) {
            None => hash(),
            Some(0) => {
                let hash = hash();
                self.hashes.push(hash);
                self.slots[slot] = self.hashes.len() as u32;
                hash
            }
            Some(n) => self.hashes[*n as usize - 1],
        }
    }
}

impl Open {
    pub(super) fn size(&self) -> usize {
        self.page.buffer().len() + self.dictionary.as_ref().map_or(0, |d| d.size)
    }
    /// Start the page again.
    pub(super) fn restart(&mut self, c: &Cells) {
        self.feed = Feed::default();
        self.reader = get_column_reader(c.say.clone(), Box::new(self.feed.clone()));
        let dictionary = self.dictionary.iter().map(|d| d.page.clone());
        self.feed
            .with(|pages| pages.extend(dictionary.chain([self.page.clone()])));
        self.begin()
    }
    pub(super) fn begin(&mut self) {
        (self.row, self.seen, self.text) = (self.rows.start, Some(0), 0)
    }
    pub(super) fn skip(&mut self, c: &Cells, row: u64) -> Answer<()> {
        if row < self.row {
            self.restart(c)
        }
        while self.row < row {
            let n = (row - self.row).min(self.step as u64) as usize;
            let reader = &mut self.reader;
            let skipped = guarded(|| match reader {
                ColumnReader::BoolColumnReader(r) => r.skip_records(n),
                ColumnReader::Int32ColumnReader(r) => r.skip_records(n),
                ColumnReader::Int64ColumnReader(r) => r.skip_records(n),
                ColumnReader::Int96ColumnReader(r) => r.skip_records(n),
                ColumnReader::FloatColumnReader(r) => r.skip_records(n),
                ColumnReader::DoubleColumnReader(r) => r.skip_records(n),
                ColumnReader::ByteArrayColumnReader(r) => r.skip_records(n),
                ColumnReader::FixedLenByteArrayColumnReader(r) => r.skip_records(n),
            })?;
            if skipped != n {
                return Err(DAMAGED);
            }
            self.seen = None;
            self.row += n as u64
        }
        Ok(())
    }
    pub(super) fn read(
        &mut self,
        c: &Cells,
        rows: usize,
        values: &mut Values,
        levels: &mut Vec<i16>,
    ) -> Answer<usize> {
        let rows = (self.rows.end - self.row).min(rows.min(self.step) as u64) as usize;
        let reader = &mut self.reader;
        let (read, count) = guarded(|| values.read(reader, rows, levels, None))?;
        let (bytes, sound) = values.bytes(c.length);
        self.text += bytes;
        if read != rows || !sound {
            return Err(DAMAGED);
        }
        if self.text > REPEATED {
            return Err(LARGE);
        }
        self.row += rows as u64;
        self.seen = self.seen.map(|seen| seen + count);
        // Where the bytes of all values are interleaved, a missing one shifts the others.
        if self.row == self.rows.end
            && let (Some(seen), Some(count)) = (self.seen, self.count)
            && seen != count
        {
            return Err(DAMAGED);
        }
        Ok(rows)
    }
}
