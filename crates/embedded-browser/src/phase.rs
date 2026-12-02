//! Load phases timed for the speed estimate (feature `bench`, docs/m1/p4-speed-estimate.md).
//! Without the feature, [`timed`] is the bare call.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// HTML to DOM (`on_document`).
    Parse,
    /// Stylo (`resolve_stylist`).
    Style,
    /// The heap fit (`fit_page`).
    Cut,
    /// Blitz's `resolve` after the cut: layout, plus any restyle the cut caused.
    Layout,
    /// Raster: Blitz's scene walk, with vello_cpu's flattening and coarse binning.
    Scene,
    /// Raster: vello_cpu's fine rasterization into the RGBA canvas.
    Fine,
    /// Raster: RGBA to dithered RGB565.
    Convert,
}

#[cfg(feature = "bench")]
const PHASES: usize = 7;

/// A point in a load where tools/measure reads the heap (feature `alloc-tag`).
#[cfg(feature = "alloc-tag")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The document is parsed and its bytes are freed.
    Parsed,
    /// The page is styled, before it is cut and laid out.
    Styled,
}

/// Called at each [`Mark`] (feature `alloc-tag`).
#[cfg(feature = "alloc-tag")]
pub static ON_MARK: std::sync::OnceLock<fn(Mark)> = std::sync::OnceLock::new();

/// Report `m` to [`ON_MARK`].
#[cfg(feature = "alloc-tag")]
pub(crate) fn mark(m: Mark) {
    if let Some(f) = ON_MARK.get() {
        f(m);
    }
}

#[inline(always)]
pub(crate) fn timed<R>(phase: Phase, f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "bench")]
    {
        let t = std::time::Instant::now();
        let r = f();
        let ns = t.elapsed().as_nanos() as u64;
        SPENT[phase as usize].fetch_add(ns, std::sync::atomic::Ordering::Relaxed);
        r
    }
    #[cfg(not(feature = "bench"))]
    {
        let _ = phase;
        f()
    }
}

/// Nanoseconds spent per phase since the last [`take`].
#[cfg(feature = "bench")]
static SPENT: [std::sync::atomic::AtomicU64; PHASES] =
    [const { std::sync::atomic::AtomicU64::new(0) }; PHASES];

/// Time spent in each phase (in declaration order) since the last call, and reset.
#[cfg(feature = "bench")]
pub fn take() -> [std::time::Duration; PHASES] {
    std::array::from_fn(|i| {
        std::time::Duration::from_nanos(SPENT[i].swap(0, std::sync::atomic::Ordering::Relaxed))
    })
}
