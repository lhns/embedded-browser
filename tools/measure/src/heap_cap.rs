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
//! CI runs it on wasm32-wasip1, whose layout matches the 32-bit device
//! (docs/m0/host-results.md). The 1024x600 RGB565 framebuffer is allocated before measuring
//! and not counted: on the device it is the panel's buffer. Allocator overhead per block is
//! not counted either.

use std::path::{Path, PathBuf};
use std::process::Command;

use embedded_browser::{Browser, CUT_SHORT_ID, Config, FileNet};

use crate::alloc::{self, Cat};
use crate::{field, mb, opt, page_name, pages};

const MB: f64 = 1024.0 * 1024.0;

/// Pages reported but not gated: they run under a high cap and never fail the gate. None at
/// the moment.
const INFORMATIONAL: [&str; 0] = [];
const INFORMATIONAL_CAP_MB: f64 = 64.0;

/// The id of the text field at the top of the cut page, which the keyboard run taps.
const KB_FIELD: &str = "kbfield";
/// The field itself, at a fixed place; every generated page starts with it.
const KB_INPUT: &str =
    "<input id=kbfield style='position:absolute;left:40px;top:20px;width:300px;height:40px'>";

pub(crate) fn url_of(page: &str) -> String {
    let abs = std::path::absolute(page).expect("absolute path");
    url::Url::from_file_path(&abs)
        .expect("file url")
        .to_string()
}

