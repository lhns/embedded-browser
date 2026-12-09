//! Experimental (branch alloc-count-bench, not for merge): the counting global allocator as
//! docs/js/measured-redesign.md specifies it (bytes, live blocks, bytes below the always-internal
//! size, the render's peak while a flag is set), to price it on the P4 and S3.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

pub static USED: AtomicUsize = AtomicUsize::new(0);
pub static BLOCKS: AtomicUsize = AtomicUsize::new(0);
pub static INTERNAL: AtomicUsize = AtomicUsize::new(0);
/// Set around a render: the peak is kept while it is. On here for the whole run, the worst case.
pub static TRACK: AtomicBool = AtomicBool::new(true);
pub static PEAK: AtomicUsize = AtomicUsize::new(0);
/// CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL's default.
const ALWAYS_INTERNAL: usize = 16 << 10;

#[inline]
fn grew(by: usize) {
    let now = USED.fetch_add(by, Relaxed) + by;
    if TRACK.load(Relaxed) {
        PEAK.fetch_max(now, Relaxed);
    }
}

#[inline]
fn added(size: usize) {
    grew(size);
    BLOCKS.fetch_add(1, Relaxed);
    if size < ALWAYS_INTERNAL {
        INTERNAL.fetch_add(size, Relaxed);
    }
}

#[inline]
fn removed(size: usize) {
    USED.fetch_sub(size, Relaxed);
    BLOCKS.fetch_sub(1, Relaxed);
    if size < ALWAYS_INTERNAL {
        INTERNAL.fetch_sub(size, Relaxed);
    }
}

struct Counting;

// SAFETY: forwards to `System`, only counting sizes; failures count nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            added(l.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            added(l.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        removed(l.size());
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            removed(l.size());
            added(new);
        }
        q
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;
