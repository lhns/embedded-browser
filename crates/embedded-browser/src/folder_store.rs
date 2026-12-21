//! [`BlobStore`] over a folder (feature `store-folder`): one file per key, a cap on the total
//! size, and when a put needs room the lowest [`Class`] out first, least recently used first
//! within a class, never an entry of a higher class than the put's ([`Class::System`] never).
//! A file is one byte of its class, then the value. The simulator keeps it on the host's disk;
//! the ESP boards on a FAT file system (SD card or a flash partition) mounted into the VFS.
//!
//! **The index is built once**, when the store is made: one pass over the folder reads every
//! file's size and class byte, and ranks them by file time (FAT's times are coarse and may
//! never be set, so they only order the files not used since). From then on the sizes, classes
//! and uses are kept in RAM, and a put that fits under the cap does no directory work at all;
//! the folder is read (names only) only to evict. A size counts rounded up to the file
//! system's cluster ([`FolderStore::with_cluster`]), which is what a file takes on FAT.
//!
//! Every I/O error is a miss or a dropped write, as the trait asks; a write that fails for
//! want of room says [`Put::Full`], any other [`Put::Failed`], and a failed write leaves the
//! old value as it was.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use crate::blob::{BlobStore, Class, Lookup, PinnedBlob, Put};

pub struct FolderStore {
    dir: PathBuf,
    cap: u64,
    /// Keys with open handles, shared with them.
    pins: Rc<RefCell<Pins>>,
    /// Shared with the pinned handles: the last one of a removed value forgets it.
    index: Rc<RefCell<Index>>,
    clock: Cell<u32>,
    /// At most this many files: the count is bounded for the RAM of an eviction pass (about 90
    /// bytes a file while it runs) and of the index, whatever the cap and the file sizes.
    max_entries: usize,
    /// Bytes a file is rounded up to on the medium.
    cluster: u64,
    /// The bytes of the eviction pass's list while one runs (`BlobStore::in_flight_bytes`).
    scratch: Cell<usize>,
}

/// The eviction list's bytes, reported for as long as the guard lives.
struct Scratch<'a>(&'a Cell<usize>);

impl<'a> Scratch<'a> {
    fn new(cell: &'a Cell<usize>, bytes: usize) -> Self {
        cell.set(bytes);
        Self(cell)
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        self.0.set(0);
    }
}

/// What the store knows of every file, by a hash of the key (a collision would mix up two
/// entries): a bucket is 16 bytes, so the table is at most 2048 x 17 B = 35 KB at the default
/// 1024 entries (17 KB at the flash tier's 512).
#[derive(Default)]
struct Index {
    map: HashMap<u64, Meta>,
    /// The bytes the files take (each rounded to the cluster).
    total: u64,
}

/// A key's last use (a counter, the latest highest), its size and its class, the last two
/// packed.
#[derive(Clone, Copy)]
struct Meta {
    used: u32,
    size_class: u32,
}

/// The size field holds 30 bits: a larger value is refused.
const SIZE_MAX: u64 = (1 << 30) - 1;

impl Meta {
    fn new(used: u32, size: u64, class: Class) -> Self {
        Self {
            used,
            size_class: (size.min(SIZE_MAX) as u32) | ((class as u32) << 30),
        }
    }

    fn size(self) -> u64 {
        u64::from(self.size_class & SIZE_MAX as u32)
    }

    fn class(self) -> Class {
        Class::from_byte((self.size_class >> 30) as u8).unwrap_or(Class::Cache)
    }
}

/// Files a store keeps at most, unless [`FolderStore::with_max_entries`] says otherwise.
pub const MAX_ENTRIES: usize = 1024;

/// Temporary files start with this, which a key cannot (keys are `[0-9a-z._-]`): no key's
/// file is ever mistaken for one.
const TMP_PREFIX: char = '~';

