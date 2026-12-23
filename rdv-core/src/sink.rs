//! Writes pack records while checksumming them and starting their sync on other threads.
//!
//! Small packs stay on the calling thread. Nothing here publishes a file: the caller
//! finishes the sink, writes the footer and syncs once more before renaming.
use crate::{
    Error, Result,
    buffer::{Buffer, HEAD},
};
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{Builder, JoinHandle},
};

/// Bytes that go to the other threads together.
pub(crate) const PART: usize = 4 << 20;
/// Short records are gathered in a buffer of this size.
const GATHER: usize = 1 << 20;
/// Bytes written between requests to start syncing.
const SYNC_EVERY: usize = 64 << 20;

pub(crate) struct Sink {
    /// Long records in the buffers they arrived in, and gathered short ones between them.
    part: Vec<Buffer>,
    /// Memory that these take, which is more than their contents.
    held: usize,
    /// Parts being filled, written or checksummed at any time.
    parts: usize,
    /// The buffer that gathers short records, and how much of it is used.
    short: Option<(Buffer, usize)>,
    /// Write each part at once, which a hard disk needs for its full speed.
    whole: bool,
    /// Taken by the writing thread once the pack outgrows one part.
    file: Option<Steady>,
    digest: Option<blake3::Hasher>,
    pipe: Option<Pipe>,
}
type Part = Arc<Vec<Buffer>>;
struct Pipe {
    write: SyncSender<Part>,
    digest: Option<SyncSender<Part>>,
    failed: Arc<AtomicBool>,
    writer: JoinHandle<io::Result<File>>,
    hasher: Option<JoinHandle<blake3::Hasher>>,
}
/// A file whose sync starts while it is still being written. Small files start no thread.
pub(crate) struct Steady {
    file: File,
    path: PathBuf,
    unsynced: usize,
    syncer: Option<(SyncSender<()>, JoinHandle<io::Result<()>>)>,
}
impl Steady {
    pub fn new(file: File, path: &Path) -> Self {
        Self {
            file,
            path: path.to_owned(),
            unsynced: 0,
            syncer: None,
        }
    }
    /// Ask for a sync through a second handle, so that writes continue meanwhile.
    fn ask(&mut self) -> io::Result<()> {
        if self.syncer.is_none() {
            let file = File::options().write(true).open(&self.path)?;
            let (ask, asked) = sync_channel::<()>(1);
            let thread = Builder::new().name("rdv-sync".into()).spawn(move || {
                let mut result = Ok(());
                for () in asked {
                    result = result.and_then(|()| file.sync_data());
                }
                result
            })?;
            self.syncer = Some((ask, thread));
        }
        if let Some((ask, _)) = &self.syncer
            && ask.try_send(()).is_ok()
        {
            self.unsynced = 0;
        }
        Ok(())
    }
    fn settle(&mut self) -> io::Result<()> {
        let Some((ask, thread)) = self.syncer.take() else {
            return Ok(());
        };
        drop(ask);
        thread.join().unwrap_or_else(|_| Err(stopped()))
    }
    /// End the background work. The caller still has to sync the file once more.
    pub fn finish(mut self) -> io::Result<File> {
        self.settle()?;
        // A second handle to the same open file, because `Drop` prevents moving it out.
        self.file.try_clone()
    }
}
impl Write for Steady {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.file.write(bytes)?;
        self.unsynced += n;
        if self.unsynced >= SYNC_EVERY {
            self.ask()?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
impl Drop for Steady {
    fn drop(&mut self) {
        // The caller may remove the file next, so no thread may still hold it.
        let _ = self.settle();
    }
}
fn write_parts(
    mut file: Steady,
    parts: Receiver<Part>,
    failed: &AtomicBool,
    whole: bool,
) -> io::Result<File> {
    let mut result = Ok(());
    let mut joined = Vec::new();
    for part in parts {
        // Keep taking parts after a failure, so that the sender never waits.
        if result.is_ok() {
            result = if whole {
                part.iter()
                    .for_each(|bytes| joined.extend_from_slice(bytes));
                let full = joined.len() / PART * PART;
                file.write_all(&joined[..full]).map(|()| {
                    joined.drain(..full);
                })
            } else {
                part.iter().try_for_each(|bytes| file.write_all(bytes))
            };
            failed.store(result.is_err(), Ordering::Relaxed);
        }
    }
    result.and_then(|()| file.write_all(&joined))?;
    file.finish()
}
fn stopped() -> io::Error {
    io::Error::other("pack writer stopped before finishing")
}
impl Pipe {
    fn start(
        file: Steady,
        digest: Option<blake3::Hasher>,
        whole: bool,
        parts: usize,
    ) -> io::Result<Self> {
        // One part is being filled and one is in the hands of each thread.
        let queue = parts.saturating_sub(2);
        let failed = Arc::new(AtomicBool::new(false));
        let (hash, hasher) = match digest {
            None => (None, None),
            Some(mut digest) => {
                let (hash, parts) = sync_channel::<Part>(queue);
                let thread = Builder::new().name("rdv-digest".into()).spawn(move || {
                    for part in parts {
                        for bytes in &*part {
                            digest.update(bytes);
                        }
                    }
                    digest
                })?;
                (Some(hash), Some(thread))
            }
        };
        let (write, parts) = sync_channel(queue);
        let flag = failed.clone();
        let writer = Builder::new()
            .name("rdv-write".into())
            .spawn(move || write_parts(file, parts, &flag, whole))?;
        Ok(Self {
            write,
            digest: hash,
            failed,
            writer,
            hasher,
        })
    }
    fn send(&self, part: Vec<Buffer>) -> bool {
        let part = Arc::new(part);
        self.digest
            .as_ref()
            .is_none_or(|digest| digest.send(part.clone()).is_ok())
            && self.write.send(part).is_ok()
            && !self.failed.load(Ordering::Relaxed)
    }
    /// Let the threads finish what they were given.
    fn join(self) -> io::Result<(File, Option<blake3::Hasher>)> {
        drop((self.write, self.digest));
        let digest = self.hasher.map(JoinHandle::join);
        let file = self.writer.join().unwrap_or_else(|_| Err(stopped()))?;
        Ok((file, digest.transpose().map_err(|_| stopped())?))
    }
}
impl Sink {
    /// Continue `file`, which exists at `path`. The digest covers only what is pushed.
    pub fn new(file: File, path: &Path, digest: bool, whole: bool, parts: usize) -> Self {
        Self {
            part: Vec::new(),
            held: 0,
            parts,
            short: None,
            whole,
            file: Some(Steady::new(file, path)),
            digest: digest.then(blake3::Hasher::new),
            pipe: None,
        }
    }
    /// Add a record. A long payload is passed on in its own buffer instead of being copied.
    pub fn push(&mut self, head: &[u8; HEAD], mut payload: Buffer) -> Result<()> {
        if self.held >= PART {
            self.pass()?;
        }
        if payload.worth_keeping() {
            self.gathered();
            payload.prepend(head);
            self.held += payload.capacity();
            self.part.push(payload);
        } else {
            self.gather(head);
            self.gather(&payload);
        }
        Ok(())
    }
    fn gather(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let held = &mut self.held;
            let (buffer, used) = self.short.get_or_insert_with(|| {
                let buffer = Buffer::new(GATHER);
                *held += buffer.capacity();
                (buffer, 0)
            });
            let (now, later) = bytes.split_at(bytes.len().min(GATHER - *used));
            buffer[*used..*used + now.len()].copy_from_slice(now);
            *used += now.len();
            bytes = later;
            if *used == GATHER {
                self.gathered();
            }
        }
    }
    /// Close the gathering buffer, which keeps the records in order.
    fn gathered(&mut self) {
        if let Some((mut buffer, used)) = self.short.take() {
            buffer.truncate(used);
            self.part.push(buffer);
        }
    }
    fn pass(&mut self) -> Result<()> {
        self.gathered();
        if let Some(file) = self.file.take() {
            self.pipe = Some(Pipe::start(
                file,
                self.digest.take(),
                self.whole,
                self.parts,
            )?);
        }
        let pipe = self.pipe.as_ref().ok_or_else(stopped)?;
        self.held = 0;
        if !pipe.send(std::mem::take(&mut self.part)) {
            let error = self.pipe.take().map(Pipe::join);
            return Err(match error {
                Some(Err(e)) => e.into(),
                _ => Error::from(stopped()),
            });
        }
        Ok(())
    }
    /// Write everything and return the file, positioned after the last record.
    pub fn finish(mut self) -> Result<(File, Option<blake3::Hash>)> {
        self.gathered();
        let (mut file, mut digest) = match self.pipe.take() {
            Some(pipe) => pipe.join()?,
            None => (
                self.file.take().ok_or_else(stopped)?.finish()?,
                self.digest.take(),
            ),
        };
        for bytes in &self.part {
            file.write_all(bytes)?;
            if let Some(digest) = &mut digest {
                digest.update(bytes);
            }
        }
        Ok((file, digest.map(|d| d.finalize())))
    }
}
impl Drop for Sink {
    fn drop(&mut self) {
        // The caller may remove the file next, so no thread may still hold it.
        if let Some(pipe) = self.pipe.take() {
            let _ = pipe.join();
        }
    }
}
