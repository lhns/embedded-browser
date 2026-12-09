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
pub(crate) const HEADROOM: usize = 256 << 10;

/// What the check keeps for the current document.
#[derive(Default)]
pub(super) struct Measured {
    /// The heap's reading, less the bytes outside the page, when the document was started:
    /// what the page's bytes are counted from. `None` without a hook.
    pub base: Option<usize>,
    /// Bytes outside the page the reading includes now: the strip cache and the keyboard
    /// (`Browser` sets it before each tick).
    pub outside: usize,
    /// The page's bytes, the estimate's growth and the image charge when the last layout was
    /// allowed: what that layout then added beyond its estimate is its surprise.
    pub before: Option<(usize, usize, usize)>,
    /// What layouts on this page added beyond their estimate: the latest, or half the one
    /// before, whichever is more. The headroom for the next.
    pub surprise: usize,
    /// The page's level (its bytes plus what the estimate says the next layout adds) that the
    /// last check over the budget left it at, cut or not: a later cut takes only what the level
    /// grows past it, so bytes a cut cannot give back (other tasks, scripts, caches) never empty
    /// the page, and the scripts' room loses only that growth. Cleared once the bytes are within
    /// the budget again.
    pub cut_at: Option<usize>,
    /// Bytes script calls added to the reading beyond what the estimate charged them (their JS
    /// heap and the facade's charge), net, on this page: the scripts' room keeps losing them when
    /// a check moves `cut_at` past them, so the scripts cannot grow by bytes no cut frees.
    pub scripts_missed: usize,
    /// The scripts' room was bound by the measured bytes on this page (logged once).
    pub clamped: bool,
    /// Cuts made on this page, by either layer: a cut after a layout is laid out again.
    pub cuts: u32,
}

impl Measured {
    /// Room kept for the next step.
    pub fn headroom(&self) -> usize {
        HEADROOM.max(self.surprise)
    }

    /// The bytes a cut should give back when the page's bytes `real` plus `pending` (and the
    /// headroom) pass `page_heap`: the overshoot, but after a check over the budget only what
    /// the level grew since. 0 while they fit, or while nothing grew.
    pub fn excess(&self, real: usize, pending: usize, page_heap: usize) -> usize {
        self.grown_over(real + pending, self.headroom(), page_heap)
    }

    /// The page's bytes `real` past `page_heap` less the fixed headroom, which come off the
    /// scripts' room. After a check over the budget, only what grew since, or what the scripts
    /// themselves added beyond their estimate (no more than the `missed` bytes the estimate
    /// misses now), whichever is more.
    pub fn script_over(&self, real: usize, page_heap: usize, missed: usize) -> usize {
        let over = (real + HEADROOM).saturating_sub(page_heap);
        match self.cut_at {
            Some(at) => over.min(real.saturating_sub(at).max(self.scripts_missed.min(missed))),
            None => over,
        }
    }

    /// A script call took the page's bytes and the estimate from `before` to `after` (each
    /// `(bytes, estimate)`).
    pub fn script_call(&mut self, before: (usize, usize), after: (usize, usize)) {
        let made = (after.0 as isize - before.0 as isize) - (after.1 as isize - before.1 as isize);
        self.scripts_missed = self.scripts_missed.saturating_add_signed(made);
    }

    fn grown_over(&self, level: usize, headroom: usize, page_heap: usize) -> usize {
        let over = (level + headroom).saturating_sub(page_heap);
        match self.cut_at {
            Some(at) => over.min(level.saturating_sub(at)),
            None => over,
        }
    }

    /// A cut after a layout was asked to give back `asked` of the page's `real` bytes and left
    /// `after`; `prior` is `cut_at` from before it. A cut that freed less than it was asked has
    /// given back what the layout held of it: the rest is not the layout's, and the page stays
    /// at `after` (no further round). Returns whether another round may cut.
    pub fn cut_freed(
        &mut self,
        prior: Option<usize>,
        real: usize,
        asked: usize,
        after: usize,
    ) -> bool {
        if real.saturating_sub(after) < asked {
            self.cut_at = Some(after);
            return false;
        }
        self.cut_at = prior;
        true
    }

    /// Note the bytes after a check that found the page within its budget, or after a cut.
    pub fn settle(&mut self, real: usize, page_heap: usize) {
        if real + self.headroom() <= page_heap {
            self.cut_at = None;
        }
    }

