//! Following an operation from another thread, and stopping it.
use crate::{Error, Result};
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

/// Tells how far an operation has come, and can stop it, from any thread. It works with
/// everything in this library that takes long:
///
/// ```no_run
/// # fn main() -> rdv_core::Result<()> {
/// let repo = rdv_core::Repo::open("research".as_ref(), false)?;
/// let watch = rdv_core::Watch::new();
/// let other = watch.clone();
/// std::thread::spawn(move || {
///     println!("{} bytes read", other.bytes());
///     other.cancel()
/// });
/// match watch.run(|| repo.verify()) {
///     Err(e) if e.kind() == rdv_core::ErrorKind::Cancelled => println!("stopped"),
///     other => println!("{} chunks", other?.chunks),
/// }
/// # Ok(())
/// # }
/// ```
///
/// An operation that is cancelled leaves the repository and the working files as they were.
/// Once a checkout has started to move files, or a commit is about to be published, it is
/// finished instead. A cancelled watch stays cancelled, so take a new one for each job.
#[derive(Clone, Debug, Default)]
pub struct Watch(Arc<Seen>);
#[derive(Debug, Default)]
struct Seen {
    bytes: AtomicU64,
    cancelled: AtomicBool,
}
thread_local! {
    static CURRENT: RefCell<Option<Watch>> = const { RefCell::new(None) };
}
/// Puts the watch back that the thread had before.
struct Before(Option<Watch>);
impl Drop for Before {
    fn drop(&mut self) {
        CURRENT.set(self.0.take())
    }
}
impl Watch {
    pub fn new() -> Self {
        Self::default()
    }
    /// Do this work, on this thread, under the watch.
    pub fn run<R>(&self, work: impl FnOnce() -> R) -> R {
        within(Some(self.clone()), work)
    }
    /// Bytes that were read so far, from working files and from the repository. What is
    /// needed twice may be read twice.
    pub fn bytes(&self) -> u64 {
        self.0.bytes.load(Relaxed)
    }
    /// Ask the work to end soon, with an error of the kind `Cancelled`.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Relaxed)
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Relaxed)
    }
}
/// Do this work under that watch, or under none. Threads that help pass theirs on.
pub(crate) fn within<R>(watch: Option<Watch>, work: impl FnOnce() -> R) -> R {
    let _before = Before(CURRENT.replace(watch));
    work()
}
pub(crate) fn current() -> Option<Watch> {
    CURRENT.with_borrow(Clone::clone)
}
/// Note that so many bytes were read, and stop here if the work was cancelled.
pub(crate) fn read(bytes: usize) -> Result<()> {
    CURRENT.with_borrow(|watch| match watch {
        Some(watch) => {
            watch.0.bytes.fetch_add(bytes as u64, Relaxed);
            match watch.is_cancelled() {
                true => Err(cancelled()),
                false => Ok(()),
            }
        }
        None => Ok(()),
    })
}
pub(crate) fn check() -> Result<()> {
    read(0)
}
pub(crate) fn cancelled() -> Error {
    Error::unsupported("cancelled before it was done").named("cancelled")
}