fn hash(key: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

#[derive(Default)]
struct Pins {
    /// Handles per pinned key.
    open: HashMap<String, usize>,
    /// Keys removed while pinned: deleted when their last handle drops.
    doomed: HashSet<String>,
    /// Files open for the handles' reads, the most recent last: at most [`OPEN_FILES`], so a
    /// page with many pinned scripts stays within FAT's limit on open files.
    files: Vec<(String, File)>,
}

/// Drops `key` from `ix`; the bytes it took (each file rounded to `cluster`).
fn forget_in(ix: &mut Index, cluster: u64, key: &str) -> u64 {
    let Some(m) = ix.map.remove(&hash(key)) else {
        return 0;
    };
    let bytes = m.size().div_ceil(cluster) * cluster;
    ix.total -= bytes;
    bytes
}

/// Files kept open for pinned values.
const OPEN_FILES: usize = 2;

/// A failed write: for want of room, or not.
fn put_of(e: &io::Error) -> Put {
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::WriteZero => Put::Full,
        _ => Put::Failed,
    }
}

impl FolderStore {
    /// Opens the store in `dir` (made if missing) and indexes what is in it: one pass that
    /// opens every file to read its class, so it costs time on a large folder.
    pub fn new(dir: impl Into<PathBuf>, cap_bytes: u64) -> Self {
        let dir = dir.into();
        let _ = fs::create_dir_all(&dir);
        let store = Self {
            dir,
            cap: cap_bytes,
            pins: Rc::default(),
            index: Rc::default(),
            clock: Cell::new(0),
            scratch: Cell::new(0),
            max_entries: MAX_ENTRIES,
            cluster: 1,
        };
        store.scan();
        store
    }

    /// Files in the index.
    pub fn len(&self) -> usize {
        self.index.borrow().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The most files kept (the default is [`MAX_ENTRIES`]).
    pub fn with_max_entries(mut self, n: usize) -> Self {
        self.max_entries = n;
        self
    }

    /// Rounds every file's size up to a multiple of `bytes` when counting against the cap: the
    /// cluster of the FAT volume (the default is 1: exact sizes).
    pub fn with_cluster(mut self, bytes: u64) -> Self {
        self.cluster = bytes.max(1);
        let total = self
            .index
            .borrow()
            .map
            .values()
            .map(|m| self.alloc(m.size()))
            .sum();
        self.index.borrow_mut().total = total;
        self
    }

    /// Builds the index from the files, and deletes what a crash left (temporary files, empty
    /// files).
    fn scan(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut found: Vec<(SystemTime, u64, Meta)> = Vec::new();
        for e in entries.filter_map(Result::ok) {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(TMP_PREFIX) {
                let _ = fs::remove_file(e.path());
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            if !m.is_file() {
                continue;
            }
            let mut b = [0u8; 1];
            let class = match File::open(e.path()).and_then(|mut f| f.read_exact(&mut b)) {
                Ok(()) => Class::from_byte(b[0]).unwrap_or(Class::Cache),
                Err(_) => {
                    // Empty or unreadable: no value in it.
                    let _ = fs::remove_file(e.path());
                    continue;
                }
            };
            found.push((
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                hash(&name),
                Meta::new(0, m.len(), class),
            ));
        }
        // Oldest first: the ranks are the uses.
        found.sort_by_key(|&(t, h, _)| (t, h));
        let mut index = self.index.borrow_mut();
        for (rank, (_, h, mut meta)) in found.into_iter().enumerate() {
            meta.used = rank as u32 + 1;
            index.total += self.alloc(meta.size());
            index.map.insert(h, meta);
        }
        self.clock.set(index.map.len() as u32);
    }

    fn alloc(&self, size: u64) -> u64 {
        size.div_ceil(self.cluster) * self.cluster
    }

    fn path(&self, key: &str) -> Option<PathBuf> {
        // Keys are file names; refuse anything that could leave the folder.
        let ok = !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        ok.then(|| self.dir.join(key))
    }

    fn tmp_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{TMP_PREFIX}{key}"))
    }

    fn pinned(&self, key: &str) -> bool {
        self.pins.borrow().open.contains_key(key)
    }

    /// Makes room for `incoming` bytes (a file of the key `keep`, which it replaces): nothing to
    /// do while the total stays under the cap and the count under the maximum. Otherwise
    /// deletes files, lowest class first, then the least recently used, none of a class above
    /// `class`. `Full` if they still do not fit (pinned files stay, and count).
    fn make_room(&self, incoming: u64, keep: &str, class: Class) -> Put {
        let (mut total, mut count) = {
            let ix = self.index.borrow();
            let old = ix.map.get(&hash(keep));
            (
                ix.total - old.map_or(0, |m| self.alloc(m.size())) + incoming,
                ix.map.len() - usize::from(old.is_some()) + 1,
            )
        };
        let fits = |total: u64, count: usize| total <= self.cap && count <= self.max_entries;
        if fits(total, count) {
            return Put::Stored;
        }
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Put::Failed;
        };
        let pins = self.pins.borrow();
        // Names from the folder, the rest from the index.
        let mut files: Vec<(Class, u32, String)> = Vec::new();
        {
            let ix = self.index.borrow();
            for e in entries.filter_map(Result::ok) {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if name == keep || pins.open.contains_key(name.as_ref()) {
                    continue;
                }
                let Some(m) = ix.map.get(&hash(&name)) else {
                    continue;
                };
                let file_class = m.class();
                // Never evicted for this put: more valuable than it, or bookkeeping.
                if file_class > class || file_class == Class::System {
                    continue;
                }
                files.push((file_class, m.used, name.into_owned()));
            }
        }
        files.sort();
        // Declared after `files`: uncounted before the list is freed.
        let _scratch = Scratch::new(
            &self.scratch,
            files.capacity() * std::mem::size_of::<(Class, u32, String)>()
                + files.iter().map(|(_, _, n)| n.capacity()).sum::<usize>(),
        );
        for (_, _, name) in &files {
            if fits(total, count) {
                break;
            }
            if fs::remove_file(self.dir.join(name)).is_ok() {
                total -= self.forget(name);
                count -= 1;
            }
        }
        if fits(total, count) {
            Put::Stored
        } else {
            Put::Full
        }
    }

