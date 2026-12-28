//! A counting global allocator for tests: the peak of live bytes of the calling thread while a
//! closure runs, so the image tests can check a decode's charge against what it allocates. Per
//! thread, because tests run in parallel. As in embedded-browser-js.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static CUR: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

thread_local! {
    /// Allocations of exactly these sizes fail (return null) while the count lasts.
    static FAIL: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
}

/// Make the next `n` allocations of this thread of `a` or `b` bytes fail, as a fragmented heap
/// would (`try_reserve` gets an error; an infallible allocation aborts). `n = 0` ends it.
pub(crate) fn fail_sizes(a: usize, b: usize, n: usize) {
    FAIL.with(|f| f.set((a, b, n)));
}

fn failing(size: usize) -> bool {
    FAIL.with(|f| {
        let (a, b, n) = f.get();
        let hit = n > 0 && (size == a || size == b);
        if hit {
            f.set((a, b, n - 1));
        }
        hit
    })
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
        if failing(l.size()) {
            return std::ptr::null_mut();
        }
        grow(l.size());
        unsafe { System.alloc(l) }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if failing(l.size()) {
            return std::ptr::null_mut();
        }
        grow(l.size());
        unsafe { System.alloc_zeroed(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        shrink(l.size());
        unsafe { System.dealloc(p, l) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if failing(new) {
            return std::ptr::null_mut();
        }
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

/// Starts a nested peak measurement: what [`since`] reports is the most this thread held beyond
/// the bytes live now. An enclosing [`peak`] still sees the whole.
pub(crate) fn mark() -> (isize, isize) {
    let start = CUR.with(Cell::get);
    let outer = PEAK.with(|p| p.replace(start));
    (start, outer)
}

/// The most bytes held beyond the start of `mark`, since it; the enclosing peak is restored.
pub(crate) fn since((start, outer): (isize, isize)) -> usize {
    let p = PEAK.with(|p| {
        let v = p.get();
        p.set(v.max(outer));
        v
    });
    (p - start).max(0) as usize
}

/// Runs `f` and returns the bytes it left live (allocated and not freed), with its result.
pub(crate) fn live<R>(f: impl FnOnce() -> R) -> (usize, R) {
    let start = CUR.with(Cell::get);
    let r = f();
    ((CUR.with(Cell::get) - start).max(0) as usize, r)
}
