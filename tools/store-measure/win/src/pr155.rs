// A copy of PR #155's crates/embedded-browser-desktop/src/store_bench.rs, imports changed.
//! What one file per entry costs on this disk (docs/desktop.md, "Store"): the `FolderStore`
//! the desktop uses against one pack file written and read the same way, the lower bound of
//! a single-file store. A measurement, not a test:
//!
//! ```text
//! cargo test -p embedded-browser-desktop --release store_bench -- --ignored --nocapture
//! ```
//!
//! `EB_BENCH_DIR` puts the folder elsewhere (default: the system's temp folder).

use std::io::{Read, Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

use crate::blob::{BlobStore, Class}; use crate::folder_store::FolderStore;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// Sizes like a browsing session's cache: many small entries, some large.
fn size(i: usize) -> usize {
    match i % 10 {
        0 => 200 << 10,
        1..=3 => 24 << 10,
        _ => 3 << 10,
    }
}



pub fn store_bench() {
    let root = std::env::var_os("EB_BENCH_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
        .join(format!("eb-store-bench-{}", std::process::id()));
    let sizes: Vec<usize> = std::env::var("EB_BENCH_SIZES")
        .ok()
        .map(|v| v.split(',').filter_map(|n| n.parse().ok()).collect())
        .unwrap_or_else(|| vec![1000, 5000, 20_000]);
    for n in sizes {
        let dir = root.join(format!("folder-{n}"));
        let data: Vec<u8> = (0..(200 << 10)).map(|i| (i * 31 % 251) as u8).collect();
        let keys: Vec<String> = (0..n).map(|i| format!("bench.{i:06}")).collect();
        let bytes: usize = (0..n).map(size).sum();

        let mut store = FolderStore::new(&dir, 64 << 30).with_max_entries(n + 10);
        let t = Instant::now();
        for (i, k) in keys.iter().enumerate() {
            store.put(k, &data[..size(i)], Class::Cache);
        }
        let put = t.elapsed();
        drop(store);
        let t = Instant::now();
        let mut store = FolderStore::new(&dir, 64 << 30).with_max_entries(n + 10);
        let open = t.elapsed();
        let t = Instant::now();
        let mut got = 0;
        for k in keys.iter().step_by(7) {
            got += store.get(k).map_or(0, |v| v.len());
        }
        let get = t.elapsed();
        let gets = keys.iter().step_by(7).count();
        assert!(got > 0);

        // The control: the same files written plainly (`fs::write`), and written as the store
        // does (a temporary file, then a rename over the name).
        let plain = root.join(format!("plain-{n}"));
        std::fs::create_dir_all(&plain).unwrap();
        let t = Instant::now();
        for (i, k) in keys.iter().enumerate() {
            std::fs::write(plain.join(k), &data[..size(i)]).unwrap();
        }
        let plain_put = t.elapsed();
        let t = Instant::now();
        for (i, k) in keys.iter().enumerate() {
            let tmp = plain.join(format!("~{k}"));
            std::fs::write(&tmp, &data[..size(i)]).unwrap();
            std::fs::rename(&tmp, plain.join(k)).unwrap();
        }
        let renamed_put = t.elapsed();
        // As the store writes: its class byte, then the value, in two writes.
        let t = Instant::now();
        for (i, k) in keys.iter().enumerate() {
            let tmp = plain.join(format!("~{k}"));
            let mut f = std::fs::File::create(&tmp).unwrap();
            f.write_all(&[1]).unwrap();
            f.write_all(&data[..size(i)]).unwrap();
            drop(f);
            std::fs::rename(&tmp, plain.join(k)).unwrap();
        }
        let split_put = t.elapsed();
        let _ = std::fs::remove_dir_all(&plain);

        // One pack file: append each value, an index in RAM, reads by seek.
        let pack = root.join(format!("pack-{n}.bin"));
        let t = Instant::now();
        let mut f = std::fs::File::create(&pack).unwrap();
        let mut index = Vec::with_capacity(n);
        let mut at = 0u64;
        for i in 0..n {
            f.write_all(&data[..size(i)]).unwrap();
            index.push((at, size(i)));
            at += size(i) as u64;
        }
        f.sync_all().unwrap();
        let pack_put = t.elapsed();
        let t = Instant::now();
        let mut f = std::fs::File::open(&pack).unwrap();
        let mut buf = Vec::new();
        for &(off, len) in index.iter().step_by(7) {
            buf.resize(len, 0);
            f.seek(SeekFrom::Start(off)).unwrap();
            f.read_exact(&mut buf).unwrap();
        }
        let pack_get = t.elapsed();

        println!(
            "{n} entries, {:.0} MB: folder put {:.0} ms ({:.2} ms each), open (index scan) {:.0} ms, \
             {gets} gets {:.0} ms ({:.3} ms each); pack put {:.0} ms, {gets} gets {:.0} ms; plain files: fs::write {:.2} ms each, write and rename over {:.2} ms each, in two writes and renamed {:.2} ms each",
            bytes as f64 / f64::from(1 << 20),
            ms(put),
            ms(put) / n as f64,
            ms(open),
            ms(get),
            ms(get) / gets as f64,
            ms(pack_put),
            ms(pack_get),
            ms(plain_put) / n as f64,
            ms(renamed_put) / n as f64,
            ms(split_put) / n as f64,
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&pack);
    }
    let _ = std::fs::remove_dir_all(&root);
}