    /// Drops `key` from the index; the bytes it took.
    fn forget(&self, key: &str) -> u64 {
        forget_in(&mut self.index.borrow_mut(), self.cluster, key)
    }

    /// Records a file of `key` of `size` bytes and `class`, used now (or, with `None`, as it
    /// was used before).
    fn record(&self, key: &str, size: u64, class: Class, used_now: bool) {
        let mut ix = self.index.borrow_mut();
        let old = ix.map.get(&hash(key)).copied();
        let used = if used_now || old.is_none() {
            self.clock.set(self.clock.get().wrapping_add(1));
            self.clock.get()
        } else {
            old.map_or(0, |m| m.used)
        };
        let meta = Meta::new(used, size, class);
        ix.total = ix.total - old.map_or(0, |m| self.alloc(m.size())) + self.alloc(meta.size());
        ix.map.insert(hash(key), meta);
    }

    /// A use of `key`: in the index, and in the file's time where the file system keeps one.
    fn touch(&self, key: &str, path: &Path) {
        let known = self.index.borrow().map.get(&hash(key)).copied();
        if let Some(m) = known {
            self.record(key, m.size(), m.class(), true);
        }
        // Not on espidf: std has no `set_modified` there, so the second open would only cost.
        #[cfg(not(target_os = "espidf"))]
        if let Ok(f) = File::options().write(true).open(path) {
            let _ = f.set_modified(SystemTime::now());
        }
        #[cfg(target_os = "espidf")]
        let _ = path;
    }
}

