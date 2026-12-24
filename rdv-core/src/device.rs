//! Experimental batch scanning with chunk IDs computed on a CUDA device.
//!
//! Boundaries, lookups, encoding and publication stay on the CPU. The rules are those of
//! [`crate::reuse`], applied to batches. While the device hashes one batch the workers
//! encode the previous one. IDs are content hashes, so a batch that fails on the device
//! can be hashed again on the CPU before anything is published.
use crate::{
    Error, Result, buffer::Buffer, format::*, gear::Gear, parallel, repo::Device, reuse::*,
};
use rdv_cuda::{Hasher, padded};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

const PREFIX: usize = 14;
const SLOTS: usize = 2;

pub(crate) struct Gpu {
    hasher: RefCell<Hasher>,
    /// Set by a failure that the caller allowed. The pinned buffers stay in use.
    retired: Cell<bool>,
    capacity: usize,
    required: bool,
}
fn failed(e: String) -> Error {
    Error::from(std::io::Error::new(std::io::ErrorKind::Unsupported, e))
}
impl Gpu {
    /// None selects the CPU path.
    pub(crate) fn open(device: Device) -> Result<Option<Self>> {
        let Device::Cuda {
            required,
            batch_mib,
        } = device
        else {
            return Ok(None);
        };
        if !(8..=256).contains(&batch_mib) {
            return Err(Error::invalid("use CUDA batches of 8 to 256 MiB"));
        }
        let capacity = batch_mib << 20;
        // Regular chunks hold at least 64 KiB. Only the last chunk of a file is smaller.
        match Hasher::open(SLOTS, capacity, capacity / (64 << 10) + 1) {
            Ok(hasher) => Ok(Some(Self {
                hasher: RefCell::new(hasher),
                retired: Cell::new(false),
                capacity,
                required,
            })),
            Err(e) if required => Err(failed(e)),
            Err(_) => Ok(None),
        }
    }
    /// Run one device call. A tolerated failure retires the device and returns None.
    fn attempt<T>(
        &self,
        slot: usize,
        call: impl FnOnce(&mut Hasher) -> std::result::Result<T, String>,
    ) -> Result<Option<T>> {
        let mut hasher = self.hasher.borrow_mut();
        if self.retired.get() {
            hasher.abandon(slot);
            return Ok(None);
        }
        match call(&mut hasher) {
            Ok(value) => Ok(Some(value)),
            Err(e) if self.required => Err(failed(e)),
            Err(_) => {
                self.retired.set(true);
                hasher.abandon(slot);
                Ok(None)
            }
        }
    }
}
struct Span {
    offset: u64,
    len: usize,
    base: Option<Id>,
    guess: Option<(Id, bool)>,
    unread: bool,
}
/// Spans with their messages, laid out as the device expects them.
struct Batch {
    spans: Vec<Span>,
    messages: Vec<(usize, usize)>,
    slot: usize,
    submitted: bool,
}
fn injected(submissions: usize) -> bool {
    cfg!(feature = "fault-injection")
        && std::env::var("RDV_TEST_GPU").is_ok_and(|n| n.parse() == Ok(submissions))
}

/// Bytes read ahead while looking for the next cut.
#[derive(Default)]
pub(crate) struct Ahead {
    buffer: Vec<u8>,
    offset: u64,
    start: usize,
    end: usize,
}
impl Ahead {
    /// The next chunk's worth of bytes at `offset`. Fewer than asked for means end of file.
    pub(crate) fn at(
        &mut self,
        offset: u64,
        longest: usize,
        left: usize,
        read: impl Fn(&mut [u8], u64) -> Result<usize>,
    ) -> Result<&[u8]> {
        self.buffer.resize(longest * 2, 0);
        let len = longest.min(left);
        let held = self.offset..=self.offset + (self.end - self.start) as u64;
        if held.contains(&offset) {
            self.start += (offset - self.offset) as usize;
        } else {
            (self.start, self.end) = (0, 0);
        }
        self.offset = offset;
        if self.end - self.start < len {
            self.buffer.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            self.end += read(&mut self.buffer[self.end..], offset + self.end as u64)?;
        }
        Ok(&self.buffer[self.start..self.end.min(self.start + len)])
    }
}

