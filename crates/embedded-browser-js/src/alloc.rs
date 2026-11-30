//! Heap accounting over the allocator QuickJS actually calls.

use std::cell::Cell;
use std::rc::Rc;

use rquickjs::allocator::{Allocator, RustAllocator};

/// Current and peak live bytes: the same per-block accounting QuickJS uses (usable size plus
/// 8 bytes), but over the real allocator, so its arena pages count in full.
#[derive(Default)]
pub struct Counter {
    cur: Cell<usize>,
    peak: Cell<usize>,
}

impl Counter {
    fn add(&self, n: usize) {
        let c = self.cur.get() + n;
        self.cur.set(c);
        if c > self.peak.get() {
            self.peak.set(c);
        }
    }
    fn sub(&self, n: usize) {
        self.cur.set(self.cur.get() - n);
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
        let p = RustAllocator.alloc(size);
        if !p.is_null() {
            self.0
                .add(unsafe { RustAllocator::usable_size(p) } + OVERHEAD);
        }
        p
    }
    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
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