impl BlobStore for FolderStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        self.lookup(key).found()
    }

    fn lookup(&mut self, key: &str) -> Lookup<Vec<u8>> {
        let Some(path) = self.path(key) else {
            return Lookup::Missing;
        };
        let mut value = match fs::read(&path) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.forget(key);
                return Lookup::Missing;
            }
            Err(_) => return Lookup::Error,
        };
        if value.is_empty() {
            return Lookup::Missing;
        }
        // Self-healing: a file the index did not know of.
        self.record(
            key,
            value.len() as u64,
            Class::from_byte(value[0]).unwrap_or(Class::Cache),
            false,
        );
        value.remove(0);
        self.touch(key, &path);
        Lookup::Found(value)
    }

    fn put(&mut self, key: &str, value: &[u8], class: Class) -> Put {
        self.put_parts(key, &[value], class)
    }

    fn put_parts(&mut self, key: &str, parts: &[&[u8]], class: Class) -> Put {
        let Some(path) = self.path(key) else {
            return Put::Full;
        };
        // A pinned value is being read: it stays as it is.
        if self.pinned(key) {
            return Put::Full;
        }
        let len = 1 + parts.iter().map(|p| p.len() as u64).sum::<u64>();
        let incoming = self.alloc(len);
        if len > SIZE_MAX || incoming > self.cap {
            let _ = fs::remove_file(&path);
            self.forget(key);
            return Put::Full;
        }
        match self.make_room(incoming, key, class) {
            Put::Stored => {}
            other => return other,
        }
        // Write beside the target and replace it only when whole: a reader never sees half a
        // value, and a write that fails (no room) leaves the old one.
        let tmp = self.tmp_path(key);
        let written = File::create(&tmp).and_then(|mut f| {
            f.write_all(&[class as u8])?;
            for p in parts {
                f.write_all(p)?;
            }
            f.flush()
        });
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return put_of(&e);
        }
        // FAT's rename does not replace a file: then the old value goes first.
        if fs::rename(&tmp, &path).is_err()
            && !(fs::remove_file(&path).is_ok() && fs::rename(&tmp, &path).is_ok())
        {
            let _ = fs::remove_file(&tmp);
            // The old value may be gone.
            if !path.exists() {
                self.forget(key);
            }
            return Put::Failed;
        }
        self.record(key, len, class, true);
        Put::Stored
    }

    fn held_bytes(&self) -> usize {
        crate::blob::table_bytes(
            self.index.borrow().map.capacity(),
            std::mem::size_of::<(u64, Meta)>(),
        ) + self.scratch.get()
    }

    fn in_flight_bytes(&self) -> usize {
        self.scratch.get()
    }

    fn remove(&mut self, key: &str) {
        let Some(path) = self.path(key) else { return };
        if self.pinned(key) {
            self.pins.borrow_mut().doomed.insert(key.to_owned());
        } else {
            let _ = fs::remove_file(path);
            self.forget(key);
        }
    }

    fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
        self.lookup_pin(key).found()
    }

    fn lookup_pin(&mut self, key: &str) -> Lookup<Box<dyn PinnedBlob>> {
        let Some(path) = self.path(key) else {
            return Lookup::Missing;
        };
        let size = match fs::metadata(&path) {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => return Lookup::Missing,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.forget(key);
                return Lookup::Missing;
            }
            Err(_) => return Lookup::Error,
        };
        // Less the class byte.
        let Some(len) = size.checked_sub(1) else {
            return Lookup::Missing;
        };
        self.touch(key, &path);
        *self
            .pins
            .borrow_mut()
            .open
            .entry(key.to_owned())
            .or_default() += 1;
        Lookup::Found(Box::new(PinnedFile {
            len,
            key: key.to_owned(),
            path,
            pins: self.pins.clone(),
            index: self.index.clone(),
            cluster: self.cluster,
        }))
    }
}

/// A pinned value: bookkeeping in the store, its file opened for reads as needed.
struct PinnedFile {
    len: u64,
    key: String,
    path: PathBuf,
    pins: Rc<RefCell<Pins>>,
    index: Rc<RefCell<Index>>,
    cluster: u64,
}

