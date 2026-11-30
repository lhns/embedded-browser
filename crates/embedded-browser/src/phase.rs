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
}

impl Phase {
    pub const ALL: [Phase; 4] = [Phase::Parse, Phase::Style, Phase::Cut, Phase::Layout];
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
static SPENT: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Time spent in each phase (in [`Phase::ALL`] order) since the last call, and reset.
#[cfg(feature = "bench")]
pub fn take() -> [std::time::Duration; 4] {
    std::array::from_fn(|i| {
        std::time::Duration::from_nanos(SPENT[i].swap(0, std::sync::atomic::Ordering::Relaxed))
    })
}
