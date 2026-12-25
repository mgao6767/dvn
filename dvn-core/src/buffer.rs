//! Chunk buffers that are used again instead of going back to the system.
//!
//! Every chunk read, decoded or compressed needs one or more buffers of its size. The
//! system hands out blocks this large as fresh zeroed pages, which costs about as much as
//! filling them. Here a dropped buffer waits in a pool that all threads share. A new one
//! may hold bytes of an earlier chunk, so every user overwrites exactly what it reads.
//!
//! On Unix the blocks of the pool do not come from the heap. A heap keeps what a thread
//! frees for that thread: with many workers under a small limit, where blocks are given
//! back all the time, the process then holds a few of them for every thread and exceeds
//! its limit by more the more processors there are. A block of the pool is mapped and
//! unmapped, so what is given back is gone.
use std::{
    ops::{Deref, DerefMut},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

/// Room for a chunk of 256 KiB, 512 KiB or 1 MiB with its header or the worst case of its compressed form.
const SIZES: [usize; 3] = [296 << 10, 592 << 10, 1184 << 10];
/// What a chunk of the usual length occupies.
pub const USUAL: usize = SIZES[0];
/// Shorter buffers come cheaply from the ordinary heap.
const SMALL: usize = 32 << 10;
/// Free bytes in front of new contents, so that a pack record needs no copy.
pub const HEAD: usize = 36;
static POOL: [Mutex<Vec<Block>>; 3] = [const { Mutex::new(Vec::new()) }; 3];
/// Bytes in buffers of these sizes, in use or waiting, and the limit from which on none
/// waits. Buffers in use are limited by their users.
static HELD: AtomicUsize = AtomicUsize::new(0);
static LIMIT: AtomicUsize = AtomicUsize::new(64 << 20);

/// Zeroed memory of one of the pooled sizes, straight from the system.
#[cfg(unix)]
struct Block {
    at: std::ptr::NonNull<u8>,
    len: usize,
}
// SAFETY: a block owns its pages, and nothing else points into them.
#[cfg(unix)]
unsafe impl Send for Block {}
// SAFETY: as above. Shared access only reads.
#[cfg(unix)]
unsafe impl Sync for Block {}
#[cfg(unix)]
impl Block {
    /// None if the system has no more room or allows the process no more mappings.
    fn new(len: usize) -> Option<Self> {
        // SAFETY: an anonymous private mapping at an address the system chooses touches
        // nothing that exists.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if at == libc::MAP_FAILED {
            return None;
        }
        std::ptr::NonNull::new(at.cast()).map(|at| Self { at, len })
    }
}
#[cfg(unix)]
impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: exactly the pages that `new` mapped, which nothing refers to any more.
        unsafe { libc::munmap(self.at.as_ptr().cast(), self.len) };
    }
}
#[cfg(unix)]
impl Deref for Block {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: `len` readable bytes that live as long as the block and were zeroed
        // by the system.
        unsafe { std::slice::from_raw_parts(self.at.as_ptr(), self.len) }
    }
}
#[cfg(unix)]
impl DerefMut for Block {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and the block is borrowed alone.
        unsafe { std::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) }
    }
}
/// Elsewhere the heap gives blocks this large back by itself.
#[cfg(not(unix))]
struct Block(Vec<u8>);
#[cfg(not(unix))]
impl Block {
    fn new(len: usize) -> Option<Self> {
        Some(Self(vec![0; len]))
    }
}
#[cfg(not(unix))]
impl Deref for Block {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}
#[cfg(not(unix))]
impl DerefMut for Block {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}
/// The memory of a buffer: its own, or a block of the pool with the number of its size.
enum Bytes {
    Heap(Vec<u8>),
    Pooled(Block, usize),
}
impl Default for Bytes {
    fn default() -> Self {
        Self::Heap(Vec::new())
    }
}
impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Heap(bytes) => bytes,
            Self::Pooled(block, _) => block,
        }
    }
}
impl DerefMut for Bytes {
    fn deref_mut(&mut self) -> &mut [u8] {
        match self {
            Self::Heap(bytes) => bytes,
            Self::Pooled(block, _) => block,
        }
    }
}

