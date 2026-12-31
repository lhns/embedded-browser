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
    /// What the device allocator adds to the live blocks beyond their sizes, in bytes: the sum
    /// of the board's per-block cost function ([`tlsf_overhead`]; [`no_overhead`] on a host).
    pub overhead: fn() -> usize,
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

/// The per-block cost of an allocator that adds nothing (a host's).
pub fn no_overhead(_: usize, _: usize) -> usize {
    0
}

/// What ESP-IDF's TLSF takes per block beyond the request, before [`TLSF_SLACK`].
///
/// ESP-IDF 5.5's default heap on a 32-bit target (TLSF, no poisoning; espressif/tlsf at
/// 2867f68, a PSRAM pool over 256 KB): the request rounded up to 4 and to TLSF's 12-byte
/// minimum block, plus the 4-byte size field each used block keeps (`block_header_overhead`).
/// Rust's allocator on `espidf` calls `malloc` for alignments up to 4: TLSF's `mapping_search`
/// then rounds a request of 128 B or more up to its second-level class (a 32nd of its power of
/// two) and the block keeps that size. Larger alignments go to `posix_memalign`, which trims
/// the block back to the request. It searches for a free block of the request plus the
/// alignment, and the gap it leaves in front (up to the alignment: 16 B for 8, up to 4 KiB for
/// a 4 KiB page) goes back to the free lists; only smaller blocks can fill it. That
/// fragmentation is not counted here (docs/js/compact-arenas.md, device replay).
pub fn tlsf_block_overhead(size: usize, align: usize) -> usize {
    let adjust = size.div_ceil(4).max(3) * 4;
    let adjust = if align <= 4 && adjust >= 128 {
        let round = 1usize << (usize::BITS - 1 - adjust.leading_zeros() - 5);
        adjust.div_ceil(round) * round
    } else {
        adjust
    };
    adjust + 4 - size
}

/// Bytes a block more than [`tlsf_block_overhead`]: the gap between the model and a replay
/// through ESP-IDF's TLSF at rest (0.35 MB against the model's 0.29 over 54 216 blocks on Home
/// Assistant).
pub const TLSF_SLACK: usize = 2;

/// The per-block cost on ESP-IDF's heap: the TLSF model plus [`TLSF_SLACK`]. Pass it to
/// [`counting_allocator!`] on the ESP boards.
pub fn tlsf_overhead(size: usize, align: usize) -> usize {
    tlsf_block_overhead(size, align) + TLSF_SLACK
}

/// A global allocator that counts what `A` hands out.
pub struct CountingAlloc<A> {
    inner: A,
    used: AtomicUsize,
    overhead: AtomicUsize,
    internal: AtomicUsize,
    peak: AtomicUsize,
    tracking: AtomicBool,
    /// Blocks smaller than this are counted as internal RAM (ESP-IDF's
    /// `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL`).
    internal_below: usize,
    /// Bytes the device allocator adds to a block of this size and alignment.
    block_overhead: fn(usize, usize) -> usize,
}

impl<A> CountingAlloc<A> {
    pub const fn new(inner: A, internal_below: usize, overhead: fn(usize, usize) -> usize) -> Self {
        Self {
            inner,
            used: AtomicUsize::new(0),
            overhead: AtomicUsize::new(0),
            internal: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            tracking: AtomicBool::new(false),
            internal_below,
            block_overhead: overhead,
        }
    }

    pub fn used(&self) -> usize {
        self.used.load(Relaxed)
    }

