//! Heap accounting over the allocator QuickJS actually calls.

use std::cell::Cell;
use std::rc::Rc;

use embedded_browser::JsMeter;
use rquickjs::allocator::{Allocator, RustAllocator};
use rquickjs::qjs;

/// Current and peak live bytes: the same per-block accounting QuickJS uses (usable size plus
/// 8 bytes), but over the real allocator, so its arena pages count in full.
///
/// With a [`JsMeter`] (the core's shared budget, docs/js/j2-design.md section 4) the bytes go
/// into the meter too, and a block that would pass the meter's limit is refused: QuickJS
/// reports that as out of memory.
///
/// QuickJS collects only when an object allocation passes its GC threshold, which it sets to
/// 1.5 times the live heap after each collection, and never because an allocation failed.
/// Under the meter that threshold can lie past the limit, and garbage would then cost an
/// out-of-memory error. So a metered counter paces the collector: after each block it keeps
/// the threshold at most three quarters of the way from the live heap (as of QuickJS's last
/// collection) to the limit, and at least a sixteenth of the limit below it, but at least a
/// 64th of the limit past the live heap, so a mostly live heap is not collected at every
/// object; it follows the limit as the core moves it. A refused block makes the next object
/// allocation collect.
pub struct Counter {
    cur: Cell<usize>,
    peak: Cell<usize>,
    meter: Option<JsMeter>,
    /// The runtime, once made (pacing starts then).
    rt: Cell<*mut qjs::JSRuntime>,
    /// The threshold QuickJS chose at its last collection, and the one set here.
    chosen: Cell<usize>,
    set: Cell<usize>,
    /// Collections seen: QuickJS's resets of the threshold.
    gcs: Cell<usize>,
    /// Bytes charged that QuickJS did not allocate (lazy scripts' blobs, arena pages not
    /// handed out yet): they fill the meter but not QuickJS's own count, which the threshold
    /// is in.
    external: Cell<usize>,
    /// Collections while the pacer held the threshold below QuickJS's choice, and blocks the
    /// meter refused (measurement: whether pacing ran).
    paced: Cell<u64>,
    refusals: Cell<u64>,
    /// The runtime's arena pages (`js-compact-arena`).
    #[cfg(feature = "js-compact-arena")]
    pool: std::cell::RefCell<pages::Pool>,
}

impl Default for Counter {
    fn default() -> Self {
        Self {
            cur: Cell::new(0),
            peak: Cell::new(0),
            meter: None,
            rt: Cell::new(std::ptr::null_mut()),
            chosen: Cell::new(0),
            set: Cell::new(0),
            gcs: Cell::new(0),
            external: Cell::new(0),
            paced: Cell::new(0),
            refusals: Cell::new(0),
            #[cfg(feature = "js-compact-arena")]
            pool: Default::default(),
        }
    }
}

impl Counter {
    /// Start pacing the collector of `rt`, which allocates through this counter.
    pub(crate) fn set_runtime(&self, rt: *mut qjs::JSRuntime) {
        self.rt.set(rt);
        self.pace();
    }

    /// Arena pages the runtime holds (`js-compact-arena`).
    #[cfg(feature = "js-compact-arena")]
    pub(crate) fn arena_pages(&self) -> usize {
        self.pool.borrow().pages()
    }

    /// Collections seen since the runtime was made.
    pub fn gc_count(&self) -> usize {
        self.gcs.get()
    }

    /// Collections while the pacer held the threshold below QuickJS's choice, and blocks the
    /// meter refused, since the runtime was made.
    pub fn pacing(&self) -> (u64, u64) {
        (self.paced.get(), self.refusals.get())
    }

    fn pace(&self) {
        let (Some(m), rt) = (&self.meter, self.rt.get()) else {
            return;
        };
        if rt.is_null() {
            return;
        }
        // SAFETY: the runtime is alive while it allocates through this counter; these only
        // read and write its threshold field.
        let t = unsafe { qjs::JS_GetGCThreshold(rt) } as usize;
        if t == 0 {
            // A collection is due at the next object (a block was refused).
            return;
        }
        if t != self.set.get() {
            let before = self.chosen.replace(t);
            if self.set.get() != 0 {
                self.gcs.set(self.gcs.get() + 1);
                if self.set.get() < before {
                    self.paced.set(self.paced.get() + 1);
                }
            }
        }
        let (chosen, limit) = (self.chosen.get(), m.limit());
        let next = if limit == usize::MAX {
            chosen
        } else {
            // The limit as QuickJS's own count sees it.
            let limit = limit.saturating_sub(self.external.get());
            // Three quarters of the way from the live heap to the limit, and never closer
            // than a sixteenth of the limit to it (QuickJS checks only at object allocations,
            // and a few strings can take the last quarter of a small gap).
            let live = chosen / 3 * 2;
            let margin = (limit / 16).max(32 << 10);
            // At least a 64th of the limit past the live heap, so a heap that is mostly live
            // is not collected at every object near the limit.
            let floor = live + (limit / 64).max(16 << 10);
            chosen
                .min(live + limit.saturating_sub(live) / 4 * 3)
                .min(limit.saturating_sub(margin))
                .max(floor)
        };
        if next != t {
            unsafe { qjs::JS_SetGCThreshold(rt, next as _) };
        }
        self.set.set(next);
    }

