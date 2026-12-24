use crate::{Error, Result};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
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
/// Items on their way through the workers, oldest first.
struct Flight<'s, T, R, W, E> {
    threads: usize,
    /// Bytes that all items on their way may cost, and what they cost now.
    room: usize,
    load: usize,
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
    W: Fn(T) -> Result<R> + Sync,
    E: FnMut(R) -> Result<()>,
{
    fn push<'e>(&mut self, scope: &'s Scope<'s, 'e>, item: T, cost: usize) -> Result<()> {
        crate::watch::check()?;
        if self.threads <= 1 {
            return (self.emit)((self.work)(item)?);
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
            let (tasks, work) = (self.tasks.clone(), self.work);
            let watch = crate::watch::current();
            scope.spawn(move || {
                crate::watch::within(watch, || {
                    loop {
                        let Ok(task) = tasks.lock().unwrap().recv() else {
                            break;
                        };
                        let _ = task.answer.send(work(task.item));
                    }
                })
            });
        }
        while self.waiting.len() >= self.threads * 2
            || self.waiting.len() >= self.most
            || self.load + cost > self.room && !self.waiting.is_empty()
        {
            self.settle()?;
        }
        let (answer, waiting) = sync_channel(1);
        self.submit
            .send(Task { item, answer })
            .map_err(|_| Error::unsupported("workers stopped"))?;
        self.waiting.push_back((waiting, cost));
        self.load += cost;
        Ok(())
    }
    fn settle(&mut self) -> Result<()> {
        if let Some((oldest, cost)) = self.waiting.pop_front() {
            self.load -= cost;
            let result = oldest
                .recv()
                .map_err(|_| Error::unsupported("worker stopped before finishing"))?;
            (self.emit)(result?)?;
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        if let Some((only, _)) = self.first.take() {
            (self.emit)((self.work)(only)?)?;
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
    let work = &work;
    thread::scope(|scope| {
        let (submit, tasks) = sync_channel(threads * 2);
        let mut flight = Flight {
            threads,
            room,
            load: 0,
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