pub(crate) fn settle(browser: &mut Browser<FileNet>) {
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
pub(crate) fn fill_strips(browser: &mut Browser<FileNet>, fb: &mut [u16], w: usize, max: usize) {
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
    let page = PathBuf::from(args.first().expect("page"));
    let engine_cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let total_cap: f64 = opt(args, "--total-cap-mb").map_or(18.0, |c| c.parse().expect("cap"));
    let mut config = Config::default();
    if let Some(b) = opt(args, "--band") {
        config.band_height = b.parse().expect("band height");
    }
    if let Some(m) = opt(args, "--page-heap-mb") {
        config.limits.page_heap = (m.parse::<f64>().expect("page heap") * MB) as usize;
    }
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let strip_max = config.strip_cache_bytes();
    let mut fb = vec![0u16; w * h];
    let url = url_of(&page.to_string_lossy());
    let next = opt(args, "--next").map(url_of);

    alloc::reset_peak();
    let base = alloc::snapshot();
    static LOAD_US: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    // The first page's parse peak (document bytes included), then its style-phase peak (the
    // bytes freed): the peak restarts in between, so the engine peak is the larger of the two.
    static PARSED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static STYLED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    let _ = embedded_browser::ON_PARSED.set(|| {
        use std::sync::atomic::Ordering::Relaxed;
        if PARSED.load(Relaxed) == 0 {
            PARSED.store(alloc::snapshot().engine_peak, Relaxed);
            alloc::reset_peak();
        }
    });
    let _ = embedded_browser::ON_STYLED.set(|| {
        use std::sync::atomic::Ordering::Relaxed;
        let _ = STYLED.compare_exchange(0, alloc::snapshot().engine_peak, Relaxed, Relaxed);
    });
    alloc::set_caps(
        base.total + (engine_cap * MB) as isize,
        base.total + (total_cap * MB) as isize,
    );
    let keyboard = args.iter().any(|a| a == "--keyboard");
    let (settled, a, nav, b, strip_a, damage, shown, counts, kb) =
        alloc::in_phase(Cat::Dom, || {
            let mut browser = Browser::new(config, FileNet::default());
            let t0 = std::time::Instant::now();
            browser.load(&url);
            settle(&mut browser);
            LOAD_US.store(
                t0.elapsed().as_micros() as isize,
                std::sync::atomic::Ordering::Relaxed,
            );
            let settled = alloc::snapshot();
            let counts = browser.page_counts().unwrap_or_default();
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
         c_layout_text={} c_lines={} parsed_peak={} styled_peak={} load_ms={}          kb_engine_peak={kb_engine} kb_total_peak={kb_total} kb_bytes={kb_bytes}",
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

/// Spawn `heap-cap-page` per page and fail unless every page stays under both P4 caps.
pub fn run(args: &[String]) {
    let wasm = opt(args, "--wasm").map(str::to_owned);
    let cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let total: f64 = opt(args, "--total-cap-mb").map_or(18.0, |c| c.parse().expect("cap"));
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
        pages.push(oversized_page());
        pages.push(truncated.clone().expect("generated"));
        pages.push(long_pre_page());
        pages.push(prose_page());
        pages.push(grid_page());
        pages.extend(styled_pages());
    }
    let caps = |name: &str| -> Vec<String> {
        let k = if INFORMATIONAL.contains(&name) {
            INFORMATIONAL_CAP_MB / cap
        } else {
            1.0
        };
        vec![
            "--cap-mb".to_owned(),
            (cap * k).to_string(),
            "--total-cap-mb".to_owned(),
            (total * k).to_string(),
        ]
    };

    // Pass 1 (engine heap alone) finds the heaviest page; pass 2 follows every page with a
    // navigation to it.
    let mut heaviest: Option<(isize, PathBuf)> = None;
    for page in &pages {
        if let Ok(line) = spawn(wasm.as_deref(), page, &caps(&page_name(page))) {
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
        "| page | engine heap MB (≤{cap}) | strip cache MB | device total MB (≤{total}) | P4 gate | S3 tier (engine ≤{s3} MB, informational) | shown KB |"
    );
    println!("|---|---|---|---|---|---|---|");
    let mut failed = false;
    for page in &pages {
        let name = page_name(page);
        let gated = !INFORMATIONAL.contains(&name.as_str());
        let mut opts = caps(&name);
        if let Some(h) = &heaviest {
            opts.extend(["--next".to_owned(), h.to_string_lossy().into_owned()]);
        }
        let line = match spawn(wasm.as_deref(), page, &opts) {
            Ok(l) => l,
            Err(err) => {
                println!("| {name} | over cap or failed | — | — | **fail**: {err} | — | — |");
                failed |= gated;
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
        failed |= gated && !ok;
        let shown = match get("shown") {
            -1 => "all".to_owned(),
            b => format!("{} of {}", b >> 10, get("html") >> 10),
        };
        println!(
            "| {name} | {} | {} | {} | {} | {} | {shown} |",
            mb(engine),
            mb(get("strip")),
            mb(device),
            match (gated, ok) {
                (true, true) => "pass",
                (true, false) => "**fail**",
                (false, true) => "under (informational)",
                (false, false) => "over (informational, not gated)",
            },
            if engine as f64 <= s3 * MB {
                "fits"
            } else {
                "over"
            },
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
            caps(&name),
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
                failed |= !ok;
                println!(
                    "| {name}, keyboard shown | {} | {} | {} | {} | | keyboard {} KB, then engine {} MB, total {} MB |",
                    mb(engine),
                    mb(get("strip")),
                    mb(device),
                    if ok { "pass" } else { "**fail**" },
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
    // leaves, then `:hover` reveals a large section. The section is cut; the script's
    // allocations are refused; nothing aborts.
    let script = crate::heap_script::fill_page();
    let mut cmd = match wasm.as_deref() {
        Some(w) => {
            let mut c = Command::new("node");
            c.args(["--no-warnings", "tools/measure/wasi-run.mjs", w]);
            c.arg("heap-cap-script").arg(format!(
                "/repo/{}",
                script.to_string_lossy().replace('\\', "/")
            ));
            c
        }
        None => {
            let mut c = Command::new(std::env::current_exe().expect("exe"));
            c.arg("heap-cap-script").arg(&script);
            c
        }
    };
    cmd.args(caps("script-fill"));
    let out = cmd.output().expect("spawn heap-cap-script");
    let line = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        let get = |k: &str| -> isize { field(&line, k).parse().expect("field") };
        let (engine, device) = (get("engine_peak"), get("total_peak"));
        let ok = engine as f64 <= cap * MB
            && device as f64 <= total * MB
            && field(&line, "cut") == "true";
        failed |= !ok;
        println!(
            "| script-fill: the script fills the free room, then a :hover reveal | {} | | {} | {} | | script {} MB, cut: {}, refused fills: {} |",
            mb(engine),
            mb(device),
            if ok { "pass" } else { "**fail**" },
            mb(get("js_filled")),
            field(&line, "cut"),
            get("refused"),
        );
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        println!(
            "| script-fill | over cap or failed | — | — | **fail**: {} | | |",
            err.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
        );
        failed = true;
    }
    if failed {
        std::process::exit(1);
    }
}

/// A generated page of 50 k nodes in 0.5 MB, over `Limits::dom_nodes`: the ledger cuts it short
/// (roadmap `eng-defect-parse-before-node-limit`). Two nodes per block, so it is the lightest
/// per node and the heaviest per charged byte of the generated pages. Written under `target/`,
/// not committed.
fn oversized_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-oversized.html");
    let mut html = format!("<!doctype html><title>oversized</title>{KB_INPUT}");
    for i in 0..25_000 {
        html.push_str(&format!("<p>paragraph {i}</p>"));
    }
    std::fs::write(&path, html).expect("write the oversized page");
    path
}

/// A text page of about 36 k nodes and 1.8 MB, heavy per node (three sentences with bold,
/// italic and a link per paragraph): without the page cut it ran out of the heap (roadmap
/// `eng-defect-nodes-over-heap-abort`). Close to `Limits::document_bytes`, so the navigation
/// row also shows the new document's bytes arriving while the old page was still alive
/// (roadmap `eng-nav-heap-overhead`).
fn truncated_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-truncated.html");
    let mut html = String::from("<!doctype html><title>truncated</title><body>");
    html.push_str(KB_INPUT);
    for i in 0..4000 {
        html.push_str(&format!(
            "<p>Paragraph {i} of a long article. The quick brown fox jumps over the lazy dog,              and then it <b>runs back</b> across the field while the farmer waves.              Another sentence follows, with some <i>emphasis</i> and a <a href=\"#p{i}\">link</a>.              A last sentence ends the paragraph, long enough to wrap onto several lines of text              at this width, as the paragraphs of an encyclopedia article do.</p>"
        ));
    }
    std::fs::write(&path, html).expect("write the truncated page");
    path
}

/// 1.5 MB of log lines in one `<pre>`: a single text node, whose layout costs far more per
/// byte than many small ones.
fn long_pre_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-pre.html");
    let mut html = format!("<!doctype html><title>pre</title>{KB_INPUT}<pre>");
    for i in 0..30_000 {
        html.push_str(&format!(
            "{i:06} INFO worker-{} request handled in {} ms
",
            i % 16,
            i % 97
        ));
    }
    html.push_str("</pre>");
    std::fs::write(&path, html).expect("write the pre page");
    path
}

/// 400 paragraphs of 4 KB of plain prose: text in mid-sized blocks costs about 40 B per byte,
/// twice what the fit without such pages charged (docs/m1/truncate.md, "Refit").
fn prose_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-prose.html");
    let line =
        "The quick brown fox jumps over the lazy dog while the farmer waves from the field. ";
    let para: String = line.chars().cycle().take(4096).collect();
    let mut html = format!("<!doctype html><title>prose</title><body>{KB_INPUT}");
    for _ in 0..400 {
        html.push_str(&format!("<p>{para}</p>"));
    }
    std::fs::write(&path, html).expect("write the prose page");
    path
}

/// 30 000 links laid out as grid items: inline elements given boxes by CSS, the tightest
/// shape of the fit per node.
fn grid_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-grid.html");
    let mut html = format!(
        "<!doctype html><title>grid</title>\
         <style>body{{display:grid;grid-template-columns:repeat(8,1fr)}}</style><body>{KB_INPUT}"
    );
    for i in 0..30_000 {
        html.push_str(&format!("<a href='#{i}'>link {i}</a>"));
    }
    std::fs::write(&path, html).expect("write the grid page");
    path
}

/// Shapes that set the weights of the styled bound (docs/m1/truncate.md, "Style, then cut"),
/// each large enough to be cut: `::before`/`::after` boxes, inline custom elements in one text
/// layout, a dense table, and visible rows after hidden ones.
fn styled_pages() -> Vec<PathBuf> {
    let line =
        "The quick brown fox jumps over the lazy dog while the farmer waves from the field. ";
    let pages = [
        (
            "heap-cap-pseudo",
            "<style>p::before{content:'> '}p::after{content:' <'}</style>".to_owned()
                + &(0..6000)
                    .map(|i| format!("<p>row {i}</p>"))
                    .collect::<String>(),
        ),
        (
            "heap-cap-inline",
            (0..12_000)
                .map(|i| format!("<x-row>row {i}</x-row>"))
                .collect(),
        ),
        (
            "heap-cap-cells",
            "<table>".to_owned()
                + &"<tr><td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x".repeat(1500),
        ),
        (
            "heap-cap-hidden",
            "<style>.h{display:none}</style>".to_owned()
                + &(0..3000)
                    .map(|i| format!("<div class=h><p title='hidden {i}'>{line}<b>x</b></p></div>"))
                    .collect::<String>()
                + &(0..3000)
                    .map(|i| format!("<p>Visible {i}: {line}</p>"))
                    .collect::<String>(),
        ),
    ];
    pages
        .into_iter()
        .map(|(name, body)| {
            let path = PathBuf::from(format!("target/{name}.html"));
            let html = format!("<!doctype html><title>{name}</title>{KB_INPUT}{body}");
            std::fs::write(&path, html).expect("write a styled page");
            path
        })
        .collect()
}
