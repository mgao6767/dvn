//! Sort fixed-size notes within a byte budget. Small comparisons never
//! open a file. Larger ones write sorted runs to one anonymous file and
//! read them in order, merging at most FAN runs at once.
use crate::{
    Error, Result,
    format::{Reader, read_some_at},
    watch,
};
use std::{cmp::Reverse, collections::BinaryHeap, fs::File, io::Write, ops::Range};

const FAN: u64 = 32;
const BUFFER: usize = 1 << 15;

fn temporary(error: impl Into<Error>) -> Error {
    error
        .into()
        .told(|why| format!("temporary file for pairing rows: {why}"))
}

pub(super) trait Record: Copy + Ord {
    const SIZE: usize;
    fn write(self, out: &mut Vec<u8>);
    fn read(input: &mut Reader<'_>) -> Result<Self>;
}

pub(super) struct Runs<T> {
    rows: Vec<T>,
    limit: usize,
    disk: Option<Output>,
}

impl<T: Record> Runs<T> {
    pub fn new(room: usize) -> Self {
        Self {
            rows: Vec::new(),
            limit: (room / size_of::<T>()).max(1),
            disk: None,
        }
    }

    pub fn push(&mut self, row: T) -> Result<()> {
        if self.rows.len() == self.limit {
            watch::check()?;
            self.rows.sort_unstable();
            let file = match &mut self.disk {
                Some(file) => file,
                slot => slot.insert(Output::new()?),
            };
            for item in self.rows.drain(..) {
                file.push(item)?;
            }
        }
        // Grow only as rows actually arrive. A file header can promise
        // billions of rows in a truncated file.
        if self.rows.len() == self.rows.capacity() {
            let next = (self.rows.len().max(256) * 2).min(self.limit);
            self.rows.reserve_exact(next - self.rows.len());
        }
        self.rows.push(row);
        Ok(())
    }

    pub fn sorted(mut self, mut visit: impl FnMut(T) -> Result<()>) -> Result<()> {
        watch::check()?;
        self.rows.sort_unstable();
        let Some(mut disk) = self.disk else {
            for batch in self.rows.chunks(super::BATCH) {
                watch::check()?;
                for &item in batch {
                    visit(item)?;
                }
            }
            return Ok(());
        };
        for item in self.rows {
            disk.push(item)?;
        }
        let count = disk.count;
        let mut input = disk.finish()?;
        let mut width = self.limit as u64;
        while count.div_ceil(width) > FAN {
            let mut out = Output::new()?;
            let mut start = 0;
            while start < count {
                let end = (start + width * FAN).min(count);
                merge::<T>(&input, start..end, width, |row| out.push(row))?;
                start = end;
            }
            input = out.finish()?;
            width *= FAN;
        }
        merge(&input, 0..count, width, visit)
    }
}

struct Output {
    file: File,
    bytes: Vec<u8>,
    count: u64,
}
impl Output {
    fn new() -> Result<Self> {
        Ok(Self {
            file: tempfile::tempfile().map_err(temporary)?,
            bytes: Vec::with_capacity(BUFFER),
            count: 0,
        })
    }
    fn push<T: Record>(&mut self, row: T) -> Result<()> {
        if self.bytes.len() + T::SIZE > BUFFER {
            watch::check()?;
            self.flush()?;
        }
        row.write(&mut self.bytes);
        self.count += 1;
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.file.write_all(&self.bytes).map_err(temporary)?;
        self.bytes.clear();
        Ok(())
    }
    fn finish(mut self) -> Result<File> {
        self.flush()?;
        Ok(self.file)
    }
}

struct Run {
    left: Range<u64>,
    bytes: Vec<u8>,
    at: usize,
}
impl Run {
    fn next<T: Record>(&mut self, file: &File) -> Result<Option<T>> {
        if self.at == self.bytes.len() {
            if self.left.is_empty() {
                return Ok(None);
            }
            watch::check()?;
            let count = (self.left.end - self.left.start).min((BUFFER / T::SIZE) as u64);
            self.bytes.resize(count as usize * T::SIZE, 0);
            let at = self.left.start * T::SIZE as u64;
            if read_some_at(file, &mut self.bytes, at).map_err(temporary)? != self.bytes.len() {
                return Err(temporary(std::io::Error::from(
                    std::io::ErrorKind::UnexpectedEof,
                )));
            }
            self.left.start += count;
            self.at = 0;
        }
        let row = T::read(&mut Reader(&self.bytes[self.at..self.at + T::SIZE]))?;
        self.at += T::SIZE;
        Ok(Some(row))
    }
}

fn merge<T: Record>(
    file: &File,
    range: Range<u64>,
    width: u64,
    mut visit: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut runs = Vec::new();
    let mut first = BinaryHeap::new();
    let mut start = range.start;
    while start < range.end {
        let end = (start + width).min(range.end);
        let mut run = Run {
            left: start..end,
            bytes: Vec::new(),
            at: 0,
        };
        if let Some(row) = run.next::<T>(file)? {
            first.push(Reverse((row, runs.len())));
        }
        runs.push(run);
        start = end;
    }
    while let Some(mut top) = first.peek_mut() {
        let Reverse((row, i)) = *top;
        visit(row)?;
        match runs[i].next(file)? {
            Some(next) => *top = Reverse((next, i)),
            None => {
                std::collections::binary_heap::PeekMut::pop(top);
            }
        }
    }
    Ok(())
}
