//! The request queue between `EspNet` and its workers: jobs waiting, jobs running, results
//! waiting to be polled, and cancels. No ESP-IDF types, so it builds and tests on the host
//! (`rustc --edition 2024 --test jobs.rs`, run by CI; the crate itself builds only for the
//! ESP targets).
//!
//! The caller holds it in a `Mutex` with a `Condvar`, not `std::sync::mpsc`: std's channels
//! use 64-byte aligned `CachePadded` values, which hit the Xtensa stack-realignment bug
//! (ADR 0007).

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Jobs<I, J, R> {
    queue: VecDeque<(I, J)>,
    done: VecDeque<(I, R)>,
    /// Jobs a worker is running, with the flag the worker checks between reads.
    running: HashMap<I, Arc<AtomicBool>>,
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
            running: HashMap::new(),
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

    /// The next job for a worker, now running, with its cancel flag: [`Jobs::cancel`] sets it,
    /// and the worker gives up at its next check instead of holding its thread to the end.
    pub fn start(&mut self) -> Option<(I, J, Arc<AtomicBool>)> {
        let (id, job) = self.queue.pop_front()?;
        let flag = Arc::new(AtomicBool::new(false));
        self.running.insert(id, flag.clone());
        Some((id, job, flag))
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

    /// What the results waiting to be polled hold, by `size` of each (`Net::held_bytes`).
    pub fn done_bytes(&self, size: impl Fn(&R) -> usize) -> usize {
        self.done.iter().map(|(_, r)| size(r)).sum()
    }

    /// Drop the job or its result. A running job's result is dropped when it finishes; an
    /// unknown id (already polled, never issued) is ignored, so nothing is kept for it.
    pub fn cancel(&mut self, id: I) {
        self.queue.retain(|(i, _)| *i != id);
        self.done.retain(|(i, _)| *i != id);
        if let Some(flag) = self.running.get(&id) {
            flag.store(true, Ordering::Relaxed);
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
        let (two, _, _) = jobs.start().unwrap();
        let (three, _, _) = jobs.start().unwrap();
        jobs.finish(three, "ok");
        jobs.cancel(two);
        jobs.cancel(three);
        jobs.finish(two, "late");
        assert!(jobs.poll().is_none());
        assert!(jobs.is_empty());
    }

    #[test]
    fn cancel_sets_the_flag_of_a_running_job_only() {
        let mut jobs = Jobs::<u64, &str, &str>::default();
        jobs.push(1, "a");
        jobs.push(2, "b");
        let (_, _, flag) = jobs.start().unwrap();
        assert!(!flag.load(Ordering::Relaxed));
        jobs.cancel(2);
        assert!(!flag.load(Ordering::Relaxed));
        jobs.cancel(1);
        assert!(flag.load(Ordering::Relaxed));
        jobs.finish(1, "late");
        assert!(jobs.poll().is_none());
        assert!(jobs.is_empty());
    }

    #[test]
    fn cancelling_a_finished_or_unknown_id_keeps_nothing() {
        let mut jobs = Jobs::<u64, &str, &str>::default();
        jobs.push(1, "a");
        let (id, _, _) = jobs.start().unwrap();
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
