//! The measured-bytes check under a hard cap (ADR 0026): a page that keeps adding text fields
//! with long values, a shape the page budget's estimate does not charge (a field's value is
//! not counted as text), runs in a heap capped like a device's. Without the check the page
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

const MB: usize = 1 << 20;
const URL: &str = "http://dev.local/";

/// 400 fields of 4 KB each, one per timer: about 0.2 MB of layout each on the host, charged
/// about 14 KB.
const PAGE: &str = "<!doctype html><body><div id=c></div><script>
var c = document.getElementById('c'), i = 0;
function add() {
  try {
    var f = document.createElement('input');
    f.value = 'x'.repeat(4096);
    c.appendChild(f);
  } catch (e) { console.log('refused ' + i); }
  if (++i < 400) setTimeout(add, 20);
}
add();
</script>";

#[test]
fn fields_the_estimate_does_not_charge_stay_within_a_hard_cap() {
    let page_heap = 6 * MB;
    let mut config = Config {
        heap_used: Some(heap_used),
        ..Config::default()
    };
    config.limits.page_heap = page_heap;
    config.limits.js_tick_ms = u32::MAX / 2;
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let strips = config.strip_cache_bytes();
    let mut fb = vec![0u16; w * h];
    let mut net = FixtureNet::new();
    net.page(URL, 200, &[("content-type", "text/html")], PAGE.as_bytes());
    let mut b: Browser<FixtureNet, NoStore, QuickJsHost> =
        Browser::new(config, net).with_scripts(QuickJsHost::new(HostOptions::default()));
    let log = Rc::new(RefCell::new(Vec::new()));
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    // The device's heap: what is live now (engine, script runtime, framebuffer), the strip
    // cache at its fullest, the page's budget, and 2 MB beside it for the document's fixed
    // part, the headroom and painting.
    let cap = heap_used() + strips + page_heap + 2 * MB;
    CAP.with(|c| c.set(cap));
    let mut clock = 0.0;
    b.set_clock(clock);
    b.load(URL);
    for i in 0..600 {
        if std::env::var_os("EB_CAP_TRACE").is_some() && i % 100 == 0 {
            eprintln!("tick {i} live {} cap {cap}", heap_used());
        }
        b.tick();
        b.render_raw(&mut fb, w);
        clock += 20.0;
        b.set_clock(clock);
    }
    CAP.with(|c| c.set(usize::MAX));
    let peak = PEAK.with(Cell::get);
    let log = log.borrow();
    let held = log
        .iter()
        .any(|l| l.contains("by measurement") || l.starts_with("refused"));
    assert!(held, "the page was neither cut nor refused: {log:?}");
    assert!(peak <= cap, "peak {peak} over the cap {cap}");
}
