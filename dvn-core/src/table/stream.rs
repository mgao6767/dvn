//! A position in plain, gzip or zlib data. A copy of the decoder
//! can resume at that position without unpacking the file to disk.
//! R can resume each column independently. MATLAB can return to the
//! start of a compressed matrix.
use super::reader::{Step, Stop};
use crate::{Error, Result, rows::Text};
use libz_rs_sys as zlib;
use std::sync::Arc;

/// Files that unpack to no more than this are kept in memory.
const HELD: usize = 8 << 20;
/// Bytes that are unpacked in one go.
const OUT: usize = 16 << 10;

const CUT: &str = "the file ends too early";
const MORE: &str = "something follows after its data";

/// A piece can end between the two bytes of the gzip signature.
pub(super) fn gzip(size: u64, text: &mut impl Text) -> Result<bool> {
    if size < 2 {
        return Ok(false);
    }
    Ok(match text.after(0, 2)? {
        [0x1f] => text.after(1, 2)?.first() == Some(&0x8b),
        bytes => bytes.starts_with(b"\x1f\x8b"),
    })
}

/// A decoder of gzip or zlib that can be copied.
struct Unpack(Box<zlib::z_stream>, &'static str);
// SAFETY: the state belongs to this value alone, and its allocator works on any thread. The
// pointers to input and output are set for every call and not used after it.
unsafe impl Send for Unpack {}
// SAFETY: nothing but `copy` works on a shared value, and that only reads the state.
unsafe impl Sync for Unpack {}
impl Unpack {
    fn new(window: i32) -> Step<Self> {
        let mut state = Box::new(zlib::z_stream::default());
        let size = size_of::<zlib::z_stream>() as i32;
        // SAFETY: the stream is valid, and the version and the size are those of this crate.
        // The longest window with a gzip (31) or zlib (15) header.
        let told = unsafe { zlib::inflateInit2_(&mut *state, window, zlib::zlibVersion(), size) };
        match told {
            zlib::Z_OK => Ok(Self(
                state,
                if window == 31 {
                    "its gzip data is damaged"
                } else {
                    "its zlib data is damaged"
                },
            )),
            _ => Err(Error::unsupported("no memory to unpack a file").into()),
        }
    }
    fn copy(&self) -> Step<Self> {
        let mut state = Box::new(zlib::z_stream::default());
        // SAFETY: the source was initialised by `new` or `copy`, and the target is valid for
        // writes. It gets a state of its own.
        let told = unsafe { zlib::inflateCopy(&mut *state, &*self.0) };
        match told {
            zlib::Z_OK => Ok(Self(state, self.1)),
            _ => Err(Error::unsupported("no memory to unpack a file").into()),
        }
    }
    /// Tells how much was read and written, and whether this was the end, which also means
    /// that the checksum is right.
    fn step(&mut self, input: &[u8], out: &mut [u8]) -> Step<(usize, usize, bool)> {
        let (read, wrote) = (input.len().min(1 << 30), out.len().min(1 << 30));
        self.0.next_in = input.as_ptr().cast_mut();
        self.0.avail_in = read as u32;
        self.0.next_out = out.as_mut_ptr();
        self.0.avail_out = wrote as u32;
        // SAFETY: the state is initialised, and both buffers are as long as is said.
        let told = unsafe { zlib::inflate(&mut *self.0, zlib::Z_NO_FLUSH) };
        let read = read - self.0.avail_in as usize;
        let wrote = wrote - self.0.avail_out as usize;
        match told {
            zlib::Z_OK | zlib::Z_BUF_ERROR => Ok((read, wrote, false)),
            zlib::Z_STREAM_END => Ok((read, wrote, true)),
            _ => Err(Stop::Why(self.1)),
        }
    }
}
impl Drop for Unpack {
    fn drop(&mut self) {
        // SAFETY: the state was initialised and is not used again.
        unsafe { zlib::inflateEnd(&mut *self.0) };
    }
}

enum Way {
    /// All of it, unpacked.
    Held(Arc<Vec<u8>>),
    /// The file itself.
    Plain,
    Packed(Unpack),
}
impl Way {
    fn copy(&self) -> Step<Self> {
        Ok(match self {
            Self::Held(bytes) => Self::Held(bytes.clone()),
            Self::Plain => Self::Plain,
            Self::Packed(unpack) => Self::Packed(unpack.copy()?),
        })
    }
}
/// A place in the unpacked bytes, and a way to go on from there.
pub(super) struct Cursor {
    from: Way,
    /// Bytes of the file, and how many of them were read. What is held counts instead.
    size: u64,
    at: u64,
    ended: bool,
    /// Unpacked bytes, and how many of them were used.
    out: Vec<u8>,
    used: usize,
    /// A digest of what is used, and from where on in `out` it lacks that.
    tap: Option<blake3::Hasher>,
    tapped: usize,
}
impl Cursor {
    fn start(size: u64, from: Way) -> Self {
        Self {
            from,
            size,
            at: 0,
            ended: false,
            out: Vec::new(),
            used: 0,
            tap: None,
            tapped: 0,
        }
    }
    /// One plain or zlib-compressed element within a container.
    pub fn region(range: std::ops::Range<u64>, compressed: bool) -> Step<Self> {
        let way = if compressed {
            Way::Packed(Unpack::new(15)?)
        } else {
            Way::Plain
        };
        Ok(Self {
            at: range.start,
            ..Self::start(range.end, way)
        })
    }
    pub fn open(size: u64, text: &mut impl Text) -> Step<Self> {
        if gzip(size, text)? {
            Self::gzip(size, text)
        } else {
            Ok(Self::start(size, Way::Plain))
        }
    }
    pub fn gzip(size: u64, text: &mut impl Text) -> Step<Self> {
        let start = |from| Self::start(size, from);
        let mut some = start(Way::Packed(Unpack::new(31)?));
        let mut all = Vec::new();
        while all.len() <= HELD {
            if !some.fill(text)? {
                let size = all.len() as u64;
                return Ok(Self {
                    size,
                    ..start(Way::Held(Arc::new(all)))
                });
            }
            all.extend_from_slice(&some.out);
            some.used = some.out.len()
        }
        Ok(start(Way::Packed(Unpack::new(31)?)))
    }
    /// Whether a copy takes memory for a decoder.
    pub fn packed(&self) -> bool {
        matches!(self.from, Way::Packed(_))
    }
    /// The same place once more.
    pub fn copy(&self) -> Step<Self> {
        Ok(Self {
            from: self.from.copy()?,
            size: self.size,
            at: self.at,
            ended: self.ended,
            out: self.out[self.used..].to_vec(),
            used: 0,
            tap: None,
            tapped: 0,
        })
    }
    /// Take in more bytes, once all are used. False at the end.
    fn fill(&mut self, text: &mut impl Text) -> Step<bool> {
        crate::watch::check()?;
        self.flush();
        (self.used, self.tapped) = (0, 0);
        self.out.clear();
        let left = self.size - self.at;
        match &mut self.from {
            Way::Held(bytes) => {
                let at = self.at as usize;
                self.out
                    .extend_from_slice(&bytes[at..bytes.len().min(at + OUT)]);
                self.at += self.out.len() as u64
            }
            Way::Plain if left == 0 => {}
            Way::Plain => {
                let part = text.after(self.at, self.size)?;
                self.out.extend_from_slice(&part[..part.len().min(OUT)]);
                if self.out.is_empty() {
                    return Err(Stop::Why(CUT));
                }
                self.at += self.out.len() as u64
            }
            Way::Packed(unpack) => {
                self.out.resize(OUT, 0);
                let mut wrote = 0;
                while wrote == 0 && !self.ended {
                    let input = match self.at < self.size {
                        true => text.after(self.at, self.size)?,
                        false => &[],
                    };
                    let (read, some, ended) = unpack.step(input, &mut self.out)?;
                    if (read, some, ended) == (0, 0, false) {
                        return Err(Stop::Why(CUT));
                    }
                    self.at += read as u64;
                    self.ended = ended;
                    wrote = some;
                    if ended && self.at < self.size {
                        return Err(Stop::Why(MORE));
                    }
                }
                self.out.truncate(wrote)
            }
        }
        Ok(!self.out.is_empty())
    }
    fn available(&mut self, text: &mut impl Text) -> Step<&[u8]> {
        if self.used == self.out.len() {
            self.fill(text)?;
        }
        Ok(&self.out[self.used..])
    }
    /// The bytes that are here, at least one.
    pub fn some(&mut self, text: &mut impl Text) -> Step<&[u8]> {
        match self.available(text)? {
            [] => Err(Stop::Why(CUT)),
            bytes => Ok(bytes),
        }
    }
    /// Go past bytes that `some` gave.
    pub fn eat(&mut self, n: usize) {
        self.used += n
    }
    /// Fill a buffer across pieces. A short prefix is enough for
    /// some signatures. Values and samples always need every byte.
    pub fn read(&mut self, text: &mut impl Text, into: &mut [u8]) -> Step<usize> {
        let mut filled = 0;
        while filled < into.len() {
            let part = self.available(text)?;
            if part.is_empty() {
                break;
            }
            let n = part.len().min(into.len() - filled);
            into[filled..filled + n].copy_from_slice(&part[..n]);
            self.eat(n);
            filled += n;
        }
        Ok(filled)
    }
    pub fn take(&mut self, text: &mut impl Text, into: &mut [u8]) -> Step<()> {
        if self.read(text, into)? != into.len() {
            return Err(Stop::Why(CUT));
        }
        Ok(())
    }
    pub fn array<const N: usize>(&mut self, text: &mut impl Text) -> Step<[u8; N]> {
        if let Some(bytes) = self.out[self.used..].first_chunk() {
            self.used += N;
            return Ok(*bytes);
        }
        let mut bytes = [0; N];
        self.take(text, &mut bytes)?;
        Ok(bytes)
    }
    pub fn int(&mut self, text: &mut impl Text) -> Step<i32> {
        self.array(text).map(i32::from_be_bytes)
    }
    pub fn skip(&mut self, mut n: u64, text: &mut impl Text) -> Step<()> {
        while n != 0 {
            let here = (self.out.len() - self.used) as u64;
            if here == 0 && self.tap.is_none() && !self.packed() {
                self.at = self
                    .at
                    .checked_add(n)
                    .filter(|at| *at <= self.size)
                    .ok_or(Stop::Why(CUT))?;
                return Ok(());
            }
            let some = self.some(text)?.len() as u64;
            self.eat(some.min(n) as usize);
            n -= some.min(n)
        }
        Ok(())
    }
    /// Nothing may follow. This also checks the checksum of the whole file.
    pub fn end(&mut self, text: &mut impl Text) -> Step<()> {
        match self.used == self.out.len() && !self.fill(text)? {
            true => Ok(()),
            false => Err(Stop::Why(MORE)),
        }
    }

    /// Start a digest of all that is used from here on.
    pub fn tap(&mut self) {
        self.tap = Some(blake3::Hasher::new());
        self.tapped = self.used
    }
    fn flush(&mut self) {
        if let Some(tap) = &mut self.tap {
            tap.update(&self.out[self.tapped..self.used]);
            self.tapped = self.used
        }
    }
    /// Leave out of it what this does, and put these bytes in its place.
    pub fn untapped<R>(&mut self, f: impl FnOnce(&mut Self) -> Step<(R, Vec<u8>)>) -> Step<R> {
        self.flush();
        let tap = self.tap.take();
        let (found, instead) = f(self)?;
        self.tap = tap;
        if let Some(tap) = &mut self.tap {
            tap.update(&instead);
        }
        self.tapped = self.used;
        Ok(found)
    }
    pub fn digest(&mut self) -> [u8; 16] {
        self.flush();
        let mut out = [0; 16];
        if let Some(tap) = self.tap.take() {
            out.copy_from_slice(&tap.finalize().as_bytes()[..16])
        }
        out
    }
}
