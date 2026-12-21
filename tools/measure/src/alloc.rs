//! Counting allocator with per-category attribution.
//!
//! Attribution is by *phase*: the caller sets the current [`Cat`] around each
//! phase of work, and every allocation made meanwhile is tagged with it. The
//! tag lives in a small header in front of the block, so a free is charged
//! back to the category that allocated it, whichever phase frees it. A
//! `realloc` moves the block's bytes to the current phase's category.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering::Relaxed};

/// Heap categories reported by the tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Cat {
    /// Runtime, CLI, page source bytes: anything not tagged otherwise.
    Other = 0,
    /// HTML parse, DOM, stylesheets, Stylo, Taffy layout and Parley text layout.
    Dom = 1,
    /// Font collection and font data (the font bytes themselves are `'static`).
    Text = 2,
    /// Decoded images.
    Images = 3,
    /// Paint: scene building, rasterizer state, glyph outlines and the pixel buffer.
    Raster = 4,
    /// `heap-attr` only: the Stylo style traversal (`resolve_stylist`). Elsewhere it is `Dom`.
    Style = 5,
    /// `heap-attr` only: box construction, Parley text layout and Taffy (`resolve`).
    Layout = 6,
    /// Strip-cache band buffers (the core raises `STRIP_ALLOC` while allocating one). They
    /// are framebuffer-class memory: reported apart from the engine heap (docs/m1/heap.md).
    Strip = 7,
}

pub const CATS: [Cat; 8] = [
    Cat::Other,
    Cat::Dom,
    Cat::Text,
    Cat::Images,
    Cat::Raster,
    Cat::Style,
    Cat::Layout,
    Cat::Strip,
];
pub const N: usize = CATS.len();

impl Cat {
    pub fn name(self) -> &'static str {
        match self {
            Cat::Other => "other",
            Cat::Dom => "dom+style+layout",
            Cat::Text => "text/fonts",
            Cat::Images => "images",
            Cat::Raster => "raster",
            Cat::Style => "style",
            Cat::Layout => "layout",
            Cat::Strip => "strip cache",
        }
    }
}

static PHASE: AtomicU8 = AtomicU8::new(0);
static LIVE: [AtomicIsize; N] = [const { AtomicIsize::new(0) }; N];
static TOTAL: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
/// The peak of the live total while `track_peak` is on (the engine sets it around a render).
static TRACK: AtomicBool = AtomicBool::new(false);
static TRACKED_PEAK: AtomicIsize = AtomicIsize::new(0);
/// Per-category live bytes at the moment `PEAK` was last raised.
static AT_PEAK: [AtomicIsize; N] = [const { AtomicIsize::new(0) }; N];
/// Live block count, and its value at the peak (for estimating allocator overhead).
static BLOCKS: AtomicIsize = AtomicIsize::new(0);
static BLOCKS_AT_PEAK: AtomicIsize = AtomicIsize::new(0);
/// Peak of the live total without the strip cache (the engine heap), and the strip bytes at
/// that moment.
static ENGINE_PEAK: AtomicIsize = AtomicIsize::new(0);
/// What the live blocks would take in ESP-IDF 5.5's heap (TLSF, `tlsf_cost`), and its value
/// at the peak. The difference to `TOTAL` is the device allocator's overhead.
static DEVICE: AtomicIsize = AtomicIsize::new(0);
static DEVICE_AT_PEAK: AtomicIsize = AtomicIsize::new(0);
/// Live blocks by requested size: up to 16, 32, 64, 128, 256, 1 KiB, 4 KiB, and larger
/// (count and bytes), for where the per-block overhead comes from.
pub const SIZE_CLASSES: [usize; 7] = [16, 32, 64, 128, 256, 1024, 4096];
static HIST_N: [AtomicIsize; 8] = [const { AtomicIsize::new(0) }; 8];
static HIST_B: [AtomicIsize; 8] = [const { AtomicIsize::new(0) }; 8];
/// Allocations that would take the live total past this fail (return null), as on a
/// device whose heap is full. `isize::MAX` means no cap.
static CAP: AtomicIsize = AtomicIsize::new(isize::MAX);
/// The same for the live total without the strip cache; strip allocations are checked
/// against `CAP` only.
static ENGINE_CAP: AtomicIsize = AtomicIsize::new(isize::MAX);