/// The batch counterpart of [`crate::reuse::scan`], with the same contract.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scan<R: Send>(
    gpu: &Gpu,
    read: impl Fn(usize, &mut [u8], u64) -> Result<usize> + Sync,
    size: u64,
    cuts: Cuts,
    workers: usize,
    old: impl FnMut() -> Result<Option<(Id, u32)>>,
    mut advance: impl FnMut(usize) -> Result<Option<Id>>,
    mut permit: impl FnMut(Option<Id>, bool) -> Option<Id>,
    work: impl Fn(Id, Option<Id>, Place<'_>, &[u8]) -> Result<R> + Sync,
    mut emit: impl FnMut(Id, R, Buffer) -> Result<Option<u64>>,
) -> Result<u64> {
    let mut prior = Prior::new(old)?;
    let mut ahead = Ahead::default();
    let mut flying: VecDeque<Batch> = VecDeque::new();
    let (mut at, mut shift) = (0u64, 0i64);
    let (mut pause, mut wait, mut submissions) = (1usize, 0usize, 0usize);
    while at < size || !flying.is_empty() {
        let slot = (0..SLOTS).find(|s| flying.iter().all(|b| b.slot != *s));
        let mut batch = Batch {
            spans: Vec::new(),
            messages: Vec::new(),
            slot: slot.unwrap_or(0),
            submitted: false,
        };
        if slot.is_some() {
            let mut hasher = gpu.hasher.borrow_mut();
            let buffer = hasher.staging(batch.slot);
            let mut used = 0;
            let mut unproven = flying
                .iter()
                .flat_map(|b| &b.spans)
                .any(|s| s.guess.is_some());
            while at < size {
                let left = (size - at).min(usize::MAX as u64) as usize;
                let old = if wait > 0 || matches!(cuts, Cuts::Fixed(_)) {
                    None
                } else {
                    prior
                        .at(at.checked_add_signed(-shift), None)?
                        .filter(|o| o.len as usize <= left && (!o.last || o.len as usize == left))
                };
                let longest = match cuts {
                    Cuts::Fixed(block) => block,
                    Cuts::Gear(target) => target * 4,
                };
                if used + padded(PREFIX + longest) > gpu.capacity || old.is_none() && unproven {
                    break;
                }
                let start = used + PREFIX;
                let span = match (old, cuts) {
                    (Some(old), _) => {
                        unproven = true;
                        let len = old.len as usize;
                        Span {
                            offset: at,
                            len,
                            base: permit(Some(old.id), false),
                            guess: Some((old.id, len == left)),
                            unread: true,
                        }
                    }
                    (None, Cuts::Fixed(block)) => Span {
                        offset: at,
                        len: block.min(left),
                        base: permit(advance(block.min(left))?, false),
                        guess: None,
                        unread: true,
                    },
                    (None, Cuts::Gear(target)) => {
                        wait = wait.saturating_sub(1);
                        let bytes = ahead.at(at, longest, left, |buf, at| read(0, buf, at))?;
                        let len = Gear::new(target).first_cut(bytes).unwrap_or(bytes.len());
                        buffer[start..start + len].copy_from_slice(&bytes[..len]);
                        Span {
                            offset: at,
                            len,
                            base: permit(advance(len)?, false),
                            guess: None,
                            unread: false,
                        }
                    }
                };
                if span.len == 0 {
                    return Err(Error::conflict("a file became shorter while it was read")
                        .named("file-changed-during-read"));
                }
                batch.messages.push((used, PREFIX + span.len));
                used += padded(PREFIX + span.len);
                at += span.len as u64;
                batch.spans.push(span);
            }
            fill(buffer, &batch, workers, &read)?;
            drop(hasher);
            if !batch.spans.is_empty() {
                submissions += 1;
                batch.submitted = gpu
                    .attempt(batch.slot, |hasher| {
                        if injected(submissions) {
                            return Err("injected device failure".into());
                        }
                        hasher.submit(batch.slot, &batch.messages)
                    })?
                    .is_some();
                flying.push_back(batch);
                // Keep the device busy: plan the next batch before settling this one.
                if flying.len() < SLOTS && at < size {
                    continue;
                }
            }
        }
        let Some(batch) = flying.pop_front() else {
            continue;
        };
        let digests = if batch.submitted {
            gpu.attempt(batch.slot, |hasher| hasher.wait(batch.slot))?
        } else {
            None
        };
        let hasher = gpu.hasher.borrow();
        let buffer = hasher.messages(batch.slot);
        let message = |n: usize| {
            let (start, len) = batch.messages[n];
            &buffer[start..start + len]
        };
        let numbers: Vec<usize> = (0..batch.spans.len()).collect();
        let outcomes = parallel::map(workers, &numbers, |&n| -> Result<Outcome<R>> {
            let (span, message) = (&batch.spans[n], message(n));
            let bytes = &message[PREFIX..];
            let key = match &digests {
                Some(digests) => digests[n],
                None => *blake3::hash(message).as_bytes(),
            };
            let base = match (span.guess, cuts) {
                (Some((old, _)), _) if old == key => None,
                (Some((_, eof)), Cuts::Gear(target)) => match Gear::new(target).first_cut(bytes) {
                    Some(n) if n == bytes.len() => span.base,
                    None if eof => span.base,
                    _ => return Ok(Outcome::Moved),
                },
                _ => span.base,
            };
            let place = Place {
                offset: span.offset,
                old: None,
                near: None,
            };
            Ok(Outcome::Chunk(key, work(key, base, place, bytes)?))
        });
        let mut settled = true;
        for (n, outcome) in outcomes.into_iter().enumerate() {
            let span = &batch.spans[n];
            match outcome? {
                Outcome::Marks(_) => unreachable!(),
                Outcome::Chunk(key, result) => {
                    if span.guess.is_some() {
                        advance(span.len)?;
                    } else if let Some(start) =
                        prior.find(key, span.offset.checked_add_signed(-shift))
                    {
                        shift = span.offset as i64 - start as i64;
                    }
                    emit(key, result, Buffer::copy(&message(n)[PREFIX..]))?;
                }
                Outcome::Moved => {
                    at = span.offset;
                    wait = pause;
                    pause = (pause * 2).min(64);
                    settled = false;
                    break;
                }
            }
        }
        drop(hasher);
        if !settled {
            for batch in flying.drain(..) {
                if batch.submitted {
                    gpu.attempt(batch.slot, |hasher| hasher.wait(batch.slot))?;
                }
            }
        }
    }
    Ok(at)
}
/// Write every message's domain prefix and padding, and read the spans not yet held.
fn fill(
    buffer: &mut [u8],
    batch: &Batch,
    workers: usize,
    read: &(impl Fn(usize, &mut [u8], u64) -> Result<usize> + Sync),
) -> Result<()> {
    let mut rest = buffer;
    let mut parts = Vec::new();
    for (span, &(_, length)) in batch.spans.iter().zip(&batch.messages) {
        let (part, tail) = rest.split_at_mut(padded(length));
        rest = tail;
        parts.push((span, part));
    }
    // Each worker keeps to one reader, and with it to one handle.
    let mut groups: Vec<(usize, Vec<_>)> = (0..workers).map(|n| (n, Vec::new())).collect();
    for (n, part) in parts.into_iter().enumerate() {
        groups[n % workers].1.push(part);
    }
    let groups: Vec<_> = groups.into_iter().map(std::sync::Mutex::new).collect();
    parallel::map(workers, &groups, |group| {
        let (worker, parts) = &mut *group.lock().unwrap();
        for (span, part) in parts {
            let end = PREFIX + span.len;
            part[..PREFIX].copy_from_slice(&domain(b'B', span.len as u64));
            part[end..].fill(0);
            if span.unread && read(*worker, &mut part[PREFIX..end], span.offset)? != span.len {
                return Err(Error::conflict("a file became shorter while it was read")
                    .named("file-changed-during-read"));
            }
        }
        Ok(())
    })
    .into_iter()
    .collect()
}