    /// A layout finished with the page at `real` bytes and `images` charged for images: note
    /// what it added beyond its estimate (images decoded meanwhile left out).
    pub fn laid_out(&mut self, real: usize, images: usize) {
        if let Some((before, pending, images_before)) = self.before.take() {
            let grown = images.saturating_sub(images_before);
            let sample = real.saturating_sub(before + pending + grown);
            self.surprise = sample.max(self.surprise / 2);
        }
    }
}

/// The share of a layout estimated at `cost` that gives back `excess` of the page's `real`
/// bytes, if layout holds its share of them.
pub(super) fn keep(cost: usize, excess: usize, real: usize) -> usize {
    if real == 0 {
        return cost;
    }
    let keep = 1.0 - (excess as f64 / real as f64).min(1.0);
    (cost as f64 * keep) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: usize = 1 << 20;

    #[test]
    fn the_excess_is_only_the_growth_after_a_cut() {
        let mut m = Measured::default();
        assert_eq!(m.excess(MB, 0, 9 * MB), 0);
        let over = m.excess(10 * MB, 0, 9 * MB);
        assert_eq!(over, MB + HEADROOM);
        // A check at 10 MB that freed nothing: nothing more to give back.
        m.cut_at = Some(10 * MB);
        assert_eq!(m.excess(10 * MB, 0, 9 * MB), 0);
        // The page grew 100 KB since: that much.
        assert_eq!(m.excess(10 * MB + (100 << 10), 0, 9 * MB), 100 << 10);
        // A layout to come counts as growth before its bytes are made.
        assert_eq!(m.excess(10 * MB, 300 << 10, 9 * MB), 300 << 10);
        // The scripts lose only the growth too, and what they made beyond their estimate.
        assert_eq!(m.script_over(10 * MB, 9 * MB, 3 * MB), 0);
        assert_eq!(
            m.script_over(10 * MB + (50 << 10), 9 * MB, 3 * MB),
            50 << 10
        );
        m.script_call((10 * MB, MB), (10 * MB + (200 << 10), MB + (100 << 10)));
        assert_eq!(m.scripts_missed, 100 << 10);
        assert_eq!(m.script_over(10 * MB, 9 * MB, 3 * MB), 100 << 10);
        // No more than the estimate misses now (a cut dropped what they made).
        assert_eq!(m.script_over(10 * MB, 9 * MB, 40 << 10), 40 << 10);
        // Back within the budget: the next overshoot counts whole again.
        m.settle(4 * MB, 9 * MB);
        assert_eq!(m.cut_at, None);
    }

    #[test]
    fn a_cut_that_frees_less_than_asked_ends_the_rounds() {
        let mut m = Measured::default();
        // Asked 2 MB, freed 0.5 MB (the reading moved on meanwhile): the rest stays.
        assert!(!m.cut_freed(None, 11 * MB, 2 * MB, 11 * MB - MB / 2));
        assert_eq!(m.cut_at, Some(11 * MB - MB / 2));
        // Freed what it was asked: the next round sees the page as before the cut.
        let mut m = Measured::default();
        assert!(m.cut_freed(None, 11 * MB, MB, 10 * MB));
        assert_eq!(m.cut_at, None);
        m.cut_at = Some(9 * MB);
        assert!(m.cut_freed(Some(9 * MB), 10 * MB, MB, 9 * MB));
        assert_eq!(m.cut_at, Some(9 * MB));
    }

    #[test]
    fn the_headroom_follows_recent_surprises() {
        let mut m = Measured::default();
        assert_eq!(m.headroom(), HEADROOM);
        m.before = Some((MB, 100 << 10, 0));
        m.laid_out(3 * MB, 0);
        assert_eq!(m.headroom(), 2 * MB - (100 << 10));
        // Images decoded meanwhile are not a surprise; the old one decays.
        m.before = Some((3 * MB, 0, 0));
        m.laid_out(4 * MB, MB);
        assert_eq!(m.surprise, (2 * MB - (100 << 10)) / 2);
    }

    #[test]
    fn keep_gives_back_the_layouts_share() {
        assert_eq!(keep(1000, MB, 4 * MB), 750);
        assert_eq!(keep(1000, 8 * MB, 4 * MB), 0);
    }
}
