//! Heap use per region, for serial reports. Internal RAM is the scarce one on the S3.

use std::fmt;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::Relaxed};

use embedded_browser::alloc::{Capability, HeapAlarm};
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

/// Bytes in use over the byte-addressable heaps (internal RAM and PSRAM), C's allocations
/// included. For reports only: the page's reading is the engine's own Rust bytes
/// ([`embedded_browser::Config::heap`], ADR 0030), because this total holds Wi-Fi, TLS and other
/// tasks' bytes too. Constant time: each heap keeps its free count, nothing is walked (unlike
/// `heap_caps_get_info` or the largest free block).
pub fn heap_used() -> usize {
    // SAFETY: plain queries of the allocator's statistics.
    unsafe {
        sys::heap_caps_get_total_size(sys::MALLOC_CAP_8BIT)
            - sys::heap_caps_get_free_size(sys::MALLOC_CAP_8BIT)
    }
}

/// [`embedded_browser::Limits::block_cost`] on ESP-IDF's heap: what the allocator adds to each
/// block beyond its size. TLSF keeps a 4-byte size word in every used block and rounds requests
/// up to 4 bytes and to its 12-byte minimum block; the average over a page's blocks is about
/// 6 to 8 bytes (`tools/measure`'s `tlsf_cost` prices it block by block; Home Assistant's total
/// is 0.3 to 0.4 MB, docs/js/ha-fit.md). Not measured on a board: 8 is the upper end. The
/// rounding of larger blocks to TLSF's second-level classes (a 32nd of their size) is not in it.
pub const BLOCK_COST: usize = 8;

/// [`embedded_browser::Limits::connection_bytes`]: what C takes per open request or stream of
/// the page, which the count of Rust's bytes cannot see. A TLS session with 16 KB record
/// buffers is about 40 to 50 KB (docs/js/measured-redesign.md); a plain HTTP connection takes
/// less, so this is on the safe side. Taken from that figure, not measured per board (the P4's
/// esp-hosted and the S3's native Wi-Fi differ); measure with and without TLS.
pub const CONNECTION_BYTES: usize = 48 << 10;

/// The lines of the alarm ([`heap_alarm`]): bytes of free memory per capability. Below a soft
/// line the engine refuses growth (subresources, script writes, prefetch) until it clears;
/// below a hard line it cuts the page at its next settled reading, by the deficit on PSRAM and
/// by no more than its internal bytes on internal RAM. The largest free block is the
/// fragmentation line: PSRAM's holds the next large `Vec` (a scene, a strip), internal RAM's the
/// next DMA buffer or task stack. A missed block line only refuses growth (a cut frees bytes,
/// not a larger block); only the free-bytes lines cut.
///
/// The defaults are not measured on any board: they keep the Wi-Fi, TLS and DMA needs of the
/// P4 and the S3 with a margin. A board sets its own with [`set_alarm_lines`] before the engine
/// starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlarmLines {
    pub internal_soft: usize,
    pub internal_hard: usize,
    pub internal_block_hard: usize,
    pub psram_soft: usize,
    pub psram_hard: usize,
    pub psram_block_hard: usize,
}

impl AlarmLines {
    pub const DEFAULT: Self = Self {
        internal_soft: 64 << 10,
        internal_hard: 32 << 10,
        internal_block_hard: 8 << 10,
        psram_soft: 2 << 20,
        psram_hard: 1 << 20,
        psram_block_hard: 512 << 10,
    };
}

impl Default for AlarmLines {
    fn default() -> Self {
        Self::DEFAULT
    }
}

static LINES: [AtomicUsize; 6] = [
    AtomicUsize::new(AlarmLines::DEFAULT.internal_soft),
    AtomicUsize::new(AlarmLines::DEFAULT.internal_hard),
    AtomicUsize::new(AlarmLines::DEFAULT.internal_block_hard),
    AtomicUsize::new(AlarmLines::DEFAULT.psram_soft),
    AtomicUsize::new(AlarmLines::DEFAULT.psram_hard),
    AtomicUsize::new(AlarmLines::DEFAULT.psram_block_hard),
];

/// Set the alarm's lines (default [`AlarmLines::DEFAULT`]).
pub fn set_alarm_lines(l: AlarmLines) {
    let values = [
        l.internal_soft,
        l.internal_hard,
        l.internal_block_hard,
        l.psram_soft,
        l.psram_hard,
        l.psram_block_hard,
    ];
    for (line, v) in LINES.iter().zip(values) {
        line.store(v, Relaxed);
    }
}

fn lines() -> AlarmLines {
    let get = |i: usize| LINES[i].load(Relaxed);
    AlarmLines {
        internal_soft: get(0),
        internal_hard: get(1),
        internal_block_hard: get(2),
        psram_soft: get(3),
        psram_hard: get(4),
        psram_block_hard: get(5),
    }
}

