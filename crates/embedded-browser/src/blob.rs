//! The storage seam (ADR 0010): a key-to-bytes cache on an SD card or flash, not swap.

/// A byte cache the engine may use to avoid network and parse work. Keys are short ASCII
/// strings of `[0-9a-z._-]`, safe as file names. The implementation owns the size cap and
/// the eviction order; it may drop any entry at any time, so a `get` can miss for a key
/// that was `put`.
///
/// Failure is a miss: there are no errors to handle. A store that cannot read returns
/// `None`, one that cannot write (full, card removed) ignores the `put`.
pub trait BlobStore {
    /// The value for `key`, which counts as a use for eviction. The value is owned heap:
    /// the caller drops it as soon as it is done.
    fn get(&mut self, key: &str) -> Option<Vec<u8>>;

    /// Store `value` under `key`, replacing any old value. May refuse a value that does
    /// not fit its cap.
    fn put(&mut self, key: &str, value: &[u8]);

    fn remove(&mut self, key: &str);

    /// Whether the store keeps anything. [`NoStore`] says no, and the engine then skips
    /// the cache bookkeeping entirely.
    fn enabled(&self) -> bool {
        true
    }
}

/// The default store: keeps nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoStore;

impl BlobStore for NoStore {
    fn get(&mut self, _key: &str) -> Option<Vec<u8>> {
        None
    }

    fn put(&mut self, _key: &str, _value: &[u8]) {}

    fn remove(&mut self, _key: &str) {}

    fn enabled(&self) -> bool {
        false
    }
}
