//! The queues between `EspNet` and its stream threads: events waiting for `poll_stream`,
//! commands waiting for the thread, and who may still talk to whom. No ESP-IDF types, so it
//! builds and tests on the host (`rustc --edition 2024 --test streams.rs`, run by CI).
//!
//! Like `Jobs` it is held in a `Mutex` with a `Condvar` by the caller (ADR 0007: no
//! `mpsc`). Both queues are bounded in bytes; a full event queue makes the thread stop
//! reading, which is TCP back-pressure, so nothing is dropped.
//!
//! Close semantics follow the core's wire layer and `SimNet`:
//! - an EventSource the host closes is removed at once: its queued events are dropped, its
//!   thread finds the id gone at its next check and delivers nothing more;
//! - a WebSocket the host closes gets a close command and runs its handshake; its final
//!   `Closed` is still delivered.

use std::collections::{BTreeMap, VecDeque};

/// Bytes of events (or commands) a stream may queue. One item always fits an empty queue, so
/// a message as large as the limit cannot wedge the stream.
pub const QUEUE_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    EventSource,
    WebSocket,
}

/// Why `push` did not queue.
#[derive(Debug, PartialEq, Eq)]
pub enum Push<E> {
    Queued,
    /// The queue is full; the event is handed back to be offered again.
    Full(E),
    /// The stream is gone (closed by the host): stop.
    Gone,
}

/// What the host asked of a stream since the thread last looked.
#[derive(Debug, PartialEq, Eq)]
pub struct Commands<C> {
    pub list: Vec<C>,
    /// More than [`QUEUE_LIMIT`] bytes of sends were waiting; some were dropped.
    pub overflowed: bool,
}

struct Entry<E, C> {
    kind: Kind,
    events: VecDeque<(E, usize)>,
    queued: usize,
    cmds: VecDeque<(C, usize)>,
    cmd_bytes: usize,
    overflowed: bool,
    /// The thread has ended; the entry stays until its events are polled.
    finished: bool,
}

pub struct Streams<I, E, C> {
    map: BTreeMap<I, Entry<E, C>>,
    /// The stream polled last, so the next poll starts after it.
    last: Option<I>,
    /// Threads running (an EventSource removed by the host still has one until it looks).
    threads: usize,
    max_threads: usize,
}

impl<I: Copy + Ord, E, C> Streams<I, E, C> {
    pub fn new(max_threads: usize) -> Self {
        Self {
            map: BTreeMap::new(),
            last: None,
            threads: 0,
            max_threads,
        }
    }

    /// Register a stream; `false` when the thread limit is reached (nothing was registered).
    pub fn open(&mut self, id: I, kind: Kind) -> bool {
        if self.threads >= self.max_threads {
            return false;
        }
        self.threads += 1;
        self.map.insert(
            id,
            Entry {
                kind,
                events: VecDeque::new(),
                queued: 0,
                cmds: VecDeque::new(),
                cmd_bytes: 0,
                overflowed: false,
                finished: false,
            },
        );
        true
    }

    /// A message to send on a WebSocket. Ignored for other kinds and unknown ids. Over the
    /// limit it is dropped and the thread ends the stream with an error.
    pub fn send(&mut self, id: I, cmd: C, size: usize) {
        let Some(e) = self.map.get_mut(&id) else {
            return;
        };
        if e.kind != Kind::WebSocket || e.finished {
            return;
        }
        if e.cmd_bytes > 0 && e.cmd_bytes.saturating_add(size) > QUEUE_LIMIT {
            e.overflowed = true;
        } else {
            e.cmd_bytes += size;
            e.cmds.push_back((cmd, size));
        }
    }

    /// The host closes the stream: an EventSource is removed (see the module doc), a
    /// WebSocket gets `cmd`, which is not counted against the limit.
    pub fn close(&mut self, id: I, cmd: C) {
        match self.map.get_mut(&id).map(|e| e.kind) {
            Some(Kind::EventSource) => {
                self.map.remove(&id);
            }
            Some(Kind::WebSocket) => {
                if let Some(e) = self.map.get_mut(&id).filter(|e| !e.finished) {
                    e.cmds.push_back((cmd, 0));
                }
            }
            None => {}
        }
    }

    /// The next event of any stream, taking turns between streams.
    pub fn poll(&mut self) -> Option<(I, E)> {
        let after = self.last;
        let ready = |(_, e): &(&I, &Entry<E, C>)| !e.events.is_empty();
        let id = match after {
            Some(l) => self
                .map
                .range((std::ops::Bound::Excluded(l), std::ops::Bound::Unbounded))
                .find(|(k, e)| ready(&(*k, *e)))
                .or_else(|| self.map.iter().find(|(k, e)| ready(&(*k, *e)))),
            None => self.map.iter().find(|(k, e)| ready(&(*k, *e))),
        }
        .map(|(k, _)| *k)?;
        let e = self.map.get_mut(&id)?;
        let (event, size) = e.events.pop_front()?;
        e.queued -= size;
        if e.finished && e.events.is_empty() {
            self.map.remove(&id);
        }
        self.last = Some(id);
        Some((id, event))
    }

    /// Thread side: queue an event of `size` bytes. Events of size 0 (`Open`, `Closed`)
    /// always fit.
    pub fn push(&mut self, id: I, event: E, size: usize) -> Push<E> {
        let Some(e) = self.map.get_mut(&id) else {
            return Push::Gone;
        };
        if size > 0 && e.queued > 0 && e.queued.saturating_add(size) > QUEUE_LIMIT {
            return Push::Full(event);
        }
        e.queued += size;
        e.events.push_back((event, size));
        Push::Queued
    }

