//! Compiled scripts kept in the browser's [`BlobStore`] (docs/js/j2-design.md section 7, as
//! built in section 21): after a script's or module's first compile its lazy bytecode (ADR
//! 0018) is written to the store, and its function bodies are read from there instead of
//! RAM; a later load with the same key reads the stored bytecode instead of compiling.
//!
//! QuickJS does not validate bytecode, and the store may be an SD card anyone can rewrite,
//! so every byte that reaches QuickJS is authenticated under the device's secret
//! ([`Config::store_secret`](embedded_browser::Config::store_secret)):
//! - **Key** `jsbc.<32 hex>`: SipHash-2-4-128 under the secret's first half of the engine
//!   build ([`BUILD_ID`]), the format, the compile options, the kind (script or module), the
//!   name (URL) and the source. A source that changed, another build or other options never
//!   find an entry; without the secret a page cannot steer two sources onto one key.
//! - **Entry:** a header (magic, format, chunk size, head length, blob length, the key's
//!   hash), a SipHash-2-4-64 MAC per [`CHUNK`] bytes of bytecode, a SipHash-2-4-128 MAC of
//!   all that, then the bytecode. MACs are under the secret's second half, each chunk's
//!   bound to its key and index.
//! - **Reads:** the header is checked once; its chunk MACs stay in RAM (8 bytes per KiB of
//!   bytecode), and every read checks the chunks it touches, so a card changed while the
//!   page runs cannot feed QuickJS either. A failed check fails the read: the function that
//!   needed it throws, the host stops the page's scripts and drops the entry.
//!
//! A [`Verified`] can only be made here, after those checks; QuickJS reads stored bytes only
//! through one.

use std::cell::RefCell;
use std::hash::Hasher;
use std::rc::Rc;

use embedded_browser::{BlobStore, PinnedBlob};
use siphasher::sip::SipHasher24;
use siphasher::sip128::{Hasher128, SipHasher24 as SipHasher128};

use crate::alloc::Counter;
use crate::lazy::{BodyStore, LazyOptions};

/// The engine build stored bytecode must come from: the QuickJS sources and defines and the
/// target (rquickjs-sys's `source_hash`), and this crate's version.
pub const BUILD_ID: &str = env!("EB_JS_BUILD_ID");

/// Bytes of bytecode per MAC.
pub const CHUNK: u32 = 1024;
/// Sources shorter than this are compiled each time: they compile about as fast as a store
/// read, and their bytecode stays in RAM.
pub const MIN_SOURCE: usize = 2048;

const MAGIC: &[u8; 4] = b"EBJS";
/// The entry layout below and the layout of the function records in it. Bump it with any
/// change to the header, the MACs' inputs, the chunk size or the record layout (any fork
/// change also changes [`BUILD_ID`]). It is part of the key, so old entries are never read,
/// only evicted. 2: a function's stub and record (ADR 0025): counts and position in the body,
/// every length before its data, a length per constant-pool entry.
const FORMAT: u8 = 2;
/// Magic, format, 3 reserved, chunk size, head length, blob length, key hash.
const HEADER: usize = 4 + 1 + 3 + 4 + 4 + 8 + 16;
const MAC128: usize = 16;
/// Chunks read and checked at once at most; the last ones read stay for the next read.
const WINDOW: usize = 16;

/// What is compiled: decides the key, as the source does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Script,
    Module,
}

/// The two halves of the device's secret.
#[derive(Clone)]
pub struct Keys {
    /// Keys the entries.
    k1: [u8; 16],
    /// Authenticates them.
    k2: [u8; 16],
}

impl Keys {
    pub fn new(secret: &[u8; 32]) -> Self {
        let (a, b) = secret.split_at(16);
        Self {
            k1: a.try_into().expect("16 bytes"),
            k2: b.try_into().expect("16 bytes"),
        }
    }
}

/// An entry's name in the store and the hash it is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    hash: [u8; 16],
}

