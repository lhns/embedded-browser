//! The strip cache (ADR 0003): rasterized bands of the page in the panel's pixel format, page-aligned, so that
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

/// Bands of `T`, the stored pixel of the format (`PanelPixel::Px`).
pub(crate) struct Strips<T> {
    /// Pixels in one band: `width * band_height`.
    band_len: usize,
    bands: HashMap<u32, Vec<T>>,
    /// Buffers of evicted bands, kept so scrolling does not allocate.
    pool: Vec<Vec<T>>,
}

impl<T: Copy> Strips<T> {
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

    pub fn get(&self, band: u32) -> Option<&[T]> {
        self.bands.get(&band).map(Vec::as_slice)
    }

    pub fn get_mut(&mut self, band: u32) -> Option<&mut [T]> {
        self.bands.get_mut(&band).map(Vec::as_mut_slice)
    }

    /// Store a whole band (`width * band_height` pixels).
    pub fn insert(&mut self, band: u32, px: &[T]) {
        debug_assert_eq!(px.len(), self.band_len);
        let mut buf = self.pool.pop().unwrap_or_else(|| self.new_buffer());
        buf.clear();
        buf.extend_from_slice(px);
        if let Some(old) = self.bands.insert(band, buf) {
            self.pool.push(old);
        }
    }

    /// An empty buffer with room for one band: the only place the cache allocates pixels.
    fn new_buffer(&self) -> Vec<T> {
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

    /// Bytes of one band's buffer: the largest block the cache asks the allocator for.
    pub fn band_bytes(&self) -> usize {
        self.band_len * size_of::<T>()
    }

    /// Heap held by the cache, evicted buffers included.
    pub fn allocated_bytes(&self) -> usize {
        (self.bands.len() + self.pool.len()) * self.band_len * size_of::<T>()
    }

    #[cfg(any(test, feature = "bench"))]
    pub fn len(&self) -> usize {
        self.bands.len()
    }
}
