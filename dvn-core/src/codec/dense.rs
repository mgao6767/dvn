use super::{
    DENSE, Packer, TABLE, Table, ZERO, columns_compressible, compress, dense_bases, packer, zero,
};
use crate::{
    Result, bad,
    buffer::Buffer,
    format::{Id, Reader},
    table::{Shape, Split},
};
use std::sync::Arc;
use zstd_safe::{CParameter, DCtx};

/// The start of a table record: its bases, the shape of the chunk and of every base, and
/// what the split left beside the bytes.
fn table_head(shape: &Shape, side: &[u8], bases: &[(Id, Shape)]) -> Vec<u8> {
    let mut head = vec![TABLE, bases.len() as u8];
    for (id, _) in bases {
        head.extend(id)
    }
    shape.write(&mut head);
    for (_, base) in bases {
        base.write_beside(shape, &mut head)
    }
    head.extend(side);
    head
}

/// The record of a chunk with its columns together, on its own. None if that saves nothing.
pub(crate) fn table(raw: &[u8], shape: &Shape, split: &Split) -> Option<Buffer> {
    if zero(raw) {
        return Some(vec![ZERO].into());
    }
    if !columns_compressible(&split.bytes) {
        return None;
    }
    let head = table_head(shape, &split.side, &[]);
    compress(&split.bytes, &head, raw.len() * 98 / 100)
}

/// Whether a split chunk comes back as it was, by way of what a record says about it.
pub(crate) fn rejoins(raw: &[u8], shape: &Shape, split: &Split) -> bool {
    let mut stored = Vec::new();
    shape.write(&mut stored);
    stored.extend(&split.side);
    let mut r = Reader(&stored);
    let back = (|| {
        let shape = Shape::read(&mut r)?;
        let side = shape.side(&mut r, raw.len())?;
        shape.join(&side, &split.bytes)
    })();
    r.0.is_empty() && back.is_ok_and(|back| back[..] == *raw)
}

/// The bases of a dense chunk in a row, as its frame refers to them.
pub(crate) fn row(mut bases: Vec<Arc<Buffer>>) -> Arc<Buffer> {
    if bases.len() == 1 {
        return bases.remove(0);
    }
    let mut row = Buffer::new(bases.iter().map(|b| b.len()).sum());
    let mut at = 0;
    for base in bases {
        row[at..at + base.len()].copy_from_slice(&base);
        at += base.len()
    }
    Arc::new(row)
}

/// The window that lets a frame copy from anywhere in this many bytes. None beyond what
/// every reader accepts.
fn window_log(bytes: usize) -> Option<u32> {
    let log = bytes.next_power_of_two().trailing_zeros().max(10);
    (log <= 27).then_some(log)
}

/// The sizes of both search tables for a frame with this window. The tables of the level
/// remember about a hundred thousand places, and bases have one for every three bytes, so
/// behind long bases the search would have forgotten where the first of them begin.
pub(super) fn tables(window: u32) -> (u32, u32) {
    ((window - 2).min(19), (window - 3).min(18))
}

impl Packer {
    /// The record of a chunk as a frame that copies from `bases`: these chunks in a row.
    pub fn dense(&mut self, ids: &[Id], bases: &[u8], raw: &[u8]) -> Option<Buffer> {
        self.on(
            &[&[DENSE, ids.len() as u8][..], &ids.concat()].concat(),
            bases,
            raw,
        )
    }
    /// The record of a chunk with its columns together, which copies from `row`: the bases
    /// split by the shapes given here, in a row.
    pub fn table(
        &mut self,
        shape: &Shape,
        split: &Split,
        bases: &[(Id, Shape)],
        row: &[u8],
    ) -> Option<Buffer> {
        self.on(&table_head(shape, &split.side, bases), row, &split.bytes)
    }
    /// A frame of `raw` behind `head` that copies from `bases`.
    fn on(&mut self, head: &[u8], bases: &[u8], raw: &[u8]) -> Option<Buffer> {
        let window = window_log(bases.len() + raw.len())?;
        let mut out = Buffer::new(head.len() + zstd_safe::compress_bound(raw.len()));
        out[..head.len()].copy_from_slice(head);
        if self.0.is_none() {
            self.0 = packer()
        }
        let packer = self.0.as_mut()?;
        // SAFETY: zstd reads a prefix only while it makes the next frame. That frame is
        // made right here, and a compressor that fails on the way is dropped below. So
        // nothing reads these bytes once this function has returned.
        let held: &'static [u8] =
            unsafe { std::slice::from_raw_parts(bases.as_ptr(), bases.len()) };
        let made = (|| {
            let (long, short) = tables(window);
            packer.set_parameter(CParameter::WindowLog(window))?;
            packer.set_parameter(CParameter::HashLog(long))?;
            packer.set_parameter(CParameter::ChainLog(short))?;
            packer.ref_prefix(held)?;
            packer.compress2(&mut out[head.len()..], raw)
        })();
        let Ok(n) = made else {
            self.0 = None;
            return None;
        };
        out.truncate(head.len() + n);
        Some(out)
    }
}

/// Read a frame that copies from `bases`.
pub(super) fn undense(frame: &[u8], bases: &[u8], size: usize) -> Result<Buffer> {
    let mut out = Buffer::new(size);
    let mut reader =
        DCtx::try_create().ok_or_else(|| bad("no memory to read a Zstandard frame"))?;
    let read = reader
        .ref_prefix(bases)
        .and_then(|_| reader.decompress(&mut out[..], frame));
    drop(reader);
    if read.map_err(|_| bad("invalid Zstandard frame"))? != size {
        return Err(bad("Zstandard output length mismatch"));
    }
    Ok(out)
}

/// The chunk of a dense record, given its bases in a row.
pub(crate) fn dense_back(record: &[u8], bases: &[u8], size: usize) -> Result<Buffer> {
    if record.first() == Some(&TABLE) {
        let mut r = Reader(record);
        r.take(1)?;
        let table = Table::read(&mut r, size)?;
        return table.finish(undense(r.0, bases, table.side.bytes())?);
    }
    let mut r = Reader(record);
    if r.take(1)?[0] != DENSE {
        return Err(bad("unsupported chunk codec"));
    }
    dense_bases(&mut r)?;
    undense(r.0, bases, size)
}
