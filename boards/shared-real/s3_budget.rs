//! The S3 tier's limits (boards/s3-qemu-browser and boards/s3-real include this file with
//! `#[path]`): sized for the S3's 8 MB PSRAM tier, a small strip margin (the cache is
//! framebuffer-class memory) and caps well under the P4 defaults. `measure heap-cap` keeps a
//! copy of these in `tools/measure/src/heap_cap.rs` (`s3_config`): keep the two in step.

/// `Config::strip_margin` on the S3.
pub const STRIP_MARGIN: u16 = 64;

/// `Limits::document_bytes` on the S3.
pub const DOCUMENT_BYTES: usize = 512 << 10;

/// `Limits::subresource_bytes` on the S3.
pub const SUBRESOURCE_BYTES: usize = 256 << 10;

/// `Limits::image_bytes` on the S3.
pub const IMAGE_BYTES: usize = 256 << 10;

/// `Limits::subresources` on the S3.
pub const SUBRESOURCES: usize = 32;

/// `Limits::dom_nodes` on the S3.
pub const DOM_NODES: usize = 5_000;

/// `Limits::page_heap` on the S3. The 4 MB engine-heap tier: 2 MB keeps every gate page and
/// the fetched articles (cut at 512 KB) at 3.5 MB or less; 3 MB let them reach 4.9 MB.
/// Measured by `measure heap-cap`, whose S3 config must match this one (docs/m1/heap.md).
pub const PAGE_HEAP: usize = 2 << 20;

/// `Limits::js_heap` on the S3: half of `PAGE_HEAP`, as the 1.5 MB default was of the 3 MB
/// before.
pub const JS_HEAP: usize = 1 << 20;

/// The S3's limits: the core's defaults with the caps above. `image_pixels` (the panel's) and
/// the device allocator's costs are the board's.
pub fn limits() -> embedded_browser::Limits {
    embedded_browser::Limits {
        document_bytes: DOCUMENT_BYTES,
        subresource_bytes: SUBRESOURCE_BYTES,
        image_bytes: IMAGE_BYTES,
        subresources: SUBRESOURCES,
        dom_nodes: DOM_NODES,
        page_heap: PAGE_HEAP,
        js_heap: JS_HEAP,
        ..embedded_browser::Limits::default()
    }
}
