//! [`BlobStore`] over a folder (feature `store-folder`): one file per key, a cap on the total
//! size, and when a put needs room the lowest [`Class`] out first, least recently used first
//! within a class, never an entry of a higher class than the put's. A file is one byte of its
//! class, then the value. Uses are kept in RAM: FAT's modification times are
//! coarse and may never be set (no clock, no `set_modified` on ESP-IDF), so they only order
//! the files not used since the store was made. The simulator keeps it on the host's disk; the ESP boards on a FAT file system
//! (SD card or a flash partition) mounted into the VFS.
//!
//! Every I/O error is a miss or a dropped write, as the trait asks.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use crate::blob::{BlobStore, Class, PinnedBlob, Put};

pub struct FolderStore {
    dir: PathBuf,
    cap: u64,
    /// Keys with open handles, shared with them.
    pins: Rc<RefCell<Pins>>,
    /// What the store knows of the keys used or written since it was made, by a hash of the key
    /// (a collision only mixes up two entries' eviction order): 16 bytes a bucket, so the RAM
    /// is at most `max_entries` x 16 B x ~1.3 (hash table load) = 21 KB at the default 1024.
    index: RefCell<HashMap<u64, Meta>>,
    clock: Cell<u32>,
    /// At most this many files: the count is bounded for the RAM of an eviction pass (about 90
    /// bytes a file while it runs) and of the index, whatever the cap and the file sizes.
    max_entries: usize,
}

/// A key's last use (a counter, the latest highest) and its class, once known.
#[derive(Clone, Copy)]
struct Meta {
    used: u32,
    class: Option<Class>,
}

/// Files a store keeps at most, unless [`FolderStore::with_max_entries`] says otherwise.
pub const MAX_ENTRIES: usize = 1024;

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

/// Files kept open for pinned values.
const OPEN_FILES: usize = 2;

impl FolderStore {
    pub fn new(dir: impl Into<PathBuf>, cap_bytes: u64) -> Self {
        let dir = dir.into();
        let _ = fs::create_dir_all(&dir);
        // Left by a write that did not finish (power loss).
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.filter_map(Result::ok) {
                if e.path().extension().is_some_and(|x| x == "tmp") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        Self {
            dir,
            cap: cap_bytes,
            pins: Rc::default(),
            index: RefCell::default(),
            clock: Cell::new(0),
            max_entries: MAX_ENTRIES,
        }
    }

    /// The most files kept (the default is [`MAX_ENTRIES`]).
    pub fn with_max_entries(mut self, n: usize) -> Self {
        self.max_entries = n;
        self
    }

    fn path(&self, key: &str) -> Option<PathBuf> {
        // Keys are file names; refuse anything that could leave the folder.
        let ok = !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        ok.then(|| self.dir.join(key))
    }

    fn pinned(&self, key: &str) -> bool {
        self.pins.borrow().open.contains_key(key)
    }

    /// Delete files until `incoming` more bytes fit under the cap: lowest class first, then
    /// the least recently used, none of a class above `class`. `Full` if they still do not
    /// fit (pinned files stay, and count), `Failed` if the folder cannot be read.
    fn make_room(&self, incoming: u64, keep: &Path, class: Class) -> Put {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Put::Failed;
        };
        let pins = self.pins.borrow();
        let mut total = incoming;
        // The incoming file counts, and so does the one it replaces (`keep`, not listed).
        let mut count = 1usize;
        // Lowest class first; within it, never used since the store was made (oldest file
        // first), then by last use.
        let mut files: Vec<(Class, u32, SystemTime, String, u64)> = Vec::new();
        for e in entries.filter_map(Result::ok) {
            let Ok(m) = e.metadata() else { continue };
            if !m.is_file() || e.path() == keep {
                continue;
            }
            total += m.len();
            count += 1;
            let name = e.file_name();
            let name = name.to_string_lossy();
            if pins.open.contains_key(name.as_ref()) {
                continue;
            }
            let file_class = self.class_of(name.as_ref(), &e.path());
            // Never evicted for this put: more valuable than it.
            if file_class > class {
                continue;
            }
            files.push((
                file_class,
                self.index
                    .borrow()
                    .get(&hash(name.as_ref()))
                    .map_or(0, |m| m.used),
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                name.into_owned(),
                m.len(),
            ));
        }
        files.sort();
        for (_, _, _, name, len) in files {
            if total <= self.cap && count <= self.max_entries {
                break;
            }
            if fs::remove_file(self.dir.join(&name)).is_ok() {
                total -= len;
                count -= 1;
                self.index.borrow_mut().remove(&hash(&name));
            }
        }
        if total <= self.cap && count <= self.max_entries {
            Put::Stored
        } else {
            Put::Full
        }
    }

