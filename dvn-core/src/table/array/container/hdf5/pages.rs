//! Read large numeric datasets a slice at a time. The HDF5 library owns
//! its storage. Keep the borrowed working file or repository on the caller
//! and serve range requests while waiting for a slice. No temporary copy
//! of the file, and no file name or external resolver in the library.
use super::{
    Answer, BAD, Contents, Dataset, Format, Grid, LARGE, MANY, SIZE, Type, datasets, numeric,
    options, packing,
};
use crate::{
    Result, bad,
    rows::{self, Text},
    table::{
        array::{Data, Packing, Part, Scale},
        contained,
        r_stream::{Step, Stop},
    },
};
use hdf5_reader::{Hdf5File, RangeRequestStorage, SliceInfo, SliceInfoElem, error::Error};
use std::{
    ops::Range,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

#[derive(Default)]
pub(super) struct Index {
    parts: Vec<Part>,
    arrays: Vec<(u64, Dataset)>,
    end: u64,
}

impl Index {
    pub(super) fn add(
        &mut self,
        name: String,
        d: Dataset,
        out: &mut Contents,
        mat: bool,
        nc: bool,
    ) -> Answer<()> {
        let (mut kind, bytes, _) = numeric(d.dtype()).ok_or(BAD)?;
        let mut shape = d.shape().to_vec();
        if shape.len() > 64 || name.len() > 4096 {
            return Err(MANY);
        }
        if mat {
            let class = d
                .attribute("MATLAB_class")
                .and_then(|a| a.read_string())
                .unwrap_or_default();
            if d.attribute("MATLAB_empty").is_ok() {
                out.skip(&name);
                return Ok(());
            }
            match class.as_str() {
                "char" if d.raw_byte_len().map_err(|_| BAD)? <= out.room - out.bytes.len() => {
                    return super::super::matlab::chars(&d, name, out);
                }
                "logical" => kind = Type::Bool,
                "single" | "double" | "int8" | "int16" | "int32" | "int64" | "uint8" | "uint16"
                | "uint32" | "uint64" => (),
                _ => {
                    out.skip(&name);
                    return Ok(());
                }
            }
            shape.reverse();
        }
        let mut grid = Grid {
            kind,
            bytes,
            shape,
            first: mat,
            big: cfg!(target_endian = "big"),
            packing: Packing::Plain,
            scale: Scale::PLAIN,
        };
        if nc {
            packing(&d, &mut grid, &mut out.room, out.bytes.len())?;
        }
        let offset = self.end;
        self.end = self.end.checked_add(grid.size().ok_or(SIZE)?).ok_or(SIZE)?;
        self.arrays.push((offset, d));
        self.parts.push(Part {
            name,
            grid,
            offset,
            rows: 0..0,
            sparse: None,
            header: Vec::new(),
        });
        Ok(())
    }

    fn slice(&self, range: Range<u64>) -> Answer<Vec<u8>> {
        let i = self
            .arrays
            .partition_point(|(offset, _)| *offset <= range.start)
            .checked_sub(1)
            .ok_or(SIZE)?;
        let (base, d) = &self.arrays[i];
        let end = self.arrays.get(i + 1).map_or(self.end, |a| a.0);
        let (kind, width, _) = numeric(d.dtype()).ok_or(BAD)?;
        let mut at = (range.start - base) / width as u64;
        let limit =
            (range.end.max(range.start.saturating_add(65536)).min(end) - base) / width as u64;
        let mut out = Vec::new();
        while at < limit {
            let (selection, n) = selection(d.shape(), at, limit - at);
            macro_rules! copy {
                ($t:ty) => {{
                    let data = d.read_slice::<$t>(&selection).map_err(|_| BAD)?;
                    for v in &data {
                        out.extend(v.to_ne_bytes());
                    }
                }};
            }
            match (kind, width) {
                (Type::Float, 4) => copy!(f32),
                (Type::Float, 8) => copy!(f64),
                (Type::Signed, 1) => copy!(i8),
                (Type::Signed, 2) => copy!(i16),
                (Type::Signed, 4) => copy!(i32),
                (Type::Signed, 8) => copy!(i64),
                (Type::Unsigned, 1) => copy!(u8),
                (Type::Unsigned, 2) => copy!(u16),
                (Type::Unsigned, 4) => copy!(u32),
                (Type::Unsigned, 8) => copy!(u64),
                _ => return Err(BAD),
            }
            at += n;
        }
        Ok(out)
    }
}

// Largest rectangle in a consecutive run. Fill trailing axes, slice one
// axis and fix all earlier coordinates. A partial row needs its own slice.
fn selection(shape: &[u64], at: u64, count: u64) -> (SliceInfo, u64) {
    let mut info = SliceInfo::all(shape.len());
    let mut n = 1;
    let mut fixed = false;
    let mut index = at;
    for (axis, &len) in info.selections.iter_mut().zip(shape).rev() {
        let start = index % len;
        index /= len;
        if fixed {
            *axis = SliceInfoElem::Index(start);
        } else {
            let take = (len - start).min(count / n);
            *axis = SliceInfoElem::Slice {
                start,
                end: start + take,
                step: 1,
            };
            n *= take;
            fixed = take < len;
        }
    }
    (info, n)
}

enum Message {
    Input(Range<u64>, Sender<Vec<u8>>),
    Open(Format, Contents, u64),
    Output(Vec<u8>),
    Failure(&'static str),
}

pub(in crate::table::array) struct Pages<T> {
    text: T,
    request: Sender<Range<u64>>,
    reply: Receiver<Message>,
    cache: Vec<u8>,
    start: u64,
}

pub(in crate::table::array::container) fn open<T: Text>(
    text: T,
    size: u64,
    mat: bool,
    out: &mut Contents,
) -> Step<(Format, Data<T>)> {
    let room = out.room;
    let (request, read) = mpsc::channel();
    let (send, reply) = mpsc::channel();
    let input = send.clone();
    let storage = RangeRequestStorage::new(size, move |at, n| {
        if n > room {
            return Err(Error::OffsetOutOfBounds(at));
        }
        let (give, receive) = mpsc::channel();
        input
            .send(Message::Input(at..at + n as u64, give))
            .map_err(|_| Error::OffsetOutOfBounds(at))?;
        receive.recv().map_err(|_| Error::OffsetOutOfBounds(at))
    });
    // Dropping the reader closes the request channel and ends the worker.
    std::thread::Builder::new()
        .spawn(move || {
            let result = contained(|| -> Answer<()> {
                let file = Hdf5File::from_storage_with_options(Arc::new(storage), options(room))
                    .map_err(|_| BAD)?;
                let mut held = Contents::new(room * 8);
                let mut index = Index::default();
                let format = datasets(file, &mut held, mat, Some(&mut index))?;
                if held.parts.len() + index.parts.len() > 4096 {
                    return Err(MANY);
                }
                index.end.checked_add(held.bytes.len() as u64).ok_or(SIZE)?;
                for p in &mut held.parts {
                    p.offset += index.end;
                }
                held.parts.append(&mut index.parts);
                if send.send(Message::Open(format, held, index.end)).is_err() {
                    return Ok(());
                }
                for range in read {
                    if send.send(Message::Output(index.slice(range)?)).is_err() {
                        break;
                    }
                }
                Ok(())
            })
            .unwrap_or(Err(BAD));
            if let Err(why) = result {
                let _ = send.send(Message::Failure(why));
            }
        })
        .map_err(|_| Stop::Why(LARGE))?;
    let mut pages = Pages {
        text,
        request,
        reply,
        cache: Vec::new(),
        start: 0,
    };
    let Message::Open(format, held, base) = pages.next()? else {
        return Err(Stop::Why(BAD));
    };
    *out = held;
    let data = Data::Hdf(Box::new(pages));
    Ok((
        format,
        Data::Appended(Box::new(data), base, std::mem::take(&mut out.bytes)),
    ))
}

impl<T: Text> Pages<T> {
    fn next(&mut self) -> Step<Message> {
        loop {
            match self.reply.recv().map_err(|_| Stop::Why(BAD))? {
                Message::Input(range, give) => {
                    let mut bytes = Vec::new();
                    rows::read(&mut self.text, range, &mut bytes)?;
                    give.send(bytes).map_err(|_| Stop::Why(BAD))?;
                }
                Message::Failure(reason) => return Err(Stop::Why(reason)),
                result => return Ok(result),
            }
        }
    }
    pub(in crate::table::array) fn read(
        &mut self,
        range: Range<u64>,
        into: &mut Vec<u8>,
    ) -> Result<()> {
        if range.start < self.start || range.end - self.start > self.cache.len() as u64 {
            self.request.send(range.clone()).map_err(|_| bad(BAD))?;
            match self.next() {
                Ok(Message::Output(bytes)) => {
                    self.cache = bytes;
                    self.start = range.start;
                }
                Err(Stop::Fail(e)) => return Err(e),
                _ => return Err(bad(BAD)),
            }
        }
        into.clear();
        into.extend(
            self.cache
                .get((range.start - self.start) as usize..(range.end - self.start) as usize)
                .ok_or_else(|| bad(SIZE))?,
        );
        Ok(())
    }
}
