//! The data folder: where the store, its secret and the lock live (docs/desktop.md, "Config").

use std::path::PathBuf;

use embedded_browser::StoreSecret;

/// `%LOCALAPPDATA%\embedded-browser` on Windows; `$XDG_CACHE_HOME/embedded-browser` or
/// `~/.cache/embedded-browser` elsewhere.
pub fn base_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let root = if cfg!(windows) {
        env("LOCALAPPDATA")?
    } else {
        env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|h| h.join(".cache")))?
    };
    Some(root.join("embedded-browser"))
}

/// The data folder, held for one process: `store/` (the `FolderStore`: the HTTP cache,
/// compiled code, cookies, `localStorage`, IndexedDB), `secret` (`Config::store_secret`) and
/// `lock`. Private to the user (0700 on Unix; `%LOCALAPPDATA%` is the user's own on Windows:
/// the files inside are then out of other users' reach whatever their own mode). A second
/// process finds the lock taken and runs without a store, since two `FolderStore`s over one
/// folder would each evict by an index the other does not see.
pub struct DataDir {
    dir: PathBuf,
    /// Held while the process runs; the OS releases it when the process ends.
    _lock: std::fs::File,
}

impl DataDir {
    pub fn open(dir: &std::path::Path) -> Option<Self> {
        create_private_dir(dir).ok()?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))
            .ok()?;
        if lock.try_lock().is_err() {
            eprintln!(
                "warning: another eb-desktop uses {}; this one keeps no store (cache and storage in RAM only)",
                dir.display()
            );
            return None;
        }
        Some(Self {
            dir: dir.to_owned(),
            _lock: lock,
        })
    }

    pub fn store(&self) -> PathBuf {
        self.dir.join("store")
    }

    /// The store secret: 32 bytes from the OS's random source, made on the first run
    /// (`create_new`, mode 0600 on Unix). `None` if it can be neither read nor made; compiled
    /// code is then not kept.
    pub fn secret(&self) -> Option<StoreSecret> {
        let path = self.dir.join("secret");
        if let Ok(bytes) = std::fs::read(&path) {
            return <[u8; 32]>::try_from(bytes.as_slice()).ok().map(StoreSecret);
        }
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).ok()?;
        write_new_private(&path, &secret).ok()?;
        Some(StoreSecret(secret))
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

fn write_new_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_folder_is_held_by_one_process_and_keeps_its_secret() {
        // Unique per run: a folder left by a killed run (or a recycled pid) must not be reused.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("eb-data-{}-{nanos}-{n}", std::process::id()));
        let a = DataDir::open(&dir).unwrap();
        let first = a.secret().unwrap();
        assert_eq!(a.secret().unwrap().0, first.0);
        assert_ne!(first.0, [0; 32]);
        assert!(DataDir::open(&dir).is_none(), "the lock is held");
        drop(a);
        // Retried briefly: a process another test thread forks at this moment inherits the
        // lock's descriptor until it execs, and `flock` counts it as a holder.
        let b = (0..50)
            .find_map(|_| {
                DataDir::open(&dir).or_else(|| {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    None
                })
            })
            .expect("the lock is free once the holder is gone");
        assert_eq!(b.secret().unwrap().0, first.0);
        assert_eq!(b.store(), dir.join("store"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode();
            assert_eq!(mode(&dir) & 0o777, 0o700);
            assert_eq!(mode(&dir.join("secret")) & 0o777, 0o600);
        }
        drop(b);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
