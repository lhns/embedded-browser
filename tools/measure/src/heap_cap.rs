//! Heap-cap gate: each page goes through the public `embedded-browser` API in a fresh
//! process whose heap is capped, and is judged on two numbers (docs/m1/heap.md, roadmap
//! `eng-decide-strip-cache-in-gate`):
//!
//! - **engine heap**, the live heap without the strip cache, at most `--cap-mb` (12 MB). Strip
//!   bytes are tagged when allocated (`STRIP_ALLOC`), not subtracted afterwards;
//! - **device total**, engine plus strip cache, at most `--total-cap-mb` (18 MB), in a
//!   worst-case run: load the page, scroll until the strip cache is full (or the page ends),
//!   then navigate to the heaviest page of the run and scroll that too.
//! - **keyboard**, on the cut page (`KB_FIELD`): after the worst-case run the page is scrolled
//!   back to its field and the field is tapped, so the on-screen keyboard shows on top of the
//!   full strip cache. The peaks from then on (keyboard pixels, vello_cpu's canvas, Parley's
//!   contexts, all untagged and so inside the engine heap) must stay under both caps too.
//!
//! - **e-paper** (informational, docs/plat/epaper.md section 6): the pages again on a
//!   PaperS3-like config, 960x540 `Gray2` with page-mode strip margins. Not a gate until real
//!   PSRAM use is measured. `Gray4` stores the same one byte per pixel, so its figures are
//!   the same.
//!
//! CI runs it on wasm32-wasip1, whose layout matches the 32-bit device
//! (docs/m0/host-results.md). The 1024x600 RGB565 framebuffer is allocated before measuring
//! and not counted: on the device it is the panel's buffer. Allocator overhead per block is
//! not counted either.

use std::path::{Path, PathBuf};
use std::process::Command;

use std::collections::VecDeque;

use embedded_browser::embedded_graphics_core::pixelcolor::{Gray2, Rgb565};
use embedded_browser::instrument::{CUT_SHORT_ID, Mark, ON_MARK};
use embedded_browser::{
    Browser, Config, FileNet, Limits, Net, NetError, NoScripts, NoStore, PanelPixel, ReqId,
    Request, Response,
};

use crate::alloc::{self, Cat};
use crate::gen_pages::{
    grid_page, long_pre_page, oversized_page, photo_page, prose_page, styled_pages, truncated_page,
};
use crate::{field, mb, opt, page_name, pages};

const MB: f64 = 1024.0 * 1024.0;

/// The id of the text field at the top of the cut page, which the keyboard run taps
/// (`gen_pages::KB_INPUT`).
const KB_FIELD: &str = "kbfield";

/// The S3 board's config (`boards/s3-qemu-browser/src/main.rs`, `config()`): keep the two in
/// step. The S3 tier is a 4 MB engine heap (README, docs/m1/heap.md).
pub(crate) fn s3_config() -> Config {
    Config {
        width: 800,
        height: 480,
        band_height: 32,
        strip_margin: 64,
        limits: Limits {
            document_bytes: 512 << 10,
            subresource_bytes: 256 << 10,
            image_bytes: 256 << 10,
            image_pixels: 800 * 480,
            subresources: 32,
            dom_nodes: 5_000,
            page_heap: 2 << 20,
            js_heap: 1 << 20,
            ..Limits::default()
        },
        ..Config::default()
    }
}

/// A PaperS3-like e-paper config (docs/plat/epaper.md, section 6): the S3 tier's limits at
/// 960x540, with page-mode strip margins (a 54-row overlap, so the window holds the previous
/// and next page).
fn epaper_config() -> Config {
    let s3 = s3_config();
    Config {
        width: 960,
        height: 540,
        strip_margin: 540 - 54,
        limits: Limits {
            image_pixels: 960 * 540,
            ..s3.limits
        },
        ..s3
    }
}

/// What the e-paper engine and strips may use on the PaperS3: 8 MB of PSRAM less FastEPD's
/// buffers (960 x 540 x 3/4 B) and the IDF estimate (0.8 MB), docs/plat/epaper.md section 6.
const EPAPER_BUDGET: f64 = 8.0 * MB - 960.0 * 540.0 * 0.75 - 0.8 * MB;

