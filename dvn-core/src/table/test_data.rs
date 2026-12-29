//! Tables read from memory with fixed piece boundaries.
use crate::{
    Result,
    format::{Id, id},
    rows::Text,
};

pub(super) fn piece(bytes: &[u8], at: u64, size: u64) -> (Id, u64, u64) {
    let from = at - at % size;
    let stop = (from + size).min(bytes.len() as u64);
    let name = id(b'B', &bytes[from as usize..stop as usize]);
    (name, at - from, stop - at)
}

/// A table in pieces of 100 bytes, counting what the reader asks for.
pub(super) struct Mem(pub Vec<u8>, pub usize);

impl Text for Mem {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let stop = (at / 100 * 100 + 100).min(end) as usize;
        self.1 += stop - at as usize;
        Ok(&self.0[at as usize..stop])
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        piece(&self.0, at, 100)
    }
}

/// A borrowed file that several readers can open independently.
pub(super) struct Pieces<'a>(pub &'a [u8]);

impl Pieces<'_> {
    pub const PIECE: u64 = 1 << 16;
}

impl Text for Pieces<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let stop = (at - at % Self::PIECE + Self::PIECE)
            .min(end)
            .min(self.0.len() as u64);
        Ok(self.0.get(at as usize..stop as usize).unwrap_or(&[]))
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        piece(self.0, at, Self::PIECE)
    }
}
