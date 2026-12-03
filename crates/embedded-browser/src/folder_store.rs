//! [`BlobStore`] over a folder (feature `store-folder`): one file per key, a cap on the total
//! size, least recently used out first. Uses are kept in RAM: FAT's modification times are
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

use crate::blob::{BlobStore, PinnedBlob};

pub struct FolderStore {
    dir: PathBuf,
    cap: u64,
    /// Keys with open handles, shared with them.
    pins: Rc<RefCell<Pins>>,
    /// The last use of each key since the store was made (a counter, the latest highest).
    uses: RefCell<HashMap<String, u64>>,
    clock: Cell<u64>,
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
            uses: RefCell::default(),
            clock: Cell::new(0),
        }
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

    /// Delete the oldest files until `incoming` more bytes fit under the cap; false if they
    /// do not (pinned files stay, and count).
    fn make_room(&self, incoming: u64, keep: &Path) -> bool {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return false;
        };
        let pins = self.pins.borrow();
        let mut total = incoming;
        let uses = self.uses.borrow();
        // Never used since the store was made (oldest file first), then by last use.
        let mut files: Vec<(u64, SystemTime, PathBuf, u64)> = Vec::new();
        for e in entries.filter_map(Result::ok) {
            let Ok(m) = e.metadata() else { continue };
            if !m.is_file() || e.path() == keep {
                continue;
            }
            total += m.len();
            let name = e.file_name();
            let name = name.to_string_lossy();
            if pins.open.contains_key(name.as_ref()) {
                continue;
            }
            files.push((
                uses.get(name.as_ref()).copied().unwrap_or(0),
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                e.path(),
                m.len(),
            ));
        }
        files.sort();
        for (_, _, path, len) in files {
            if total <= self.cap {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
        total <= self.cap
    }

    /// A use of `key`: in the index, and in the file's time where the file system keeps one.
    fn touch(&self, key: &str, path: &Path) {
        self.clock.set(self.clock.get() + 1);
        self.uses
            .borrow_mut()
            .insert(key.to_owned(), self.clock.get());
        if let Ok(f) = File::options().write(true).open(path) {
            let _ = f.set_modified(SystemTime::now());
        }
    }
}

impl BlobStore for FolderStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key)?;
        let value = fs::read(&path).ok()?;
        self.touch(key, &path);
        Some(value)
    }

    fn put(&mut self, key: &str, value: &[u8]) {
        self.put_parts(key, &[value]);
    }

    fn put_parts(&mut self, key: &str, parts: &[&[u8]]) {
        let Some(path) = self.path(key) else { return };
        // A pinned value is being read: it stays as it is.
        if self.pinned(key) {
            return;
        }
        let len: u64 = parts.iter().map(|p| p.len() as u64).sum();
        if len > self.cap {
            let _ = fs::remove_file(&path);
            return;
        }
        // Not counted: the value being replaced.
        if !self.make_room(len, &path) {
            return;
        }
        // Write beside the target and rename, so a reader never sees half a value.
        let tmp = path.with_extension("tmp");
        let written = File::create(&tmp).and_then(|mut f| {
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
            self.clock.set(self.clock.get() + 1);
            self.uses
                .borrow_mut()
                .insert(key.to_owned(), self.clock.get());
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }

    fn remove(&mut self, key: &str) {
        let Some(path) = self.path(key) else { return };
        if self.pinned(key) {
            self.pins.borrow_mut().doomed.insert(key.to_owned());
        } else {
            let _ = fs::remove_file(path);
            self.uses.borrow_mut().remove(key);
        }
    }

    fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
        let path = self.path(key)?;
        let len = fs::metadata(&path).ok().filter(|m| m.is_file())?.len();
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
        f.seek(SeekFrom::Start(offset)).is_ok() && f.read_exact(buf).is_ok()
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
        s.put("a.b", b"hello");
        assert_eq!(s.get("a.b").as_deref(), Some(&b"hello"[..]));
        s.put("a.b", b"bye");
        assert_eq!(s.get("a.b").as_deref(), Some(&b"bye"[..]));
        s.put_parts("a.b", &[b"two ", b"parts"]);
        assert_eq!(s.get("a.b").as_deref(), Some(&b"two parts"[..]));
        s.remove("a.b");
        assert_eq!(s.get("a.b"), None);
        // Keys cannot leave the folder.
        s.put("../x", b"no");
        assert_eq!(s.get("../x"), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn evicts_least_recently_used_under_the_cap() {
        let dir = temp("evict");
        let mut s = FolderStore::new(&dir, 100);
        s.put("a", &[1; 40]);
        s.put("b", &[2; 40]);
        age(&s, "a", 20);
        age(&s, "b", 10);
        // Using `a` makes `b` the oldest.
        assert!(s.get("a").is_some());
        s.put("c", &[3; 40]);
        assert!(s.get("b").is_none(), "least recently used goes first");
        assert!(s.get("a").is_some() && s.get("c").is_some());
        // Replacing a value does not count the old one twice.
        s.put("c", &[4; 50]);
        assert!(s.get("a").is_some() && s.get("c").is_some());
        // A value over the whole cap is refused.
        s.put("big", &[0; 101]);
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
        s.put("a", &(0..60).collect::<Vec<u8>>());
        age(&s, "a", 50);
        let mut p = s.pin("a").unwrap();
        assert_eq!(p.len(), 60);
        let mut buf = [0; 4];
        assert!(p.read_at(10, &mut buf));
        assert_eq!(buf, [10, 11, 12, 13]);
        assert!(!p.read_at(58, &mut buf), "past the end");
        // The oldest, but pinned: the new value cannot make room and is dropped instead of it.
        s.put("b", &[1; 60]);
        assert!(s.get("b").is_none());
        assert!(p.read_at(0, &mut buf));
        // Neither replaced nor removed while pinned; removed once the handle drops.
        s.put("a", b"new");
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
        s.put("a", &[1; 40]);
        s.put("b", &[2; 40]);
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
        s.put("c", &[3; 40]);
        assert!(s.get("b").is_none(), "b was used least recently");
        assert!(s.get("a").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_removal_while_pinned_deletes_only_that_value() {
        let dir = temp("doomed");
        let mut s = FolderStore::new(&dir, 1000);
        s.put("k", b"old");
        let p = s.pin("k").unwrap();
        s.remove("k");
        s.remove("k");
        drop(p);
        assert!(s.get("k").is_none());
        // A new value under the same key outlives a pin of its own.
        s.put("k", b"new");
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
        s.put("a", b"1");
        assert_eq!(s.get("a"), None);
        assert!(s.pin("a").is_none());
        let _ = fs::remove_file(dir);
    }
}
