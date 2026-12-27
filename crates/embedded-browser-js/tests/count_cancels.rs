//! The measured check's reading and the script meter count the same allocator calls
//! (ADR 0030): the live JS bytes are in `real` (the counting allocator sees QuickJS's blocks,
//! arenas included) and in `made` (`JsMeter::used`), and must cancel to the byte, or the
//! difference is a permanent false `under`.
//!
//! One test in a binary of its own, and the allocator counts per thread: the libtest harness's
//! own threads allocate while the test runs (more under load), and the engine's blocks are all
//! made and freed on the test's thread.

use embedded_browser::JsMeter;
use embedded_browser_js::{Engine, Limits, QuickJs};

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    /// Net bytes this thread has requested from the allocator.
    static USED: Cell<isize> = const { Cell::new(0) };
}

fn thread_used() -> isize {
    USED.with(Cell::get)
}

fn bump(by: isize) {
    USED.with(|u| u.set(u.get() + by));
}

/// `System`, counting the requested bytes of the calling thread only.
struct ThreadCounting;

// SAFETY: forwards to `System`; the counter is a const-initialised thread-local `Cell` with no
// destructor, which allocating cannot re-enter.
unsafe impl GlobalAlloc for ThreadCounting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            bump(l.size() as isize);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            bump(l.size() as isize);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        bump(-(l.size() as isize));
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            bump(new as isize - l.size() as isize);
        }
        q
    }
}

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting;

/// JS-only work: allocation churn (strings, arrays, objects, closures, maps), garbage that a
/// collection frees and survivors it keeps.
const CHURN: &str = "
globalThis.keep = globalThis.keep || [];
for (let i = 0; i < 2000; i++) {
  const s = 'x'.repeat(100 + (i % 50)) + i;
  const o = { a: [i, i + 1, i + 2], b: new Map([[i, s]]), c: () => s.length };
  if (i % 100 === 0) globalThis.keep.push(o);
}
globalThis.keep.length";

/// Equal to the byte. With lazy function bodies the meter's own bookkeeping (the arena pager's
/// per-chunk overhead, the lazy sources' read window) moves it by up to a few hundred bytes
/// either way over this run: an open gap of ADR 0030, bounded here so that it cannot grow.
fn cancels(count: isize, meter: isize, what: String) {
    if cfg!(feature = "js-lazy-functions") {
        assert!(
            (count - meter).abs() <= 512,
            "{what}: allocator {count}, meter {meter}"
        );
    } else {
        assert_eq!(count, meter, "{what}");
    }
}

#[test]
fn the_allocator_and_the_meter_count_the_same_bytes() {
    let meter = JsMeter::default();
    let js = QuickJs::metered(&Limits::default(), meter.clone()).expect("engine");
    // The runtime's own structures are made; what follows is JS-only.
    js.eval("warm", "1 + 1").unwrap();
    js.gc();
    let (count0, meter0) = (thread_used(), meter.used() as isize);
    assert!(meter0 > 0, "the meter counts the engine's heap");
    for round in 0..8 {
        js.eval("churn", CHURN).unwrap();
        if round % 2 == 1 {
            js.gc();
        }
        let (count, used) = (thread_used(), meter.used() as isize);
        cancels(
            count - count0,
            used - meter0,
            format!("after round {round}"),
        );
    }
    js.gc();
    let (count, used) = (thread_used(), meter.used() as isize);
    cancels(
        count - count0,
        used - meter0,
        "after the last collection".into(),
    );
    // Something survived, so the equality is not between two zeros.
    assert!(used > meter0, "no survivors");
}
