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
    page_with("target/heap-cap-script-fill.html", "fill()")
}

/// The same page with a real script: it keeps 64 KB strings until QuickJS runs out of the
/// room the page leaves.
pub(crate) fn fill_page_js() -> PathBuf {
    page_with(
        "target/heap-cap-script-fill-js.html",
        "var keep = []; try { for (;;) keep.push('x'.repeat(65536) + keep.length) } \
         catch (e) { console.log('refused after ' + keep.length) }",
    )
}

fn page_with(path: &str, script: &str) -> PathBuf {
    let path = PathBuf::from(path);
    let mut html = String::from(
        "<!doctype html><title>script fill</title><style>body{margin:0;font:16px sans-serif}\
         #top{height:100px;background:#eee}.more{display:none}#top:hover+.more{display:block}\
         </style><body><div id=top>hover me</div><div class=more>",
    );
    for i in 0..1000 {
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
    assert!(
        b.element_by_id(CUT_SHORT_ID).is_none(),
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
}

pub fn page(args: &[String]) {
    // The page, written by `heap-cap` (or here when run alone).
    let quickjs = args.iter().any(|a| a == "--quickjs");
    let page = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(|| if quickjs { fill_page_js() } else { fill_page() });
    let engine_cap: f64 = opt(args, "--cap-mb").map_or(12.0, |c| c.parse().expect("cap"));
    let total_cap: f64 = opt(args, "--total-cap-mb").map_or(18.0, |c| c.parse().expect("cap"));
    let config = Config::default();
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
        "page=script-fill{} engine_peak={} total_peak={} js_filled={filled} refused={refused} \
         cut={cut} settled_live={} gcs={} run_ms={}",
        if quickjs { "-quickjs" } else { "" },
        rel(settled.engine_peak),
        rel(settled.peak),
        rel(settled.total),
        GC.get().0,
        GC.get().1,
    );
}