/// The largest free blocks as last read (`heap_caps_get_largest_free_block` may walk the free
/// lists), and when (`esp_timer_get_time`, microseconds).
static BLOCK_INTERNAL: AtomicUsize = AtomicUsize::new(usize::MAX);
static BLOCK_PSRAM: AtomicUsize = AtomicUsize::new(usize::MAX);
static BLOCKS_AT: AtomicI64 = AtomicI64::new(i64::MIN / 2);
/// PSRAM's free size when the blocks were last read: a larger move since (the engine evicted
/// its strip cache, a page was cut) reads them again at once.
static FREE_P_AT: AtomicUsize = AtomicUsize::new(0);
/// How far the free size must move for that: one strip of a large panel.
const MOVED: usize = 64 << 10;
/// The largest blocks are read at most this often (once a second), or this often near a line.
const BLOCKS_EVERY_US: i64 = 1_000_000;
const BLOCKS_NEAR_EVERY_US: i64 = 50_000;
/// "Near a line": the free size is within this of a soft line.
const NEAR: usize = 256 << 10;

const INTERNAL: u32 = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT;
const SPIRAM: u32 = sys::MALLOC_CAP_SPIRAM;

/// What ESP-IDF's own per-capability figures say, for
/// [`embedded_browser::Config::heap_alarm`] (ADR 0030): what the count of Rust's bytes cannot
/// see (C's allocations, fragmentation beyond the per-block cost, internal RAM). The free sizes
/// are read at each call (constant time); the largest free blocks at most once a second, or
/// every 50 ms while a free size is within 256 KB of its soft line or a block is below its
/// line (and then at once when PSRAM's free size moved by more than 64 KB since). PSRAM's lines count only when the board has PSRAM.
pub fn heap_alarm() -> HeapAlarm {
    let l = lines();
    // SAFETY: plain queries of the allocator's statistics.
    let (free_i, free_p, psram) = unsafe {
        (
            sys::heap_caps_get_free_size(INTERNAL),
            sys::heap_caps_get_free_size(SPIRAM),
            sys::heap_caps_get_total_size(SPIRAM) > 0,
        )
    };
    let (block_i, block_p) = (BLOCK_INTERNAL.load(Relaxed), BLOCK_PSRAM.load(Relaxed));
    let (frag_i, frag_p) = (
        block_i < l.internal_block_hard,
        psram && block_p < l.psram_block_hard,
    );
    let near = free_i < l.internal_soft + NEAR
        || (psram && free_p < l.psram_soft + NEAR)
        || frag_i
        || frag_p;
    // SAFETY: a plain query of the clock.
    let now = unsafe { sys::esp_timer_get_time() };
    let since = now - BLOCKS_AT.load(Relaxed);
    let moved = free_p.abs_diff(FREE_P_AT.load(Relaxed)) > MOVED;
    if since >= BLOCKS_EVERY_US || (near && (since >= BLOCKS_NEAR_EVERY_US || moved)) {
        // SAFETY: plain queries of the allocator's statistics.
        unsafe {
            BLOCK_INTERNAL.store(sys::heap_caps_get_largest_free_block(INTERNAL), Relaxed);
            BLOCK_PSRAM.store(sys::heap_caps_get_largest_free_block(SPIRAM), Relaxed);
        }
        BLOCKS_AT.store(now, Relaxed);
        FREE_P_AT.store(free_p, Relaxed);
    }
    let (block_i, block_p) = (BLOCK_INTERNAL.load(Relaxed), BLOCK_PSRAM.load(Relaxed));
    // Only a free-bytes line cuts the page: a cut frees bytes, not the largest block. A PSRAM
    // block line that is missed holds the paint (Fragmented: the renderer's next strip may
    // fail), the engine cutting once; an internal one refuses growth (Soft) and nothing more.
    // PSRAM first: a cut can always act on it.
    if psram {
        let deficit = l.psram_hard.saturating_sub(free_p);
        if deficit > 0 {
            return HeapAlarm::Hard {
                capability: Capability::Psram,
                deficit,
            };
        }
    }
    let deficit = l.internal_hard.saturating_sub(free_i);
    if deficit > 0 {
        return HeapAlarm::Hard {
            capability: Capability::Internal,
            deficit,
        };
    }
    if psram && block_p < l.psram_block_hard {
        return HeapAlarm::Fragmented { largest: block_p };
    }
    if block_i < l.internal_block_hard || free_i < l.internal_soft || (psram && free_p < l.psram_soft)
    {
        return HeapAlarm::Soft;
    }
    HeapAlarm::Ok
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
