use super::{
    super::{
        contained,
        diff::{self, Answer},
        layout::{COLUMNS, Column, Kind as Shown},
        parquet_rows::NULL,
        r_stream::{Step, Stop, answer},
    },
    CUT, DAMAGED, FOREIGN, Field, LARGE, LONG, MAGIC, MOST, Part, Side, place,
    values::{Item, Kind, Own, each, written},
};
use crate::{
    Result,
    rows::{self, Text},
};
use arrow_array::RecordBatch;
use arrow_buffer::Buffer;
use arrow_ipc::{Block, MessageHeader, reader::FileDecoder};
use std::{collections::BTreeSet, ops::Range, sync::Arc};

/// These bytes of a file. They must be there.
pub(super) fn bytes<T: Text>(text: &mut T, mut at: u64, len: u64, size: u64) -> Step<Vec<u8>> {
    let end = at.checked_add(len).filter(|&end| end <= size);
    let end = end.ok_or(Stop::Why(CUT))?;
    let mut bytes = Vec::with_capacity(len as usize);
    while at < end {
        let part = text.after(at, end)?;
        if part.is_empty() {
            return Err(Stop::Why(CUT));
        }
        let part = &part[..part.len().min((end - at) as usize)];
        bytes.extend_from_slice(part);
        at += part.len() as u64
    }
    Ok(bytes)
}

/// What describes a batch, from the bytes that start with it.
fn message(start: &[u8], len: usize) -> Step<arrow_ipc::Message<'_>> {
    let described = start.get(..len).ok_or(Stop::Why(DAMAGED))?;
    // Files of before 2020 have no mark in front of the length.
    let at = if described.starts_with(&[0xff; 4]) {
        8
    } else {
        4
    };
    let described = described.get(at..).ok_or(Stop::Why(DAMAGED))?;
    arrow_ipc::root_as_message(described).map_err(|_| Stop::Why(DAMAGED))
}

/// The rows of a batch, or the values of a dictionary.
pub(super) fn batch<'a>(message: &arrow_ipc::Message<'a>) -> Step<arrow_ipc::RecordBatch<'a>> {
    let batch = match message.header_type() {
        MessageHeader::RecordBatch => message.header_as_record_batch(),
        MessageHeader::DictionaryBatch => {
            let coded = message.header_as_dictionary_batch();
            coded.and_then(|coded| coded.data())
        }
        _ => None,
    };
    batch.ok_or(Stop::Why(DAMAGED))
}

/// See that a batch claims no more than it can hold: bytes that fit into `room`, and no
/// more rows than these bytes have bits. Returns its rows.
fn bounded(block: &[u8], described: usize, room: usize) -> Step<u64> {
    let message = message(block, described)?;
    let batch = batch(&message)?;
    let body = &block[described..];
    let packed = batch.compression().is_some();
    let mut all = 0u64;
    for buffer in batch.buffers().into_iter().flatten() {
        let at = usize::try_from(buffer.offset()).ok();
        let len = usize::try_from(buffer.length()).ok();
        let part = at
            .zip(len)
            .and_then(|(at, len)| body.get(at..at.checked_add(len)?));
        let part = part.ok_or(Stop::Why(DAMAGED))?;
        let unpacked = match part.first_chunk().filter(|_| packed) {
            None => part.len() as u64,
            // Packed bytes say how many they were. Others say -1.
            Some(said) => match i64::from_le_bytes(*said) {
                -1 => part.len() as u64 - 8,
                said => u64::try_from(said).map_err(|_| Stop::Why(DAMAGED))?,
            },
        };
        all = all.checked_add(unpacked).ok_or(Stop::Why(DAMAGED))?
    }
    if all > room as u64 {
        return Err(Stop::Why(LARGE));
    }
    let rows = u64::try_from(batch.length()).map_err(|_| Stop::Why(DAMAGED))?;
    match rows > all.saturating_mul(8) {
        true => Err(Stop::Why(DAMAGED)),
        false => Ok(rows),
    }
}