    pub fn metered(meter: JsMeter) -> Self {
        Self {
            meter: Some(meter),
            ..Self::default()
        }
    }
    /// Whether `n` more bytes may be taken.
    fn admits(&self, n: usize) -> bool {
        let ok = self.meter.as_ref().is_none_or(|m| m.fits(n));
        let rt = self.rt.get();
        if !ok {
            self.refusals.set(self.refusals.get() + 1);
        }
        if !ok && !rt.is_null() {
            // SAFETY: as in `pace`.
            unsafe { qjs::JS_SetGCThreshold(rt, 0) };
        }
        ok
    }
    fn add(&self, n: usize) {
        let c = self.cur.get() + n;
        self.cur.set(c);
        if c > self.peak.get() {
            self.peak.set(c);
        }
        if let Some(m) = &self.meter {
            m.add(n);
            self.pace();
        }
    }
    fn sub(&self, n: usize) {
        self.cur.set(self.cur.get() - n);
        if let Some(m) = &self.meter {
            m.sub(n);
        }
    }
    /// Counts `n` bytes held for QuickJS outside its heap (a lazy script's blob in RAM) as
    /// heap, if the meter admits them.
    #[cfg(feature = "js-lazy-functions")]
    pub(crate) fn charge(&self, n: usize) -> bool {
        if !self.admits(n) {
            return false;
        }
        self.add(n);
        self.external.set(self.external.get() + n);
        self.pace();
        true
    }
    #[cfg(feature = "js-lazy-functions")]
    pub(crate) fn discharge(&self, n: usize) {
        self.sub(n);
        self.external.set(self.external.get() - n);
    }
    pub fn current(&self) -> usize {
        self.cur.get()
    }
    pub fn peak(&self) -> usize {
        self.peak.get()
    }
    pub fn reset_peak(&self) {
        self.peak.set(self.cur.get());
    }
}

const OVERHEAD: usize = 8;

/// Measurement, host builds only: with `EB_ALLOC_TRACE=<file>` every block QuickJS takes from or
/// returns to this allocator is appended to the file, so a replay can charge the same sequence
/// to another allocator (docs/js/ha-stock-real-host.md, allocator section). Records are
/// little-endian: an op byte (`a` alloc, `c` calloc, `f` free, `r` realloc, `m` mark), then the
/// pointer and the requested size as `usize`, and for `r` the new pointer. The first byte of the
/// file is `size_of::<usize>()`.
#[cfg(not(target_os = "espidf"))]
pub(crate) mod trace {
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::sync::Mutex;
    use std::sync::OnceLock;

    static OUT: OnceLock<Option<Mutex<BufWriter<File>>>> = OnceLock::new();

    fn out() -> Option<&'static Mutex<BufWriter<File>>> {
        OUT.get_or_init(|| {
            let path = std::env::var_os("EB_ALLOC_TRACE")?;
            let mut w = BufWriter::with_capacity(1 << 20, File::create(path).ok()?);
            w.write_all(&[size_of::<usize>() as u8]).ok()?;
            Some(Mutex::new(w))
        })
        .as_ref()
    }

    pub(crate) fn record(op: u8, ptr: *mut u8, size: usize, new: Option<*mut u8>) {
        let Some(m) = out() else { return };
        let Ok(mut w) = m.lock() else { return };
        let _ = w.write_all(&[op]);
        let _ = w.write_all(&(ptr as usize).to_le_bytes());
        let _ = w.write_all(&size.to_le_bytes());
        if let Some(n) = new {
            let _ = w.write_all(&(n as usize).to_le_bytes());
        }
    }

    /// A point the replay reports at (the heap at rest), flushed so a killed run keeps it.
    pub(crate) fn mark() {
        record(b'm', std::ptr::null_mut(), 0, None);
        if let Some(Ok(mut w)) = out().map(Mutex::lock) {
            let _ = w.flush();
        }
    }
}

