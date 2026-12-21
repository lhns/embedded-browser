//! Measurement tool: per-category heap counting, corpus runner and raster timer.
//!
//! Commands (pages default to the committed corpus):
//!   heap <page> [--raster vello|tiny|none] [--band H]   one page, one process
//!   heap-all [pages..]                                  spawns `heap` per page and config
//!   raster [--iters N] [pages..]                        full-frame and band timings
//!   band [pages..]                                      band vs full-frame pixel diff
//!   damage                                              restyle damage experiment
//!   png <out-dir> [pages..]                             save full frames
//!   heap-attr <page>                                    peak by phase, retained heap by owner
//!   heap-cap [--wasm m.wasm] [--cap-mb 12] [--s3-mb 4] [pages..]
//!                                                       core API under a capped heap (CI gate)
//!   heap-cap-page <page> --cap-mb N [--band H] [--page-heap-mb M] [--next <page>]
//!                                                       one page of `heap-cap`
//!   heap-nav <first> <second>                           whose bytes a navigation's peak holds
//!   parse-stats <page>                                  what the ledger counts, for a refit
//!   js-heap [--mb N]                                    QuickJS's heap against the allocator's
//!   shadow-heap [page]                                  what a component-heavy page holds
//!   heap-cap-script [page] [--s3] [--quickjs] [--htmx]   a script filling the page's room, under the caps
//!   page-gap <page | js dir> [--page-heap-mb M]         what the page budget charges against
//!                                                       the page's measured bytes
//!   speed [<page>...]                                   the P4 speed suite (or some pages), host time
//!   ha-fit --tape t --tokens f --work dir [--wasm m.wasm] [--methods a,b]
//!                                                       feature ha-fit: a recorded web app's
//!                                                       smallest page budget (docs/js/ha-fit.md)

mod alloc;
mod attr;
mod engine;
mod fit;
#[cfg(test)]
mod flat;
mod gen_pages;
#[cfg(feature = "ha-fit")]
mod ha_fit;
mod heap_cap;
mod heap_script;
mod js_heap;
mod m0;
mod nav;
mod page_gap;
mod shadow_heap;
#[cfg(feature = "ha-fit")]
mod tape;
mod threads;

use std::path::{Path, PathBuf};

use alloc::Counting;

#[global_allocator]
static GLOBAL: Counting = Counting;

const CORPUS: [&str; 5] = [
    "testpages/dashboard.html",
    "testpages/article.html",
    "testpages/links.html",
    "testpages/bigpage.html",
    "testpages/textpage.html",
];
const BAND: u32 = 32;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = args
        .split_first()
        .map(|(c, r)| (c.as_str(), r))
        .unwrap_or(("", &[]));
    match cmd {
        "heap" => m0::heap(rest),
        "heap-all" => m0::heap_all(rest),
        "raster" => m0::raster(rest),
        "band" => m0::band(rest),
        "damage" => m0::damage(),
        "png" => m0::png(rest),
        "heap-attr" => attr::run(rest),
        "heap-cap" => heap_cap::run(rest),
        "heap-cap-page" => heap_cap::page(rest),
        "js-heap" => js_heap::run(rest),
        "shadow-heap" => shadow_heap::run(rest),
        "heap-cap-script" => heap_script::page(rest),
        "heap-nav" => nav::run(rest),
        "parse-stats" => fit::run(rest),
        "page-gap" => page_gap::run(rest),
        "speed" => speed(rest),
        #[cfg(feature = "ha-fit")]
        "ha-fit" => ha_fit::run(rest),
        #[cfg(feature = "ha-fit")]
        "ha-fit-run" => ha_fit::page(rest),
        _ => {
            eprintln!("usage: measure heap|heap-all|raster|band|damage|png ... (see src/main.rs)");
            std::process::exit(2);
        }
    }
}