impl Key {
    pub fn new(keys: &Keys, kind: Kind, name: &str, source: &str, options: &LazyOptions) -> Self {
        let mut h = SipHasher128::new_with_key(&keys.k1);
        h.write(b"jsbc");
        h.write(&(BUILD_ID.len() as u64).to_le_bytes());
        h.write(BUILD_ID.as_bytes());
        h.write(&[
            FORMAT,
            options.keep_source as u8,
            options.keep_debug as u8,
            kind as u8,
        ]);
        h.write(&(name.len() as u64).to_le_bytes());
        h.write(name.as_bytes());
        h.write(source.as_bytes());
        let hash = h.finish128().as_bytes();
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        Self {
            name: format!("jsbc.{hex}"),
            hash,
        }
    }
}

fn chunk_mac(k2: &[u8; 16], key: &[u8; 16], index: u32, bytes: &[u8]) -> u64 {
    let mut h = SipHasher24::new_with_key(k2);
    h.write(b"c");
    h.write(key);
    h.write(&index.to_le_bytes());
    h.write(bytes);
    h.finish()
}

fn header_mac(k2: &[u8; 16], header: &[u8]) -> [u8; 16] {
    let mut h = SipHasher128::new_with_key(k2);
    h.write(b"h");
    h.write(header);
    h.finish128().as_bytes()
}

fn chunks(len: u64) -> usize {
    len.div_ceil(CHUNK as u64) as usize
}

/// What an engine's stored blobs share: one window of checked chunks (a page loads many
/// scripts, and reads one body at a time), and the entries that failed.
#[derive(Default)]
pub struct Reads {
    window: RefCell<Window>,
    /// Blobs (id, entry) whose bytecode failed a check or a read since the host last asked.
    pub failed: RefCell<Vec<(u64, String)>>,
    blobs: std::cell::Cell<u64>,
}

impl Reads {
    /// The window's RAM, charged once per engine.
    pub const WINDOW_BYTES: usize = WINDOW * CHUNK as usize;
}

/// Checked chunks `first..first + n` of the blob `owner`.
#[derive(Default)]
struct Window {
    owner: u64,
    first: usize,
    n: usize,
    bytes: Vec<u8>,
}

/// Stored bytecode, pinned in the store for as long as QuickJS needs it, read in checked
/// ranges. Once a check or read fails it stays failed and reports its key in `failed`.
pub struct StoredBlob {
    file: Box<dyn PinnedBlob>,
    key: Key,
    k2: [u8; 16],
    /// Where the bytecode starts in the entry.
    data: u64,
    len: u64,
    macs: Vec<u64>,
    /// Its id for the window (never 0).
    id: u64,
    reads: Rc<Reads>,
    bad: bool,
}

impl StoredBlob {
    /// Its id among the engine's stored blobs, as `Reads::failed` names it.
    pub fn id(&self) -> u64 {
        self.id
    }

    fn new(
        file: Box<dyn PinnedBlob>,
        key: &Key,
        k2: [u8; 16],
        data: u64,
        len: u64,
        macs: Vec<u64>,
        reads: &Rc<Reads>,
    ) -> Self {
        reads.blobs.set(reads.blobs.get() + 1);
        Self {
            file,
            key: key.clone(),
            k2,
            data,
            len,
            macs,
            id: reads.blobs.get(),
            reads: reads.clone(),
            bad: false,
        }
    }

    /// Reads chunks from `first` (as many as fit the window, at most to `last`) into `w` and
    /// checks them.
    fn fill(&mut self, w: &mut Window, first: usize, last: usize) -> bool {
        let n = (last - first + 1).min(WINDOW);
        let start = first as u64 * CHUNK as u64;
        let end = ((first + n) as u64 * CHUNK as u64).min(self.len);
        w.n = 0;
        w.bytes.resize((end - start) as usize, 0);
        if !self.file.read_at(self.data + start, &mut w.bytes) {
            return false;
        }
        for (i, c) in w.bytes.chunks(CHUNK as usize).enumerate() {
            let index = first + i;
            if chunk_mac(&self.k2, &self.key.hash, index as u32, c) != self.macs[index] {
                return false;
            }
        }
        (w.owner, w.first, w.n) = (self.id, first, n);
        true
    }

    fn fail(&mut self) -> bool {
        if !self.bad {
            self.bad = true;
            self.reads
                .failed
                .borrow_mut()
                .push((self.id, self.key.name.clone()));
        }
        false
    }
}

