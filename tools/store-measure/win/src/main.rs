//! The desktop store measurements of docs/plat/pack-store.md, section 1. A measurement, not a
//! test, and not in the workspace: build it here (`cargo build --release`) and run
//!
//! ```text
//! store-measure-win DIR N patterns S # the write patterns, interleaved (N files each); S = 1, 2, 3
//! store-measure-win DIR N moved P    # put N files (P=0: PR #155's pattern, 1: the app's), open 3 times
//! store-measure-win DIR N mount      # put N through the layer, open 3 times, gets
//! store-measure-win DIR N followup   # names-only listing, first and second reads; pack timings
//! store-measure-win DIR N pr155      # PR #155's store_bench, unchanged but for its imports
//! ```
#![allow(dead_code)]
#[path = "../../../../crates/embedded-browser/src/blob.rs"]
mod blob;
#[path = "../../../../crates/embedded-browser/src/folder_store.rs"]
mod folder_store;
#[path = "../../../../crates/embedded-browser/src/tiered_store.rs"]
mod tiered_store;
mod bench;
mod pr155;

use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = Path::new(&a[1]);
    let n: usize = a[2].parse().unwrap();
    match a.get(3).map(String::as_str) {
        Some("pr155") => {
            // SAFETY: single-threaded, before anything reads the environment.
            unsafe {
                std::env::set_var("EB_BENCH_DIR", dir);
                std::env::set_var("EB_BENCH_SIZES", &a[2]);
            }
            pr155::store_bench();
        }
        Some("followup") => bench::followup(dir, n),
        Some("moved") => bench::moved(dir, n, a[4].parse().unwrap()),
        Some("mount") => bench::mount(dir, n),
        Some("patterns") => bench::run(a[4].parse().unwrap()),
        _ => bench::run(1),
    }
}