impl PinnedBlob for PinnedFile {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> bool {
        if offset
            .checked_add(buf.len() as u64)
            .is_none_or(|end| end > self.len)
        {
            return false;
        }
        let mut pins = self.pins.borrow_mut();
        let files = &mut pins.files;
        match files.iter().position(|(k, _)| *k == self.key) {
            Some(i) => {
                let f = files.remove(i);
                files.push(f);
            }
            None => {
                let Ok(f) = File::open(&self.path) else {
                    return false;
                };
                if files.len() >= OPEN_FILES {
                    files.remove(0);
                }
                files.push((self.key.clone(), f));
            }
        }
        let f = &mut files.last_mut().expect("just pushed").1;
        f.seek(SeekFrom::Start(offset + 1)).is_ok() && f.read_exact(buf).is_ok()
    }
}

impl Drop for PinnedFile {
    fn drop(&mut self) {
        let mut pins = self.pins.borrow_mut();
        let left = pins.open.get_mut(&self.key).map(|n| {
            *n -= 1;
            *n
        });
        if left == Some(0) {
            pins.open.remove(&self.key);
            // Closed first: FAT does not delete an open file.
            pins.files.retain(|(k, _)| *k != self.key);
            if pins.doomed.remove(&self.key) {
                let _ = fs::remove_file(&self.path);
                forget_in(&mut self.index.borrow_mut(), self.cluster, &self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("eb-folderstore-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn age(store: &FolderStore, key: &str, secs: u64) {
        let f = File::options()
            .write(true)
            .open(store.dir.join(key))
            .unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(secs))
            .unwrap();
    }

    #[test]
    fn an_eviction_pass_reports_its_list_while_it_runs() {
        let cell = Cell::new(0);
        {
            let _scratch = Scratch::new(&cell, 4096);
            assert_eq!(cell.get(), 4096);
        }
        assert_eq!(cell.get(), 0);
        let dir = temp("scratch-at-rest");
        let mut s = FolderStore::new(&dir, 100);
        // Evicting puts leave nothing reported behind.
        for i in 0..20 {
            s.put(&format!("k{i}"), &[0u8; 30], Class::Cache);
        }
        assert_eq!(s.in_flight_bytes(), 0);
    }

    #[test]
    fn put_get_remove() {
        let dir = temp("basic");
        let mut s = FolderStore::new(&dir, 1000);
        assert_eq!(s.get("a.b"), None);
        assert!(s.put("a.b", b"hello", Class::Cache).stored());
        assert_eq!(s.get("a.b").as_deref(), Some(&b"hello"[..]));
        s.put("a.b", b"bye", Class::Cache);
        assert_eq!(s.get("a.b").as_deref(), Some(&b"bye"[..]));
        s.put_parts("a.b", &[b"two ", b"parts"], Class::Cache);
        assert_eq!(s.get("a.b").as_deref(), Some(&b"two parts"[..]));
        s.remove("a.b");
        assert_eq!(s.get("a.b"), None);
        // Keys cannot leave the folder.
        assert!(!s.put("../x", b"no", Class::Cache).stored());
        assert_eq!(s.get("../x"), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn evicts_least_recently_used_under_the_cap() {
        let dir = temp("evict");
        let mut s = FolderStore::new(&dir, 100);
        s.put("a", &[1; 40], Class::Cache);
        s.put("b", &[2; 40], Class::Cache);
        age(&s, "a", 20);
        age(&s, "b", 10);
        // Using `a` makes `b` the oldest.
        assert!(s.get("a").is_some());
        s.put("c", &[3; 40], Class::Cache);
        assert!(s.get("b").is_none(), "least recently used goes first");
        assert!(s.get("a").is_some() && s.get("c").is_some());
        // Replacing a value does not count the old one twice.
        s.put("c", &[4; 50], Class::Cache);
        assert!(s.get("a").is_some() && s.get("c").is_some());
        // A value over the whole cap is refused.
        assert!(
            !s.put("big", &[0; 101], Class::Cache).stored(),
            "a refused put says so"
        );
        assert!(s.get("big").is_none());
        let total: u64 = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum();
        assert!(total <= 100, "total {total}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_pinned_value_is_read_in_ranges_and_outlives_eviction_and_removal() {
        let dir = temp("pin");
        let mut s = FolderStore::new(&dir, 100);
        s.put("a", &(0..60).collect::<Vec<u8>>(), Class::Cache);
        age(&s, "a", 50);
        let mut p = s.pin("a").unwrap();
        assert_eq!(p.len(), 60);
        let mut buf = [0; 4];
        assert!(p.read_at(10, &mut buf));
        assert_eq!(buf, [10, 11, 12, 13]);
        assert!(!p.read_at(58, &mut buf), "past the end");
        // The oldest, but pinned: the new value cannot make room and is dropped instead of it.
        s.put("b", &[1; 60], Class::Cache);
        assert!(s.get("b").is_none());
        assert!(p.read_at(0, &mut buf));
        // Neither replaced nor removed while pinned; removed once the handle drops.
        s.put("a", b"new", Class::Cache);
        s.remove("a");
        assert!(p.read_at(56, &mut buf));
        assert_eq!(buf, [56, 57, 58, 59]);
        drop(p);
        assert!(s.get("a").is_none());
        assert!(s.pin("missing").is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn eviction_follows_uses_where_file_times_say_nothing() {
        // FAT on a board: every file has the same time.
        let dir = temp("lru");
        let mut s = FolderStore::new(&dir, 100);
        s.put("a", &[1; 40], Class::Cache);
        s.put("b", &[2; 40], Class::Cache);
        for k in ["a", "b"] {
            age(&s, k, 0);
        }
        let same = SystemTime::now() - Duration::from_secs(1000);
        for k in ["a", "b"] {
            let f = File::options().write(true).open(dir.join(k)).unwrap();
            f.set_modified(same).unwrap();
        }
        assert!(s.get("a").is_some());
        let f = File::options().write(true).open(dir.join("a")).unwrap();
        f.set_modified(same).unwrap();
        s.put("c", &[3; 40], Class::Cache);
        assert!(s.get("b").is_none(), "b was used least recently");
        assert!(s.get("a").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_removal_while_pinned_deletes_only_that_value() {
        let dir = temp("doomed");
        let mut s = FolderStore::new(&dir, 1000);
        s.put("k", b"old", Class::Cache);
        let p = s.pin("k").unwrap();
        s.remove("k");
        s.remove("k");
        drop(p);
        // Forgotten at the drop, not by a later lookup.
        assert_eq!(s.len(), 0);
        assert_eq!(s.index.borrow().total, 0);
        assert!(s.get("k").is_none());
        // A new value under the same key outlives a pin of its own.
        s.put("k", b"new", Class::Cache);
        drop(s.pin("k").unwrap());
        assert_eq!(s.get("k").as_deref(), Some(&b"new"[..]));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unusable_folder_is_a_miss() {
        let dir = temp("broken");
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        // A file where the folder should be.
        fs::write(&dir, b"x").unwrap();
        let mut s = FolderStore::new(&dir, 100);
        s.put("a", b"1", Class::Cache);
        assert_eq!(s.get("a"), None);
        assert!(s.pin("a").is_none());
        let _ = fs::remove_file(dir);
    }

    /// A store of 5 entries of 19 bytes (and 1 for the class) under a cap of 100.
    fn full(name: &str) -> (FolderStore, PathBuf) {
        let dir = temp(name);
        (FolderStore::new(&dir, 100), dir)
    }

    #[test]
    fn a_full_store_evicts_cache_before_code_before_data() {
        let (mut s, dir) = full("classes");
        // Oldest first: data, code, cache, then another of each, filling the cap.
        assert!(s.put("d1", &[0; 19], Class::Data).stored());
        assert!(s.put("c1", &[0; 19], Class::Code).stored());
        assert!(s.put("h1", &[0; 19], Class::Cache).stored());
        assert!(s.put("h2", &[0; 19], Class::Cache).stored());
        assert!(s.put("c2", &[0; 19], Class::Code).stored());
        // A data put makes room: the cache goes first, least recently used among it.
        let _ = s.get("h1");
        assert!(s.put("d2", &[0; 19], Class::Data).stored());
        assert!(
            s.get("h2").is_none() && s.get("h1").is_some(),
            "cache first, LRU"
        );
        assert!(s.put("d3", &[0; 19], Class::Data).stored());
        assert!(s.get("h1").is_none());
        assert!(
            s.get("c1").is_some() && s.get("c2").is_some(),
            "code still there"
        );
        // Then code, least recently used first (c1 was read after c2 was written).
        let _ = s.get("c1");
        assert!(s.put("d4", &[0; 19], Class::Data).stored());
        assert!(s.get("c2").is_none() && s.get("c1").is_some());
        assert!(s.put("d5", &[0; 19], Class::Data).stored());
        assert!(s.get("c1").is_none());
        // All data now: a data put evicts the least recently used data.
        assert!(s.get("d1").is_some());
        assert!(s.put("d6", &[0; 19], Class::Data).stored());
        assert!(s.get("d2").is_none() && s.get("d1").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_put_never_evicts_a_higher_class() {
        let (mut s, dir) = full("never");
        for k in ["d1", "d2", "d3", "d4", "d5"] {
            assert!(s.put(k, &[0; 19], Class::Data).stored());
        }
        // Full of data: code and cache are refused (`Full`, not an I/O failure), data stays.
        assert_eq!(s.put("c", &[0; 19], Class::Code), Put::Full);
        assert_eq!(s.put("h", &[0; 19], Class::Cache), Put::Full);
        assert!((1..=5).all(|i| s.get(&format!("d{i}")).is_some()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn classes_survive_a_restart() {
        let (mut s, dir) = full("restart");
        assert!(s.put("d", &[0; 39], Class::Data).stored());
        assert!(s.put("h", &[0; 39], Class::Cache).stored());
        drop(s);
        // A new store reads the classes from the files: the cache goes, not the older data.
        let mut s = FolderStore::new(&dir, 100);
        assert!(s.put("c", &[0; 39], Class::Code).stored());
        assert!(s.get("h").is_none() && s.get("d").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_number_of_files_is_capped_and_the_index_is_small() {
        let dir = temp("entries");
        let mut s = FolderStore::new(&dir, 1 << 20).with_max_entries(4);
        for k in ["h1", "h2", "c1", "d1"] {
            let class = match &k[..1] {
                "h" => Class::Cache,
                "c" => Class::Code,
                _ => Class::Data,
            };
            assert!(s.put(k, b"x", class).stored());
        }
        // A fifth file: the oldest cache entry goes, by class and use, not by size.
        assert!(s.put("d2", b"x", Class::Data).stored());
        assert!(s.get("h1").is_none() && s.get("h2").is_some());
        assert!(s.put("d3", b"x", Class::Data).stored());
        assert!(s.get("h2").is_none());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        // What the store keeps in RAM per entry: the bucket of the index (hash and meta).
        assert_eq!(std::mem::size_of::<(u64, Meta)>(), 16);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn page_data_survives_a_flood_of_code_and_cache() {
        let dir = temp("flood");
        let mut s = FolderStore::new(&dir, 200);
        assert!(s.put("storage.origin", &[7; 30], Class::Data).stored());
        for i in 0..50 {
            let class = if i % 2 == 0 {
                Class::Code
            } else {
                Class::Cache
            };
            s.put(&format!("k{i}"), &[0; 60], class);
        }
        assert_eq!(s.get("storage.origin").map(|v| v.len()), Some(30));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn keys_ending_in_tmp_are_not_mistaken_for_temporary_files() {
        let dir = temp("tmpname");
        let mut s = FolderStore::new(&dir, 1000);
        assert!(s.put("x.tmp", b"real", Class::Cache).stored());
        // The temporary file of `x` used to be `x.tmp`.
        assert!(s.put("x", b"other", Class::Cache).stored());
        assert_eq!(s.get("x.tmp").as_deref(), Some(&b"real"[..]));
        assert!(s.put("a.b", b"1", Class::Cache).stored());
        assert!(s.put("a.c", b"2", Class::Cache).stored());
        drop(s);
        // A new store deletes leftovers of a crash, not values.
        fs::write(dir.join("~y"), b"half").unwrap();
        let mut s = FolderStore::new(&dir, 1000);
        assert!(!dir.join("~y").exists());
        assert_eq!(s.get("x.tmp").as_deref(), Some(&b"real"[..]));
        assert_eq!(s.get("a.b").as_deref(), Some(&b"1"[..]));
        assert_eq!(s.get("a.c").as_deref(), Some(&b"2"[..]));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_put_that_fits_reads_no_directory() {
        let dir = temp("noscan");
        let mut s = FolderStore::new(&dir, 100);
        // A file the store does not know of, made after it was indexed: a put that scanned the
        // folder would count it (90 bytes) and evict it.
        fs::write(dir.join("foreign"), [0u8; 90]).unwrap();
        assert!(s.put("a", &[1; 50], Class::Cache).stored());
        assert!(dir.join("foreign").exists());
        // Over the cap the folder is read, and the files the index knows of go.
        assert!(s.put("b", &[1; 50], Class::Cache).stored());
        assert!(s.get("a").is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sizes_count_rounded_to_the_cluster() {
        let dir = temp("cluster");
        let mut s = FolderStore::new(&dir, 8192).with_cluster(4096);
        assert!(s.put("a", b"1", Class::Cache).stored());
        assert!(s.put("b", b"2", Class::Cache).stored());
        // Two tiny files fill two clusters: the third makes room.
        assert!(s.put("c", b"3", Class::Cache).stored());
        assert!(s.get("a").is_none() && s.get("b").is_some() && s.get("c").is_some());
        // More than the cap once rounded.
        assert_eq!(s.put("big", &[0; 8192], Class::Cache), Put::Full);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_write_leaves_the_old_value() {
        let dir = temp("oldsurvives");
        let mut s = FolderStore::new(&dir, 1000);
        assert!(s.put("k", b"old", Class::Cache).stored());
        // The temporary file cannot be made.
        fs::create_dir(dir.join("~k")).unwrap();
        assert_eq!(s.put("k", b"new", Class::Cache), Put::Failed);
        assert_eq!(s.get("k").as_deref(), Some(&b"old"[..]));
        // No room on the medium is `Full`, not a failure of the store.
        assert_eq!(
            put_of(&io::Error::from(io::ErrorKind::StorageFull)),
            Put::Full
        );
        assert_eq!(
            put_of(&io::Error::from(io::ErrorKind::WriteZero)),
            Put::Full
        );
        assert_eq!(
            put_of(&io::Error::from(io::ErrorKind::PermissionDenied)),
            Put::Failed
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn lookup_tells_a_miss_from_a_failure() {
        let dir = temp("lookup");
        let mut s = FolderStore::new(&dir, 100);
        assert!(matches!(s.lookup("nothing"), Lookup::Missing));
        assert!(matches!(s.lookup_pin("nothing"), Lookup::Missing));
        assert!(s.put("a", b"1", Class::Cache).stored());
        assert!(matches!(s.lookup("a"), Lookup::Found(_)));
        // An eviction behind the index's back is a miss too.
        fs::remove_file(dir.join("a")).unwrap();
        assert!(matches!(s.lookup("a"), Lookup::Missing));
        // A directory where the file should be: the store cannot read it.
        fs::create_dir(dir.join("d")).unwrap();
        assert!(matches!(s.lookup("d"), Lookup::Error));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_system_class_is_never_evicted() {
        let (mut s, dir) = full("system");
        assert!(s.put("mark", &[0; 39], Class::System).stored());
        assert!(s.put("d1", &[0; 39], Class::Data).stored());
        assert!(s.put("d2", &[0; 39], Class::Data).stored());
        assert!(s.get("d1").is_none() && s.get("mark").is_some());
        // Not by a put of its own class either.
        assert!(s.put("mark2", &[0; 39], Class::System).stored());
        assert!(s.get("mark").is_some() && s.get("d2").is_none());
        assert_eq!(s.put("mark3", &[0; 39], Class::System), Put::Full);
        assert!(s.get("mark").is_some() && s.get("mark2").is_some());
        let _ = fs::remove_dir_all(dir);
    }
}