    /// Thread side: the commands since the last call; `None` when the stream is gone.
    pub fn take_commands(&mut self, id: I) -> Option<Commands<C>> {
        let e = self.map.get_mut(&id)?;
        e.cmd_bytes = 0;
        Some(Commands {
            list: e.cmds.drain(..).map(|(c, _)| c).collect(),
            overflowed: std::mem::take(&mut e.overflowed),
        })
    }

    /// The bytes of events and commands waiting in the queues (`Net::held_bytes`).
    pub fn queued_bytes(&self) -> usize {
        self.map.values().map(|e| e.queued + e.cmd_bytes).sum()
    }

    /// Thread side: the host has not closed the stream.
    pub fn alive(&self, id: I) -> bool {
        self.map.contains_key(&id)
    }

    /// Thread side: the thread ends. Its events stay until polled.
    pub fn finish(&mut self, id: I) {
        self.threads = self.threads.saturating_sub(1);
        if let Some(e) = self.map.get_mut(&id) {
            e.finished = true;
            if e.events.is_empty() {
                self.map.remove(&id);
            }
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.map.is_empty() && self.threads == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type S = Streams<u64, &'static str, &'static str>;

    #[test]
    fn events_come_back_in_order_and_the_entry_goes_with_the_last() {
        let mut s = S::new(2);
        assert!(s.open(1, Kind::EventSource));
        assert_eq!(s.push(1, "open", 0), Push::Queued);
        assert_eq!(s.push(1, "data", 4), Push::Queued);
        s.finish(1);
        assert!(s.alive(1));
        assert_eq!(s.poll(), Some((1, "open")));
        assert_eq!(s.poll(), Some((1, "data")));
        assert_eq!(s.poll(), None);
        assert!(s.is_empty());
    }

    #[test]
    fn the_queue_is_bounded_but_one_item_always_fits() {
        let mut s = S::new(1);
        s.open(1, Kind::EventSource);
        assert_eq!(s.push(1, "a", QUEUE_LIMIT), Push::Queued);
        assert_eq!(s.push(1, "b", 1), Push::Full("b"));
        // Open and Closed are never refused.
        assert_eq!(s.push(1, "closed", 0), Push::Queued);
        assert_eq!(s.poll(), Some((1, "a")));
        assert_eq!(s.push(1, "b", 1), Push::Queued);
        // Even an oversized item fits an empty queue.
        let mut s = S::new(1);
        s.open(1, Kind::WebSocket);
        assert_eq!(s.push(1, "big", QUEUE_LIMIT * 2), Push::Queued);
    }

    #[test]
    fn closing_an_event_source_drops_its_events_and_silences_the_thread() {
        let mut s = S::new(1);
        s.open(1, Kind::EventSource);
        s.push(1, "a", 1);
        s.close(1, "close");
        assert!(!s.alive(1));
        assert_eq!(s.poll(), None);
        assert_eq!(s.push(1, "late", 1), Push::Gone);
        assert!(s.take_commands(1).is_none());
        // The thread still counts until it looks and finishes.
        assert!(!s.open(2, Kind::EventSource));
        s.finish(1);
        assert!(s.open(2, Kind::EventSource));
    }

    #[test]
    fn closing_a_web_socket_queues_a_command_and_keeps_its_events() {
        let mut s = S::new(1);
        s.open(1, Kind::WebSocket);
        s.push(1, "msg", 3);
        s.send(1, "hi", 2);
        s.close(1, "close");
        assert!(s.alive(1));
        let c = s.take_commands(1).unwrap();
        assert_eq!(c.list, ["hi", "close"]);
        assert!(!c.overflowed);
        assert_eq!(s.take_commands(1).unwrap().list, Vec::<&str>::new());
        s.push(1, "closed", 0);
        s.finish(1);
        assert_eq!(s.poll(), Some((1, "msg")));
        assert_eq!(s.poll(), Some((1, "closed")));
        // Nothing to do for a finished or unknown stream.
        s.close(1, "x");
        s.send(9, "x", 1);
        assert!(s.is_empty());
    }

    #[test]
    fn sends_are_bounded_and_overflow_is_reported_once() {
        let mut s = S::new(1);
        s.open(1, Kind::WebSocket);
        s.send(1, "a", QUEUE_LIMIT);
        s.send(1, "b", 1);
        s.close(1, "close");
        let c = s.take_commands(1).unwrap();
        assert_eq!(c.list, ["a", "close"]);
        assert!(c.overflowed);
        assert!(!s.take_commands(1).unwrap().overflowed);
        // An EventSource takes no sends.
        let mut s = S::new(1);
        s.open(1, Kind::EventSource);
        s.send(1, "a", 1);
        assert!(s.take_commands(1).unwrap().list.is_empty());
    }

    #[test]
    fn streams_take_turns_and_the_thread_limit_holds() {
        let mut s = S::new(3);
        for id in 1..=3 {
            assert!(s.open(id, Kind::EventSource));
        }
        assert!(!s.open(4, Kind::EventSource));
        for id in 1..=2 {
            s.push(id, "x", 1);
            s.push(id, "y", 1);
        }
        let order: Vec<u64> = std::iter::from_fn(|| s.poll()).map(|(i, _)| i).collect();
        assert_eq!(order, [1, 2, 1, 2]);
    }
}
