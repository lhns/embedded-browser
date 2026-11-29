//! `BlobStore` for the simulator: one file per key in a folder, a cap on the total size,
//! least recently used out first (by file modification time, which `get` refreshes).
//!
//! Every I/O error is a miss or a dropped write, as the trait asks.

use std::fs::{self, File};
use std::path::PathBuf;
use std::time::SystemTime;

use embedded_browser::BlobStore;

pub struct FolderStore {
    dir: PathBuf,
    cap: u64,
}

impl FolderStore {
    pub fn new(dir: impl Into<PathBuf>, cap_bytes: u64) -> Self {
        let dir = dir.into();
        let _ = fs::create_dir_all(&dir);
        Self {
            dir,
            cap: cap_bytes,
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

    /// Delete the oldest files until `incoming` more bytes fit under the cap.
    fn make_room(&self, incoming: u64, keep: &PathBuf) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(SystemTime, PathBuf, u64)> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                (m.is_file() && e.path() != *keep).then(|| {
                    (
                        m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        e.path(),
                        m.len(),
                    )
                })
            })
            .collect();
        let mut total = incoming + files.iter().map(|f| f.2).sum::<u64>();
        files.sort();
        for (_, path, len) in files {
            if total <= self.cap {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= len;
            }
        }
    }
}

impl BlobStore for FolderStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key)?;
        let value = fs::read(&path).ok()?;
        if let Ok(f) = File::options().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
        Some(value)
    }

    fn put(&mut self, key: &str, value: &[u8]) {
        let Some(path) = self.path(key) else { return };
        if value.len() as u64 > self.cap {
            let _ = fs::remove_file(&path);
            return;
        }
        // Not counted: the value being replaced.
        self.make_room(value.len() as u64, &path);
        // Write beside the target and rename, so a reader never sees half a value.
        let tmp = path.with_extension("tmp");
        if fs::write(&tmp, value).is_ok() && fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    fn remove(&mut self, key: &str) {
        if let Some(path) = self.path(key) {
            let _ = fs::remove_file(path);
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
    fn unusable_folder_is_a_miss() {
        let dir = temp("broken");
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        // A file where the folder should be.
        fs::write(&dir, b"x").unwrap();
        let mut s = FolderStore::new(&dir, 100);
        s.put("a", b"1");
        assert_eq!(s.get("a"), None);
        let _ = fs::remove_file(dir);
    }
}
