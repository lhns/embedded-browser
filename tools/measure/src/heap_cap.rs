//! Heap-cap gate: each page goes through the public `embedded-browser` API (load, settle,
//! render one screen in bands) in a fresh process whose heap is capped. CI runs it on
//! wasm32-wasip1, whose layout matches the 32-bit device (docs/m0/host-results.md).
//!
//! The 1024x600 RGB565 framebuffer is allocated before measuring and not counted: on the
//! device it is the panel's buffer. Allocator overhead per block is not counted either.

use std::path::PathBuf;
use std::process::Command;

use embedded_browser::{Browser, Config, FileNet};

use crate::alloc::{self, Cat};
use crate::{field, mb, opt, page_name, pages};

const MB: f64 = 1024.0 * 1024.0;

/// Pages reported but not gated: they run under a high cap and never fail the gate. None at
/// the moment: textpage, which tracks the text-block cost (docs/m1/heap.md), was 14.3 MB and
/// is gated since the Blitz fork's text compaction brought it to 10.3 MB.
const INFORMATIONAL: [&str; 0] = [];
const INFORMATIONAL_CAP_MB: f64 = 64.0;

/// One page under `--cap-mb`; prints `page=.. peak=..` and aborts if the cap is hit.
pub fn page(args: &[String]) {
    let page = PathBuf::from(args.first().expect("page"));
    let cap_mb: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let mut config = Config::default();
    if let Some(b) = opt(args, "--band") {
        config.band_height = b.parse().expect("band height");
    }
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let mut fb = vec![0u16; w * h];
    let abs = std::path::absolute(&page).expect("absolute path");
    let url = url::Url::from_file_path(&abs)
        .expect("file url")
        .to_string();

    alloc::reset_peak();
    let base = alloc::snapshot();
    alloc::set_cap(base.total + (cap_mb * MB) as isize);
    let (settled, damage) = alloc::in_phase(Cat::Dom, || {
        let mut browser = Browser::new(config, FileNet::default());
        browser.load(&url);
        for _ in 0..10_000 {
            browser.tick();
            if browser.is_idle() {
                break;
            }
        }
        assert!(browser.is_idle(), "page did not settle");
        let settled = alloc::snapshot();
        (settled, browser.render_raw(&mut fb, w))
    });
    let end = alloc::snapshot();
    alloc::set_cap(isize::MAX);
    println!(
        "page={} peak={} settled_peak={} settled_live={} blocks_at_peak={} rendered_px={}",
        page_name(&page),
        end.peak - base.total,
        settled.peak - base.total,
        settled.total - base.total,
        end.blocks_at_peak,
        damage.area()
    );
}

/// Spawn `heap-cap-page` per page and fail unless every page stays under the P4 cap.
pub fn run(args: &[String]) {
    let wasm = opt(args, "--wasm").map(str::to_owned);
    let cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let s3: f64 = opt(args, "--s3-mb").map_or(4.0, |c| c.parse().expect("s3 tier"));
    // Drop option values so `pages` sees only page paths.
    let mut positional = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a.starts_with("--") {
            it.next();
        } else {
            positional.push(a.clone());
        }
    }
    let mut pages = pages(&positional);
    if positional.is_empty() {
        pages.push(oversized_page());
    }
    let exe = std::env::current_exe().expect("exe");
    println!("| page | peak MB | P4 gate (≤{cap} MB) | S3 tier (≤{s3} MB, informational) |");
    println!("|---|---|---|---|");
    let mut failed = false;
    for page in pages {
        let mut cmd = match &wasm {
            Some(w) => {
                let mut c = Command::new("node");
                c.args(["--no-warnings", "tools/measure/wasi-run.mjs", w.as_str()]);
                c.arg("heap-cap-page");
                c.arg(format!(
                    "/repo/{}",
                    page.to_string_lossy().replace('\\', "/")
                ));
                c
            }
            None => {
                let mut c = Command::new(&exe);
                c.arg("heap-cap-page").arg(&page);
                c
            }
        };
        let name = page_name(&page);
        let gated = !INFORMATIONAL.contains(&name.as_str());
        let page_cap = if gated { cap } else { INFORMATIONAL_CAP_MB };
        cmd.args(["--cap-mb", &page_cap.to_string()]);
        let out = cmd.output().expect("spawn heap-cap-page");
        let line = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            println!(
                "| {name} | over cap or failed | **fail**: {} | — |",
                err.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
            );
            failed |= gated;
            continue;
        }
        let peak: isize = field(&line, "peak").parse().expect("peak");
        let p4 = peak as f64 <= cap * MB;
        failed |= gated && !p4;
        println!(
            "| {name} | {} | {} | {} |",
            mb(peak),
            match (gated, p4) {
                (true, true) => "pass",
                (true, false) => "**fail**",
                (false, true) => "under (informational)",
                (false, false) => "over (informational, not gated)",
            },
            if peak as f64 <= s3 * MB {
                "fits"
            } else {
                "over"
            },
        );
    }
    if failed {
        std::process::exit(1);
    }
}

/// A generated page over `Limits::dom_nodes` (50 k nodes in 0.5 MB): the engine must reject it
/// before parsing, since the parse alone would pass the cap (roadmap
/// `eng-defect-parse-before-node-limit`). Written under `target/`, not committed.
fn oversized_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-oversized.html");
    let mut html = String::from("<!doctype html><title>oversized</title>");
    for i in 0..25_000 {
        html.push_str(&format!("<p>paragraph {i}</p>"));
    }
    std::fs::write(&path, html).expect("write the oversized page");
    path
}
