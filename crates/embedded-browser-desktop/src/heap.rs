//! The process heap, counted by the engine's own allocator (`embedded_browser::alloc`, ADR 0030)
//! for `Config::heap`, the measured-bytes check of the page budget. Under it, a process-wide
//! high-water mark for `--image-report`: the engine's counter keeps its peak only while a
//! render is tracked. One relaxed atomic add or subtract per allocation each; the OS's figures
//! (private bytes, working set) would cost a system call per reading and count the window
//! system's memory too.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// The system allocator with a peak of its own.
struct Peaking;

static USED: AtomicUsize = AtomicUsize::new(0);
/// The most `USED` has been, for `--image-report`.
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    let now = USED.fetch_add(by, Relaxed) + by;
    PEAK.fetch_max(now, Relaxed);
}

// SAFETY: forwards to `System`, only counting sizes.
unsafe impl GlobalAlloc for Peaking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            grew(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as above.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            grew(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(p, layout) };
        USED.fetch_sub(layout.size(), Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as above.
        let q = unsafe { System.realloc(p, layout, size) };
        if !q.is_null() {
            USED.fetch_sub(layout.size(), Relaxed);
            grew(size);
        }
        q
    }
}

embedded_browser::counting_allocator!(
    pub hooks,
    Peaking,
    usize::MAX,
    embedded_browser::alloc::no_overhead
);

/// The most the Rust heap has held since the start.
pub fn peak() -> usize {
    PEAK.load(Relaxed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn allocations_are_counted() {
        // Other tests allocate on other threads meanwhile: only a lower bound holds.
        let v = vec![1u8; 4 << 20];
        assert!((super::hooks().used)() >= v.len());
        assert!(super::peak() >= v.len());
    }
}
