//! What bounds a request: an overall deadline, a cancel flag and fallible allocation. No
//! ESP-IDF types, so it builds and tests on the host (`rustc --edition 2024 --test limits.rs`,
//! run by CI; the crate itself builds only for the ESP targets).
//!
//! A per-read timeout does not bound a request: a server that sends a byte every few seconds
//! holds a worker for as long as it likes. Workers check a [`Budget`] between reads.

use std::collections::TryReserveError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Why a request must stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    TimedOut,
}

/// A request's deadline and cancel flag (the flag is shared with `Jobs`, which sets it).
#[derive(Clone, Debug)]
pub struct Budget {
    deadline: Instant,
    cancel: Arc<AtomicBool>,
}

impl Budget {
    pub fn new(total: Duration, cancel: Arc<AtomicBool>) -> Self {
        // A total too large for `Instant` is as good as none.
        let now = Instant::now();
        let deadline = now
            .checked_add(total)
            .unwrap_or_else(|| now + Duration::from_secs(86_400 * 365));
        Self { deadline, cancel }
    }

    /// `Ok` while the request may go on.
    pub fn check(&self) -> Result<(), Stop> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(Stop::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(Stop::TimedOut)
        } else {
            Ok(())
        }
    }
}

/// Room for exactly `extra` more bytes, or an error instead of the abort that `Vec`'s own
/// growth makes when the allocator refuses (lengths come from the server). Exact: the caller
/// picks the target, so that it can count it first.
pub fn reserve_exact(v: &mut Vec<u8>, extra: usize) -> Result<(), TryReserveError> {
    v.try_reserve_exact(extra)
}

/// A fresh vector with room for `n` bytes, fallibly.
pub fn with_capacity(n: usize) -> Result<Vec<u8>, TryReserveError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_stops_on_cancel_and_on_deadline() {
        let flag = Arc::new(AtomicBool::new(false));
        let b = Budget::new(Duration::from_secs(60), flag.clone());
        assert_eq!(b.check(), Ok(()));
        flag.store(true, Ordering::Relaxed);
        assert_eq!(b.check(), Err(Stop::Cancelled));
        let late = Budget::new(Duration::ZERO, Arc::default());
        assert_eq!(late.check(), Err(Stop::TimedOut));
        // An absurd total does not overflow.
        assert_eq!(Budget::new(Duration::MAX, Arc::default()).check(), Ok(()));
    }

    #[test]
    fn allocation_failure_is_an_error() {
        assert!(with_capacity(16).is_ok());
        assert!(with_capacity(usize::MAX).is_err());
        let mut v = vec![0u8; 4];
        assert!(reserve_exact(&mut v, usize::MAX).is_err());
        assert!(reserve_exact(&mut v, 8).is_ok());
    }
}
