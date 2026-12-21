//! The measured-bytes check under a hard cap (ADR 0026, 0030): a page that keeps adding elements
//! whose `::before` holds a long string, a shape the page budget's estimate does not charge (a
//! pseudo-element's content is not counted as text), runs in a heap capped like a device's. Without the check the page
//! grows past the cap and the allocation failure aborts the process, as it resets the device;
//! with the board's reading wired in, the page's growth is refused or cut within its budget.
//!
//! One test in a binary of its own: the cap is the process's, through its global allocator,
//! counted on the test's thread only (the engine and QuickJS run on it).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, NoStore};
use embedded_browser_js::{HostOptions, QuickJsHost};

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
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

fn no_blocks() -> usize {
    0
}

fn track_peak(_: bool) {}

/// The board's counting allocator as the engine reads it (ADR 0030).
fn hooks() -> embedded_browser::alloc::HeapHooks {
    embedded_browser::alloc::HeapHooks {
        used: heap_used,
        blocks: no_blocks,
        internal: no_blocks,
        track_peak,
        peak: no_blocks,
    }
}

const MB: usize = 1 << 20;
const URL: &str = "http://dev.local/";

/// 400 paragraphs whose `::before` holds 4 KB, one per timer: charged a box and a pseudo
/// each. (Text fields' values were the shape here until the estimate charged them.)
const PAGE: &str = "<!doctype html><style>.f::before{content:'@'}</style><body><div id=c></div>
<script>
var c = document.getElementById('c'), i = 0;
function add() {
  try {
    var p = document.createElement('p');
    p.className = 'f';
    c.appendChild(p);
  } catch (e) { console.log('refused ' + i); }
  if (++i < 400) setTimeout(add, 20);
}
add();
</script>";

#[test]
fn content_the_estimate_does_not_charge_stays_within_a_hard_cap() {
    let page_heap = 6 * MB;
    let mut config = Config {
        heap: Some(hooks()),
        ..Config::default()
    };
    config.limits.page_heap = page_heap;
    config.limits.js_tick_ms = u32::MAX / 2;
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let strips = config.strip_cache_bytes();
    let mut fb = vec![0u16; w * h];
    let mut net = FixtureNet::new();
    let page = PAGE.replace('@', &"x".repeat(4096));
    net.page(URL, 200, &[("content-type", "text/html")], page.as_bytes());
    let mut b: Browser<FixtureNet, NoStore, QuickJsHost> =
        Browser::new(config, net).with_scripts(QuickJsHost::new(HostOptions::default()));
    let log = Rc::new(RefCell::new(Vec::new()));
    let l = log.clone();
    let trace = std::env::var_os("EB_CAP_TRACE").is_some();
    b.set_logger(move |line| {
        if trace {
            eprintln!("log {} (live {})", line.message, heap_used());
        }
        l.borrow_mut().push(line.message)
    });
    // The device's heap: what is live now (engine, script runtime, framebuffer), the strip
    // cache at its fullest, the page's budget, and 2 MB beside it for the document's fixed
    // part, the headroom and painting.
    let cap = heap_used() + strips + page_heap + 2 * MB;
    CAP.with(|c| c.set(cap));
    let mut clock = 0.0;
    b.set_clock(clock);
    b.load(URL);
    for i in 0..600 {
        if std::env::var_os("EB_CAP_TRACE").is_some() && i % 10 == 0 {
            eprintln!("tick {i} live {} cap {cap}", heap_used());
        }
        b.tick();
        b.render_raw(&mut fb, w);
        clock += 20.0;
        b.set_clock(clock);
    }
    CAP.with(|c| c.set(usize::MAX));
    let log = log.borrow();
    let count = |what: &str| log.iter().filter(|l| l.contains(what)).count();
    let cuts = count("heap budget by measurement");
    let clamps = count("script room bound by measurement");
    let refused = count("refused ");
    eprintln!("measured cuts {cuts}, script room bound {clamps}, refused writes {refused}");
    // The measured path acted: it cut the page, or bound the scripts' room so that writes
    // were refused (without it the estimate alone lets the paragraphs through and the cap aborts).
    assert!(cuts + clamps > 0, "the measured check never acted: {log:?}");
}