#[cfg(target_os = "espidf")]
mod trace {
    #[inline(always)]
    pub(crate) fn record(_: u8, _: *mut u8, _: usize, _: Option<*mut u8>) {}
}

pub struct CountingAllocator(pub Rc<Counter>);

// SAFETY: every call is forwarded to RustAllocator, which upholds the trait's contract; we only
// read sizes of blocks it returned.
unsafe impl Allocator for CountingAllocator {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        if !self.0.admits(size + OVERHEAD) {
            return std::ptr::null_mut();
        }
        let p = RustAllocator.alloc(size);
        if !p.is_null() {
            trace::record(b'a', p, size, None);
            self.0
                .add(unsafe { RustAllocator::usable_size(p) } + OVERHEAD);
        }
        p
    }
    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        if !self.0.admits(count.saturating_mul(size) + OVERHEAD) {
            return std::ptr::null_mut();
        }
        let p = RustAllocator.calloc(count, size);
        if !p.is_null() {
            trace::record(b'c', p, count * size, None);
            self.0
                .add(unsafe { RustAllocator::usable_size(p) } + OVERHEAD);
        }
        p
    }
    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        unsafe {
            trace::record(b'f', ptr, 0, None);
            self.0.sub(RustAllocator::usable_size(ptr) + OVERHEAD);
            RustAllocator.dealloc(ptr);
        }
    }
    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        unsafe {
            let old = if ptr.is_null() {
                0
            } else {
                RustAllocator::usable_size(ptr) + OVERHEAD
            };
            if !self.0.admits((new_size + OVERHEAD).saturating_sub(old)) {
                return std::ptr::null_mut();
            }
            let p = RustAllocator.realloc(ptr, new_size);
            if !p.is_null() {
                trace::record(b'r', ptr, new_size, Some(p));
                self.0.sub(old);
                self.0.add(RustAllocator::usable_size(p) + OVERHEAD);
            }
            p
        }
    }
    unsafe fn usable_size(ptr: *mut u8) -> usize {
        unsafe { RustAllocator::usable_size(ptr) }
    }
}

/// Arena pages for our QuickJS fork's compact arenas (`QJS_COMPACT_ARENA`, ADR 0022): blocks up
/// to 512 bytes live in 4 KiB pages aligned to 4 KiB, without a header each. QuickJS takes its
/// page functions from the creating thread when a runtime is made, so [`PageDefaults`] is held
/// around `Runtime::new_with_alloc`.
///
/// The pages are carved from chunks of [`CHUNK_PAGES`] pages, each one allocation aligned to
/// 4 KiB. ESP-IDF's TLSF serves an aligned request by finding a free block of the size plus the
/// alignment and giving the gap in front back to its free lists: page by page, that left a
/// 4 KiB hole next to every page, which only blocks of 4 KiB or less could fill (replayed
/// through ESP-IDF's TLSF, Home Assistant's heap needed 39.4 MB of address space for 26.9 MB
/// in use). A chunk has one such gap, which other blocks reuse. The meter counts a chunk whole
/// (its free pages too) while any of its pages is in use, and the collector's pacer counts the
/// free pages as outside QuickJS's own heap, like a lazy script's blob.
#[cfg(feature = "js-compact-arena")]
pub(crate) mod pages {
    use super::{Counter, OVERHEAD, trace};
    use std::alloc::{Layout, alloc, dealloc};
    use std::ffi::c_void;
    use std::rc::Rc;

    const PAGE: usize = 4096;
    /// 16 KiB. In the TLSF replay of Home Assistant, chunks of 4 to 16 pages needed the same
    /// address space within 0.25 MB, and 4 kept no free pages. Free pages of a chunk that is still
    /// in use are lost to large blocks: with 16 pages a heap of cyclic garbage and 4 KiB strings
    /// ran out of memory, and with 8 small pages (the J2 corpus) ended up to 120 KB larger.
    pub(crate) const CHUNK_PAGES: usize = 4;

    #[repr(C)]
    struct JSArenaPageFunctions {
        page_alloc: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
        page_free: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
    }

    unsafe extern "C" {
        fn JS_SetArenaPageDefaults(pf: *const JSArenaPageFunctions, opaque: *mut c_void);
    }

    /// A chunk: `pages` pages from `base`, a bit per page in use.
    struct Chunk {
        base: *mut u8,
        pages: usize,
        used: u32,
    }

