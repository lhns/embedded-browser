//! Heap use per region, for serial reports. Internal RAM is the scarce one on the S3.

use std::fmt;

use esp_idf_svc::sys;

/// One heap region's use in bytes. `peak` is the high-water mark since boot.
#[derive(Clone, Copy, Debug)]
pub struct HeapRegion {
    pub used: usize,
    pub peak: usize,
    pub total: usize,
}

impl HeapRegion {
    fn of(caps: u32) -> Self {
        // SAFETY: plain queries of the allocator's statistics.
        let (total, free, min_free) = unsafe {
            (
                sys::heap_caps_get_total_size(caps),
                sys::heap_caps_get_free_size(caps),
                sys::heap_caps_get_minimum_free_size(caps),
            )
        };
        Self {
            used: total - free,
            peak: total - min_free,
            total,
        }
    }
}

/// Bytes in use over the byte-addressable heaps (internal RAM and PSRAM), for
/// [`Config::heap_used`](embedded_browser::Config::heap_used). Constant time: each heap keeps
/// its free count, nothing is walked (unlike `heap_caps_get_info` or the largest free block).
pub fn heap_used() -> usize {
    // SAFETY: plain queries of the allocator's statistics.
    unsafe {
        sys::heap_caps_get_total_size(sys::MALLOC_CAP_8BIT)
            - sys::heap_caps_get_free_size(sys::MALLOC_CAP_8BIT)
    }
}

/// Internal RAM and PSRAM use.
#[derive(Clone, Copy, Debug)]
pub struct HeapReport {
    pub internal: HeapRegion,
    pub psram: HeapRegion,
}

impl HeapReport {
    pub fn now() -> Self {
        Self {
            internal: HeapRegion::of(sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT),
            psram: HeapRegion::of(sys::MALLOC_CAP_SPIRAM),
        }
    }
}

impl fmt::Display for HeapReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kb = |r: HeapRegion| (r.used / 1024, r.peak / 1024, r.total / 1024);
        let (i, p) = (kb(self.internal), kb(self.psram));
        write!(
            f,
            "internal used {} KB peak {} KB of {} KB, psram used {} KB peak {} KB of {} KB",
            i.0, i.1, i.2, p.0, p.1, p.2
        )
    }
}