impl BodyStore for StoredBlob {
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> bool {
        let (mut pos, end) = (offset as u64, offset as u64 + buf.len() as u64);
        if self.bad || end > self.len {
            return self.fail();
        }
        let reads = self.reads.clone();
        let mut w = reads.window.borrow_mut();
        let mut out = 0;
        while pos < end {
            let c = (pos / CHUNK as u64) as usize;
            if w.owner != self.id || !(w.first..w.first + w.n).contains(&c) {
                let last = ((end - 1) / CHUNK as u64) as usize;
                if !self.fill(&mut w, c, last) {
                    drop(w);
                    return self.fail();
                }
            }
            let at = (pos - w.first as u64 * CHUNK as u64) as usize;
            let n = (w.bytes.len() - at).min((end - pos) as usize);
            buf[out..out + n].copy_from_slice(&w.bytes[at..at + n]);
            out += n;
            pos += n as u64;
        }
        true
    }

    fn resident(&self) -> usize {
        // The shared window is charged once per engine (`Reads::WINDOW_BYTES`).
        self.macs.capacity() * 8
    }
}

/// Stored bytecode whose header passed the checks, and its head (what `JS_ReadObjectLazy`
/// needs in RAM), whose chunks passed theirs. Only [`load`] makes one.
pub struct Verified {
    head: Vec<u8>,
    blob: StoredBlob,
}

impl Verified {
    pub fn into_parts(self) -> (Vec<u8>, StoredBlob) {
        (self.head, self.blob)
    }
}

/// What [`load`] found.
pub enum Loaded {
    Hit(Verified),
    Miss,
    /// An entry that failed a check or a read: dropped from the store.
    Bad,
}

/// Why [`verify`] gave nothing.
#[derive(Debug)]
enum Refused {
    /// The entry is bad.
    Bad,
    /// The meter or the allocator had no room for a buffer: the entry may be fine.
    NoRoom,
}

/// The entry for `key`, checked, its head read (charged to `counter` until the caller
/// discharges it, `Verified::head`); later failures in `reads.failed`.
pub fn load(
    store: &mut dyn BlobStore,
    keys: &Keys,
    key: &Key,
    reads: &Rc<Reads>,
    counter: &Counter,
) -> Loaded {
    let Some(file) = store.pin(&key.name) else {
        return Loaded::Miss;
    };
    match verify(file, keys, key, reads, counter) {
        Ok(v) => Loaded::Hit(v),
        Err(Refused::NoRoom) => Loaded::Miss,
        Err(Refused::Bad) => {
            store.remove(&key.name);
            Loaded::Bad
        }
    }
}

/// A buffer of `len` zeros charged to `counter`; `None` if the meter or the allocator refuses.
fn charged_buf(counter: &Counter, len: usize) -> Option<Vec<u8>> {
    if !counter.charge(len) {
        return None;
    }
    let mut v = Vec::new();
    if v.try_reserve_exact(len).is_err() {
        counter.discharge(len);
        return None;
    }
    v.resize(len, 0);
    Some(v)
}

fn verify(
    mut file: Box<dyn PinnedBlob>,
    keys: &Keys,
    key: &Key,
    reads: &Rc<Reads>,
    counter: &Counter,
) -> Result<Verified, Refused> {
    // The fixed part says how long the MAC table is; nothing else is taken from this read:
    // every field below comes from the one read the MAC covers.
    let mut fixed = [0u8; HEADER];
    if !file.read_at(0, &mut fixed) {
        return Err(Refused::Bad);
    }
    let len = u64::from_le_bytes(fixed[16..24].try_into().unwrap());
    if len == 0 || len > u32::MAX as u64 {
        return Err(Refused::Bad);
    }
    let n = chunks(len);
    let size = HEADER + n * 8 + MAC128;
    if file.len() != size as u64 + len {
        return Err(Refused::Bad);
    }
    let mut header = charged_buf(counter, size).ok_or(Refused::NoRoom)?;
    let checked = verify_header(&mut *file, &mut header, keys, key, n);
    counter.discharge(size);
    let (head_len, data, len, macs) = checked.ok_or(Refused::Bad)?;
    let mut blob = StoredBlob::new(file, key, keys.k2, data, len, macs, reads);
    let mut head = charged_buf(counter, head_len as usize).ok_or(Refused::NoRoom)?;
    if !blob.read(0, &mut head) {
        // Not a failure of a running page: the caller compiles instead.
        let id = blob.id;
        reads.failed.borrow_mut().retain(|(b, _)| *b != id);
        counter.discharge(head.len());
        return Err(Refused::Bad);
    }
    Ok(Verified { head, blob })
}

