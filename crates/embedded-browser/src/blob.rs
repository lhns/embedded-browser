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

    /// [`put`](Self::put) of `parts` written one after another, so a large value needs no
    /// buffer of its own. The default joins them.
    fn put_parts(&mut self, key: &str, parts: &[&[u8]]) {
        self.put(key, &parts.concat());
    }

    /// The value for `key`, kept open for ranged reads, or `None` if there is none or the
    /// store cannot do this (the default; the caller keeps what it needs in RAM then). While
    /// the handle lives the store neither evicts nor replaces the value; a `remove` takes
    /// effect when the handle drops. Counts as a use for eviction.
    fn pin(&mut self, _key: &str) -> Option<Box<dyn PinnedBlob>> {
        None
    }

    /// Whether the store keeps anything. [`NoStore`] says no, and the engine then skips
    /// the cache bookkeeping entirely.
    fn enabled(&self) -> bool {
        true
    }
}

/// A value kept open by [`BlobStore::pin`]. Reads return what the medium holds now: a card
/// can be swapped or fail between reads, so a reader that needs the bytes it wrote checks
/// their integrity itself.
pub trait PinnedBlob {
    /// The value's length in bytes.
    fn len(&self) -> u64;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Fills `buf` from `offset`; false if it cannot (past the end, I/O error).
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool;
}

/// The device's secret for what the store keeps that runs as code
/// ([`Config::store_secret`](crate::Config::store_secret)). `Debug` does not print it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StoreSecret(pub [u8; 32]);

impl core::fmt::Debug for StoreSecret {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("StoreSecret(..)")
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
