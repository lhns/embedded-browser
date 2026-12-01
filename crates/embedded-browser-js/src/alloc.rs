//! Heap accounting over the allocator QuickJS actually calls.

use std::cell::Cell;
use std::rc::Rc;

use embedded_browser::JsMeter;
use rquickjs::allocator::{Allocator, RustAllocator};

/// Current and peak live bytes: the same per-block accounting QuickJS uses (usable size plus
/// 8 bytes), but over the real allocator, so its arena pages count in full.
///
/// With a [`JsMeter`] (the core's shared budget, docs/js/j2-design.md section 4) the bytes go
/// into the meter too, and a block that would pass the meter's limit is refused: QuickJS
/// reports that as out of memory.
#[derive(Default)]
pub struct Counter {
    cur: Cell<usize>,
    peak: Cell<usize>,
    meter: Option<JsMeter>,
}

impl Counter {
    pub fn metered(meter: JsMeter) -> Self {
        Self {
            meter: Some(meter),
            ..Self::default()
        }
    }
    /// Whether `n` more bytes may be taken.
    fn admits(&self, n: usize) -> bool {
        self.meter.as_ref().is_none_or(|m| m.fits(n))
    }
    fn add(&self, n: usize) {
        let c = self.cur.get() + n;
        self.cur.set(c);
        if c > self.peak.get() {
            self.peak.set(c);
        }
        if let Some(m) = &self.meter {
            m.add(n);
        }
    }
    fn sub(&self, n: usize) {
        self.cur.set(self.cur.get() - n);
        if let Some(m) = &self.meter {
            m.sub(n);
        }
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