    /// The class of the file `key`: as written this run, else its first byte (a file that has
    /// none valid counts as the lowest class).
    fn class_of(&self, key: &str, path: &Path) -> Class {
        if let Some(c) = self.index.borrow().get(&hash(key)).and_then(|m| m.class) {
            return c;
        }
        let mut b = [0u8; 1];
        let c = File::open(path)
            .and_then(|mut f| f.read_exact(&mut b))
            .ok()
            .and_then(|()| Class::from_byte(b[0]))
            .unwrap_or(Class::Cache);
        self.index
            .borrow_mut()
            .entry(hash(key))
            .or_insert(Meta {
                used: 0,
                class: None,
            })
            .class = Some(c);
        c
    }

    /// Marks a use of `key` (and sets its class, if given).
    fn use_now(&self, key: &str, class: Option<Class>) {
        self.clock.set(self.clock.get().wrapping_add(1));
        let mut index = self.index.borrow_mut();
        let m = index.entry(hash(key)).or_insert(Meta {
            used: 0,
            class: None,
        });
        m.used = self.clock.get();
        m.class = class.or(m.class);
    }

    /// A use of `key`: in the index, and in the file's time where the file system keeps one.
    fn touch(&self, key: &str, path: &Path) {
        self.use_now(key, None);
        if let Ok(f) = File::options().write(true).open(path) {
            let _ = f.set_modified(SystemTime::now());
        }
    }
}

impl BlobStore for FolderStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key)?;
        let mut value = fs::read(&path).ok()?;
        if value.is_empty() {
            return None;
        }
        value.remove(0);
        self.touch(key, &path);
        Some(value)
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
        if len > self.cap {
            let _ = fs::remove_file(&path);
            self.index.borrow_mut().remove(&hash(key));
            return Put::Full;
        }
        // Not counted: the value being replaced.
        match self.make_room(len, &path, class) {
            Put::Stored => {}
            other => return other,
        }
        // Write beside the target and rename, so a reader never sees half a value.
        let tmp = path.with_extension("tmp");
        let written = File::create(&tmp).and_then(|mut f| {
            f.write_all(&[class as u8])?;
            for p in parts {
                f.write_all(p)?;
            }
            f.flush()
        });
        // FAT's rename does not replace a file: then the old value goes first.
        let renamed = written.is_ok()
            && (fs::rename(&tmp, &path).is_ok()
                || (fs::remove_file(&path).is_ok() && fs::rename(&tmp, &path).is_ok()));
        if renamed {
            self.use_now(key, Some(class));
        } else {
            let _ = fs::remove_file(&tmp);
        }
        if renamed { Put::Stored } else { Put::Failed }
    }

    fn remove(&mut self, key: &str) {
        let Some(path) = self.path(key) else { return };
        if self.pinned(key) {
            self.pins.borrow_mut().doomed.insert(key.to_owned());
        } else {
            let _ = fs::remove_file(path);
            self.index.borrow_mut().remove(&hash(key));
        }
    }

    fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
        let path = self.path(key)?;
        // Less the class byte.
        let len = fs::metadata(&path)
            .ok()
            .filter(|m| m.is_file())?
            .len()
            .checked_sub(1)?;
        self.touch(key, &path);
        *self
            .pins
            .borrow_mut()
            .open
            .entry(key.to_owned())
            .or_default() += 1;
        Some(Box::new(PinnedFile {
            len,
            key: key.to_owned(),
            path,
            pins: self.pins.clone(),
        }))
    }
}

/// A pinned value: bookkeeping in the store, its file opened for reads as needed.
struct PinnedFile {
    len: u64,
    key: String,
    path: PathBuf,
    pins: Rc<RefCell<Pins>>,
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
}
