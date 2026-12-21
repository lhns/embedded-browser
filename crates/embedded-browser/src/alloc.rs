//! The engine's own bytes, counted (ADR 0030): a counting allocator over the system's, the
//! hooks [`Config::heap`](crate::Config::heap) reads it by, and the board's alarm.
//!
//! Only binaries declare a global allocator (the boards, the desktop browser, `tools/measure`):
//! [`counting_allocator!`] does it and makes the hooks. The library never does, so a test crate
//! keeps its own allocator.
//!
//! Each counter is one relaxed atomic, exact across threads by construction: priced on the P4
//! and the S3 (docs/js/measured-redesign.md, "The allocator's cost").

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// What the engine reads of the board's heap: the bytes Rust allocated, as a set of `fn`
/// pointers so that [`Config`](crate::Config) stays `Copy`-cheap and needs no generics.
#[derive(Clone, Copy, Debug)]
pub struct HeapHooks {
    /// Live bytes.
    pub used: fn() -> usize,
    /// Live blocks: each costs the device allocator [`Limits::block_cost`](crate::Limits::block_cost)
    /// bytes beyond its size.
    pub blocks: fn() -> usize,
    /// Of `used`, the bytes in blocks below the board's always-internal size: the ones that sit
    /// in internal RAM, which a cut for an internal-RAM line can free.
    pub internal: fn() -> usize,
    /// Keep the peak of `used` from now on (`true`), or stop (`false`). The engine sets it around
    /// a render.
    pub track_peak: fn(bool),
    /// The most `used` reached since `track_peak(true)` (0 before).
    pub peak: fn() -> usize,
}

/// What the board's per-capability free-memory figures say (ESP-IDF's, which the count of
/// Rust's bytes cannot see: C allocations, fragmentation, internal RAM).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeapAlarm {
    /// Every capability is above its soft line.
    #[default]
    Ok,
    /// Below a soft line: growth is refused (subresource starts, prefetch, script writes) until
    /// it clears.
    Soft,
    /// PSRAM is above its free-bytes lines but its largest free block, `largest`, is below its
    /// block line: growth is refused as for `Soft`, and a paint that needs a block larger than
    /// `largest` (a strip of the cache) waits (once a cut has given back what it can). Internal
    /// RAM's block line stays `Soft`.
    Fragmented { largest: usize },
    /// Below a hard line, by `deficit` bytes of `capability`: the page is cut at the next
    /// settled reading.
    Hard {
        capability: Capability,
        deficit: usize,
    },
}

/// A memory the alarm watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// PSRAM: most of the page sits there, so a cut frees it in proportion.
    Psram,
    /// Internal RAM: the page holds only its small blocks there ([`HeapHooks::internal`]); a
    /// cut can free no more than those.
    Internal,
}

/// A global allocator that counts what `A` hands out.
pub struct CountingAlloc<A> {
    inner: A,
    used: AtomicUsize,
    blocks: AtomicUsize,
    internal: AtomicUsize,
    peak: AtomicUsize,
    tracking: AtomicBool,
    /// Blocks smaller than this are counted as internal RAM (ESP-IDF's
    /// `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL`).
    internal_below: usize,
}

impl<A> CountingAlloc<A> {
    pub const fn new(inner: A, internal_below: usize) -> Self {
        Self {
            inner,
            used: AtomicUsize::new(0),
            blocks: AtomicUsize::new(0),
            internal: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            tracking: AtomicBool::new(false),
            internal_below,
        }
    }

    pub fn used(&self) -> usize {
        self.used.load(Relaxed)
    }

    pub fn blocks(&self) -> usize {
        self.blocks.load(Relaxed)
    }

    pub fn internal(&self) -> usize {
        self.internal.load(Relaxed)
    }

    /// Start keeping the peak from the current count, or stop.
    pub fn track_peak(&self, on: bool) {
        if on {
            self.peak.store(self.used.load(Relaxed), Relaxed);
        }
        self.tracking.store(on, Relaxed);
    }

    pub fn peak(&self) -> usize {
        self.peak.load(Relaxed)
    }

    #[inline]
    fn grew(&self, by: usize) {
        let now = self.used.fetch_add(by, Relaxed) + by;
        if self.tracking.load(Relaxed) {
            self.peak.fetch_max(now, Relaxed);
        }
    }

    #[inline]
    fn added(&self, size: usize) {
        self.grew(size);
        self.blocks.fetch_add(1, Relaxed);
        if size < self.internal_below {
            self.internal.fetch_add(size, Relaxed);
        }
    }

    #[inline]
    fn removed(&self, size: usize) {
        self.used.fetch_sub(size, Relaxed);
        self.blocks.fetch_sub(1, Relaxed);
        if size < self.internal_below {
            self.internal.fetch_sub(size, Relaxed);
        }
    }
}

