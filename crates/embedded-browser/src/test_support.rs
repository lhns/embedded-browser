//! Helpers the test modules share: pages written to a temp dir, and settling and counting them.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::*;

pub(crate) fn page(name: &str, rows: usize) -> String {
    let mut html = String::from("<!doctype html><body>");
    for i in 0..rows {
        html += &format!(
            "<p>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
    write_page(name, &html)
}

pub(crate) fn write_page(name: &str, html: &str) -> String {
    write_site(name, &[("index.html", html.as_bytes().to_vec())])
}

thread_local! {
    /// The directories this test's thread wrote, removed when it ends.
    static DIRS: Dirs = const { Dirs(RefCell::new(Vec::new())) };
}

struct Dirs(RefCell<Vec<PathBuf>>);

impl Drop for Dirs {
    fn drop(&mut self) {
        for dir in self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Writes `files` into a directory of its own (removed at the end of the test) and returns the
/// URL of the first.
pub(crate) fn write_site(name: &str, files: &[(&str, Vec<u8>)]) -> String {
    // Unique per call, so no two tests share (and delete) a directory.
    static N: AtomicUsize = AtomicUsize::new(0);
    let thread = std::thread::current()
        .name()
        .unwrap_or("main")
        .replace(':', "-");
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "eb-test-{}-{thread}-{n}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, bytes) in files {
        std::fs::write(dir.join(file), bytes).unwrap();
    }
    DIRS.with(|d| d.0.borrow_mut().push(dir.clone()));
    url::Url::from_file_path(dir.join(files[0].0))
        .unwrap()
        .to_string()
}

pub(crate) fn settle<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) {
    settle_until(b, |_| true);
}

/// `settle`, also waiting for `idle` (for state `is_idle` does not cover, such as a net's queue).
pub(crate) fn settle_until<N: Net, S: BlobStore, H: ScriptHost>(
    b: &mut Browser<N, S, H>,
    mut idle: impl FnMut(&mut Browser<N, S, H>) -> bool,
) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() && idle(b) {
            return;
        }
    }
    panic!("page did not settle");
}

pub(crate) fn rows<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) -> usize {
    (b.engine.doc_mut().tree().iter())
        .filter_map(|(_, n)| n.text_data())
        .filter(|t| t.content.contains("end of row"))
        .count()
}