/// Make allocations beyond `engine` bytes of live heap without the strip cache, or beyond
/// `total` bytes with it, fail.
pub fn set_caps(engine: isize, total: isize) {
    ENGINE_CAP.store(engine, Relaxed);
    CAP.store(total, Relaxed);
}

fn over_cap(extra: usize, strip: bool) -> bool {
    let total = TOTAL.load(Relaxed).saturating_add(extra as isize);
    let engine =
        total - LIVE[Cat::Strip as usize].load(Relaxed) - if strip { extra as isize } else { 0 };
    total > CAP.load(Relaxed) || engine > ENGINE_CAP.load(Relaxed)
}

fn strip_flag() -> bool {
    embedded_browser::instrument::STRIP_ALLOC.load(Relaxed)
}

/// The bytes a block of `size` takes in ESP-IDF 5.5's default heap on a 32-bit target (TLSF,
/// no poisoning; espressif/tlsf at 2867f68, a PSRAM pool over 256 KB): the request rounded up
/// to 4 and to TLSF's 12-byte minimum block, plus the 4-byte size field each used block keeps
/// (`block_header_overhead`). Rust's allocator on `espidf` calls `malloc` for alignments up to
/// 4: TLSF's `mapping_search` then rounds a request of 128 B or more up to its second-level
/// class (a 32nd of its power of two) and the block keeps that size. Larger alignments go to
/// `posix_memalign`, which trims the block back to the request. It searches for a free block of
/// the request plus the alignment, and the gap it leaves in front (up to the alignment: 16 B for
/// 8, up to 4 KiB for a 4 KiB page) goes back to the free lists; only smaller blocks can fill
/// it. That fragmentation is not counted here (docs/js/compact-arenas.md, device replay).
pub fn tlsf_cost(size: usize, align: usize) -> usize {
    let adjust = size.div_ceil(4).max(3) * 4;
    let adjust = if align <= 4 && adjust >= 128 {
        let round = 1usize << (usize::BITS - 1 - adjust.leading_zeros() - 5);
        adjust.div_ceil(round) * round
    } else {
        adjust
    };
    adjust + 4
}

fn class(size: usize) -> usize {
    SIZE_CLASSES
        .iter()
        .position(|&c| size <= c)
        .unwrap_or(SIZE_CLASSES.len())
}

fn track(size: usize, align: usize, sign: isize) {
    DEVICE.fetch_add(sign * tlsf_cost(size, align) as isize, Relaxed);
    let c = class(size);
    HIST_N[c].fetch_add(sign, Relaxed);
    HIST_B[c].fetch_add(sign * size as isize, Relaxed);
}

/// Header size in front of each block: enough for the tag and the block's alignment.
fn header(align: usize) -> usize {
    align.max(16)
}

pub struct Counting;

