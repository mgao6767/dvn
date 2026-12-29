//! A table in pieces of 100 bytes, counting what the reader asks for.
use crate::{
    Result,
    format::{Id, id},
    rows::Text,
};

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
        let from = at / 100 * 100;
        let stop = (from + 100).min(self.0.len() as u64);
        let name = id(b'B', &self.0[from as usize..stop as usize]);
        (name, at - from, stop - at)
    }
}
