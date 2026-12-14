//! The storage seam (ADR 0010): a key-to-bytes cache on an SD card or flash, not swap.

/// A byte cache the engine may use to avoid network and parse work. Keys are short ASCII
/// strings of `[0-9a-z._-]`, safe as file names. The implementation owns the size cap and
/// the eviction order; it may drop any entry at any time, so a `get` can miss for a key
/// that was `put`.
///
/// Failure is a miss: there are no errors to handle. A store that cannot read returns
/// `None`, one that cannot write (full, card removed) refuses the `put`; the [`Put`] says why,
/// which only a layered store ([`TieredStore`](crate::TieredStore)) acts on.
pub trait BlobStore {
    /// The value for `key`, which counts as a use for eviction. The value is owned heap:
    /// the caller drops it as soon as it is done.
    fn get(&mut self, key: &str) -> Option<Vec<u8>>;

    /// Store `value` under `key`, replacing any old value. May refuse a value that does
    /// not fit its cap or that it cannot write, and the old value may stay. When the store is
    /// full it evicts entries of `class` or a lower one, never a higher one.
    fn put(&mut self, key: &str, value: &[u8], class: Class) -> Put;

    fn remove(&mut self, key: &str);

    /// [`put`](Self::put) of `parts` written one after another, so a large value needs no
    /// buffer of its own. The default joins them.
    fn put_parts(&mut self, key: &str, parts: &[&[u8]], class: Class) -> Put {
        self.put(key, &parts.concat(), class)
    }

    /// The value for `key`, kept open for ranged reads, or `None` if there is none or the
    /// store cannot do this (the default; the caller keeps what it needs in RAM then). While
    /// the handle lives the store neither evicts nor replaces the value; a `remove` takes
    /// effect when the handle drops. Counts as a use for eviction.
    fn pin(&mut self, _key: &str) -> Option<Box<dyn PinnedBlob>> {
        None
    }

    /// [`get`](Self::get) that tells a miss from a failure. A layered store marks a tier down
    /// only on [`Lookup::Error`]: a key that is not there (never written, evicted, a header-less
    /// legacy entry) is `Missing` and says nothing about the tier's health. The default cannot
    /// tell, so it reports every `None` as a miss.
    fn lookup(&mut self, key: &str) -> Lookup<Vec<u8>> {
        self.get(key).map_or(Lookup::Missing, Lookup::Found)
    }

    /// [`pin`](Self::pin) with the same distinction. A store that cannot pin at all says
    /// `Missing`.
    fn lookup_pin(&mut self, key: &str) -> Lookup<Box<dyn PinnedBlob>> {
        self.pin(key).map_or(Lookup::Missing, Lookup::Found)
    }

    /// Whether the store keeps anything. [`NoStore`] says no, and the engine then skips
    /// the cache bookkeeping entirely.
    fn enabled(&self) -> bool {
        true
    }

    /// The bytes the store keeps in RAM that are not the page's: its index, and the copies of
    /// values it is working on (a put or a compaction in flight). The measured check
    /// (docs/adr/0030) leaves them out of the page's bytes. Only bytes the Rust allocator
    /// holds, counted for exactly as long as they are held. The default: none.
    fn held_bytes(&self) -> usize {
        0
    }

    /// Of [`held_bytes`](Self::held_bytes), the bytes of work in flight: a put's copy of its
    /// value, the scratch of an eviction. While there are any, a reading is not settled (the
    /// copies come and go within the work, and the figures lag them). The default: none.
    fn in_flight_bytes(&self) -> usize {
        0
    }
}

/// What a `HashMap` of `capacity` entries of `entry` bytes takes (hashbrown: the buckets, a
/// control byte for each and one group more), for [`BlobStore::held_bytes`].
pub(crate) fn table_bytes(capacity: usize, entry: usize) -> usize {
    if capacity == 0 {
        return 0;
    }
    let buckets = (capacity * 8 / 7).next_power_of_two().max(4);
    buckets * (entry + 1) + 16
}

/// The answer of a [`BlobStore::lookup`].
pub enum Lookup<T> {
    Found(T),
    /// The store works and has no such key.
    Missing,
    /// The store could not look: an I/O error, a card pulled, a dead worker.
    Error,
}

impl<T> Lookup<T> {
    pub fn found(self) -> Option<T> {
        match self {
            Lookup::Found(v) => Some(v),
            _ => None,
        }
    }
}

/// What a value is worth keeping, for eviction: lowest first, least recently used first within
/// a class (ADR 0024).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// HTTP cache heads and bodies: fetched again if lost.
    Cache = 0,
    /// Compiled code (`jsbc.*`) and the lazy function bodies it backs: compiled again if lost.
    Code = 1,
    /// `localStorage` and IndexedDB: a page expects them to persist, so they go last.
    Data = 2,
    /// Bookkeeping of the layers above (the stamp high-water mark): never evicted.
    System = 3,
}

impl Class {
    pub fn from_byte(b: u8) -> Option<Self> {
        match b {
            0 => Some(Class::Cache),
            1 => Some(Class::Code),
            2 => Some(Class::Data),
            3 => Some(Class::System),
            _ => None,
        }
    }
}

/// The outcome of a [`put`](BlobStore::put).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    Stored,
    /// The store works but will not keep the value: over its cap, or the room would cost
    /// entries of a higher class, or the key is pinned. A layered store does not try the next
    /// tier (flash is for a missing or failing card, not for a full one).
    Full,
    /// The store could not write: a card pulled, an I/O error, nothing mounted.
    Failed,
}

impl Put {
    pub fn stored(self) -> bool {
        self == Put::Stored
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

    fn put(&mut self, _key: &str, _value: &[u8], _class: Class) -> Put {
        Put::Failed
    }

    fn remove(&mut self, _key: &str) {}

    fn enabled(&self) -> bool {
        false
    }
}
