//! The strip cache (ADR 0003): rasterized RGB565 bands of the page, page-aligned, so that
//! scrolling copies rows instead of rendering them.
//!
//! The cache covers the viewport plus one screen above and below. Its size is bounded by
//! [`Config::strip_cache_bytes`](crate::Config::strip_cache_bytes): bands outside that
//! window are evicted, and their buffers are reused for the bands that enter it.

use std::collections::HashMap;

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
        let mut buf = self.pool.pop().unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(px);
        if let Some(old) = self.bands.insert(band, buf) {
            self.pool.push(old);
        }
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

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.bands.len()
    }
}