/// The speed suite the P4 firmware runs in QEMU (docs/m1/p4-speed-estimate.md), here in host
/// microseconds, for reference.
fn speed(only: &[String]) {
    use embedded_browser::bench::{self, CORPUS, Page};
    let corpus: Vec<_> = CORPUS
        .iter()
        .filter(|(name, _)| only.is_empty() || only.iter().any(|o| o == name))
        .collect();
    let html: Vec<String> = corpus
        .iter()
        .map(|(name, _)| {
            let file = name.strip_suffix(bench::SIMPLIFIED).unwrap_or(name);
            std::fs::read_to_string(format!("testpages/{file}.html")).expect("page")
        })
        .collect();
    let pages: Vec<Page> = corpus
        .iter()
        .zip(&html)
        .map(|(&&(name, tap), html)| Page { name, html, tap })
        .collect();
    bench::run(&pages, Some(alloc::hooks()), &mut |line| println!("{line}"));
}

/// Positional page arguments, or the corpus plus any fetched pages.
pub(crate) fn pages(args: &[String]) -> Vec<PathBuf> {
    let given: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .collect();
    if !given.is_empty() {
        return given;
    }
    let mut v: Vec<PathBuf> = CORPUS.iter().map(PathBuf::from).collect();
    if let Ok(dir) = std::fs::read_dir("testpages/fetched") {
        let mut fetched: Vec<PathBuf> = dir
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "html"))
            .collect();
        fetched.sort();
        v.extend(fetched);
    }
    v
}

pub(crate) fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

pub(crate) fn page_name(p: &Path) -> String {
    p.file_stem().unwrap().to_string_lossy().into_owned()
}

pub(crate) fn mb(b: isize) -> String {
    format!("{:.2}", b as f64 / (1024.0 * 1024.0))
}

pub(crate) fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split_whitespace()
        .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
        .unwrap_or("?")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alloc::Cat;
    use crate::engine::{H, Raster, W};
    use std::sync::Mutex;

    /// The phase tag is process-global, so tests that load pages or check counters run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    pub(crate) fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn page(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testpages")
            .join(name)
    }

    #[test]
    fn frees_are_charged_to_the_allocating_category() {
        let _g = serial();
        let before = alloc::snapshot();
        let block = alloc::in_phase(Cat::Images, || vec![1u8; 1 << 20]);
        let mid = alloc::snapshot();
        assert!(mid.live[Cat::Images as usize] - before.live[Cat::Images as usize] >= 1 << 20);
        alloc::in_phase(Cat::Raster, || drop(block));
        let after = alloc::snapshot();
        // Other test threads may free a little concurrently; the 1 MiB block must be gone
        // from `Images` and must not have been charged to `Raster`.
        let images = after.live[Cat::Images as usize] - before.live[Cat::Images as usize];
        assert!(images.abs() < 1 << 16, "images delta {images}");
        let raster = after.live[Cat::Raster as usize] - before.live[Cat::Raster as usize];
        assert!(raster > -(1 << 16), "raster delta {raster}");
        assert!(after.peak >= mid.total);
    }

    #[test]
    fn band_matches_full_frame_and_page_is_not_blank() {
        let _g = serial();
        let mut doc = engine::load(&page("dashboard.html"));
        let (full, _) = engine::render(&mut doc, Raster::VelloCpu, W, H, 0);
        assert!(engine::distinct_colors(&full, 64) >= 64, "blank frame");
        let (band, _) = engine::render(&mut doc, Raster::VelloCpu, W, BAND, 128);
        let d = engine::diff_band(&full, &band, 128);
        assert!(d.differing <= 16, "{d:?}");
    }

    #[test]
    fn images_from_data_uris_are_decoded() {
        let _g = serial();
        let before = alloc::snapshot();
        let doc = engine::load(&page("article.html"));
        let after = alloc::snapshot();
        // Three distinct 160x110 PNGs decode to RGBA: at least 3 * 160 * 110 * 4 bytes live.
        assert!(
            after.live[Cat::Images as usize] - before.live[Cat::Images as usize]
                >= 3 * 160 * 110 * 4
        );
        drop(doc);
    }
}
