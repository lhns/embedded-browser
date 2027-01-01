//! Content shown, then hidden, under a hard cap on the S3 tier (ADR 0030, amendment
//! 2027-01-01): a hidden node is charged `HIDDEN` (380 B), but rows that were laid out and
//! then hidden by a script keep their styles and layouts, 1.7 KB a node on wasm32. The
//! estimate then has room for more rows than the heap holds; the measured check must see the
//! stale bytes and keep the page's bytes within `page_heap` and the document's fixed part.
//!
//! One test in a binary of its own: the cap is the process's, through its global allocator,
//! counted on the test's thread only (the engine and QuickJS run on it).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, Limits, NoStore};
use embedded_browser_js::{HostOptions, QuickJsHost};

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
    static CAP: Cell<usize> = const { Cell::new(usize::MAX) };
}

struct Capped;

#[global_allocator]
static ALLOC: Capped = Capped;

/// Count `n` more bytes; false if they would pass the cap (the allocation then fails).
fn grow(n: usize) -> bool {
    LIVE.with(|l| {
        let v = l.get() + n;
        if v > CAP.with(Cell::get) {
            return false;
        }
        l.set(v);
        PEAK.with(|p| p.set(p.get().max(v)));
        true
    })
}

fn shrink(n: usize) {
    LIVE.with(|l| l.set(l.get().saturating_sub(n)));
}

// SAFETY: forwards to the system allocator; the counters are thread-local cells.
unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !grow(l.size()) {
            return std::ptr::null_mut();
        }
        let p = unsafe { System.alloc(l) };
        if p.is_null() {
            shrink(l.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        shrink(l.size());
        unsafe { System.dealloc(p, l) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if new > l.size() && !grow(new - l.size()) {
            return std::ptr::null_mut();
        }
        let q = unsafe { System.realloc(p, l, new) };
        if q.is_null() {
            if new > l.size() {
                shrink(new - l.size());
            }
        } else if new < l.size() {
            shrink(l.size() - new);
        }
        q
    }
}

/// The board's reading: the bytes live on this thread.
fn heap_used() -> usize {
    LIVE.with(Cell::get)
}

fn zero() -> usize {
    0
}

fn track_peak(_: bool) {}

fn hooks() -> embedded_browser::alloc::HeapHooks {
    embedded_browser::alloc::HeapHooks {
        used: heap_used,
        overhead: zero,
        internal: zero,
        track_peak,
        peak: zero,
    }
}

const KB: usize = 1 << 10;
const URL: &str = "http://dev.local/";
/// The engine's reservation outside `page_heap` (`engine::measured::DOC_FIXED`).
const DOC_FIXED: usize = 512 * KB;
/// The rows laid out first.
const ROWS: usize = 100;

/// Rows laid out and painted, hidden by a script after 300 ms, then rows added to a
/// second block one per timer until a write is refused.
const PAGE: &str = "<!doctype html><body>
<script>
var i = 0;
function add() {
  try {
    var p = document.createElement('p');
    p.appendChild(document.createTextNode('Added row ' + i + ' of some words to lay out'));
    document.getElementById('b').appendChild(p);
  } catch (e) { console.log('refused ' + i); return; }
  if (++i < 2000) setTimeout(add, 10);
}
setTimeout(function () {
  document.getElementById('a').style.display = 'none';
  setTimeout(add, 50);
}, 300);
</script><div id=a>@</div><div id=b></div>";

#[test]
fn content_shown_then_hidden_stays_within_a_hard_cap() {
    // The S3 tier (tools/measure heap_cap.rs `s3_config`), with the board's reading.
    let mut config = Config {
        width: 800,
        height: 480,
        band_height: 32,
        strip_margin: 64,
        heap: Some(hooks()),
        limits: Limits {
            document_bytes: 512 << 10,
            dom_nodes: 5_000,
            page_heap: 2 << 20,
            js_heap: 1 << 20,
            ..Limits::default()
        },
        ..Config::default()
    };
    config.limits.js_tick_ms = u32::MAX / 2;
    let page_heap = config.limits.page_heap;
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let strips = config.strip_cache_bytes();
    let mut fb = vec![0u16; w * h];
    let mut net = FixtureNet::new();
    let rows: String = (0..ROWS)
        .map(|i| format!("<p>Row {i} of some words that are laid out first</p>"))
        .collect();
    let page = PAGE.replace('@', &rows);
    net.page(URL, 200, &[("content-type", "text/html")], page.as_bytes());
    let mut b: Browser<FixtureNet, NoStore, QuickJsHost> =
        Browser::new(config, net).with_scripts(QuickJsHost::new(HostOptions::default()));
    let log = Rc::new(RefCell::new(Vec::new()));
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    // What is live before the page (engine, script runtime, framebuffer), the strip cache at
    // its fullest, the page's budget and the document's fixed part.
    let base = heap_used();
    let cap = base + strips + page_heap + DOC_FIXED;
    CAP.with(|c| c.set(cap));
    PEAK.with(|p| p.set(0));
    let mut clock = 0.0;
    let mut held = 0;
    b.set_clock(clock);
    b.load(URL);
    for _ in 0..800 {
        b.tick();
        b.render_raw(&mut fb, w);
        held = held.max(b.strip_cache_bytes());
        clock += 10.0;
        b.set_clock(clock);
    }
    CAP.with(|c| c.set(usize::MAX));
    let peak = PEAK.with(Cell::get);
    let log = log.borrow();
    let added = log.iter().find_map(|l| {
        l.strip_prefix("refused ")
            .and_then(|n| n.parse::<usize>().ok())
    });
    eprintln!(
        "peak {} KB over the base, cap {} KB (strips held {} KB of {} KB); rows added before a refusal: {added:?}",
        (peak - base) / KB,
        (cap - base) / KB,
        held / KB,
        strips / KB
    );
    // An allocation past the cap fails and aborts the test. The cap above allows the strip
    // cache's full size; the page itself has to fit `page_heap` and the fixed part beside the
    // strip bytes the engine actually held.
    let bound = base + held + page_heap + DOC_FIXED;
    assert!(
        peak <= bound,
        "peak {} KB past base + strips held + page_heap + DOC_FIXED ({} KB)",
        (peak - base) / KB,
        (bound - base) / KB
    );
    // The script ran to a refusal or a cut: the test reached the budget, not its row limit.
    let cuts = log.iter().filter(|l| l.contains("by measurement")).count();
    assert!(
        added.is_some() || cuts > 0,
        "the page never reached its budget: {log:?}"
    );
}