impl Counting {
    fn charge(cat: u8, delta: isize) {
        LIVE[cat as usize].fetch_add(delta, Relaxed);
        let total = TOTAL.fetch_add(delta, Relaxed) + delta;
        if TRACK.load(Relaxed) && total > TRACKED_PEAK.load(Relaxed) {
            TRACKED_PEAK.store(total, Relaxed);
        }
        // Single engine thread: a plain compare is good enough for the peak snapshot.
        let engine = total - LIVE[Cat::Strip as usize].load(Relaxed);
        if engine > ENGINE_PEAK.load(Relaxed) {
            ENGINE_PEAK.store(engine, Relaxed);
        }
        if total > PEAK.load(Relaxed) {
            PEAK.store(total, Relaxed);
            BLOCKS_AT_PEAK.store(BLOCKS.load(Relaxed), Relaxed);
            DEVICE_AT_PEAK.store(DEVICE.load(Relaxed), Relaxed);
            for (i, live) in LIVE.iter().enumerate() {
                AT_PEAK[i].store(live.load(Relaxed), Relaxed);
            }
            #[cfg(feature = "ha-fit-code-census")]
            body::at_peak_update();
        }
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let strip = strip_flag();
        if over_cap(layout.size(), strip) {
            return std::ptr::null_mut();
        }
        let h = header(layout.align());
        let Ok(outer) = Layout::from_size_align(layout.size() + h, layout.align().max(16)) else {
            return std::ptr::null_mut();
        };
        // SAFETY: outer has non-zero size.
        let base = unsafe { System.alloc(outer) };
        if base.is_null() {
            return base;
        }
        let cat = if strip {
            Cat::Strip as u8
        } else {
            PHASE.load(Relaxed)
        };
        // SAFETY: base..base+h is ours; the tag sits in the byte just before the user block.
        unsafe {
            let user = base.add(h);
            *user.sub(1) = cat;
            BLOCKS.fetch_add(1, Relaxed);
            trace::record(b'a', user as usize, layout.size(), layout.align(), 0);
            track(layout.size(), layout.align(), 1);
            Self::charge(cat, layout.size() as isize);
            user
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let h = header(layout.align());
        // SAFETY: ptr came from `alloc`/`realloc` above with the same layout.
        unsafe {
            let cat = *ptr.sub(1);
            BLOCKS.fetch_sub(1, Relaxed);
            trace::record(b'f', ptr as usize, layout.size(), layout.align(), 0);
            track(layout.size(), layout.align(), -1);
            Self::charge(cat, -(layout.size() as isize));
            let outer =
                Layout::from_size_align_unchecked(layout.size() + h, layout.align().max(16));
            System.dealloc(ptr.sub(h), outer);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > layout.size() && over_cap(new_size - layout.size(), false) {
            return std::ptr::null_mut();
        }
        let h = header(layout.align());
        // SAFETY: as in dealloc; the header is moved along with the block by System.realloc.
        unsafe {
            let old_cat = *ptr.sub(1);
            let outer =
                Layout::from_size_align_unchecked(layout.size() + h, layout.align().max(16));
            let base = System.realloc(ptr.sub(h), outer, new_size + h);
            if base.is_null() {
                return base;
            }
            let user = base.add(h);
            let cat = PHASE.load(Relaxed);
            *user.sub(1) = cat;
            trace::record(b'r', ptr as usize, new_size, layout.align(), user as usize);
            track(layout.size(), layout.align(), -1);
            track(new_size, layout.align(), 1);
            Self::charge(old_cat, -(layout.size() as isize));
            Self::charge(cat, new_size as isize);
            user
        }
    }
}

/// `ha-fit` with `HA_FIT_ALLOC_TRACE=<file>`: every block taken or returned between
/// [`trace_start`] and [`trace_end`] is appended to the file, so the run can be replayed
/// through the device's own allocator (ESP-IDF's TLSF). Records are 17 bytes, little-endian:
/// an op byte (`a` alloc, `f` free, `r` realloc, `m` the heap at rest), then the pointer, the
/// size, the alignment and, for `r`, the new pointer, each as `u32`.
#[cfg_attr(not(feature = "ha-fit"), allow(dead_code))]
pub mod trace {
    use std::fs::File;
    use std::io::Write;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    static ON: AtomicBool = AtomicBool::new(false);
    static BUSY: AtomicBool = AtomicBool::new(false);
    static OUT: Mutex<Option<File>> = Mutex::new(None);
    const CAP: usize = 1 << 20;
    static mut BUF: [u8; CAP] = [0; CAP];
    static mut LEN: usize = 0;

    /// Start recording if `HA_FIT_ALLOC_TRACE` names a file.
    pub fn start() {
        let Some(path) = std::env::var_os("HA_FIT_ALLOC_TRACE") else {
            return;
        };
        *OUT.lock().unwrap() = Some(File::create(path).expect("trace file"));
        ON.store(true, Relaxed);
    }

    /// Mark the heap at rest.
    pub fn mark() {
        record(b'm', 0, 0, 0, 0);
    }

    /// Stop recording and flush.
    pub fn end() {
        if !ON.swap(false, Relaxed) {
            return;
        }
        flush();
        *OUT.lock().unwrap() = None;
    }

    #[allow(static_mut_refs)]
    fn flush() {
        // SAFETY: single engine thread; BUSY keeps the allocator from recording meanwhile.
        unsafe {
            if let Some(f) = OUT.lock().unwrap().as_mut() {
                let _ = f.write_all(&BUF[..LEN]);
            }
            LEN = 0;
        }
    }

    #[allow(static_mut_refs)]
    pub(super) fn record(op: u8, ptr: usize, size: usize, align: usize, new: usize) {
        if !ON.load(Relaxed) || BUSY.swap(true, Relaxed) {
            return;
        }
        // SAFETY: as in `flush`.
        unsafe {
            if LEN + 17 > CAP {
                flush();
            }
            BUF[LEN] = op;
            for (i, v) in [ptr, size, align, new].into_iter().enumerate() {
                BUF[LEN + 1 + 4 * i..LEN + 5 + 4 * i].copy_from_slice(&(v as u32).to_le_bytes());
            }
            LEN += 17;
        }
        BUSY.store(false, Relaxed);
    }
}

/// The live bytes now, strip cache included: the engine's reading (`Config::heap`, ADR 0030) as
/// `heap-cap` and `ha-fit` run the page.
pub fn used() -> usize {
    TOTAL.load(Relaxed).max(0) as usize
}

/// The live blocks now.
pub fn blocks() -> usize {
    BLOCKS.load(Relaxed).max(0) as usize
}

/// The host has no internal RAM: nothing counts as such.
fn internal() -> usize {
    0
}

fn track_peak(on: bool) {
    if on {
        TRACKED_PEAK.store(TOTAL.load(Relaxed), Relaxed);
    }
    TRACK.store(on, Relaxed);
}

fn tracked_peak() -> usize {
    TRACKED_PEAK.load(Relaxed).max(0) as usize
}

/// The engine's hooks over this allocator.
pub fn hooks() -> embedded_browser::alloc::HeapHooks {
    embedded_browser::alloc::HeapHooks {
        used,
        blocks,
        internal,
        track_peak,
        peak: tracked_peak,
    }
}

/// Set the current phase; returns the previous one.
pub fn set_phase(cat: Cat) -> Cat {
    CATS[PHASE.swap(cat as u8, Relaxed) as usize]
}

/// Run `f` with allocations tagged as `cat`.
pub fn in_phase<R>(cat: Cat, f: impl FnOnce() -> R) -> R {
    let prev = set_phase(cat);
    let r = f();
    set_phase(prev);
    r
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Snapshot {
    pub live: [isize; N],
    pub total: isize,
    pub peak: isize,
    /// Peak of the live total without the strip cache.
    pub engine_peak: isize,
    pub at_peak: [isize; N],
    pub blocks_at_peak: isize,
    /// Live blocks now (`ha-fit`).
    #[cfg_attr(not(feature = "ha-fit"), allow(dead_code))]
    pub blocks: isize,
    /// The live blocks' cost in the device heap (`tlsf_cost`), now and at the peak (`ha-fit`).
    #[cfg_attr(not(feature = "ha-fit"), allow(dead_code))]
    pub device: isize,
    #[cfg_attr(not(feature = "ha-fit"), allow(dead_code))]
    pub device_at_peak: isize,
    /// Live blocks by `SIZE_CLASSES` (and larger): count and requested bytes (`ha-fit`).
    #[cfg_attr(not(feature = "ha-fit"), allow(dead_code))]
    pub hist: [(isize, isize); 8],
}

impl Snapshot {
    /// The same, with an earlier peak (taken before `reset_peak`) folded in.
    pub fn with_peak(self, earlier: isize) -> Self {
        Self {
            peak: self.peak.max(earlier),
            engine_peak: self.engine_peak.max(earlier),
            ..self
        }
    }
}

pub fn snapshot() -> Snapshot {
    let mut s = Snapshot {
        total: TOTAL.load(Relaxed),
        peak: PEAK.load(Relaxed),
        engine_peak: ENGINE_PEAK.load(Relaxed),
        blocks_at_peak: BLOCKS_AT_PEAK.load(Relaxed),
        blocks: BLOCKS.load(Relaxed),
        device: DEVICE.load(Relaxed),
        device_at_peak: DEVICE_AT_PEAK.load(Relaxed),
        ..Default::default()
    };
    for (i, h) in s.hist.iter_mut().enumerate() {
        *h = (HIST_N[i].load(Relaxed), HIST_B[i].load(Relaxed));
    }
    for i in 0..N {
        s.live[i] = LIVE[i].load(Relaxed);
        s.at_peak[i] = AT_PEAK[i].load(Relaxed);
    }
    s
}

/// The runtime's resident lazy body bytes at the allocator's peak instant: the counter is read
/// where the peak is set (`ha-fit-code-census`).
#[cfg(feature = "ha-fit-code-census")]
pub mod body {
    use std::sync::atomic::{AtomicI64, AtomicPtr, Ordering::Relaxed};

    static PTR: AtomicPtr<i64> = AtomicPtr::new(std::ptr::null_mut());
    static AT_PEAK: AtomicI64 = AtomicI64::new(-1);

    /// Watches the counter at `p` (null: none; call before the runtime is dropped).
    pub fn watch(p: *const i64) {
        PTR.store(p.cast_mut(), Relaxed);
    }

    pub(super) fn at_peak_update() {
        let p = PTR.load(Relaxed);
        if !p.is_null() {
            // SAFETY: the engine thread owns the runtime; `watch(null)` precedes its drop.
            AT_PEAK.store(unsafe { *p }, Relaxed);
        }
    }

    /// The body bytes when the peak was last raised (-1: never watched).
    pub fn at_peak() -> i64 {
        AT_PEAK.load(Relaxed)
    }
}

/// The peak live total so far (cheap: one load).
#[cfg(feature = "ha-fit-code-census")]
pub fn peak_now() -> isize {
    PEAK.load(Relaxed)
}

/// Restart peak tracking from the current live total.
pub fn reset_peak() {
    PEAK.store(TOTAL.load(Relaxed), Relaxed);
    ENGINE_PEAK.store(
        TOTAL.load(Relaxed) - LIVE[Cat::Strip as usize].load(Relaxed),
        Relaxed,
    );
    BLOCKS_AT_PEAK.store(BLOCKS.load(Relaxed), Relaxed);
    DEVICE_AT_PEAK.store(DEVICE.load(Relaxed), Relaxed);
    for i in 0..N {
        AT_PEAK[i].store(LIVE[i].load(Relaxed), Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::tlsf_cost;

    #[test]
    fn tlsf_rounds_malloc_requests_to_its_classes() {
        assert_eq!(tlsf_cost(1, 1), 16);
        assert_eq!(tlsf_cost(100, 4), 104);
        // 4104 B: the class of 4096..8192 is 128 B wide.
        assert_eq!(tlsf_cost(4104, 4), 4224 + 4);
        // posix_memalign trims back to the request.
        assert_eq!(tlsf_cost(4104, 8), 4104 + 4);
    }
}
