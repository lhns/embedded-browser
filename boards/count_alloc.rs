//! Experimental (branch alloc-count-bench, not for merge): a counting global allocator, one
//! relaxed atomic counter, to price it on the P4 and S3 (docs/js/measured-redesign.md).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

pub static USED: AtomicUsize = AtomicUsize::new(0);
/// Set around a render: the peak is kept while it is. On here for the whole run, the worst case.
pub static TRACK: AtomicBool = AtomicBool::new(true);
pub static PEAK: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn grew(by: usize) {
    let now = USED.fetch_add(by, Relaxed) + by;
    if TRACK.load(Relaxed) {
        PEAK.fetch_max(now, Relaxed);
    }
}

struct Counting;

// SAFETY: forwards to `System`, only counting sizes; failures count nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            grew(l.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            grew(l.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        USED.fetch_sub(l.size(), Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            if new >= l.size() {
                grew(new - l.size());
            } else {
                USED.fetch_sub(l.size() - new, Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;
