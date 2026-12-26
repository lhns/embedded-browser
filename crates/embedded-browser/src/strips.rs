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

/// An allocation of the paint path failed (the heap is too fragmented for the block).
#[derive(Debug)]
pub(crate) struct NoMem;

/// Room for `total` elements in `v` (it keeps what it holds), without aborting when the heap
/// has no block that large. A no-op while the capacity is there: the fast path allocates
/// nothing.
pub(crate) fn grow<T>(v: &mut Vec<T>, total: usize) -> Result<(), NoMem> {
    v.try_reserve_exact(total.saturating_sub(v.len()))
        .map_err(|_| NoMem)
}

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

    /// Make sure [`insert`](Self::insert) will not allocate: a buffer waits in the pool.
    pub fn prepare(&mut self) -> Result<(), NoMem> {
        if self.pool.is_empty() {
            let buf = self.new_buffer()?;
            self.pool.push(buf);
        }
        Ok(())
    }

    /// Pixels in one band.
    pub fn band_px(&self) -> usize {
        self.band_len
    }

    /// Free the buffers of evicted bands (the pool).
    pub fn drop_pool(&mut self) {
        self.pool = Vec::new();
    }

    /// Give every buffer back to the allocator, the pool's too: what a failed allocation
    /// evicts before it tries once more.
    pub fn release(&mut self) {
        self.bands = HashMap::new();
        self.pool = Vec::new();
    }

    /// Store a whole band (`width * band_height` pixels) after a successful
    /// [`prepare`](Self::prepare).
    pub fn insert(&mut self, band: u32, px: &[T]) {
        debug_assert_eq!(px.len(), self.band_len);
        let mut buf = self.pool.pop().expect("prepared");
        buf.clear();
        buf.extend_from_slice(px);
        if let Some(old) = self.bands.insert(band, buf) {
            self.pool.push(old);
        }
    }

    /// An empty buffer with room for one band: the only place the cache allocates pixels.
    fn new_buffer(&self) -> Result<Vec<T>, NoMem> {
        #[cfg(feature = "alloc-tag")]
        STRIP_ALLOC.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut buf = Vec::new();
        let room = grow(&mut buf, self.band_len);
        #[cfg(feature = "alloc-tag")]
        STRIP_ALLOC.store(false, std::sync::atomic::Ordering::Relaxed);
        room.map(|()| buf)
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