/// Reads the header and table into `buf` (sized for `n` chunks) once, checks its MAC and
/// parses it: head length, where the bytecode starts, its length, the chunk MACs.
fn verify_header(
    file: &mut dyn PinnedBlob,
    buf: &mut [u8],
    keys: &Keys,
    key: &Key,
    n: usize,
) -> Option<(u32, u64, u64, Vec<u64>)> {
    if !file.read_at(0, buf) {
        return None;
    }
    let (signed, mac) = buf.split_at(HEADER + n * 8);
    if header_mac(&keys.k2, signed) != mac {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes(signed[at..at + 4].try_into().unwrap());
    let (chunk, head_len) = (u32_at(8), u32_at(12));
    let len = u64::from_le_bytes(signed[16..24].try_into().unwrap());
    if &signed[..4] != MAGIC
        || signed[4] != FORMAT
        || chunk != CHUNK
        || signed[24..40] != key.hash
        || chunks(len) != n
        || head_len as u64 > len
    {
        return None;
    }
    let macs = signed[HEADER..]
        .chunks(8)
        .map(|m| u64::from_le_bytes(m.try_into().unwrap()))
        .collect();
    Some((head_len, (HEADER + n * 8 + MAC128) as u64, len, macs))
}

/// Writes `blob` (lazy bytecode just compiled, `head_len` its head) under `key` and pins it;
/// `None` if the store did not keep it (or cannot pin: then the entry is dropped, it would
/// never be read).
pub fn write(
    store: &mut dyn BlobStore,
    keys: &Keys,
    key: &Key,
    blob: &[u8],
    head_len: u32,
    reads: &Rc<Reads>,
) -> Option<StoredBlob> {
    let len = blob.len() as u64;
    if len > u32::MAX as u64 || head_len as u64 > len {
        return None;
    }
    let n = chunks(len);
    let mut header = Vec::with_capacity(HEADER + n * 8 + MAC128);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&[FORMAT, 0, 0, 0]);
    header.extend_from_slice(&CHUNK.to_le_bytes());
    header.extend_from_slice(&head_len.to_le_bytes());
    header.extend_from_slice(&len.to_le_bytes());
    header.extend_from_slice(&key.hash);
    let mut macs = Vec::with_capacity(n);
    for (i, c) in blob.chunks(CHUNK as usize).enumerate() {
        let m = chunk_mac(&keys.k2, &key.hash, i as u32, c);
        header.extend_from_slice(&m.to_le_bytes());
        macs.push(m);
    }
    let mac = header_mac(&keys.k2, &header);
    header.extend_from_slice(&mac);
    // Refused (full, card gone): the blob stays in RAM, as without a store.
    if !store
        .put_parts(&key.name, &[&header, blob], embedded_browser::Class::Code)
        .stored()
    {
        return None;
    }
    let Some(file) = store.pin(&key.name) else {
        store.remove(&key.name);
        return None;
    };
    if file.len() != header.len() as u64 + len {
        store.remove(&key.name);
        return None;
    }
    let data = header.len() as u64;
    Some(StoredBlob::new(file, key, keys.k2, data, len, macs, reads))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A store in RAM whose values can be changed under a pin, as a swapped card would.
    #[derive(Default, Clone)]
    pub(crate) struct Mem(pub(crate) Rc<RefCell<std::collections::HashMap<String, Vec<u8>>>>);

    struct MemPin(
        Rc<RefCell<std::collections::HashMap<String, Vec<u8>>>>,
        String,
    );

    impl PinnedBlob for MemPin {
        fn len(&self) -> u64 {
            self.0.borrow().get(&self.1).map_or(0, |v| v.len() as u64)
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
            let m = self.0.borrow();
            let Some(v) = m.get(&self.1) else {
                return false;
            };
            match v.get(offset as usize..offset as usize + buf.len()) {
                Some(s) => {
                    buf.copy_from_slice(s);
                    true
                }
                None => false,
            }
        }
    }

    impl BlobStore for Mem {
        fn get(&mut self, key: &str) -> Option<Vec<u8>> {
            self.0.borrow().get(key).cloned()
        }
        fn put(
            &mut self,
            key: &str,
            value: &[u8],
            _class: embedded_browser::Class,
        ) -> embedded_browser::Put {
            self.0.borrow_mut().insert(key.into(), value.into());
            embedded_browser::Put::Stored
        }
        fn remove(&mut self, key: &str) {
            self.0.borrow_mut().remove(key);
        }
        fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
            self.0
                .borrow()
                .contains_key(key)
                .then(|| Box::new(MemPin(self.0.clone(), key.into())) as _)
        }
    }

    fn keys() -> Keys {
        Keys::new(&[7; 32])
    }

    fn key(source: &str) -> Key {
        Key::new(
            &keys(),
            Kind::Script,
            "a.js",
            source,
            &LazyOptions::default(),
        )
    }

    #[test]
    fn the_build_id_names_the_quickjs_sources() {
        let hash = BUILD_ID.rsplit('/').next().unwrap();
        assert!(
            hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit()),
            "{BUILD_ID}"
        );
    }

    #[test]
    fn keys_depend_on_everything_compiled_and_the_secret() {
        let o = LazyOptions::default();
        let k =
            |keys: &Keys, kind, name, src, o: &LazyOptions| Key::new(keys, kind, name, src, o).name;
        let base = k(&keys(), Kind::Script, "a.js", "x", &o);
        assert!(base.starts_with("jsbc.") && base.len() == 5 + 32);
        assert_eq!(base, k(&keys(), Kind::Script, "a.js", "x", &o));
        for other in [
            k(&Keys::new(&[8; 32]), Kind::Script, "a.js", "x", &o),
            k(&keys(), Kind::Module, "a.js", "x", &o),
            k(&keys(), Kind::Script, "b.js", "x", &o),
            k(&keys(), Kind::Script, "a.js", "y", &o),
            k(
                &keys(),
                Kind::Script,
                "a.js",
                "x",
                &LazyOptions {
                    keep_source: true,
                    ..o
                },
            ),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn written_bytes_read_back_in_any_range() {
        let blob: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut store = Mem::default();
        let reads = Rc::default();
        let mut w = write(&mut store, &keys(), &key("s"), &blob, 100, &reads).unwrap();
        let mut buf = vec![0; 3000];
        assert!(w.read(1000, &mut buf));
        assert_eq!(buf, blob[1000..4000]);
        let Loaded::Hit(v) = load(&mut store, &keys(), &key("s"), &reads, &Counter::default())
        else {
            panic!("not found")
        };
        let (head, mut r) = v.into_parts();
        assert_eq!(head, blob[..100]);
        for (off, len) in [(0, 1), (1023, 2), (4999, 1), (0, 5000), (2047, 1025)] {
            let mut buf = vec![0; len];
            assert!(r.read(off, &mut buf), "{off}+{len}");
            assert_eq!(buf, blob[off as usize..off as usize + len]);
        }
        assert!(!r.read(4999, &mut [0; 2]), "past the end");
    }

    #[test]
    fn changed_bytes_fail_and_report_the_entry() {
        let blob = vec![1u8; 4096];
        let mut store = Mem::default();
        let reads: Rc<Reads> = Rc::default();
        write(&mut store, &keys(), &key("s"), &blob, 10, &reads).unwrap();
        let name = key("s").name;
        let Loaded::Hit(v) = load(&mut store, &keys(), &key("s"), &reads, &Counter::default())
        else {
            panic!()
        };
        let (_, mut r) = v.into_parts();
        // The card changes under the pinned entry: a byte of the third chunk.
        let at = store.0.borrow()[&name].len() - 4096 + 2 * 1024 + 5;
        store.0.borrow_mut().get_mut(&name).unwrap()[at] ^= 1;
        let mut buf = [0; 8];
        assert!(r.read(0, &mut buf), "chunks read before stay good");
        assert!(!r.read(2048, &mut buf));
        assert_eq!(reads.failed.borrow().len(), 1);
        assert_eq!(reads.failed.borrow()[0].1, name);
        assert!(!r.read(0, &mut buf), "a failed blob stays failed");
        // At the next load the entry is dropped (here: its header is fine, its head is not).
        store.0.borrow_mut().get_mut(&name).unwrap()[at - 2048] ^= 1;
        assert!(matches!(
            load(&mut store, &keys(), &key("s"), &reads, &Counter::default()),
            Loaded::Bad
        ));
        assert!(store.0.borrow().get(&name).is_none());
    }

    #[test]
    fn a_meter_that_refuses_is_a_miss_and_keeps_the_entry() {
        let blob = vec![3u8; 3000];
        let mut store = Mem::default();
        let reads: Rc<Reads> = Rc::default();
        write(&mut store, &keys(), &key("s"), &blob, 10, &reads).unwrap();
        let meter = embedded_browser::JsMeter::default();
        meter.set_limit(8);
        let counter = Counter::metered(meter);
        assert!(matches!(
            load(&mut store, &keys(), &key("s"), &reads, &counter),
            Loaded::Miss
        ));
        assert!(store.0.borrow().contains_key(&key("s").name));
    }

    /// Reads that give one header first and the stored bytes after, as a card changed
    /// between two reads would.
    struct TwoFaced {
        first: Option<Vec<u8>>,
        bytes: Vec<u8>,
    }

    impl PinnedBlob for TwoFaced {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
            let src = match self.first.take() {
                Some(f) => f,
                None => self.bytes.clone(),
            };
            match src.get(offset as usize..offset as usize + buf.len()) {
                Some(s) => {
                    buf.copy_from_slice(s);
                    true
                }
                None => false,
            }
        }
    }

    #[test]
    fn every_header_field_comes_from_the_checked_read() {
        let blob: Vec<u8> = (0..4000u32).map(|i| i as u8).collect();
        let mut store = Mem::default();
        let reads: Rc<Reads> = Rc::default();
        write(&mut store, &keys(), &key("s"), &blob, 100, &reads).unwrap();
        let bytes = store.0.borrow()[&key("s").name].clone();
        // The first read claims a longer head; the checked read has the real one.
        let mut forged = bytes[..HEADER].to_vec();
        forged[12..16].copy_from_slice(&3000u32.to_le_bytes());
        let file = Box::new(TwoFaced {
            first: Some(forged),
            bytes,
        });
        let v = verify(file, &keys(), &key("s"), &reads, &Counter::default()).unwrap();
        let (head, _) = v.into_parts();
        assert_eq!(head.len(), 100);
    }

    #[test]
    fn a_failure_names_its_blob() {
        let blob = vec![5u8; 3000];
        let mut store = Mem::default();
        let reads: Rc<Reads> = Rc::default();
        let a = write(&mut store, &keys(), &key("s"), &blob, 10, &reads).unwrap();
        let mut b = write(&mut store, &keys(), &key("s"), &blob, 10, &reads).unwrap();
        assert_ne!(a.id(), b.id());
        assert!(!b.read(2999, &mut [0; 2]));
        assert_eq!(reads.failed.borrow()[0], (b.id(), key("s").name));
    }

    #[test]
    fn a_header_from_another_key_or_secret_is_refused() {
        let blob = vec![2u8; 3000];
        let mut store = Mem::default();
        let reads = Rc::default();
        write(&mut store, &keys(), &key("s"), &blob, 10, &reads).unwrap();
        let entry = store.0.borrow()[&key("s").name].clone();
        // Copied onto another key: its hash does not match.
        store.put(&key("t").name, &entry, embedded_browser::Class::Code);
        assert!(matches!(
            load(&mut store, &keys(), &key("t"), &reads, &Counter::default()),
            Loaded::Bad
        ));
        // Another device's secret.
        let other = Keys::new(&[9; 32]);
        let k = Key {
            name: key("s").name,
            hash: key("s").hash,
        };
        assert!(matches!(
            load(&mut store, &other, &k, &reads, &Counter::default()),
            Loaded::Bad
        ));
        assert!(matches!(
            load(&mut store, &keys(), &key("s"), &reads, &Counter::default()),
            Loaded::Miss
        ));
    }
}