/// Set how many bytes all buffers may take before unused ones go back to the system.
pub fn limit(bytes: usize) {
    LIMIT.store(bytes, Relaxed);
    make_room();
}
/// Give unused buffers back while all of them together exceed the limit.
fn make_room() {
    for (pool, size) in POOL.iter().zip(SIZES) {
        while HELD.load(Relaxed) > LIMIT.load(Relaxed) {
            let Some(unused) = pool.lock().unwrap().pop() else {
                break;
            };
            drop(unused);
            HELD.fetch_sub(size, Relaxed);
        }
    }
}
/// Memory that contents of this length occupy.
pub fn footprint(len: usize) -> usize {
    match SIZES.iter().find(|size| HEAD + len <= **size) {
        Some(size) if len > SMALL => *size,
        _ => HEAD + len,
    }
}
/// A waiting buffer of this size, or a new one. Waiting buffers of other sizes make room.
fn take(class: usize) -> Bytes {
    if let Some(block) = POOL[class].lock().unwrap().pop() {
        return Bytes::Pooled(block, class);
    }
    HELD.fetch_add(SIZES[class], Relaxed);
    make_room();
    match Block::new(SIZES[class]) {
        Some(block) => Bytes::Pooled(block, class),
        // The heap may still have what the system refuses to map.
        None => {
            HELD.fetch_sub(SIZES[class], Relaxed);
            Bytes::Heap(vec![0; SIZES[class]])
        }
    }
}

#[derive(Default)]
pub struct Buffer {
    bytes: Bytes,
    start: usize,
    end: usize,
}
impl Buffer {
    /// A buffer of this length with arbitrary contents.
    pub fn new(len: usize) -> Self {
        let class = SIZES.iter().position(|size| HEAD + len <= *size);
        let bytes = match class {
            Some(class) if len > SMALL => take(class),
            _ => Bytes::Heap(vec![0; HEAD + len]),
        };
        Self {
            bytes,
            start: HEAD,
            end: HEAD + len,
        }
    }
    /// Memory that this buffer occupies, however little of it is filled.
    pub fn capacity(&self) -> usize {
        self.bytes.len()
    }
    pub fn copy(bytes: &[u8]) -> Self {
        let mut out = Self::new(bytes.len());
        out.copy_from_slice(bytes);
        out
    }
    /// Put a header right before the contents.
    pub fn prepend(&mut self, head: &[u8; HEAD]) {
        self.bytes[self.start - HEAD..self.start].copy_from_slice(head);
        self.start -= HEAD;
    }
    /// Whether the header fits and passing the buffer on wastes little memory.
    pub fn worth_keeping(&self) -> bool {
        self.start >= HEAD && self.len() > SMALL && self.len() * 2 >= self.bytes.len()
    }
    /// Drop bytes from the front without moving the rest.
    pub fn skip(&mut self, n: usize) {
        assert!(n <= self.len());
        self.start += n;
    }
    pub fn truncate(&mut self, len: usize) {
        self.end = self.end.min(self.start + len);
    }
}
impl From<Vec<u8>> for Buffer {
    fn from(bytes: Vec<u8>) -> Self {
        let end = bytes.len();
        Self {
            bytes: Bytes::Heap(bytes),
            start: 0,
            end,
        }
    }
}
impl Deref for Buffer {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }
}
impl DerefMut for Buffer {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes[self.start..self.end]
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        let Bytes::Pooled(block, class) = std::mem::take(&mut self.bytes) else {
            return;
        };
        if HELD.load(Relaxed) <= LIMIT.load(Relaxed)
            && let Ok(mut pool) = POOL[class].lock()
        {
            pool.push(block);
        } else {
            drop(block);
            HELD.fetch_sub(SIZES[class], Relaxed);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lengths_hold_for_every_size_and_after_reuse() {
        for round in 0..3u8 {
            let lens = SIZES.iter().flat_map(|s| [s - 1, *s, s + 1]);
            for len in [0, 1, SMALL, SMALL + 1].into_iter().chain(lens) {
                let mut b = Buffer::new(len);
                assert_eq!(b.len(), len);
                b.fill(round);
                if len > 40 {
                    b[36] = 77;
                    b.skip(36);
                    assert_eq!((b.len(), b[0]), (len - 36, 77));
                    b.truncate(3);
                    assert_eq!(b[..], [77, round, round]);
                    b.truncate(9);
                    assert_eq!(b.len(), 3);
                }
            }
        }
        let mut b = Buffer::new(100_000);
        b.fill(5);
        b.prepend(&[8; HEAD]);
        assert_eq!((b.len(), b[HEAD - 1], b[HEAD]), (100_036, 8, 5));
    }
}