/// A [`FileNet`] that cuts a document over `cut` bytes at `cut` instead of refusing it, which
/// is what `Request::truncate` will do (docs/m1/streaming-and-images.md, chunk A1): the S3
/// rows then show the pages that A1 will make reach the heap. `usize::MAX` cuts nothing.
struct CutNet {
    inner: FileNet,
    cut: usize,
    next: u64,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl CutNet {
    fn new(cut: usize) -> Self {
        Self {
            inner: FileNet::default(),
            cut,
            next: 1 << 40,
            done: VecDeque::new(),
        }
    }
}

impl Net for CutNet {
    fn fetch(&mut self, mut request: Request) -> ReqId {
        // The document is the request with the document cap; subresources have smaller ones.
        if request.max_bytes != self.cut {
            return self.inner.fetch(request);
        }
        self.next += 1;
        request.max_bytes = usize::MAX;
        let mut result = FileNet::serve(&request);
        if let Ok(r) = &mut result {
            r.body.truncate(self.cut);
        }
        let id = ReqId(self.next);
        self.done.push_back((id, result));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front().or_else(|| self.inner.poll())
    }

    fn cancel(&mut self, id: ReqId) {
        self.done.retain(|(i, _)| *i != id);
        self.inner.cancel(id);
    }
}

pub(crate) fn url_of(page: &str) -> String {
    let abs = std::path::absolute(page).expect("absolute path");
    url::Url::from_file_path(&abs)
        .expect("file url")
        .to_string()
}

pub(crate) fn settle<N: Net, P: PanelPixel>(browser: &mut Browser<N, NoStore, NoScripts, P>) {
    for _ in 0..10_000 {
        browser.tick();
        if browser.is_idle() {
            break;
        }
    }
    assert!(browser.is_idle(), "page did not settle");
}

/// Scroll down until the strip cache holds its configured maximum, or the page ends. Each
/// stop ticks the prefetch (one band per tick) and draws the screen.
pub(crate) fn fill_strips<N: Net, P: PanelPixel>(
    browser: &mut Browser<N, NoStore, NoScripts, P>,
    fb: &mut [P::Px],
    w: usize,
    max: usize,
) {
    for _ in 0..200 {
        for _ in 0..80 {
            browser.tick();
        }
        browser.render_raw(fb, w);
        if browser.strip_cache_bytes() >= max || !browser.scroll_by(300) {
            break;
        }
    }
}

/// One page under `--cap-mb` (engine heap) and `--total-cap-mb` (with the strip cache);
/// prints one line of fields and aborts if a cap is hit. With `--next <page>`, the worst-case
/// navigation follows.
pub fn page(args: &[String]) {
    if args.iter().any(|a| a == "--epaper") {
        page_as::<Gray2>(args)
    } else {
        page_as::<Rgb565>(args)
    }
}

fn page_as<P: PanelPixel>(args: &[String]) {
    let page = PathBuf::from(args.first().expect("page"));
    let engine_cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let total_cap: f64 = opt(args, "--total-cap-mb").map_or(18.0, |c| c.parse().expect("cap"));
    let epaper = args.iter().any(|a| a == "--epaper");
    let s3 = epaper || args.iter().any(|a| a == "--s3");
    let mut config = if epaper {
        epaper_config()
    } else if s3 {
        s3_config()
    } else {
        Config::default()
    };
    if let Some(b) = opt(args, "--band") {
        config.band_height = b.parse().expect("band height");
    }
    if let Some(m) = opt(args, "--page-heap-mb") {
        config.limits.page_heap = (m.parse::<f64>().expect("page heap") * MB) as usize;
    }
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    // `strip_cache_bytes` counts RGB565.
    let strip_max = config.strip_cache_bytes() / 2 * size_of::<P::Px>();
    let mut fb = vec![P::Px::default(); w * h];
    let url = url_of(&page.to_string_lossy());
    let next = opt(args, "--next").map(url_of);

    alloc::reset_peak();
    let base = alloc::snapshot();
    static LOAD_US: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    // The first page's parse peak (document bytes included), then its style-phase peak (the
    // bytes freed): the peak restarts in between, so the engine peak is the larger of the two.
    static PARSED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static STYLED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    let _ = ON_MARK.set(|mark| {
        use std::sync::atomic::Ordering::Relaxed;
        match mark {
            Mark::Parsed => {
                if PARSED.load(Relaxed) == 0 {
                    PARSED.store(alloc::snapshot().engine_peak, Relaxed);
                    alloc::reset_peak();
                }
            }
            Mark::Styled => {
                let _ = STYLED.compare_exchange(0, alloc::snapshot().engine_peak, Relaxed, Relaxed);
            }
        }
    });
    alloc::set_caps(
        base.total + (engine_cap * MB) as isize,
        base.total + (total_cap * MB) as isize,
    );
    let keyboard = args.iter().any(|a| a == "--keyboard");
    let (settled, a, nav, b, strip_a, damage, shown, counts, images, kb) =
        alloc::in_phase(Cat::Dom, || {
            let cut = if s3 {
                config.limits.document_bytes
            } else {
                usize::MAX
            };
            let mut browser = Browser::new(config, CutNet::new(cut)).with_format::<P>();
            let t0 = std::time::Instant::now();
            browser.load(&url);
            settle(&mut browser);
            LOAD_US.store(
                t0.elapsed().as_micros() as isize,
                std::sync::atomic::Ordering::Relaxed,
            );
            let settled = alloc::snapshot();
            let counts = browser.page_counts().unwrap_or_default();
            let images = browser.image_counts();
            let shown: Option<usize> = browser
                .element_by_id(CUT_SHORT_ID)
                .and_then(|n| browser.attr(n, "data-shown"))
                .map(|b| b.parse().expect("shown bytes"));
            let damage = browser.render_raw(&mut fb, w);
            fill_strips(&mut browser, &mut fb, w, strip_max);
            let a = alloc::snapshot();
            let strip_a = browser.strip_cache_bytes();
            let (nav, b) = match &next {
                Some(next) => {
                    // Peaks restart so the second page's parse and resolve show on their own.
                    alloc::reset_peak();
                    browser.load(next);
                    settle(&mut browser);
                    let nav = alloc::snapshot();
                    browser.render_raw(&mut fb, w);
                    fill_strips(&mut browser, &mut fb, w, strip_max);
                    (nav, alloc::snapshot())
                }
                None => (a, a),
            };
            let kb = keyboard.then(|| {
                assert!(browser.element_by_id(KB_FIELD).is_some(), "no #{KB_FIELD}");
                browser.scroll_by(-10_000_000);
                for _ in 0..80 {
                    browser.tick();
                }
                browser.render_raw(&mut fb, w);
                alloc::reset_peak();
                // The field sits at (40, 20), 300 x 40, in page coordinates.
                let p = embedded_browser::embedded_graphics_core::prelude::Point::new(60, 40);
                browser.touch(embedded_browser::TouchEvent::Down(p));
                browser.touch(embedded_browser::TouchEvent::Up(p));
                for _ in 0..80 {
                    browser.tick();
                }
                browser.render_raw(&mut fb, w);
                assert!(browser.keyboard_rect().is_some(), "keyboard not shown");
                (alloc::snapshot(), browser.keyboard_bytes())
            });
            (
                settled,
                a,
                nav,
                b,
                strip_a,
                damage.area(),
                shown,
                counts,
                images,
                kb,
            )
        });
    alloc::set_caps(isize::MAX, isize::MAX);
    // The tagged bytes must equal the cache's own count.
    assert_eq!(
        a.live[Cat::Strip as usize] - base.live[Cat::Strip as usize],
        strip_a as isize,
        "tagged strip bytes differ from the cache's count"
    );
    let rel = |v: isize| v - base.total;
    let parsed = PARSED.load(std::sync::atomic::Ordering::Relaxed);
    let (kb_engine, kb_total, kb_bytes) = kb.map_or((-1, -1, -1), |(s, bytes)| {
        (rel(s.engine_peak), rel(s.peak), bytes as isize)
    });
    let (a, settled) = (a.with_peak(parsed), settled.with_peak(parsed));
    println!(
        "page={} engine_peak={} strip={} strip_max={strip_max} total_peak={} \
         nav_engine_peak={} nav_total_peak={} second_engine_peak={} second_total_peak={} \
         settled_peak={} settled_live={} blocks_at_peak={} rendered_px={damage} shown={} html={} \
         c_nodes={} c_hidden={} c_inline={} c_boxes={} c_pseudos={} \
         c_text_nodes={} c_ws_text_nodes={} c_text={} c_long_text={} c_inline_roots={} \
         c_layout_text={} c_lines={} images_shown={} images_placeholder={} parsed_peak={} styled_peak={} load_ms={}          kb_engine_peak={kb_engine} kb_total_peak={kb_total} kb_bytes={kb_bytes}",
        page_name(&page),
        rel(a.engine_peak),
        strip_a,
        rel(a.peak),
        rel(nav.engine_peak),
        rel(nav.peak),
        rel(b.engine_peak),
        rel(b.peak),
        rel(settled.peak),
        rel(settled.total),
        a.blocks_at_peak,
        // Bytes of the document shown: all of it unless the page was cut short.
        shown.map_or(-1, |b| b as isize),
        std::fs::metadata(&page).map_or(0, |m| m.len()),
        counts.nodes,
        counts.hidden,
        counts.inline,
        counts.boxes,
        counts.pseudos,
        counts.text_nodes,
        counts.ws_text_nodes,
        counts.text,
        counts.long_text,
        counts.inline_roots,
        counts.layout_text,
        counts.lines,
        images.0,
        images.1,
        rel(parsed),
        rel(STYLED.load(std::sync::atomic::Ordering::Relaxed)),
        LOAD_US.load(std::sync::atomic::Ordering::Relaxed) / 1000,
    );
}

/// Run `heap-cap-page` for `page` (and `--next` page) and return its output line, or the
/// first stderr line. Under `--wasm`, paths are seen under `/repo`.
fn spawn(wasm: Option<&str>, page: &Path, opts: &[String]) -> Result<String, String> {
    let to_repo = |p: &str| format!("/repo/{}", p.replace('\\', "/"));
    let mut cmd = match wasm {
        Some(w) => {
            let mut c = Command::new("node");
            c.args(["--no-warnings", "tools/measure/wasi-run.mjs", w]);
            c.arg("heap-cap-page").arg(to_repo(&page.to_string_lossy()));
            c
        }
        None => {
            let mut c = Command::new(std::env::current_exe().expect("exe"));
            c.arg("heap-cap-page").arg(page);
            c
        }
    };
    let mut args = opts.iter();
    while let Some(a) = args.next() {
        cmd.arg(a);
        if a == "--next" {
            let p = args.next().expect("--next page");
            cmd.arg(if wasm.is_some() {
                to_repo(p)
            } else {
                p.clone()
            });
        }
    }
    let out = cmd.output().expect("spawn heap-cap-page");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .to_owned())
    }
}

