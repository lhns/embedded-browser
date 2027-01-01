//! `heap-cap-script`: the shared budget of the page and its scripts (docs/js/j2-design.md,
//! section 4) under the heap caps. A small page whose script fills all the room the page
//! leaves, then a `:hover` that reveals a large hidden section. The script's heap is real
//! (counted by this tool's allocator like the engine's); the core must cut the revealed
//! section instead of passing the caps, and the script must see its allocations refused, with
//! no abort.
//!
//! The script is a Rust host that allocates 64 KB blocks through the [`JsMeter`] the way the
//! QuickJS host's allocator does: it takes a block only if the meter's limit allows it.

use std::path::PathBuf;

use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::instrument::CUT_SHORT_ID;
use embedded_browser::{
    Browser, Config, DomEvent, FileNet, HostCx, JsMeter, NetError, NodeHandle, Outcome, PageScript,
    ReqId, Response, ScriptHost, TouchEvent,
};

use crate::alloc::{self, Cat};
use crate::opt;

const MB: f64 = 1024.0 * 1024.0;
const BLOCK: usize = 64 << 10;

thread_local! {
    /// The QuickJS row's collections and run time (ms), for the report.
    static GC: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    /// Settles that gave up with the page still busy (a polling script never goes idle); the
    /// page is measured as it stands.
    static UNSETTLED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Allocates blocks while the meter lets it, at start and at every tick: the script keeps
/// whatever room the page leaves.
#[derive(Default)]
struct FillHost {
    meter: JsMeter,
    held: Vec<Vec<u8>>,
    refused: usize,
}

impl FillHost {
    fn fill(&mut self) {
        while self.meter.fits(BLOCK) {
            self.held.push(vec![1u8; BLOCK]);
            self.meter.add(BLOCK);
        }
        self.refused += 1;
    }
}

impl ScriptHost for FillHost {
    fn start(&mut self, _cx: &mut HostCx, _scripts: &[PageScript]) {
        self.fill();
    }
    fn dispatch(&mut self, _cx: &mut HostCx, _ev: &DomEvent, _path: &[NodeHandle]) -> Outcome {
        Outcome::default()
    }
    fn on_response(&mut self, _cx: &mut HostCx, _id: ReqId, _r: Result<Response, NetError>) {}
    fn run_tasks(&mut self, _cx: &mut HostCx, _budget_ms: u32) {
        self.fill();
    }
    fn next_wake(&self) -> Option<u64> {
        None
    }
    fn unload(&mut self) {}
    fn meter(&self) -> Option<JsMeter> {
        Some(self.meter.clone())
    }
    // All of it is live: a collection frees nothing.
    fn gc(&mut self) {}
}

/// The page: a small top, a script, and a hidden section that `:hover` on the top reveals,
/// far over the budget once shown.
pub(crate) fn fill_page() -> PathBuf {
    page_with("target/heap-cap-script-fill.html", false, "fill()")
}

/// The same page with a real script: it keeps 64 KB strings until QuickJS runs out of the
/// room the page leaves.
pub(crate) fn fill_page_js(s3: bool) -> PathBuf {
    page_with(
        &format!(
            "target/heap-cap-script-fill-js{}.html",
            if s3 { "-s3" } else { "" }
        ),
        s3,
        "var keep = []; try { for (;;) keep.push('x'.repeat(65536) + keep.length) } \
         catch (e) { console.log('refused after ' + keep.length) }",
    )
}

/// The node flood: the script keeps creating detached nodes until the page budget refuses one
/// (a `RangeError`), then the `:hover` reveal.
pub(crate) fn flood_page(s3: bool) -> PathBuf {
    page_with(
        &format!(
            "target/heap-cap-script-flood{}.html",
            if s3 { "-s3" } else { "" }
        ),
        s3,
        "var keep = [], n = 0; try { for (;;) { var d = document.createElement('div'); \
         d.textContent = 'node ' + n; keep.push(d); n++ } } \
         catch (e) { console.log('refused after ' + n + ' ' + e.name) }",
    )
}

/// The second flood shape: text nodes appended to an element in the document (connected, so
/// charged as laid out once styled, and kept by the tree, not by JS) until the budget or the
/// slab's slot cap refuses one, then the `:hover` reveal.
pub(crate) fn flood_attached_page(s3: bool) -> PathBuf {
    page_with(
        &format!(
            "target/heap-cap-script-flood-attached{}.html",
            if s3 { "-s3" } else { "" }
        ),
        s3,
        "var box = document.getElementById('top'), n = 0; try { for (;;) { \
         box.appendChild(document.createTextNode(' node ' + n)); n++ } } \
         catch (e) { console.log('refused after ' + n + ' ' + e.name) }",
    )
}

/// The hidden section has 1000 paragraphs, or 100 for the S3, whose 2 MB page heap would cut a
/// page of 1000 before the script ran.
fn page_with(path: &str, s3: bool, script: &str) -> PathBuf {
    let path = PathBuf::from(path);
    let mut html = String::from(
        "<!doctype html><title>script fill</title><style>body{margin:0;font:16px sans-serif}\
         #top{height:100px;background:#eee}.more{display:none}#top:hover+.more{display:block}\
         </style><body><div id=top>hover me</div><div class=more>",
    );
    for i in 0..if s3 { 100 } else { 1000 } {
        html.push_str(&format!(
            "<p>Revealed paragraph {i}, with a sentence or two of text to lay out.</p>"
        ));
    }
    html.push_str(&format!("</div><script>{script}</script>"));
    std::fs::write(&path, html).expect("write the script page");
    path
}

/// Load, settle, then press on the top so `:hover` reveals the section. Returns the JS bytes
/// before the reveal and whether the page ended cut short.
fn reveal<H: ScriptHost>(
    b: &mut Browser<FileNet, embedded_browser::NoStore, H>,
    url: &str,
    fb: &mut [u16],
    w: usize,
) -> (usize, bool) {
    let meter = b.host().meter().expect("a metered host");
    b.load(url);
    settle(b);
    b.render_raw(fb, w);
    let filled = meter.used();
    // Only the attached flood may be cut before the reveal: its own nodes fill the page.
    assert!(
        b.element_by_id(CUT_SHORT_ID).is_none() || url.contains("flood-attached"),
        "cut before the reveal"
    );
    b.touch(TouchEvent::Down(Point::new(50, 50)));
    for _ in 0..50 {
        b.tick();
    }
    b.render_raw(fb, w);
    b.touch(TouchEvent::Up(Point::new(50, 50)));
    settle(b);
    b.render_raw(fb, w);
    (filled, b.element_by_id(CUT_SHORT_ID).is_some())
}

fn settle<H: ScriptHost>(b: &mut Browser<FileNet, embedded_browser::NoStore, H>) {
    for _ in 0..2000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    UNSETTLED.set(UNSETTLED.get() + 1);
}

pub fn page(args: &[String]) {
    if args.iter().any(|a| a == "--htmx") {
        return htmx(args);
    }
    // The page, written by `heap-cap` (or here when run alone).
    let quickjs = args.iter().any(|a| a == "--quickjs");
    let s3 = args.iter().any(|a| a == "--s3");
    let page = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if quickjs {
                fill_page_js(s3)
            } else {
                fill_page()
            }
        });
    let engine_cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let total_cap: f64 = opt(args, "--total-cap-mb").map_or(18.0, |c| c.parse().expect("cap"));
    let config = if s3 {
        crate::heap_cap::s3_config()
    } else {
        Config::default()
    };
    let page_heap = config.limits.page_heap;
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let mut fb = vec![0u16; w * h];
    let url = crate::heap_cap::url_of(&page.to_string_lossy());
    alloc::reset_peak();
    let base = alloc::snapshot();
    alloc::set_caps(
        base.total + (engine_cap * MB) as isize,
        base.total + (total_cap * MB) as isize,
    );
    let (filled, refused, cut, settled) = alloc::in_phase(Cat::Dom, || {
        if quickjs {
            let host = embedded_browser_js::QuickJsHost::new(
                embedded_browser_js::HostOptions::new(&config.limits),
            );
            let lines = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let l = lines.clone();
            let mut b = Browser::new(config, FileNet::default()).with_scripts(host);
            b.set_logger(move |line| l.borrow_mut().push(line.message));
            let t0 = std::time::Instant::now();
            let (filled, cut) = reveal(&mut b, &url, &mut fb, w);
            GC.set((
                b.host().gc_count().unwrap_or(0),
                t0.elapsed().as_millis() as usize,
            ));
            let refused = lines
                .borrow()
                .iter()
                .filter(|m| m.contains("refused") || m.contains("out of memory"))
                .count();
            // The ledger's charge against the bytes: what the page holds beside the JS heap and
            // the engine's own runtime, at the end (the flood's nodes stay alive).
            let (ledger, script) = b.page_charges();
            let now = alloc::snapshot();
            eprintln!(
                "flood-charge ledger={ledger} script={script} page_heap={} js_heap_bytes={} \
                 live_dom={} live_other={} strips={} nodes={}",
                page_heap,
                b.host().heap_bytes().unwrap_or(0),
                now.live[Cat::Dom as usize],
                now.live[Cat::Other as usize],
                now.live[Cat::Strip as usize],
                b.page_counts().map_or(0, |c| c.nodes),
            );
            (filled, refused, cut, alloc::snapshot())
        } else {
            let mut b = Browser::new(config, FileNet::default()).with_scripts(FillHost::default());
            let (filled, cut) = reveal(&mut b, &url, &mut fb, w);
            (filled, b.host().refused, cut, alloc::snapshot())
        }
    });
    alloc::set_caps(isize::MAX, isize::MAX);
    let rel = |v: isize| v - base.total;
    println!(
        "page=script-fill{}{} engine_peak={} total_peak={} js_filled={filled} refused={refused} \
         cut={cut} settled_live={} gcs={} run_ms={} unsettled={}",
        if quickjs { "-quickjs" } else { "" },
        if s3 { "-s3" } else { "" },
        rel(settled.engine_peak),
        rel(settled.peak),
        rel(settled.total),
        GC.get().0,
        GC.get().1,
        UNSETTLED.get(),
    );
}

