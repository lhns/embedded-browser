//! The request queue between `EspNet` and its workers: jobs waiting, jobs running, results
//! waiting to be polled, and cancels. No ESP-IDF types, so it builds and tests on the host
//! (`rustc --edition 2024 --test jobs.rs`, run by CI; the crate itself builds only for the
//! ESP targets).
//!
//! The caller holds it in a `Mutex` with a `Condvar`, not `std::sync::mpsc`: std's channels
//! use 64-byte aligned `CachePadded` values, which hit the Xtensa stack-realignment bug
//! (ADR 0007).

use std::collections::{HashSet, VecDeque};
use std::hash::Hash;

pub struct Jobs<I, J, R> {
    queue: VecDeque<(I, J)>,
    done: VecDeque<(I, R)>,
    /// Jobs a worker is running.
    running: HashSet<I>,
    /// Running jobs whose result is dropped.
    cancelled: HashSet<I>,
    /// The owner is gone: workers stop.
    pub closed: bool,
}

impl<I, J, R> Default for Jobs<I, J, R> {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            done: VecDeque::new(),
            running: HashSet::new(),
            cancelled: HashSet::new(),
            closed: false,
        }
    }
}

impl<I: Copy + Eq + Hash, J, R> Jobs<I, J, R> {
    /// Queue a job for a worker.
    pub fn push(&mut self, id: I, job: J) {
        self.queue.push_back((id, job));
    }

    /// The next job for a worker, now running.
    pub fn start(&mut self) -> Option<(I, J)> {
        let job = self.queue.pop_front()?;
        self.running.insert(job.0);
        Some(job)
    }

    /// A worker's result, or one answered without a worker.
    pub fn finish(&mut self, id: I, result: R) {
        self.running.remove(&id);
        if !self.cancelled.remove(&id) {
            self.done.push_back((id, result));
        }
    }

    /// The next result.
    pub fn poll(&mut self) -> Option<(I, R)> {
        self.done.pop_front()
    }

    /// Drop the job or its result. A running job's result is dropped when it finishes; an
    /// unknown id (already polled, never issued) is ignored, so nothing is kept for it.
    pub fn cancel(&mut self, id: I) {
        self.queue.retain(|(i, _)| *i != id);
        self.done.retain(|(i, _)| *i != id);
        if self.running.contains(&id) {
            self.cancelled.insert(id);
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.queue.is_empty()
            && self.done.is_empty()
            && self.running.is_empty()
            && self.cancelled.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_drops_queued_running_and_done_jobs() {
        let mut jobs = Jobs::<u64, &str, &str>::default();
        jobs.push(1, "queued");
        jobs.push(2, "running");
        jobs.push(3, "done");
        jobs.cancel(1);
        let (two, _) = jobs.start().unwrap();
        let (three, _) = jobs.start().unwrap();
        jobs.finish(three, "ok");
        jobs.cancel(two);
        jobs.cancel(three);
        jobs.finish(two, "late");
        assert!(jobs.poll().is_none());
        assert!(jobs.is_empty());
    }

    #[test]
    fn cancelling_a_finished_or_unknown_id_keeps_nothing() {
        let mut jobs = Jobs::<u64, &str, &str>::default();
        jobs.push(1, "a");
        let (id, _) = jobs.start().unwrap();
        jobs.finish(id, "ok");
        assert_eq!(jobs.poll(), Some((1, "ok")));
        jobs.cancel(1);
        jobs.cancel(99);
        assert!(jobs.is_empty());
        // A later job with a fresh id is delivered.
        jobs.push(2, "b");
        jobs.start().unwrap();
        jobs.finish(2, "ok");
        assert_eq!(jobs.poll(), Some((2, "ok")));
    }
}
