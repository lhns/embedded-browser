//! The strip cache (ADR 0003): rasterized RGB565 bands of the page, page-aligned, so that
//! scrolling copies rows instead of rendering them.
//!
//! The cache covers the viewport plus one screen above and below. Its size is bounded by
//! [`Config::strip_cache_bytes`](crate::Config::strip_cache_bytes): bands outside that
//! window are evicted, and their buffers are reused for the bands that enter it.

use std::collections::HashMap;

/// True while a band buffer is being allocated (feature `alloc-tag`, read by the counting
/// allocator of tools/measure).
#[cfg(feature = "alloc-tag")]
pub static STRIP_ALLOC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called once a document is parsed and its bytes freed, and once it is styled, before it is
/// cut and laid out (feature `alloc-tag`): lets tools/measure read the heap of each phase.
#[cfg(feature = "alloc-tag")]
pub static ON_PARSED: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
#[cfg(feature = "alloc-tag")]
pub static ON_STYLED: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

pub(crate) struct Strips {
    /// Pixels in one band: `width * band_height`.
    band_len: usize,
    bands: HashMap<u32, Vec<u16>>,
    /// Buffers of evicted bands, kept so scrolling does not allocate.
    pool: Vec<Vec<u16>>,
}

impl Strips {
    pub fn new(width: usize, band_height: usize) -> Self {
        Self {
            band_len: width * band_height,
            bands: HashMap::new(),
            pool: Vec::new(),
        }
    }

    pub fn contains(&self, band: u32) -> bool {
        self.bands.contains_key(&band)
    }

    pub fn get(&self, band: u32) -> Option<&[u16]> {
        self.bands.get(&band).map(Vec::as_slice)
    }

    pub fn get_mut(&mut self, band: u32) -> Option<&mut [u16]> {
        self.bands.get_mut(&band).map(Vec::as_mut_slice)
    }

    /// Store a whole band (`width * band_height` pixels).
    pub fn insert(&mut self, band: u32, px: &[u16]) {
        debug_assert_eq!(px.len(), self.band_len);
        let mut buf = self.pool.pop().unwrap_or_else(|| self.new_buffer());
        buf.clear();
        buf.extend_from_slice(px);
        if let Some(old) = self.bands.insert(band, buf) {
            self.pool.push(old);
        }
    }

    /// An empty buffer with room for one band: the only place the cache allocates pixels.
    fn new_buffer(&self) -> Vec<u16> {
        #[cfg(feature = "alloc-tag")]
        STRIP_ALLOC.store(true, std::sync::atomic::Ordering::Relaxed);
        let buf = Vec::with_capacity(self.band_len);
        #[cfg(feature = "alloc-tag")]
        STRIP_ALLOC.store(false, std::sync::atomic::Ordering::Relaxed);
        buf
    }

    pub fn remove(&mut self, band: u32) {
        if let Some(buf) = self.bands.remove(&band) {
            self.pool.push(buf);
        }
    }

    pub fn clear(&mut self) {
        self.pool.extend(self.bands.drain().map(|(_, b)| b));
    }

    /// Evict the bands outside `lo..hi`.
    pub fn retain_window(&mut self, lo: u32, hi: u32) {
        let out: Vec<u32> = self
            .bands
            .keys()
            .copied()
            .filter(|b| !(lo..hi).contains(b))
            .collect();
        for b in out {
            self.remove(b);
        }
    }

    /// Heap held by the cache, evicted buffers included.
    pub fn allocated_bytes(&self) -> usize {
        (self.bands.len() + self.pool.len()) * self.band_len * 2
    }

    #[cfg(any(test, feature = "bench"))]
    pub fn len(&self) -> usize {
        self.bands.len()
    }
}