/// The corpus page of htmx through the replayer on a virtual clock: 10 s of its polling and a tap
/// on each of its three buttons, then a navigation to a heavy page (the generated 1.8 MB text
/// page, Einstein's shape), which is the binding case of the heap cap (docs/m1/truncate.md). The
/// JS heap's peak and live bytes are what `docs/js/j2-design.md` section 4 left unmeasured on the
/// S3's 1 MB `js_heap` (`--s3`); the script's page is gone when the heavy page's bytes arrive.
fn htmx(args: &[String]) {
    use embedded_browser::ScriptHost;
    use embedded_browser_js::replay::Replayer;

    let s3 = args.iter().any(|a| a == "--s3");
    let engine_cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let total_cap: f64 = opt(args, "--total-cap-mb").map_or(18.0, |c| c.parse().expect("cap"));
    let config = if s3 {
        crate::heap_cap::s3_config()
    } else {
        Config::default()
    };
    // The heavy page is the first argument, as `heap-cap` wrote it (under wasm it cannot write
    // files, and sees the repo as `/repo`).
    let heavy = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .expect("the heavy page")
        .clone();
    let root = if heavy.starts_with("/repo/") {
        "/repo/"
    } else {
        ""
    };
    let dir = format!("{root}testpages/js/htmx");
    let mut net = Replayer::new(
        &std::fs::read_to_string(format!("{dir}/fixtures.json")).expect("htmx fixtures"),
    );
    let site = "http://garage.local";
    net.serve_cut(
        &format!("{site}/"),
        "text/html",
        &format!("{dir}/index.html"),
    )
    .serve_cut(
        &format!("{site}/htmx.min.js"),
        "text/javascript",
        &format!("{dir}/htmx.min.js"),
    )
    .serve_cut(&format!("{site}/einstein"), "text/html", &heavy);
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let js_heap = config.limits.js_heap;
    let host = embedded_browser_js::QuickJsHost::new(embedded_browser_js::HostOptions::new(
        &config.limits,
    ));
    let mut fb = vec![0u16; w * h];
    alloc::reset_peak();
    let base = alloc::snapshot();
    alloc::set_caps(
        base.total + (engine_cap * MB) as isize,
        base.total + (total_cap * MB) as isize,
    );
    let rel = |v: isize| v - base.total;
    let r = alloc::in_phase(Cat::Dom, || {
        let mut b = Browser::new(config, net).with_scripts(host);
        b.set_clock(0.0);
        let meter = b.host().meter().expect("a metered host");
        let mut clock = 0.0;
        b.load(&format!("{site}/"));
        virtual_time(&mut b, &mut clock, 10_000.0);
        b.render_raw(&mut fb, w);
        // The buttons of the page, where the corpus test found them.
        for (x, y) in [(61, 121), (150, 121), (37, 223)] {
            b.touch(TouchEvent::Down(Point::new(x, y)));
            b.touch(TouchEvent::Up(Point::new(x, y)));
            virtual_time(&mut b, &mut clock, 3_000.0);
        }
        b.render_raw(&mut fb, w);
        // The three taps landed on the buttons: each made its request.
        let hits = ["/door/toggle", "/details", "/setpoint"]
            .iter()
            .filter(|p| b.net().requests.iter().any(|r| r.url.ends_with(**p)))
            .count();
        let polls = b
            .net()
            .requests
            .iter()
            .filter(|r| r.url.ends_with("/status"))
            .count();
        let running = b.host().is_running();
        let (js_peak, js_live) = (b.host().heap_peak().unwrap_or(0), meter.used());
        let limit = meter.limit();
        let page = alloc::snapshot();
        alloc::reset_peak();
        b.load(&format!("{site}/einstein"));
        virtual_time(&mut b, &mut clock, 1_000.0);
        b.render_raw(&mut fb, w);
        let nav = alloc::snapshot();
        let still = (b.host().is_running(), meter.used());
        (
            running, js_peak, js_live, limit, page, nav, still, hits, polls,
        )
    });
    alloc::set_caps(isize::MAX, isize::MAX);
    let (running, js_peak, js_live, limit, page, nav, still, hits, polls) = r;
    println!(
        "page=script-htmx{} engine_peak={} total_peak={} js_peak={js_peak} js_live={js_live} \
         js_heap={js_heap} js_limit={limit} running={running} nav_engine_peak={} nav_total_peak={} \
         js_after_nav={} running_after_nav={} taps_hit={hits} polls={polls}",
        if s3 { "-s3" } else { "" },
        rel(page.engine_peak),
        rel(page.peak),
        rel(nav.engine_peak),
        rel(nav.peak),
        still.1,
        still.0,
    );
}

/// Ticks `b` until `ms` of the virtual clock have passed, waking at each timer on the way.
fn virtual_time<N: embedded_browser::Net, H: ScriptHost>(
    b: &mut Browser<N, embedded_browser::NoStore, H>,
    clock: &mut f64,
    ms: f64,
) {
    let end = *clock + ms;
    loop {
        for _ in 0..50 {
            b.tick();
            if b.is_idle() {
                break;
            }
        }
        match b.next_wake() {
            Some(w) if *clock + w as f64 <= end => {
                *clock += w as f64;
                b.set_clock(*clock);
            }
            _ => break,
        }
    }
    *clock = end;
    b.set_clock(end);
    b.tick();
}
