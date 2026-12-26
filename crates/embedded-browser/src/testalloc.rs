//! A counting global allocator for tests: the peak of live bytes of the calling thread while a
//! closure runs, so the image tests can check a decode's charge against what it allocates. Per
//! thread, because tests run in parallel. As in embedded-browser-js.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static CUR: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

struct Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

fn grow(n: usize) {
    CUR.with(|c| {
        let v = c.get() + n as isize;
        c.set(v);
        PEAK.with(|p| p.set(p.get().max(v)));
    });
}

fn shrink(n: usize) {
    CUR.with(|c| c.set(c.get() - n as isize));
}

// SAFETY: forwards to the system allocator; the counters are plain thread-local cells.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        grow(l.size());
        unsafe { System.alloc(l) }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        grow(l.size());
        unsafe { System.alloc_zeroed(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        shrink(l.size());
        unsafe { System.dealloc(p, l) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        // Old and new blocks are both live while a moving realloc copies.
        grow(new);
        shrink(l.size());
        unsafe { System.realloc(p, l, new) }
    }
}

/// Runs `f` and returns its result with the most bytes it held live at once beyond what was
/// live when it started (this thread only).
pub(crate) fn peak<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let start = CUR.with(Cell::get);
    PEAK.with(|p| p.set(start));
    let r = f();
    (r, (PEAK.with(Cell::get) - start).max(0) as usize)
}

/// Runs `f` and returns the bytes it left live (allocated and not freed), with its result.
pub(crate) fn live<R>(f: impl FnOnce() -> R) -> (usize, R) {
    let start = CUR.with(Cell::get);
    let r = f();
    ((CUR.with(Cell::get) - start).max(0) as usize, r)
}
