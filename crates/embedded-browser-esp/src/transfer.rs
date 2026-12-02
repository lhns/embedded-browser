//! The state of a queued panel transfer: in flight, done, or lost. No ESP-IDF types, so it
//! builds and tests on the host (`rustc --edition 2024 --test transfer.rs`, run by CI).
//!
//! The flag is an `AtomicBool` the IO's `on_color_trans_done` clears from interrupt context
//! (one store, nothing else, so it can live in IRAM); the caller owns its memory. The tracker
//! is the task side: it sets the flag, waits for it with a bound, and remembers a transfer it
//! gave up on. Such a transfer is *lost*: it may still read the bounce buffer, so the buffer
//! and the flag are never reused or freed, and the panel reports failure for good.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A transfer is lost: it did not finish in time, or its queueing failed part-way (a large
/// buffer is split by the IO and the earlier chunks may be queued). The panel is unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// This call gave up waiting.
    TimedOut,
    /// Lost earlier.
    Already,
}

#[derive(Debug, Default)]
pub struct Tracker {
    lost: bool,
}

impl Tracker {
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Mark a transfer about to be queued. Call before queueing, so its callback cannot come
    /// first.
    pub fn begin(&self, flag: &AtomicBool) -> Result<(), Lost> {
        if self.lost {
            return Err(Lost::Already);
        }
        flag.store(true, Ordering::Release);
        Ok(())
    }

    /// Queueing failed: some chunks may be queued, and no callback is certain, so the flag
    /// cannot be trusted any more.
    pub fn queue_failed(&mut self) {
        self.lost = true;
    }

    /// Yield until the transfer is done, for at most `timeout`; after that it is lost.
    pub fn wait(&mut self, flag: &AtomicBool, timeout: Duration) -> Result<(), Lost> {
        if self.lost {
            return Err(Lost::Already);
        }
        let start = Instant::now();
        while flag.load(Ordering::Acquire) {
            if start.elapsed() > timeout {
                self.lost = true;
                return Err(Lost::TimedOut);
            }
            std::thread::yield_now();
        }
        Ok(())
    }

    /// A transfer is queued and not done. A lost panel is not busy: it fails instead, so the
    /// caller does not wait for it forever.
    pub fn busy(&self, flag: &AtomicBool) -> bool {
        !self.lost && flag.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const SHORT: Duration = Duration::from_millis(20);

    #[test]
    fn idle_flag_waits_and_is_not_busy() {
        let (t, flag) = (Tracker::default(), AtomicBool::new(false));
        let mut t = t;
        assert!(!t.busy(&flag));
        assert_eq!(t.wait(&flag, SHORT), Ok(()));
    }

    #[test]
    fn begin_makes_busy_until_the_callback_clears_it() {
        let (t, flag) = (Tracker::default(), AtomicBool::new(false));
        t.begin(&flag).unwrap();
        assert!(t.busy(&flag));
        flag.store(false, Ordering::Release);
        assert!(!t.busy(&flag));
    }

    #[test]
    fn wait_returns_when_another_thread_clears_the_flag() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut t = Tracker::default();
        t.begin(&flag).unwrap();
        let f = flag.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            f.store(false, Ordering::Release);
        });
        assert_eq!(t.wait(&flag, Duration::from_secs(5)), Ok(()));
        h.join().unwrap();
        assert!(!t.is_lost());
    }

    #[test]
    fn timeout_loses_the_transfer_and_the_panel_fails_instead_of_staying_busy() {
        let flag = AtomicBool::new(false);
        let mut t = Tracker::default();
        t.begin(&flag).unwrap();
        assert_eq!(t.wait(&flag, SHORT), Err(Lost::TimedOut));
        assert!(t.is_lost());
        // The flag is still set, but the panel reports an error, not busy.
        assert!(flag.load(Ordering::Acquire));
        assert!(!t.busy(&flag));
        assert_eq!(t.begin(&flag), Err(Lost::Already));
        assert_eq!(t.wait(&flag, SHORT), Err(Lost::Already));
    }

    #[test]
    fn a_late_callback_does_not_revive_a_lost_transfer() {
        let flag = AtomicBool::new(false);
        let mut t = Tracker::default();
        t.begin(&flag).unwrap();
        let _ = t.wait(&flag, SHORT);
        flag.store(false, Ordering::Release);
        assert!(t.is_lost());
        assert_eq!(t.begin(&flag), Err(Lost::Already));
    }

    #[test]
    fn a_failed_queue_loses_the_transfer_whatever_the_flag_says() {
        let flag = AtomicBool::new(false);
        let mut t = Tracker::default();
        t.begin(&flag).unwrap();
        t.queue_failed();
        assert!(t.is_lost());
        assert!(!t.busy(&flag));
        assert_eq!(t.wait(&flag, SHORT), Err(Lost::Already));
    }
}
