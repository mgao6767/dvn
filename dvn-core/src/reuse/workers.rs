//! Dispatch jobs and return their results in submission order.
use super::{Answer, Bytes, Job, Outcome, Waiting};
use crate::{
    Error, Result, bad,
    buffer::Buffer,
    format::{Id, id},
    gear::Gear,
};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{SyncSender, sync_channel},
    },
    thread,
};
struct Task<R> {
    job: Job,
    answer: SyncSender<Answer<R>>,
}
impl Job {
    pub(super) fn run<R>(
        self,
        worker: usize,
        bytes: &mut Buffer,
        gear: Option<&Gear>,
        read: impl Fn(usize, &mut [u8], u64) -> Result<usize>,
        work: impl Fn(Id, Option<Id>, u64, &[u8]) -> Result<R>,
    ) -> Result<Outcome<R>> {
        if let Bytes::Held(parts) = &self.source {
            let mut used = 0;
            for (part, range) in parts {
                bytes[used..used + range.len()].copy_from_slice(&part[range.clone()]);
                used += range.len();
            }
            if used != self.len {
                return Err(bad("chunk differs from its searched parts"));
            }
        } else if read(worker, bytes, self.offset)? != self.len {
            return Err(Error::conflict("a file became shorter while it was read")
                .named("file-changed-during-read"));
        }
        if let (&Bytes::Search(lead), Some(gear)) = (&self.source, gear) {
            let mut marks = Vec::new();
            // Positions without a full lead-in lie below the shortest chunk of the file.
            gear.marks(bytes, |n, strict| {
                if n >= lead {
                    marks.push((self.offset + n as u64, strict));
                }
                true
            });
            return Ok(Outcome::Marks(marks));
        }
        let key = id(b'B', bytes);
        if let Bytes::Guess(guess) = self.source
            && !guess.holds(gear.expect("only Gear cuts are guessed"), key, bytes)
        {
            return Ok(Outcome::Moved);
        }
        Ok(Outcome::Chunk(
            key,
            work(key, self.base, self.offset, bytes)?,
        ))
    }
}

/// Keep enough jobs ready for each worker while earlier answers are emitted.
pub(super) fn with_workers<R: Send>(
    workers: usize,
    limit: usize,
    run: impl Fn(usize, Job, &mut Buffer) -> Result<Outcome<R>> + Sync,
    schedule: impl FnOnce(&dyn Fn(Job) -> Result<Waiting<R>>) -> Result<u64>,
) -> Result<u64> {
    thread::scope(|scope| {
        let run = &run;
        let (submit, tasks) = sync_channel::<Task<R>>(limit);
        let tasks = Arc::new(Mutex::new(tasks));
        for worker in 0..if workers > 1 { workers } else { 0 } {
            let tasks = tasks.clone();
            thread::Builder::new()
                .name("dvn-encode".into())
                .spawn_scoped(scope, move || {
                    loop {
                        // The lock covers only the wait for a task, not the work.
                        let Ok(task) = tasks.lock().unwrap().recv() else {
                            break;
                        };
                        let mut buffer = Buffer::new(task.job.len);
                        let outcome = run(worker, task.job, &mut buffer);
                        // The scan may have ended early and stopped listening.
                        let _ = task.answer.send((outcome, buffer));
                    }
                })?;
        }
        let send = |job: Job| -> Result<Waiting<R>> {
            if workers <= 1 {
                let mut buffer = Buffer::new(job.len);
                return Ok(Waiting::Done((run(0, job, &mut buffer), buffer)));
            }
            let (answer, waiting) = sync_channel(1);
            submit
                .send(Task { job, answer })
                .map_err(|_| Error::unsupported("scan workers stopped"))?;
            Ok(Waiting::Worker(waiting))
        };
        schedule(&send)
    })
}
