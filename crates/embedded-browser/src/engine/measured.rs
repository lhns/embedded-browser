//! The measured-bytes check (ADR 0026): the page budget against the bytes the heap really
//! holds, beside the estimate (`cost.rs`). The estimate predicts what the next layout adds;
//! the board's [`Config::heap_used`](crate::Config::heap_used) says what the page holds now.
//! When the two together pass `page_heap`, the page is cut (or script writes refused) as the
//! estimate's own cut would, so a shape the estimate under-counts costs content, not a reset.
//!
//! Reactive by nature: it sees an under-count once a step (a layout, a render) has made it, so
//! one step can still overshoot by what it under-counts beyond the headroom.

/// Bytes outside `page_heap` that the reading includes and the estimate leaves out: the new
/// document's own fixed part (its user-agent styles and font context; 0.40 MB for an empty page
/// on wasm32, `measure page-gap`), part of the 2 MB the design sets aside beside the budget.
pub(crate) const DOC_FIXED: usize = 512 << 10;

/// The least room kept for the next step's surprise (what it adds beyond its estimate).
pub(super) const HEADROOM: usize = 256 << 10;

/// What the check keeps for the current document.
#[derive(Default)]
pub(super) struct Measured {
    /// The heap's reading, less the bytes outside the page, when the document was started:
    /// what the page's bytes are counted from. `None` without a hook.
    pub base: Option<usize>,
    /// Bytes outside the page the reading includes now: the strip cache and the keyboard
    /// (`Browser` sets it before each tick).
    pub outside: usize,
    /// The page's bytes and the estimate's growth when the last layout was allowed: what that
    /// layout then added beyond its estimate is its surprise.
    pub before: Option<(usize, usize)>,
    /// The largest surprise one layout gave on this page: the headroom for the next.
    pub surprise: usize,
    /// Checks over in a row: each halves the share of the page a cut keeps.
    pub trips: u32,
}

impl Measured {
    /// Room kept for the next step.
    pub fn headroom(&self) -> usize {
        HEADROOM.max(self.surprise)
    }

    /// The share of the estimated layout to keep when the page's bytes `real` plus `pending`
    /// (and the headroom) pass `page_heap`, or `None` while they fit. Proportional to how far
    /// over the bytes are, halved for each check over in a row, so a page whose bytes do not
    /// follow its estimate still empties in a few rounds.
    pub fn keep(&mut self, real: usize, pending: usize, page_heap: usize) -> Option<f64> {
        let target = page_heap.saturating_sub(self.headroom());
        let after = real + pending;
        if after <= target {
            self.trips = 0;
            return None;
        }
        let keep = target as f64 / after as f64 * 0.5f64.powi(self.trips as i32);
        self.trips = (self.trips + 1).min(16);
        Some(keep)
    }

    /// A layout finished with the page at `real` bytes: note what it added beyond its estimate.
    pub fn laid_out(&mut self, real: usize) {
        if let Some((before, pending)) = self.before.take() {
            let surprise = real.saturating_sub(before + pending);
            self.surprise = self.surprise.max(surprise);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_is_none_while_the_bytes_fit_and_halves_in_a_row() {
        let mut m = Measured::default();
        assert_eq!(m.keep(1 << 20, 0, 9 << 20), None);
        let a = m.keep(10 << 20, 0, 9 << 20).unwrap();
        let b = m.keep(10 << 20, 0, 9 << 20).unwrap();
        assert!(a < 1.0 && (b - a / 2.0).abs() < 1e-9);
        // Under again: the streak ends.
        assert_eq!(m.keep(1 << 20, 0, 9 << 20), None);
        assert_eq!(m.trips, 0);
    }

    #[test]
    fn the_headroom_follows_the_largest_surprise() {
        let mut m = Measured::default();
        assert_eq!(m.headroom(), HEADROOM);
        m.before = Some((1 << 20, 100 << 10));
        m.laid_out(3 << 20);
        assert_eq!(m.headroom(), (2 << 20) - (100 << 10));
    }
}