/// Run `heap-cap-script` (the script rows of the gate) and return its output line, or the first
/// stderr line. Under `--wasm`, paths are seen under `/repo`.
fn spawn_script(
    wasm: Option<&str>,
    page: Option<&Path>,
    flags: &[&str],
    caps: &[String],
) -> Result<String, String> {
    let mut cmd = match wasm {
        Some(w) => {
            let mut c = Command::new("node");
            c.args(["--no-warnings", "tools/measure/wasi-run.mjs", w]);
            c.arg("heap-cap-script");
            if let Some(p) = page {
                c.arg(format!("/repo/{}", p.to_string_lossy().replace('\\', "/")));
            }
            c
        }
        None => {
            let mut c = Command::new(std::env::current_exe().expect("exe"));
            c.arg("heap-cap-script");
            if let Some(p) = page {
                c.arg(p);
            }
            c
        }
    };
    cmd.args(caps).args(flags);
    let out = cmd.output().expect("spawn heap-cap-script");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .to_owned())
    }
}

/// Spawn `heap-cap-page` per page and fail unless every page stays under both P4 caps.
pub fn run(args: &[String]) {
    let wasm = opt(args, "--wasm").map(str::to_owned);
    let cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let total: f64 = opt(args, "--total-cap-mb").map_or(18.0, |c| c.parse().expect("cap"));
    let s3_doc = s3_config().limits.document_bytes;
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
    let truncated = positional.is_empty().then(truncated_page);
    if positional.is_empty() {
        pages.push(photo_page());
        pages.push(oversized_page());
        pages.push(truncated.clone().expect("generated"));
        pages.push(long_pre_page());
        pages.push(prose_page());
        pages.push(grid_page());
        pages.extend(styled_pages());
    }
    let caps = vec![
        "--cap-mb".to_owned(),
        cap.to_string(),
        "--total-cap-mb".to_owned(),
        total.to_string(),
    ];

    // Pass 1 (engine heap alone) finds the heaviest page; pass 2 follows every page with a
    // navigation to it.
    let mut heaviest: Option<(isize, PathBuf)> = None;
    for page in &pages {
        if let Ok(line) = spawn(wasm.as_deref(), page, &caps) {
            let e: isize = field(&line, "engine_peak").parse().expect("engine peak");
            if heaviest.as_ref().is_none_or(|(m, _)| e > *m) {
                heaviest = Some((e, page.clone()));
            }
        }
    }
    let heaviest = heaviest.map(|(_, p)| p);
    if let Some(h) = &heaviest {
        println!(
            "Worst case: each page is scrolled until its strip cache is full, then the browser \
             navigates to {} (the largest engine heap in this run) and scrolls that.\n",
            page_name(h)
        );
    }
    println!(
        "| page | engine heap MB (≤{cap}) | strip cache MB | device total MB (≤{total}) | P4 gate | S3 engine heap MB (≤{s3}) | S3 gate | S3 shown KB | shown KB | images (shown + grey) |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    let mut failed = false;
    for page in &pages {
        let name = page_name(page);
        // The S3 config on the same page, with the caps out of the way so that the table shows
        // by how much a page is over: the engine heap of the page and of the navigation to the
        // heaviest page, which the S3 cuts or refuses in turn.
        let mut s3_opts = caps.clone();
        s3_opts.push("--s3".to_owned());
        if let Some(h) = &heaviest {
            s3_opts.extend(["--next".to_owned(), h.to_string_lossy().into_owned()]);
        }
        let (s3_peak, s3_own, s3_shown) = match spawn(wasm.as_deref(), page, &s3_opts) {
            Ok(l) => {
                let get = |k: &str| -> isize { field(&l, k).parse().expect("field") };
                let peak = get("engine_peak")
                    .max(get("nav_engine_peak"))
                    .max(get("second_engine_peak"));
                // A document over the S3's cap arrives cut at it.
                let html = get("html");
                let shown = match get("shown") {
                    -1 if html <= s3_doc as isize => "all".to_owned(),
                    -1 => format!("{} of {}", s3_doc >> 10, html >> 10),
                    b => format!("{} of {}", b >> 10, html >> 10),
                };
                (Some(peak), get("engine_peak"), shown)
            }
            Err(_) => (None, 0, "—".to_owned()),
        };
        let s3_ok = s3_peak.is_some_and(|p| p as f64 <= s3 * MB);
        failed |= !s3_ok;
        let mut opts = caps.clone();
        if let Some(h) = &heaviest {
            opts.extend(["--next".to_owned(), h.to_string_lossy().into_owned()]);
        }
        let line = match spawn(wasm.as_deref(), page, &opts) {
            Ok(l) => l,
            Err(err) => {
                println!(
                    "| {name} | over cap or failed | — | — | **fail**: {err} | — | — | — | — | — |"
                );
                failed = true;
                continue;
            }
        };
        let get = |k: &str| -> isize { field(&line, k).parse().expect("field") };
        // The engine figure is the page's own run; the navigation's peaks count for the
        // device total and must stay under the engine cap too (an abort otherwise).
        let engine = get("engine_peak");
        let device = get("total_peak")
            .max(get("nav_total_peak"))
            .max(get("second_total_peak"));
        let ok = engine as f64 <= cap * MB && device as f64 <= total * MB;
        failed |= !ok;
        let shown = match get("shown") {
            -1 => "all".to_owned(),
            b => format!("{} of {}", b >> 10, get("html") >> 10),
        };
        println!(
            "| {name} | {} | {} | {} | {} | {} | {} | {} | {shown} | {} + {} |",
            mb(engine),
            mb(get("strip")),
            mb(device),
            if ok { "pass" } else { "**fail**" },
            match s3_peak {
                // The page's own peak; the gate is on the larger one of the navigation.
                Some(p) if p > s3_own => format!("{} (navigation {})", mb(s3_own), mb(p)),
                Some(_) => mb(s3_own),
                None => "over cap or failed".to_owned(),
            },
            if s3_ok { "pass" } else { "**fail**" },
            s3_shown,
            get("images_shown"),
            get("images_placeholder"),
        );
    }
    // The tightest navigations: the heaviest page, then a page that is cut short
    // (docs/m1/truncate.md), and a reload of that page, the largest document (each page's row
    // already navigates to the heaviest page, itself included). Each ends with the keyboard
    // shown on the last page; the third row, the heaviest page with the keyboard, is the worst
    // case of the device.
    let rows = [
        (&heaviest, &truncated),
        (&truncated, &truncated),
        (&heaviest, &heaviest),
    ];
    for (first, next) in rows.iter().filter_map(|(f, n)| f.as_ref().zip(n.as_ref())) {
        let name = format!("{} then {}", page_name(first), page_name(next));
        let opts = [
            caps.clone(),
            vec![
                "--next".to_owned(),
                next.to_string_lossy().into_owned(),
                "--keyboard".to_owned(),
            ],
        ]
        .concat();
        match spawn(wasm.as_deref(), first, &opts) {
            Ok(line) => {
                let get = |k: &str| -> isize { field(&line, k).parse().expect("field") };
                let engine = get("engine_peak")
                    .max(get("nav_engine_peak"))
                    .max(get("kb_engine_peak"));
                let device = get("total_peak")
                    .max(get("nav_total_peak"))
                    .max(get("kb_total_peak"));
                let ok = engine as f64 <= cap * MB && device as f64 <= total * MB;
                // The same navigation on the S3 config, the keyboard included.
                let s3_engine = spawn(
                    wasm.as_deref(),
                    first,
                    &[opts.clone(), vec!["--s3".to_owned()]].concat(),
                )
                .ok()
                .map(|l| {
                    let g = |k: &str| -> isize { field(&l, k).parse().expect("field") };
                    g("engine_peak")
                        .max(g("nav_engine_peak"))
                        .max(g("kb_engine_peak"))
                });
                let s3_ok = s3_engine.is_some_and(|e| e as f64 <= s3 * MB);
                failed |= !ok || !s3_ok;
                println!(
                    "| {name}, keyboard shown | {} | {} | {} | {} | {} | {} | | keyboard {} KB, then engine {} MB, total {} MB | |",
                    mb(engine),
                    mb(get("strip")),
                    mb(device),
                    if ok { "pass" } else { "**fail**" },
                    s3_engine.map_or("over cap or failed".to_owned(), mb),
                    if s3_ok { "pass" } else { "**fail**" },
                    get("kb_bytes") >> 10,
                    mb(get("kb_engine_peak")),
                    mb(get("kb_total_peak")),
                );
            }
            Err(err) => {
                println!("| {name} | over cap or failed | — | — | **fail**: {err} | | |");
                failed = true;
            }
        }
    }
    // The shared budget (docs/js/j2-design.md, section 4): a script fills all the room the page
    // leaves, then `:hover` reveals a large section. With the Rust filler the section is cut
    // and the fills are refused; with QuickJS the script runs out of memory (strings, or a
    // flood of detached nodes ending in a `RangeError`) and the host stops it (the page stays)
    // or keeps it, whichever its policy says. Nothing aborts. Each QuickJS case also runs on
    // the S3 config, whose caps are the S3 tier's.
    let s3_caps = vec![
        "--cap-mb".to_owned(),
        s3.to_string(),
        "--total-cap-mb".to_owned(),
        total.to_string(),
    ];
    let cases: [(&str, PathBuf, Option<&str>, bool); 5] = [
        (
            "script-fill: the script fills the free room, then a :hover reveal",
            crate::heap_script::fill_page(),
            None,
            false,
        ),
        (
            "script-fill, QuickJS: a script keeps strings until out of memory, then a :hover reveal",
            crate::heap_script::fill_page_js(false),
            Some("--quickjs"),
            false,
        ),
        (
            "script-fill, QuickJS, S3: the same on the S3 config",
            crate::heap_script::fill_page_js(true),
            Some("--quickjs"),
            true,
        ),
        (
            "node flood, QuickJS: detached nodes until a RangeError, then a :hover reveal",
            crate::heap_script::flood_page(false),
            Some("--quickjs"),
            false,
        ),
        (
            "node flood, QuickJS, S3: the same on the S3 config",
            crate::heap_script::flood_page(true),
            Some("--quickjs"),
            true,
        ),
    ];
    for (label, page, extra, on_s3) in cases {
        let (cap, tcap, caps) = if on_s3 {
            (s3, total, &s3_caps)
        } else {
            (cap, total, &caps)
        };
        let mut flags: Vec<&str> = extra.into_iter().collect();
        if on_s3 {
            flags.push("--s3");
        }
        match spawn_script(wasm.as_deref(), Some(&page), &flags, caps) {
            Ok(line) => {
                let get = |k: &str| -> isize { field(&line, k).parse().expect("field") };
                let (engine, device) = (get("engine_peak"), get("total_peak"));
                let soft = get("refused") > 0 && (extra.is_some() || field(&line, "cut") == "true");
                let ok = engine as f64 <= cap * MB && device as f64 <= tcap * MB && soft;
                failed |= !ok;
                println!(
                    "| {label} | {} | | {} | {} | | script {} MB before the reveal, cut: {}, refused: {} |",
                    mb(engine),
                    mb(device),
                    if ok { "pass" } else { "**fail**" },
                    mb(get("js_filled")),
                    field(&line, "cut"),
                    get("refused"),
                );
            }
            Err(err) => {
                println!("| {label} | over cap or failed | — | — | **fail**: {err} | | |");
                failed = true;
            }
        }
    }
    // htmx's corpus page, through the replayer: 10 s of its polling and its three buttons, then
    // a navigation to the heaviest kind of page. The S3 row is the one the design left
    // unmeasured (its 1 MB `js_heap`): the JS heap's peak against it and against the room the
    // page leaves.
    let heavy = truncated.clone().unwrap_or_else(truncated_page);
    for on_s3 in [false, true] {
        let (cap, caps, flags): (f64, &Vec<String>, Vec<&str>) = match on_s3 {
            false => (cap, &caps, vec!["--htmx"]),
            true => (s3, &s3_caps, vec!["--htmx", "--s3"]),
        };
        let label = format!(
            "script-htmx{}: htmx's polling and buttons for 10 s, then a navigation to a 1.8 MB page",
            if on_s3 { ", S3" } else { "" }
        );
        match spawn_script(wasm.as_deref(), Some(&heavy), &flags, caps) {
            Ok(line) => {
                let get = |k: &str| -> isize { field(&line, k).parse().expect("field") };
                let engine = get("engine_peak").max(get("nav_engine_peak"));
                let device = get("total_peak").max(get("nav_total_peak"));
                let ok = engine as f64 <= cap * MB
                    && device as f64 <= total * MB
                    && get("taps_hit") == 3
                    && get("polls") >= 5
                    && field(&line, "running_after_nav") == "false"
                    && get("js_after_nav") == 0;
                failed |= !ok;
                println!(
                    "| {label} | {} | | {} | {} | | JS heap peak {} KB, live {} KB, of js_heap {} KB and a limit of {} KB; scripts running at the end of the run: {}; navigation: engine {} MB, JS bytes left {}; taps that hit: {} of 3, polls: {} |",
                    mb(engine),
                    mb(device),
                    if ok { "pass" } else { "**fail**" },
                    get("js_peak") >> 10,
                    get("js_live") >> 10,
                    get("js_heap") >> 10,
                    get("js_limit") >> 10,
                    field(&line, "running"),
                    mb(get("nav_engine_peak")),
                    get("js_after_nav"),
                    get("taps_hit"),
                    get("polls"),
                );
            }
            Err(err) => {
                println!("| {label} | over cap or failed | — | — | **fail**: {err} | | |");
                failed = true;
            }
        }
    }
    epaper(
        wasm.as_deref(),
        &pages,
        heaviest.as_ref(),
        &truncated,
        &caps,
    );
    if failed {
        std::process::exit(1);
    }
}

/// The informational e-paper table: each page on [`epaper_config`] in `Gray2`, then the
/// navigation to the heaviest page; and the worst case of the main table (the heaviest page,
/// then the cut page with the keyboard shown). Never fails the run.
fn epaper(
    wasm: Option<&str>,
    pages: &[PathBuf],
    heaviest: Option<&PathBuf>,
    truncated: &Option<PathBuf>,
    caps: &[String],
) {
    let budget = EPAPER_BUDGET / MB;
    println!(
        "
E-paper, informational (docs/plat/epaper.md section 6): PaperS3-like, 960x540 Gray2          (Gray4 is the same one byte per pixel), S3 limits, page-mode strip margins. Budget for          engine plus strips: {budget:.2} MB (8 MB PSRAM less FastEPD's buffers and the IDF          estimate; MB here are MiB like the table above).
"
    );
    println!(
        "| page | engine heap MB | strip cache MB | engine + strips MB | within {budget:.2} | keyboard KB |"
    );
    println!("|---|---|---|---|---|---|");
    let mut runs: Vec<(String, &PathBuf, Vec<String>)> = Vec::new();
    for page in pages {
        let mut opts = caps.to_vec();
        opts.push("--epaper".to_owned());
        if let Some(h) = heaviest {
            opts.extend(["--next".to_owned(), h.to_string_lossy().into_owned()]);
        }
        runs.push((page_name(page), page, opts));
    }
    if let (Some(h), Some(t)) = (heaviest, truncated.as_ref()) {
        let mut opts = caps.to_vec();
        opts.extend([
            "--epaper".to_owned(),
            "--next".to_owned(),
            t.to_string_lossy().into_owned(),
            "--keyboard".to_owned(),
        ]);
        runs.push((
            format!("{} then {}, keyboard shown", page_name(h), page_name(t)),
            h,
            opts,
        ));
    }
    for (name, page, opts) in runs {
        match spawn(wasm, page, &opts) {
            Ok(l) => {
                let get = |k: &str| -> isize { field(&l, k).parse().expect("field") };
                let engine = get("engine_peak")
                    .max(get("nav_engine_peak"))
                    .max(get("second_engine_peak"))
                    .max(get("kb_engine_peak"));
                let total = get("total_peak")
                    .max(get("nav_total_peak"))
                    .max(get("second_total_peak"))
                    .max(get("kb_total_peak"));
                let kb = get("kb_bytes");
                println!(
                    "| {name} | {} | {} | {} | {} | {} |",
                    mb(engine),
                    mb(get("strip")),
                    mb(total),
                    if total as f64 <= EPAPER_BUDGET {
                        "yes"
                    } else {
                        "no"
                    },
                    if kb < 0 {
                        "—".to_owned()
                    } else {
                        (kb >> 10).to_string()
                    },
                );
            }
            Err(err) => println!("| {name} | over cap or failed: {err} | — | — | — | — |"),
        }
    }
}
