//! Chunks that were unpacked lately, for whoever needs the same ones next.
//!
//! Neighbouring chunks of a file mostly build on the same older chunks, and so do two
//! versions of it. Without this each of them would unpack those again. Every chunk in here
//! was checked against its ID when it was read. What is kept changes only the time that
//! something takes, never its result.
use crate::{Result, buffer::Buffer, format::Id, table::Shape};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

/// Whoever needs a chunk first fills its place, and others wait for that.
type Place = Arc<Mutex<Option<Arc<Buffer>>>>;
struct Held {
    key: Id,
    /// Set if these are the bytes of the chunk with its columns together.
    shape: Option<Shape>,
    place: Place,
    /// Bytes that it takes, once it is there.
    size: usize,
}
#[derive(Default)]
struct All {
    held: VecDeque<Held>,
    bytes: usize,
}
/// Chunks that stand alone, the one that was needed last at the end.
#[derive(Default)]
pub(crate) struct Recent {
    held: Mutex<All>,
    /// Memory that all of them may take.
    room: usize,
    /// Whether to keep chunks as well that nobody has asked for as a base yet.
    all: bool,
}
impl Recent {
    pub fn new(room: usize) -> Self {
        Self {
            room,
            ..Self::default()
        }
    }
    /// For a reader of two versions, where one version often builds on the other.
    pub fn of_all(room: usize) -> Self {
        Self {
            all: true,
            ..Self::new(room)
        }
    }
    /// The place for a chunk, or for its columns, which take about as many bytes.
    fn place(&self, key: &Id, shape: Option<&Shape>, len: usize) -> Place {
        // One that is not kept is still good for whoever holds it.
        if crate::buffer::footprint(len) > self.room {
            return Place::default();
        }
        let held = &mut self.held.lock().unwrap().held;
        let same = |h: &Held| h.key == *key && h.shape.as_ref() == shape;
        let found = held.iter().rposition(same).and_then(|n| held.remove(n));
        let entry = found.unwrap_or_else(|| Held {
            key: *key,
            shape: shape.cloned(),
            place: Place::default(),
            size: 0,
        });
        let place = entry.place.clone();
        held.push_back(entry);
        place
    }
    /// Count a chunk that is there now, and let go of the oldest beyond the room.
    fn count(&self, place: &Place, size: usize) {
        let mut all = self.held.lock().unwrap();
        let found = all.held.iter().rposition(|h| Arc::ptr_eq(&h.place, place));
        // Others may have let go of it already.
        let Some(n) = found else {
            return;
        };
        all.held[n].size = size;
        all.bytes += size;
        while all.bytes > self.room
            && let Some(old) = all.held.pop_front()
        {
            all.bytes -= old.size
        }
    }
    /// A chunk of this length, if it is here.
    pub fn find(&self, key: &Id, len: u32) -> Option<Arc<Buffer>> {
        if self.room == 0 {
            return None;
        }
        let held = &mut self.held.lock().unwrap().held;
        let same = |h: &Held| h.key == *key && h.shape.is_none();
        let n = held.iter().rposition(same)?;
        let bytes = held[n].place.try_lock().ok()?.clone()?;
        let entry = held.remove(n)?;
        held.push_back(entry);
        (bytes.len() == len as usize).then_some(bytes)
    }
    /// A chunk of this length, or its columns, from here or else from `make`.
    pub fn get(
        &self,
        key: &Id,
        shape: Option<&Shape>,
        len: u32,
        make: impl FnOnce() -> Result<Arc<Buffer>>,
    ) -> Result<Arc<Buffer>> {
        let place = self.place(key, shape, len as usize);
        let mut held = place.lock().unwrap();
        if let Some(bytes) = &*held {
            return Ok(bytes.clone());
        }
        let bytes = make()?;
        *held = Some(bytes.clone());
        drop(held);
        self.count(&place, bytes.capacity());
        Ok(bytes)
    }
    /// Keep a chunk that stands alone.
    pub fn keep(&self, key: &Id, bytes: &Arc<Buffer>) {
        let place = self.place(key, None, bytes.len());
        let new = match place.try_lock() {
            Ok(mut held) if held.is_none() => held.insert(bytes.clone()).capacity(),
            _ => return,
        };
        self.count(&place, new)
    }
    /// The same for one that was read for itself.
    pub fn read(&self, key: &Id, bytes: &Arc<Buffer>) {
        if self.all {
            self.keep(key, bytes)
        }
    }
}
#[cfg(test)]
impl Recent {
    /// How many are held, and whether they fit.
    pub fn holds(&self) -> (usize, bool) {
        let held = &self.held.lock().unwrap().held;
        let size = |h: &Held| h.place.lock().unwrap().as_ref().map_or(0, |b| b.capacity());
        (
            held.len(),
            held.iter().map(size).sum::<usize>() <= self.room,
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bad, buffer::USUAL};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    #[test]
    fn a_chunk_is_unpacked_once_and_the_oldest_go() {
        let len = 200_000;
        let bytes = |n: u8| Arc::new(Buffer::copy(&vec![n; len as usize]));
        let recent = Recent::new(3 * USUAL);
        let made = AtomicUsize::new(0);
        let get = |n: u8, shape: Option<&Shape>| {
            let make = || {
                made.fetch_add(1, Relaxed);
                Ok(bytes(n))
            };
            recent.get(&[n; 32], shape, len, make).unwrap()
        };
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| (0..3).for_each(|n| assert!(get(n, None)[..] == bytes(n)[..])));
            }
        });
        assert_eq!((made.load(Relaxed), recent.holds()), (3, (3, true)));
        // The columns of a chunk are something else than the chunk.
        get(2, Some(&Shape::Plain));
        assert_eq!((made.load(Relaxed), recent.holds()), (4, (3, true)));
        assert!(recent.find(&[0; 32], len).is_none());
        assert!(recent.find(&[2; 32], len).is_some());
        assert!(recent.find(&[2; 32], len - 1).is_none());
        // What fails is asked for again, and what does not fit is not kept.
        let fail = || Err(bad("no"));
        assert!(recent.get(&[9; 32], None, len, fail).is_err());
        assert!(get(9, None)[..] == bytes(9)[..]);
        let none = Recent::default();
        none.keep(&[1; 32], &bytes(1));
        assert!(none.find(&[1; 32], len).is_none() && none.holds() == (0, true));
    }
}