impl<T: Text> Side<T> {
    /// `room` is the memory for this version.
    pub(super) fn open(size: u64, mut text: T, room: usize) -> Step<Self> {
        // A batch is held as it is in the file and as it is unpacked, twice.
        let room = room / 4;
        let end = size.checked_sub(10).filter(|&end| end >= 8);
        let end = end.ok_or(Stop::Why(CUT))?;
        let tail = bytes(&mut text, end, 10, size)?;
        if !tail.ends_with(MAGIC) {
            return Err(Stop::Why(CUT));
        }
        let len = tail
            .first_chunk()
            .map_or(-1, |len| i32::from_le_bytes(*len));
        let len = u64::try_from(len).map_err(|_| Stop::Why(DAMAGED))?;
        let start = end.checked_sub(len).filter(|&start| start >= 8);
        let start = start.ok_or(Stop::Why(DAMAGED))?;
        if len > MOST {
            return Err(Stop::Why(LONG));
        }
        let footer = bytes(&mut text, start, len, size)?;
        let footer = arrow_ipc::root_as_footer(&footer).map_err(|_| Stop::Why(DAMAGED))?;
        let schema = footer.schema().ok_or(Stop::Why(DAMAGED))?;
        if schema.endianness() != arrow_ipc::Endianness::Little || cfg!(target_endian = "big") {
            return Err(Stop::Why(FOREIGN));
        }
        let schema = contained(|| arrow_ipc::convert::try_fb_to_schema(schema));
        let schema = match schema {
            Some(Ok(schema)) => Arc::new(schema),
            _ => return Err(Stop::Why(DAMAGED)),
        };
        if schema.fields().is_empty() {
            return Err(Stop::Why("the file has no columns"));
        }
        if schema.fields().len() > COLUMNS {
            return Err(Stop::Why(LONG));
        }
        let (mut fields, mut columns, mut width) = (Vec::new(), Vec::new(), 0);
        for field in schema.fields() {
            let kind = Kind::of(field.data_type());
            columns.push(Column {
                name: rows::spelled(field.name().as_bytes()),
                start: width as u32,
                width: kind.width() as u32,
                kind: match kind {
                    Kind::Other => Shown::Other,
                    _ => Shown::Decoded,
                },
            });
            width += kind.width();
            fields.push(Field {
                kind,
                says: field.data_type().to_string(),
            })
        }
        // Where a batch may be, and how long.
        let within = |block: &Block| -> Step<(u64, u64)> {
            let at = u64::try_from(block.offset()).ok();
            let described = u64::try_from(block.metaDataLength()).ok();
            let body = u64::try_from(block.bodyLength()).ok();
            let all = described.zip(body).and_then(|(a, b)| a.checked_add(b));
            let end = at.zip(all).and_then(|(at, all)| at.checked_add(all));
            match (at, described, all, end) {
                (Some(at), Some(described), Some(all), Some(end))
                    if at >= 8 && described >= 8 && end <= start =>
                {
                    match described <= MOST {
                        true => Ok((at, all)),
                        false => Err(Stop::Why(LONG)),
                    }
                }
                _ => Err(Stop::Why(DAMAGED)),
            }
        };
        let mut decoder = FileDecoder::new(schema, footer.version());
        for block in footer.dictionaries().into_iter().flatten() {
            let (at, all) = within(block)?;
            if all > room as u64 {
                return Err(Stop::Why(LARGE));
            }
            let block_bytes = bytes(&mut text, at, all, size)?;
            bounded(&block_bytes, block.metaDataLength() as usize, room)?;
            let values = Buffer::from_vec(block_bytes);
            match contained(|| decoder.read_dictionary(block, &values)) {
                Some(Ok(())) => {}
                _ => return Err(Stop::Why(DAMAGED)),
            }
        }
        let (mut parts, mut rows) = (Vec::new(), 0u64);
        for block in footer.recordBatches().into_iter().flatten() {
            let (at, _) = within(block)?;
            let described = block.metaDataLength() as u64;
            let head = bytes(&mut text, at, described, size)?;
            let length = batch(&message(&head, described as usize)?)?.length();
            let length = u64::try_from(length).map_err(|_| Stop::Why(DAMAGED))?;
            if length == 0 {
                continue;
            }
            parts.push(Part {
                block: *block,
                first: rows,
                rows: length,
            });
            rows = rows.checked_add(length).ok_or(Stop::Why(DAMAGED))?
        }
        Ok(Self {
            text,
            size,
            room,
            decoder: Some(decoder),
            projection: (0..fields.len()).collect(),
            fields,
            columns,
            width,
            parts,
            rows,
            held: None,
            seen: None,
            why: None,
            unread: BTreeSet::new(),
            notes: None,
            plain: true,
        })
    }
    /// Unpack a batch.
    fn unpack(&mut self, index: usize) -> Step<RecordBatch> {
        let part = &self.parts[index];
        let block = part.block;
        let described = block.metaDataLength() as usize;
        let all = described as u64 + block.bodyLength() as u64;
        if all > self.room as u64 {
            return Err(Stop::Why(LARGE));
        }
        let packed = bytes(&mut self.text, block.offset() as u64, all, self.size)?;
        if bounded(&packed, described, self.room)? != part.rows {
            return Err(Stop::Why(DAMAGED));
        }
        let packed = Buffer::from_vec(packed);
        let decoder = self.decoder.as_ref().ok_or(Stop::Why(DAMAGED))?;
        let batch = match contained(|| decoder.read_record_batch(&block, &packed)) {
            Some(Ok(Some(batch))) => batch,
            _ => return Err(Stop::Why(DAMAGED)),
        };
        let fits = batch.num_rows() as u64 == part.rows
            && batch.num_columns() == self.projection.len()
            && batch.columns().iter().all(|c| c.len() == batch.num_rows());
        match fits {
            true => Ok(batch),
            false => Err(Stop::Why(DAMAGED)),
        }
    }
    /// The batch that has a row, unpacked, and where the row is in it.
    pub(super) fn find(&mut self, row: u64, shown: bool) -> Step<(&RecordBatch, usize)> {
        let index = self.parts.partition_point(|p| p.first + p.rows <= row);
        let first = self.parts.get(index).ok_or(Stop::Why(CUT))?.first;
        // What one purpose unpacked serves the other.
        let other = if shown { &self.held } else { &self.seen };
        let found = other.as_ref().filter(|(n, _)| *n == index).cloned();
        let slot = if shown { &self.seen } else { &self.held };
        if slot.as_ref().is_none_or(|(n, _)| *n != index) {
            let batch = match found {
                Some((_, batch)) => batch,
                None => {
                    // Not two batches of each purpose at a time.
                    match shown {
                        true => self.seen = None,
                        false => self.held = None,
                    }
                    self.unpack(index)?
                }
            };
            match shown {
                true => self.seen = Some((index, batch)),
                false => self.held = Some((index, batch)),
            }
        }
        let slot = if shown { &self.seen } else { &self.held };
        let batch = &slot.as_ref().ok_or(Stop::Why(DAMAGED))?.1;
        Ok((batch, (row - first) as usize))
    }
    /// Add the cells of these rows to `into`.
    pub(super) fn load(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Step<()> {
        if rows.end > self.rows {
            return Err(Stop::Why(CUT));
        }
        let width = self.width;
        let mut row = rows.start;
        let columns: Vec<_> = self
            .projection
            .iter()
            .map(|&i| place(&self.columns[i]))
            .collect();
        while row < rows.end && width != 0 {
            let (batch, at) = self.find(row, false)?;
            let count = (batch.num_rows() - at).min((rows.end - row) as usize);
            let from = into.len();
            into.resize(from + count * width, 0);
            for (n, &(start, len)) in columns.iter().enumerate() {
                if len == 0 {
                    continue;
                }
                let mut cells = into[from..].chunks_exact_mut(width);
                let single = each(batch.column(n).as_ref(), at..at + count, &mut |item| {
                    if let Some(row) = cells.next() {
                        item.put(&mut row[start..start + len])
                    }
                });
                if !single {
                    return Err(Stop::Why(DAMAGED));
                }
            }
            row += count as u64
        }
        Ok(())
    }
    /// One value, read from the file.
    fn fetch(&mut self, row: u64, column: usize) -> Step<Own> {
        let column = self
            .projection
            .binary_search(&column)
            .map_err(|_| Stop::Why(DAMAGED))?;
        let (batch, at) = self.find(row, true)?;
        let mut found = None;
        each(batch.column(column).as_ref(), at..at + 1, &mut |item| {
            found = Some(item.own())
        });
        found.ok_or(Stop::Why(DAMAGED))
    }
    /// Do something with a value.
    pub(super) fn with<R>(
        &mut self,
        (row, column): (u64, usize),
        cell: &[u8],
        f: impl FnOnce(Kind, Item<'_>) -> R,
    ) -> Result<Answer<R>> {
        let kind = self.fields[column].kind;
        match Item::read(cell) {
            Item::Elsewhere => {}
            item => return Ok(Ok(f(kind, item))),
        }
        let found = answer(self.fetch(row, column))?;
        if let Err(why) = found {
            self.unread.insert((column, why));
        }
        Ok(found.map(|own| f(kind, own.item())))
    }
    pub(super) fn shown(&mut self, at: (u64, usize), cell: &[u8], exact: bool) -> Result<String> {
        if self.fields[at.1].kind == Kind::Other {
            return Ok(diff::SKIPPED.into());
        }
        let single = self.fields[at.1].says == "Float32";
        let text = self.with(at, cell, |kind, item| match item {
            Item::Text(text) if exact => format!("\"{}\"", rows::spelled(text)),
            // A number of fixed places is kept as its digits.
            Item::Text(text) if kind == Kind::Decimal => rows::show(text, usize::MAX),
            Item::Text(text) => match rows::show(text, usize::MAX) {
                text if text == NULL => format!("\"{text}\""),
                text => text,
            },
            item => written(kind, item, exact, single).unwrap_or_else(|| NULL.into()),
        })?;
        Ok(text.unwrap_or_else(|_| "(not readable)".into()))
    }
}
