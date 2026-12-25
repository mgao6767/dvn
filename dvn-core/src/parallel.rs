use crate::{Error, Result};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{self, Scope},
};

/// Apply `work` to every item on up to `threads` scoped workers. Results keep the order
/// of the items, whatever order the workers finish in.
pub(crate) fn map<T: Sync, R: Send>(
    threads: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let threads = threads.min(items.len());
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    let watch = crate::watch::current();
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                crate::watch::within(watch.clone(), || {
                    let mut local = Vec::new();
                    while let Some((n, item)) = {
                        let n = next.fetch_add(1, Ordering::Relaxed);
                        items.get(n).map(|item| (n, item))
                    } {
                        local.push((n, work(item)));
                    }
                    done.lock().unwrap().extend(local);
                })
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_unstable_by_key(|(n, _)| *n);
    done.into_iter().map(|(_, r)| r).collect()
}

struct Task<T, R> {
    item: T,
    answer: SyncSender<Result<R>>,
}
/// Memory that all items on their way share. An item counts with what it needs in any case.
/// The few that need `more` take that while they work.
#[derive(Default)]
pub(crate) struct Spare {
    room: usize,
    more: usize,
    taken: Mutex<Taken>,
    returned: Condvar,
}
#[derive(Default)]
struct Taken {
    /// What the items cost now.
    load: usize,
    /// Whether one of them has the part that is set aside for this. So one can always go
    /// on, and all others that wait for it in the end.
    aside: bool,
    /// Items that wait.
    waiting: usize,
}
impl Spare {
    fn new(room: usize, more: usize) -> Self {
        Self {
            room: room.saturating_sub(more),
            more,
            ..Self::default()
        }
    }
    /// Count another item. False if there is no room for it now. Items that work come first.
    fn add(&self, cost: usize, must: bool) -> bool {
        let mut taken = self.taken.lock().unwrap();
        let fits = taken.load.saturating_add(cost) <= self.room && taken.waiting == 0;
        if fits || must {
            taken.load += cost
        }
        fits || must
    }
    fn remove(&self, cost: usize) {
        self.taken.lock().unwrap().load -= cost;
        self.returned.notify_all()
    }
}
/// What one item takes on top, until it is dropped.
pub(crate) struct More<'a> {
    spare: &'a Spare,
    /// Whether it has any, and whether that is the part set aside.
    held: Option<bool>,
}
impl<'a> More<'a> {
    pub fn new(spare: &'a Spare) -> Self {
        Self { spare, held: None }
    }
    pub fn held(&self) -> bool {
        self.held.is_some()
    }
    /// Wait for it, if this has none yet.
    pub fn take(&mut self) {
        if self.held() {
            return;
        }
        let spare = self.spare;
        let mut taken = spare.taken.lock().unwrap();
        taken.waiting += 1;
        let aside = loop {
            if !taken.aside {
                taken.aside = true;
                break true;
            }
            if taken.load.saturating_add(spare.more) <= spare.room {
                taken.load += spare.more;
                break false;
            }
            taken = spare.returned.wait(taken).unwrap()
        };
        taken.waiting -= 1;
        self.held = Some(aside)
    }
    pub fn release(&mut self) {
        if let Some(aside) = self.held.take() {
            let mut taken = self.spare.taken.lock().unwrap();
            if aside {
                taken.aside = false
            } else {
                taken.load -= self.spare.more
            }
            drop(taken);
            self.spare.returned.notify_all()
        }
    }
}
impl Drop for More<'_> {
    fn drop(&mut self) {
        self.release()
    }
}
/// Items on their way through the workers, oldest first.
struct Flight<'s, T, R, W, E> {
    threads: usize,
    spare: &'s Spare,
    spawned: usize,
    /// Items that may be on their way at once, whatever they cost.
    most: usize,
    /// A lone item stays here and never costs a thread.
    first: Option<(T, usize)>,
    submit: SyncSender<Task<T, R>>,
    tasks: Arc<Mutex<Receiver<Task<T, R>>>>,
    waiting: VecDeque<(Receiver<Result<R>>, usize)>,
    work: &'s W,
    emit: E,
}
impl<'s, T, R, W, E> Flight<'s, T, R, W, E>
where
    T: Send + 's,
    R: Send + 's,
    W: Fn(T, &Spare) -> Result<R> + Sync,
    E: FnMut(R) -> Result<()>,
{
    fn push<'e>(&mut self, scope: &'s Scope<'s, 'e>, item: T, cost: usize) -> Result<()> {
        crate::watch::check()?;
        if self.threads <= 1 {
            return (self.emit)((self.work)(item, self.spare)?);
        }
        if self.spawned == 0 && self.first.is_none() && self.waiting.is_empty() {
            self.first = Some((item, cost));
            return Ok(());
        }
        if let Some((first, cost)) = self.first.take() {
            self.submit(scope, first, cost)?;
        }
        self.submit(scope, item, cost)
    }
    fn submit<'e>(&mut self, scope: &'s Scope<'s, 'e>, item: T, cost: usize) -> Result<()> {
        if self.spawned < self.threads {
            self.spawned += 1;
            let (tasks, work, spare) = (self.tasks.clone(), self.work, self.spare);
            let watch = crate::watch::current();
            scope.spawn(move || {
                crate::watch::within(watch, || {
                    loop {
                        let Ok(task) = tasks.lock().unwrap().recv() else {
                            break;
                        };
                        let _ = task.answer.send(work(task.item, spare));
                    }
                })
            });
        }
        while self.waiting.len() >= self.threads * 2
            || self.waiting.len() >= self.most
            || !self.spare.add(cost, self.waiting.is_empty())
        {
            self.settle()?;
        }
        let (answer, waiting) = sync_channel(1);
        self.submit
            .send(Task { item, answer })
            .map_err(|_| Error::unsupported("workers stopped"))?;
        self.waiting.push_back((waiting, cost));
        Ok(())
    }
    fn settle(&mut self) -> Result<()> {
        if let Some((oldest, cost)) = self.waiting.pop_front() {
            let result = oldest
                .recv()
                .map_err(|_| Error::unsupported("worker stopped before finishing"));
            self.spare.remove(cost);
            let result = result?;
            (self.emit)(result?)?;
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        if let Some((only, _)) = self.first.take() {
            (self.emit)((self.work)(only, self.spare)?)?;
        }
        while !self.waiting.is_empty() {
            self.settle()?;
        }
        Ok(())
    }
}
/// Run `work` on up to `threads` workers for every item that `produce` pushes. `emit` sees
/// the results in the order of the items, on the calling thread. The first error ends it.
/// All items on their way together cost at most `room`, or there is only one of them.
pub(crate) fn ordered<T: Send, R: Send>(
    limits: (usize, usize),
    cost: impl Fn(&T) -> usize,
    work: impl Fn(T) -> Result<R> + Sync,
    emit: impl FnMut(R) -> Result<()>,
    produce: impl FnOnce(&mut dyn FnMut(T) -> Result<()>) -> Result<()>,
) -> Result<()> {
    ordered_within(limits, usize::MAX, cost, work, emit, |push| {
        produce(&mut |item| push(Some(item)))
    })
}
/// Like `ordered`, with at most `most` items on their way: when an item is pushed, `emit`
/// has seen every item that came `most` or more places before it. Pushing `None` waits
/// until `emit` has seen all items so far.
pub(crate) fn ordered_within<T: Send, R: Send>(
    (threads, room): (usize, usize),
    most: usize,
    cost: impl Fn(&T) -> usize,
    work: impl Fn(T) -> Result<R> + Sync,
    emit: impl FnMut(R) -> Result<()>,
    produce: impl FnOnce(&mut dyn FnMut(Option<T>) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let work = |item, _: &Spare| work(item);
    run((threads, room, 0), most, cost, work, emit, produce)
}
/// Like `ordered`, for work of which some may need up to `more` on top of its cost. It takes
/// that with `More` when it does.
pub(crate) fn ordered_growing<T: Send, R: Send>(
    (threads, room): (usize, usize),
    more: usize,
    cost: impl Fn(&T) -> usize,
    work: impl Fn(T, &Spare) -> Result<R> + Sync,
    emit: impl FnMut(R) -> Result<()>,
    produce: impl FnOnce(&mut dyn FnMut(T) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let limits = (threads, room, more);
    run(limits, usize::MAX, cost, work, emit, |push| {
        produce(&mut |item| push(Some(item)))
    })
}
fn run<T: Send, R: Send>(
    (threads, room, more): (usize, usize, usize),
    most: usize,
    cost: impl Fn(&T) -> usize,
    work: impl Fn(T, &Spare) -> Result<R> + Sync,
    emit: impl FnMut(R) -> Result<()>,
    produce: impl FnOnce(&mut dyn FnMut(Option<T>) -> Result<()>) -> Result<()>,
) -> Result<()> {
    let (work, spare) = (&work, &Spare::new(room, more));
    thread::scope(|scope| {
        let (submit, tasks) = sync_channel(threads * 2);
        let mut flight = Flight {
            threads,
            spare,
            spawned: 0,
            most,
            first: None,
            submit,
            tasks: Arc::new(Mutex::new(tasks)),
            waiting: VecDeque::new(),
            work,
            emit,
        };
        produce(&mut |item| match item {
            Some(item) => {
                let cost = cost(&item);
                flight.push(scope, item, cost)
            }
            None => flight.finish(),
        })?;
        flight.finish()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn work_that_grows_shares_the_room_and_always_ends() {
        for (room, threads) in [(0, 4), (100, 4), (460, 8)] {
            let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let mut seen = Vec::new();
            ordered_growing(
                (threads, room),
                100,
                |_| 100,
                |n: usize, spare| {
                    let order = Ordering::SeqCst;
                    let count = |by: usize| peak.fetch_max(now.fetch_add(by, order) + by, order);
                    count(100);
                    let mut more = More::new(spare);
                    for _ in 0..n % 3 {
                        more.take();
                        count(100);
                        thread::sleep(std::time::Duration::from_micros(200));
                        now.fetch_sub(100, order);
                        more.release()
                    }
                    now.fetch_sub(100, order);
                    Ok(n)
                },
                |n| {
                    seen.push(n);
                    Ok(())
                },
                |push| (0..200).try_for_each(push),
            )
            .unwrap();
            assert!(seen.into_iter().eq(0..200));
            // Without room for more, one works at a time and still can grow.
            assert!(peak.into_inner() <= room.max(200));
        }
    }
}
