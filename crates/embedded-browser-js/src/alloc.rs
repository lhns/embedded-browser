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
    /// Bytes charged that QuickJS did not allocate (lazy scripts' blobs): they fill the
    /// meter but not QuickJS's own count, which the threshold is in.
    external: Cell<usize>,
    /// Collections while the pacer held the threshold below QuickJS's choice, and blocks the
    /// meter refused (measurement: whether pacing ran).
    paced: Cell<u64>,
    refusals: Cell<u64>,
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
        }
    }
}

impl Counter {
    /// Start pacing the collector of `rt`, which allocates through this counter.
    pub(crate) fn set_runtime(&self, rt: *mut qjs::JSRuntime) {
        self.rt.set(rt);
        self.pace();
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
            self.0
                .add(unsafe { RustAllocator::usable_size(p) } + OVERHEAD);
        }
        p
    }
    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        unsafe {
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