    impl Chunk {
        fn layout(&self) -> Layout {
            Layout::from_size_align(self.pages * PAGE, PAGE).expect("chunk layout")
        }
        fn full(&self) -> bool {
            self.used.count_ones() as usize == self.pages
        }
        fn holds(&self, p: *mut u8) -> bool {
            (p as usize).wrapping_sub(self.base as usize) < self.pages * PAGE
        }
    }

    /// The chunks of one runtime.
    #[derive(Default)]
    pub(crate) struct Pool {
        chunks: Vec<Chunk>,
    }

    impl Pool {
        /// Pages in use.
        pub(crate) fn pages(&self) -> usize {
            self.chunks
                .iter()
                .map(|c| c.used.count_ones() as usize)
                .sum()
        }
    }

    /// A new chunk of `pages` pages, if the meter admits it.
    fn new_chunk(counter: &Counter, pages: usize) -> Option<Chunk> {
        let bytes = pages * PAGE;
        if !counter.admits(bytes + OVERHEAD) {
            return None;
        }
        let layout = Layout::from_size_align(bytes, PAGE).expect("chunk layout");
        // SAFETY: a non-zero size.
        let base = unsafe { alloc(layout) };
        if base.is_null() {
            return None;
        }
        trace::record(b'a', base, bytes, None);
        counter.external.set(counter.external.get() + bytes);
        counter.add(bytes + OVERHEAD);
        Some(Chunk {
            base,
            pages,
            used: 0,
        })
    }

    unsafe extern "C" fn page_alloc(opaque: *mut c_void) -> *mut c_void {
        // SAFETY: the opaque is the counter of the runtime's CountingAllocator, which the
        // runtime owns and drops only after JS_FreeRuntime has returned every page.
        let counter = unsafe { &*(opaque as *const Counter) };
        let mut pool = counter.pool.borrow_mut();
        // The fullest chunk with room, so that sparse chunks can empty and go.
        let found = pool
            .chunks
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.full())
            .max_by_key(|(_, c)| c.used.count_ones())
            .map(|(i, _)| i);
        let i = match found {
            Some(i) => i,
            None => {
                // A whole chunk, or one page when the heap or the meter has no room for one.
                let Some(c) = new_chunk(counter, CHUNK_PAGES).or_else(|| new_chunk(counter, 1))
                else {
                    return std::ptr::null_mut();
                };
                pool.chunks.push(c);
                pool.chunks.len() - 1
            }
        };
        let c = &mut pool.chunks[i];
        // The lowest free page: below `pages`, as the chunk is not full.
        let k = c.used.trailing_ones() as usize;
        c.used |= 1 << k;
        counter.external.set(counter.external.get() - PAGE);
        // SAFETY: page `k` lies inside the chunk.
        unsafe { c.base.add(k * PAGE) }.cast()
    }

    unsafe extern "C" fn page_free(opaque: *mut c_void, page: *mut c_void) {
        // SAFETY: as in `page_alloc`; QuickJS returns only pages `page_alloc` gave it.
        let counter = unsafe { &*(opaque as *const Counter) };
        let mut pool = counter.pool.borrow_mut();
        let page = page.cast::<u8>();
        let Some(i) = pool.chunks.iter().position(|c| c.holds(page)) else {
            debug_assert!(false, "a page from no chunk");
            return;
        };
        let c = &mut pool.chunks[i];
        c.used &= !(1 << ((page as usize - c.base as usize) / PAGE));
        counter.external.set(counter.external.get() + PAGE);
        if c.used == 0 {
            let c = pool.chunks.swap_remove(i);
            counter
                .external
                .set(counter.external.get() - c.pages * PAGE);
            trace::record(b'f', c.base, 0, None);
            counter.sub(c.pages * PAGE + OVERHEAD);
            // SAFETY: allocated in `new_chunk` with this layout; none of its pages is in use.
            unsafe { dealloc(c.base, c.layout()) };
        }
    }

    /// While held, runtimes this thread creates take their arena pages from `counter`.
    pub(crate) struct PageDefaults;

    impl PageDefaults {
        pub(crate) fn set(counter: &Rc<Counter>) -> Self {
            let pf = JSArenaPageFunctions {
                page_alloc: Some(page_alloc),
                page_free: Some(page_free),
            };
            // SAFETY: QuickJS copies the functions; the opaque outlives the runtime (above).
            unsafe { JS_SetArenaPageDefaults(&pf, Rc::as_ptr(counter) as *mut c_void) };
            PageDefaults
        }
    }

    impl Drop for PageDefaults {
        fn drop(&mut self) {
            // SAFETY: clears the thread's defaults.
            unsafe { JS_SetArenaPageDefaults(std::ptr::null(), std::ptr::null_mut()) };
        }
    }
}