// SAFETY: forwards every call to `A` and only counts sizes; a failed allocation counts nothing.
unsafe impl<A: GlobalAlloc> GlobalAlloc for CountingAlloc<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { self.inner.alloc(layout) };
        if !p.is_null() {
            self.added(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as above.
        let p = unsafe { self.inner.alloc_zeroed(layout) };
        if !p.is_null() {
            self.added(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { self.inner.dealloc(p, layout) };
        self.removed(layout.size());
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as above.
        let q = unsafe { self.inner.realloc(p, layout, size) };
        // A realloc that fails keeps the old block, and counts nothing.
        if !q.is_null() {
            // The new size first: a reader never sees the block missing (a dip below the base).
            self.added(size);
            self.removed(layout.size());
        }
        q
    }
}

/// Declare `$inner` (an allocator type with a unit value, e.g. `std::alloc::System`) behind a
/// [`CountingAlloc`] as the program's global allocator, and `$hooks` as a function making the
/// [`HeapHooks`] over it. `$internal_below` is the board's always-internal block size (16 KB
/// when ESP-IDF's `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` is unset).
///
/// ```ignore
/// embedded_browser::counting_allocator!(heap_hooks, std::alloc::System, 16 << 10);
/// config.heap = Some(heap_hooks());
/// ```
#[macro_export]
macro_rules! counting_allocator {
    ($vis:vis $hooks:ident, $inner:path, $internal_below:expr) => {
        #[global_allocator]
        static COUNTING_ALLOC: $crate::alloc::CountingAlloc<$inner> =
            $crate::alloc::CountingAlloc::new($inner, $internal_below);

        /// The hooks over the counting global allocator.
        $vis fn $hooks() -> $crate::alloc::HeapHooks {
            $crate::alloc::HeapHooks {
                used: || COUNTING_ALLOC.used(),
                blocks: || COUNTING_ALLOC.blocks(),
                internal: || COUNTING_ALLOC.internal(),
                track_peak: |on| COUNTING_ALLOC.track_peak(on),
                peak: || COUNTING_ALLOC.peak(),
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use std::alloc::System;

    use super::*;

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    #[test]
    fn bytes_blocks_and_internal_bytes_follow_alloc_and_dealloc() {
        let a = CountingAlloc::new(System, 1024);
        // SAFETY: each block is freed with the layout it was allocated with.
        unsafe {
            let small = a.alloc(layout(100));
            let big = a.alloc_zeroed(layout(5000));
            assert_eq!((a.used(), a.blocks(), a.internal()), (5100, 2, 100));
            a.dealloc(small, layout(100));
            assert_eq!((a.used(), a.blocks(), a.internal()), (5000, 1, 0));
            a.dealloc(big, layout(5000));
        }
        assert_eq!((a.used(), a.blocks(), a.internal()), (0, 0, 0));
    }

    /// An allocator whose allocations and reallocations fail while `fail` is set.
    struct Flaky {
        fail: AtomicBool,
    }

    // SAFETY: forwards to `System`, or fails without touching anything.
    unsafe impl GlobalAlloc for Flaky {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            if self.fail.load(Relaxed) {
                return std::ptr::null_mut();
            }
            // SAFETY: the caller's contract.
            unsafe { System.alloc(l) }
        }

        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            // SAFETY: the caller's contract.
            unsafe { System.dealloc(p, l) }
        }

        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            if self.fail.load(Relaxed) {
                return std::ptr::null_mut();
            }
            // SAFETY: the caller's contract.
            unsafe { System.realloc(p, l, n) }
        }
    }

    #[test]
    fn a_realloc_counts_its_change_and_a_failed_one_nothing() {
        let a = CountingAlloc::new(
            Flaky {
                fail: AtomicBool::new(false),
            },
            1024,
        );
        // SAFETY: as above; the failing calls leave the block as it was.
        unsafe {
            let p = a.alloc(layout(100));
            let p = a.realloc(p, layout(100), 3000);
            assert_eq!((a.used(), a.blocks(), a.internal()), (3000, 1, 0));
            let q = a.realloc(p, layout(3000), 200);
            assert_eq!((a.used(), a.blocks(), a.internal()), (200, 1, 200));
            a.inner.fail.store(true, Relaxed);
            assert!(a.realloc(q, layout(200), 9000).is_null());
            assert!(a.alloc(layout(64)).is_null());
            assert_eq!((a.used(), a.blocks(), a.internal()), (200, 1, 200));
            a.inner.fail.store(false, Relaxed);
            a.dealloc(q, layout(200));
        }
        assert_eq!((a.used(), a.blocks()), (0, 0));
    }

    #[test]
    fn a_realloc_adds_the_new_block_before_it_drops_the_old() {
        let a = CountingAlloc::new(System, 1024);
        // SAFETY: as above.
        unsafe {
            let keep = a.alloc(layout(10_000));
            let p = a.alloc(layout(20_000));
            a.track_peak(true);
            let p = a.realloc(p, layout(20_000), 50_000);
            // Both blocks were there for a moment (as in a moving realloc): the peak shows it.
            // Dropping the old size first would show only 10_000 + 50_000.
            assert_eq!(a.peak(), 10_000 + 20_000 + 50_000);
            assert_eq!(a.used(), 10_000 + 50_000);
            a.track_peak(false);
            a.dealloc(p, layout(50_000));
            a.dealloc(keep, layout(10_000));
        }
    }

    #[test]
    fn the_peak_is_kept_only_while_tracked() {
        let a = CountingAlloc::new(System, 1024);
        // SAFETY: as above.
        unsafe {
            let keep = a.alloc(layout(10_000));
            // Not tracked: no peak.
            let t = a.alloc(layout(50_000));
            a.dealloc(t, layout(50_000));
            assert_eq!(a.peak(), 0);
            a.track_peak(true);
            assert_eq!(a.peak(), 10_000);
            let scratch = a.alloc(layout(30_000));
            a.dealloc(scratch, layout(30_000));
            a.track_peak(false);
            let after = a.alloc(layout(90_000));
            a.dealloc(after, layout(90_000));
            assert_eq!(a.peak(), 40_000, "the render's peak, not what came after");
            a.dealloc(keep, layout(10_000));
        }
    }
}
