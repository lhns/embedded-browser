//! The holders' flatness test (ADR 0030): across a page's load, with nothing on the page that
//! the estimate under-counts, the page's bytes by the counting allocator (less what holders
//! report) stay flat against what the estimate says it made. A missing holder (a body queued
//! somewhere, a buffer a layer keeps) shows as a step in the difference.

use std::path::Path;

use embedded_browser::{Browser, Config, FileNet};

use crate::alloc;

/// The page loaded at `path` to idle, and the page's bytes less what it made after each tick
/// from the first one that has both (the document is up).
fn load(path: &Path) -> Vec<i64> {
    let config = Config {
        heap: Some(alloc::hooks()),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.load(
        url::Url::from_file_path(path.canonicalize().unwrap())
            .unwrap()
            .as_str(),
    );
    let mut diffs = Vec::new();
    let mut fb = vec![0u16; 1024 * 600];
    for _ in 0..500 {
        b.tick();
        b.render_raw(&mut fb, 1024);
        if let Some((real, made)) = b.measured_bytes()
            && made > 0
        {
            diffs.push(real as i64 - made as i64);
        }
        if b.is_idle() {
            break;
        }
    }
    assert!(b.is_idle(), "the page did not settle");
    // At rest and while it is scrolled: renders fill the strip cache (the outside bytes), the
    // renderer keeps its scene.
    for _ in 0..8 {
        b.scroll_by(300);
        for _ in 0..3 {
            b.tick();
            b.render_raw(&mut fb, 1024);
            if let Some((real, made)) = b.measured_bytes() {
                diffs.push(real as i64 - made as i64);
            }
        }
    }
    diffs
}

fn page(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testpages")
        .join(name)
}

/// Pages whose bytes the estimate does not under-count by much. After the first layout the
/// difference moves within a megabyte: the document's fixed part, the renderer's first buffers
/// and the allocator's noise, not a body or a buffer in flight (which would be hundreds of KB
/// to megabytes and would not come back).
#[test]
fn reading_less_holders_less_made_stays_flat_across_a_load() {
    let _g = crate::tests::serial();
    for name in [
        "textpage.html",
        "article.html",
        "links.html",
        "dashboard.html",
    ] {
        let diffs = load(&page(name));
        // The first reading is the parse's, whose bound the layout then replaces.
        assert!(diffs.len() > 4, "{name}: {} readings", diffs.len());
        let tail = &diffs[1..];
        let (lo, hi) = (tail.iter().min().unwrap(), tail.iter().max().unwrap());
        eprintln!(
            "{name}: real - made over {} ticks: {lo} .. {hi}",
            tail.len()
        );
        assert!(
            hi - lo <= 256 << 10,
            "{name}: the page's bytes drift against what it made, {lo} .. {hi}"
        );
    }
}