    pub fn overhead(&self) -> usize {
        self.overhead.load(Relaxed)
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
    fn added(&self, size: usize, align: usize) {
        self.grew(size);
        self.overhead
            .fetch_add((self.block_overhead)(size, align), Relaxed);
        if size < self.internal_below {
            self.internal.fetch_add(size, Relaxed);
        }
    }

    #[inline]
    fn removed(&self, size: usize, align: usize) {
        self.used.fetch_sub(size, Relaxed);
        self.overhead
            .fetch_sub((self.block_overhead)(size, align), Relaxed);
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
            self.added(layout.size(), layout.align());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as above.
        let p = unsafe { self.inner.alloc_zeroed(layout) };
        if !p.is_null() {
            self.added(layout.size(), layout.align());
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { self.inner.dealloc(p, layout) };
        self.removed(layout.size(), layout.align());
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as above.
        let q = unsafe { self.inner.realloc(p, layout, size) };
        // A realloc that fails keeps the old block, and counts nothing.
        if !q.is_null() {
            // The new size first: a reader never sees the block missing (a dip below the base).
            self.added(size, layout.align());
            self.removed(layout.size(), layout.align());
        }
        q
    }
}

/// Declare `$inner` (an allocator type with a unit value, e.g. `std::alloc::System`) behind a
/// [`CountingAlloc`] as the program's global allocator, and `$hooks` as a function making the
/// [`HeapHooks`] over it. `$internal_below` is the board's always-internal block size (16 KB
/// when ESP-IDF's `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` is unset); `$overhead` is the device
/// allocator's per-block cost, `fn(size, align) -> bytes` ([`tlsf_overhead`] on ESP-IDF,
/// [`no_overhead`] on a host).
///
/// ```ignore
/// embedded_browser::counting_allocator!(
///     heap_hooks,
///     std::alloc::System,
///     16 << 10,
///     embedded_browser::alloc::no_overhead
/// );
/// config.heap = Some(heap_hooks());
/// ```
#[macro_export]
macro_rules! counting_allocator {
    ($vis:vis $hooks:ident, $inner:path, $internal_below:expr, $overhead:expr) => {
        #[global_allocator]
        static COUNTING_ALLOC: $crate::alloc::CountingAlloc<$inner> =
            $crate::alloc::CountingAlloc::new($inner, $internal_below, $overhead);

        /// The hooks over the counting global allocator.
        $vis fn $hooks() -> $crate::alloc::HeapHooks {
            $crate::alloc::HeapHooks {
                used: || COUNTING_ALLOC.used(),
                overhead: || COUNTING_ALLOC.overhead(),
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

    /// A tenth of the block, so that blocks of different sizes cost differently.
    fn tenth(size: usize, _: usize) -> usize {
        size / 10
    }

    #[test]
    fn bytes_overhead_and_internal_bytes_follow_alloc_and_dealloc() {
        let a = CountingAlloc::new(System, 1024, tenth);
        // SAFETY: each block is freed with the layout it was allocated with.
        unsafe {
            let small = a.alloc(layout(100));
            let big = a.alloc_zeroed(layout(5000));
            assert_eq!((a.used(), a.overhead(), a.internal()), (5100, 510, 100));
            a.dealloc(small, layout(100));
            assert_eq!((a.used(), a.overhead(), a.internal()), (5000, 500, 0));
            a.dealloc(big, layout(5000));
        }
        assert_eq!((a.used(), a.overhead(), a.internal()), (0, 0, 0));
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
            tenth,
        );
        // SAFETY: as above; the failing calls leave the block as it was.
        unsafe {
            let p = a.alloc(layout(100));
            let p = a.realloc(p, layout(100), 3000);
            assert_eq!((a.used(), a.overhead(), a.internal()), (3000, 300, 0));
            let q = a.realloc(p, layout(3000), 200);
            assert_eq!((a.used(), a.overhead(), a.internal()), (200, 20, 200));
            a.inner.fail.store(true, Relaxed);
            assert!(a.realloc(q, layout(200), 9000).is_null());
            assert!(a.alloc(layout(64)).is_null());
            assert_eq!((a.used(), a.overhead(), a.internal()), (200, 20, 200));
            a.inner.fail.store(false, Relaxed);
            a.dealloc(q, layout(200));
        }
        assert_eq!((a.used(), a.overhead()), (0, 0));
    }

    #[test]
    fn a_realloc_adds_the_new_block_before_it_drops_the_old() {
        // The order the cost function is asked in: the new block's, then the old one's.
        static ASKED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
        fn recording(size: usize, _: usize) -> usize {
            ASKED.lock().unwrap().push(size);
            0
        }
        let a = CountingAlloc::new(System, 1024, recording);
        // SAFETY: as above.
        unsafe {
            let keep = a.alloc(layout(10_000));
            let p = a.alloc(layout(20_000));
            a.track_peak(true);
            ASKED.lock().unwrap().clear();
            let p = a.realloc(p, layout(20_000), 50_000);
            assert_eq!(*ASKED.lock().unwrap(), [50_000, 20_000]);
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
    fn tlsf_overhead_rounds_malloc_requests_to_its_classes() {
        let slack = TLSF_SLACK;
        // Rounded to the 12-byte minimum, plus the 4-byte header.
        assert_eq!(tlsf_overhead(1, 1), 15 + slack);
        assert_eq!(tlsf_overhead(100, 4), 4 + slack);
        // 4104 B: the class of 4096..8192 is 128 B wide.
        assert_eq!(tlsf_overhead(4104, 4), 4224 + 4 - 4104 + slack);
        // posix_memalign trims back to the request.
        assert_eq!(tlsf_overhead(4104, 8), 4 + slack);
        // 2 MiB + 1: rounded up to 4, then to the 64 KiB class.
        assert_eq!(
            tlsf_overhead((2 << 20) + 1, 1),
            (2 << 20) + (64 << 10) + 4 - ((2 << 20) + 1) + slack
        );
        assert_eq!(tlsf_block_overhead(100, 4) + slack, tlsf_overhead(100, 4));
    }

    #[test]
    fn the_peak_is_kept_only_while_tracked() {
        let a = CountingAlloc::new(System, 1024, no_overhead);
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
