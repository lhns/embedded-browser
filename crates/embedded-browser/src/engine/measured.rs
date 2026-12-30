//! The measured-bytes check (ADR 0030, which supersedes ADR 0026's reading): the page budget
//! against the bytes the engine really holds, beside the estimate (`cost/`).
//!
//! The reading is the engine's own Rust bytes ([`Config::heap`](crate::Config::heap), a counting
//! allocator), less what holders report that is not the page's, less the base taken when the
//! document started. The estimate says what the page *made* ([`Engine::made`]); the difference,
//! `under`, is what it did not count. `under` rises only at a settled reading (nothing
//! delivered or decoded, and what is held in flight standing as at the previous tick), so a
//! transient never cuts; it falls at any. The cut and
//! the scripts' room lose it; a paint waits while the page and the paint's own peak do not
//! fit together.
//!
//! Reactive by nature: it sees an under-count once a step (a layout, a render) has made it, so
//! one step can still overshoot by what it under-counts beyond the headroom.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use super::alarm::Frag;
use super::load::{held_reserve, image_cost};
use super::{Engine, lock};
use crate::alloc::HeapAlarm;
use crate::cost;
use crate::dom;

/// Bytes outside `page_heap` that the reading includes and the estimate leaves out: the new
/// document's own fixed part (its user-agent styles and font context; 0.40 MB for an empty page
/// on wasm32, `measure page-gap`). With the renderer's band buffers (about 0.20 MB, from the
/// first render) an empty document holds 0.42 MB, within this; the rest of the 3 MB beside
/// `page_heap` is margin (ADR 0030, amendment 2026-12-28).
pub(crate) const DOC_FIXED: usize = 512 << 10;

/// The least room kept for the paint (what a render allocates beyond its start and end) and for
/// the next layout's surprise (what it adds beyond its estimate).
pub(crate) const HEADROOM: usize = 256 << 10;

/// How far a figure must move past the level last acted on to count: the allocator's noise
/// (a few KB a tick) stays below it.
pub(crate) const MARGIN: usize = if HEADROOM / 16 > 16 << 10 {
    HEADROOM / 16
} else {
    16 << 10
};

/// The renders kept to size the paint's room: the last this many.
const RENDERS: usize = 8;

/// Two renders agree when they differ by no more than this fraction of the larger: a page's own
/// peak repeats roughly, another thread's does not. Relative, so small repaints and multi-MB
/// ones each find their own kind.
const AGREE_DIV: usize = 4;

/// Bytes a holder keeps that are not the page's: the reading leaves them out.
#[derive(Clone, Default)]
pub(super) struct Holder(Arc<AtomicUsize>);

impl Holder {
    /// Hold `bytes` until the guard drops: exactly once, whatever path the holder leaves by.
    pub fn hold(&self, bytes: usize) -> Guard {
        self.0.fetch_add(bytes, Relaxed);
        Guard {
            counter: self.0.clone(),
            bytes,
        }
    }

    pub fn bytes(&self) -> usize {
        self.0.load(Relaxed)
    }
}

/// A holder's claim on its bytes.
pub(super) struct Guard {
    counter: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.counter.fetch_sub(self.bytes, Relaxed);
    }
}

/// What one reading says.
#[derive(Clone, Copy, Debug)]
pub(super) struct Reading {
    /// The page's bytes: the count less the holders, the outside bytes and the base.
    pub real: usize,
    /// The same with the rise of `under` that is not settled yet left out: what the cut and
    /// the paint's room count against, so that a transient cannot cut.
    pub eff: usize,
    /// What the estimate says the page made ([`Engine::made`]).
    pub made: usize,
    /// What the reading holds beyond `made`, and what the alarm asks a cut for, both as of the
    /// last settled reading unless they fell since.
    pub under: usize,
}

/// What the check keeps for the current document.
#[derive(Default)]
pub(super) struct Measured {
    /// The reading's own bytes when the document was started: what the page's bytes are
    /// counted from. Lowered when a quiet reading (nothing in flight) falls below it (an old page's late drops),
    /// never raised. `None` without a hook, or before a document starts.
    pub base: Option<usize>,
    /// Bytes outside the page the reading includes now: the strip cache (`Raster`) and the
    /// keyboard (`Browser` sets the latter before each tick).
    pub strips: usize,
    pub keyboard: usize,
    /// Bytes of one strip of the cache: the renderer's next large allocation that the engine
    /// knows of (0 until a `Raster` was seen). `Raster` sets it at each tick and render.
    pub strip: usize,
    /// Bytes the engine keeps for itself and the page does not own: deliveries held until the
    /// first cut.
    pub held: Holder,
    /// What the `Net` and the store hold now (`Net::held_bytes`, `BlobStore::held_bytes`), as
    /// last sampled: immediately before each place the reading is taken that has the net in
    /// reach (`Engine::sample_held`: the tick's checks, a host call, the paint gate and what
    /// follows a paint). The net's are transient (bodies queued, not yet delivered).
    pub net_held: usize,
    pub store_held: usize,
    /// Of the store's, the work in flight (`BlobStore::in_flight_bytes`): a reading is not
    /// settled while there is any, unless the figure stands as at the previous tick.
    pub store_busy: usize,
    /// The net's and the store's work in flight as sampled at the previous tick (rolled once at
    /// the start of each tick): a figure that has not moved since is a holder that is settled
    /// (a long download), not a transient.
    pub net_prev: usize,
    pub busy_prev: usize,
    /// The host's requests in flight (the connection charge counts them).
    pub host_requests: usize,
    /// Something was delivered or decoded in this tick: its bytes are not settled yet.
    pub active: bool,
    /// `under` as of the last settled reading (rising only then), and what the alarm asked of
    /// a cut by the same rule.
    pub under: usize,
    pub alarm_cut: usize,
    /// What the alarm asked of a cut when the page was last cut: a later check takes only the
    /// rise past it, so a deficit that persists is cut for once.
    pub alarm_walked: usize,
    /// The last reading's `under` and alarm bytes, raw: a check is due when they rose past
    /// `checked` by [`MARGIN`], `checked` being the raw figure the last check was made at (or
    /// less, after a fall).
    pub raw: usize,
    pub checked: usize,
    /// `under` and the alarm's bytes at the last cut check: a cut is due again when they rise
    /// past it by [`MARGIN`].
    pub walked: usize,
    /// The page's bytes, the estimate's growth and the image charge when the last layout was
    /// allowed: what that layout then added beyond its estimate is its surprise.
    pub before: Option<(usize, usize, usize)>,
    /// What layouts on this page added beyond their estimate: the latest, or half the one
    /// before, whichever is more.
    pub surprise: usize,
    /// What the last renders allocated above the larger of their start and end, oldest first
    /// (at most [`RENDERS`]; entries age out as renders follow): the paint's room is sized from
    /// them, by [`gate_headroom`](Self::gate_headroom) and [`paint_headroom`](Self::paint_headroom).
    pub renders: VecDeque<usize>,
    /// The last check was over (by the agreed figure) and found nothing left to cut: paints go
    /// ahead.
    pub exhausted: bool,
    /// The last check cut nothing: a paint held only for the largest sample (no two agree, so
    /// no cut is due) goes ahead.
    pub gate_open: bool,
    /// The cut's and the gate's room as the last check saw them: a render re-arms the checks
    /// only when either rises past this by [`MARGIN`]. Repaints that merely vary (a drag) or
    /// age out of the ring force no check.
    pub paint_checked: (usize, usize),
    /// What the last cut was made from (the layout's cost, the tree's size, the budget): the
    /// same again means that cut changed nothing.
    pub last_cut: Option<(usize, usize, usize)>,
    /// The alarm now.
    pub alarm: HeapAlarm,
    /// The block-line episode, the cut it asked for (an eighth of the page, fixed when asked:
    /// the page shrinks after it) and whether the release was logged (once per page).
    pub frag: Frag,
    pub frag_bytes: usize,
    pub frag_logged: bool,
    /// A paint allocation failure was logged (once per page).
    pub alloc_logged: bool,
    /// After a paint allocation failure: ticks to wait before the next try, the failures in a
    /// row (the wait doubles up to 64), the bands whose damage waits for the end of the wait
    /// and whether the fixed boxes do.
    pub alloc_backoff: u32,
    pub alloc_streak: u32,
    pub parked_bands: Vec<u32>,
    pub parked_fixed: bool,
    /// Touch or a fling was on at the last tick (the wait is cancelled once per gesture).
    pub input_active: bool,
    /// A fixed box's old rect was left over a strip that was not filled yet during a scroll.
    pub fixed_left: bool,
    /// The strip cache was evicted in this episode.
    pub evicted: bool,
    /// The count and what the holders held when the paint in progress started.
    pub paint_start: Option<(usize, usize)>,
    /// The scripts' room was bound by the measured bytes on this page (logged once).
    pub clamped: bool,
    /// The alarm's internal line cannot be reached by a cut (logged once).
    pub internal_logged: bool,
    /// Cuts made on this page, by either layer: a cut after a layout is laid out again.
    pub cuts: u32,
}

/// What a check holds against the page's budget, as `Engine::page_budget` leaves it.
pub(super) struct PageBudget {
    /// Every subresource is in: nothing is still pending or queued.
    pub idle: bool,
    /// The scripts' charge, as of the walk.
    pub charge: usize,
    /// The live JS bytes, once the scripts ran.
    pub js_live: usize,
    /// The bytes the layout may take: the estimate's, within the measured layer's.
    pub budget: usize,
    /// Node slots: the parse's, plus those scripts' nodes took beyond it.
    pub slots: usize,
    /// The walk's text terms, which the cut search reuses.
    pub text: cost::TextCosts,
    /// The layout's estimated bytes, slots included.
    pub cost: usize,
    /// The slots a cut leaves spare, taken off its room.
    pub spare: usize,
    /// Whether the measured layer bound the budget below the estimate's.
    pub loss: bool,
    /// What the alarm's hard line asks beyond what the last check charged.
    pub alarm_rise: usize,
}

impl Measured {
    /// Room the cut keeps for the paint (cutting is not reversible): the largest figure two of
    /// the recent renders agree on, and the last layout's surprise (what the layout made beyond
    /// its estimate is what the paint will draw), whichever is more, never below the floor. Never
    /// `under`: stuck bytes are in `under` already. A sample nobody confirmed (one render's peak
    /// may be another thread's) cuts nothing.
    pub fn paint_headroom(&self) -> usize {
        HEADROOM.max(self.agreed()).max(self.surprise)
    }

    /// Room the paint gate keeps (holding a paint is reversible): as above, but the largest of
    /// the recent renders whether anyone confirmed it or not. The largest includes the agreed.
    pub fn gate_headroom(&self) -> usize {
        HEADROOM
            .max(self.renders.iter().copied().max().unwrap_or(0))
            .max(self.surprise)
    }

    /// The largest figure that two of the recent renders agree on (the smaller of the two), 0
    /// if no two do. No decay of its own: an entry ages out as renders follow it.
    fn agreed(&self) -> usize {
        let mut best = 0;
        for (i, &x) in self.renders.iter().enumerate() {
            for &y in self.renders.iter().skip(i + 1) {
                if x.abs_diff(y) <= x.max(y) / AGREE_DIV {
                    best = best.max(x.min(y));
                }
            }
        }
        best
    }

    /// What a render allocated above the larger of its start and end, without what the
    /// holders gained meanwhile (`rise`: other threads' bytes, which the reading leaves out).
    pub fn render_sample(start: usize, end: usize, peak: usize, rise: usize) -> usize {
        peak.saturating_sub((start + rise).max(end))
    }

    /// A render allocated `sample` bytes above the larger of its start and end. Whether either
    /// room rose past what the last check saw by [`MARGIN`]: the checks that found nothing to
    /// cut are then due again.
    pub fn painted(&mut self, sample: usize) -> bool {
        if self.renders.len() == RENDERS {
            self.renders.pop_front();
        }
        self.renders.push_back(sample);
        let (cut, gate) = self.paint_checked;
        self.paint_headroom() > cut.max(HEADROOM) + MARGIN
            || self.gate_headroom() > gate.max(HEADROOM) + MARGIN
    }

    /// A check was made: what it saw of the paint's room.
    pub fn paint_seen(&mut self) {
        self.paint_checked = (self.paint_headroom(), self.gate_headroom());
    }

    /// Nothing is delivered or decoded, and nothing held in flight is moving: a reading now
    /// is the page's. A holder whose figure equals the previous tick's is not moving: a
    /// download held for many ticks must not keep the page from ever being cut.
    pub fn settled(&self) -> bool {
        let steady = |now: usize, prev: usize| now == 0 || now == prev;
        !self.active
            && steady(self.net_held, self.net_prev)
            && steady(self.store_busy, self.busy_prev)
    }

    /// The alarm says PSRAM's largest free block is below one strip, so that the next strip
    /// of the cache may fail to allocate.
    pub fn blocked(&self) -> bool {
        matches!(self.alarm, HeapAlarm::Fragmented { largest } if largest < self.strip)
    }

    /// Nothing is in flight at all: the one reading that may lower the base for good.
    pub fn quiet(&self) -> bool {
        !self.active && self.net_held == 0 && self.store_busy == 0
    }

    /// Start of a tick: what the holders were at the last sample is the previous tick's figure.
    pub fn next_tick(&mut self) {
        self.net_prev = self.net_held;
        self.busy_prev = self.store_busy;
    }

    /// What the holders keep now: the engine's, the net's and the store's.
    pub fn held_total(&self) -> usize {
        self.held.bytes() + self.net_held + self.store_held
    }

    /// Bodies the net and the store hold (as last sampled): alive, not the page's, and off
    /// the ledger, so a decode's room leaves them out. (The engine's own holder is the held
    /// images, which `Engine::held_waiting` counts.)
    pub fn held_elsewhere(&self) -> usize {
        self.net_held + self.store_held
    }

    /// Bytes outside the page the reading includes.
    pub fn outside(&self) -> usize {
        self.strips + self.keyboard
    }

    /// The scripts and the cut take this much off the room: `under` as of the last settled
    /// reading.
    pub fn settled_under(&self) -> usize {
        self.under + self.alarm_cut
    }

    /// The layout's budget by the measured bytes: the layout, the page's other made terms
    /// (`others`: rules, images, the script charge, the live JS bytes as `made` has them, the
    /// connections), what
    /// the estimate misses (`eff − made`, as of the last settled reading; negative when it
    /// over-charges, which then holds the paint) and the paint's room, within `page_heap`.
    /// Bytes against bytes: the estimate's reserves, slack and claim, which are not bytes yet,
    /// bind its own budget and are not taken a second time here.
    pub(super) fn budget(&self, page_heap: usize, r: &Reading, others: usize) -> usize {
        let room =
            page_heap as i128 + r.made as i128 - (self.paint_headroom() + r.eff + others) as i128;
        room.max(0) as usize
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

/// The page's bytes: the reading's own bytes less the base and the document's fixed share.
pub(super) fn real_from(own: usize, base: usize) -> usize {
    own.saturating_sub(base + DOC_FIXED)
}

impl Engine {
    /// What the estimate says the page made, in one definition for every read site: the style
    /// rules, the decoded images, the layout as the last check charged it, the scripts' charge
    /// and the live JS bytes. At a check this is the ledger plus the live JS bytes; between
    /// checks (host calls, event dispatch) it moves with the facade's running terms. Reserves,
    /// slack, claim, the typing bound, the note's room and the connection charge are never in
    /// it: they are not bytes yet.
    pub(super) fn made(&self) -> usize {
        self.rules + self.images + self.js.dom.laid + self.js.dom.charge() + self.meter.used()
    }

    /// The page's budget at a check (docs/m1/truncate.md, ADR 0030): the estimate's terms, then
    /// the measured layer's, and the ledger's `before` mark for the next layout. `None` without
    /// a document or its cut state. `first` is the first cut; `connections` the connection
    /// charge.
    pub(super) fn page_budget(
        &mut self,
        first: bool,
        reading: Option<&Reading>,
        connections: usize,
    ) -> Option<PageBudget> {
        let page_heap = self.config.limits.page_heap;
        let (Some(doc), Some(cut)) = (self.doc.as_mut(), self.cut.as_ref()) else {
            return None;
        };
        // The first cut holds room back for what is still to come, so text wins: the image
        // reserve, and what is left of the stylesheet reserve. With every subresource in, only
        // the held images need room, up to the image reserve. So does a later check while the
        // image batch is still open (`image_batch`).
        let idle = self.pending.is_empty() && lock(&self.queue).is_empty();
        if idle {
            self.css_reserve = 0;
        }
        let reserve = if !first && !self.image_batch {
            self.css_reserve
        } else if idle {
            // The held images' rasters, the largest decode beyond its raster, and the bodies
            // that wait meanwhile: within the image reserve, so text wins (a page of many held
            // pictures must not lose its text to their encoded bytes).
            let held = held_reserve(
                (self.held.iter())
                    .filter_map(|h| image_cost(&h.response.body, &self.config.limits)),
            );
            (held.saturating_add(self.held_waiting))
                .min(cost::image_reserve(self.config.limits.page_heap))
        } else {
            self.css_reserve + cost::image_reserve(self.config.limits.page_heap)
        };
        // Scripts (docs/js/j2-design.md, sections 2-4): what they made and wrote is charged,
        // and a page whose scripts may run is cut with `js_heap` held back.
        let charge = if self.js.phase == dom::Phase::Off && self.js.dom.roots.is_empty() {
            0
        } else {
            self.js.dom.recount(doc);
            self.js.dom.charge()
        };
        let js_live = if self.js.ran { self.meter.used() } else { 0 };
        // The scripts keep their live bytes and their slack (`DomState::claim`).
        let js_claim = if self.js.ran {
            self.js.dom.claim(js_live)
        } else {
            0
        };
        let fixed =
            self.rules + self.images + reserve + self.js.reserve + js_claim + charge + connections;
        let mut budget = page_heap.saturating_sub(fixed);
        // Node slots: the parse's, plus those scripts' nodes took beyond it.
        let slots = cut.nodes + self.js.dom.slab_extra;
        // The cut search reuses this walk's text terms.
        let (laid, text) = cost::layout_text(doc);
        let cost = laid + cost::slab_cost(slots, cut.nodes, doc);
        // `find_cut` charges the emptied slots; the spare ones are taken off its room.
        let spare = cost::slab_spare(slots, cut.nodes);
        // The measured check (ADR 0030): the layout must fit beside what the page holds besides
        // it (its bytes, `under` as of the last settled reading) and the room for its paint,
        // within `page_heap`. Bytes against bytes: the estimate's reserves
        // and slack bind its own budget above, and are not taken a second time here. The live
        // JS bytes count whether or not the scripts started, as in `made`: bytes the runtime
        // holds before then are in the reading too.
        let others = self.rules + self.images + charge + self.meter.used() + connections;
        let measured_budget = reading.map(|r| self.measured.budget(page_heap, r, others));
        let loss = measured_budget.is_some_and(|m| m < budget);
        if let Some(m) = measured_budget {
            budget = budget.min(m);
        }
        // Below a hard line of the board's alarm the page gives up the deficit, as if it were
        // over its budget by as much; once, not at every check the deficit lasts through.
        let alarm_rise = self
            .measured
            .alarm_cut
            .saturating_sub(self.measured.alarm_walked);
        if reading.is_some() && alarm_rise > 0 {
            budget = budget.min(cost.saturating_sub(alarm_rise));
        }
        if let Some(r) = reading {
            let held = self.ledger + js_live;
            let after = self.rules + self.images + charge + cost + js_live;
            self.measured.before = Some((r.real, after.saturating_sub(held), self.images));
        }
        Some(PageBudget {
            idle,
            charge,
            js_live,
            budget,
            slots,
            text,
            cost,
            spare,
            loss,
            alarm_rise,
        })
    }

    /// The reading's own bytes: the count, less what holders report and the bytes outside the
    /// page, plus the device allocator's cost per block. `None` without a hook.
    pub(super) fn own_bytes(&self) -> Option<usize> {
        let hooks = self.config.heap?;
        self.refresh_model();
        let h = &self.measured;
        let used = (hooks.used)()
            .saturating_sub(h.held_total())
            .saturating_sub(h.outside());
        Some(used + (hooks.blocks)() * self.config.limits.block_cost)
    }

    /// The reading now (None without a hook or a document started): the page's bytes against
    /// what it made, with `under` updated by the rule that it rises only at a settled reading.
    /// A rise that is not settled yet marks the page dirty, so the next tick looks again.
    pub(super) fn measure(&mut self) -> Option<Reading> {
        let own = self.own_bytes()?;
        let internal = (self.config.heap?.internal)();
        let settled = self.measured.settled();
        let quiet = self.measured.quiet();
        let base = self.measured.base.as_mut()?;
        // The old page's late drops: what the page is counted from only goes down, and only at
        // a reading with nothing in flight: a holder that counts some bytes twice for a moment
        // (a tally and a queue) would lower it for good, and a figure that merely stands is
        // not known to be right.
        if quiet {
            *base = (*base).min(own);
        }
        let real = real_from(own, *base);
        let made = self.made();
        let raw = real.saturating_sub(made);
        let alarm = self.alarm_cut(internal, real, settled);
        let h = &mut self.measured;
        if settled || raw <= h.under {
            h.under = raw;
        }
        if settled || alarm <= h.alarm_cut {
            h.alarm_cut = alarm;
        }
        // What a cut charged for is charged for no more once it falls.
        h.walked = h.walked.min(h.under + h.alarm_cut);
        h.alarm_walked = h.alarm_walked.min(h.alarm_cut);
        h.raw = raw + alarm;
        // A rise acts only past the margin above the level last checked (what a fall left),
        // so the allocator's noise, a few KB a tick, forces no check.
        h.checked = h.checked.min(h.raw);
        if h.raw > h.checked + MARGIN {
            self.dirty = true;
        }
        let under = self.measured.settled_under();
        Some(Reading {
            real,
            eff: real.min(made + self.measured.under),
            made,
            under,
        })
    }

    /// Growth is refused (subresource starts, prefetch, script writes) while the alarm is below
    /// a line: at once, and until it clears. Prefetch counts as growth, so any alarm (Soft
    /// included) skips it.
    pub(super) fn growth_refused(&self) -> bool {
        self.measured.alarm != HeapAlarm::Ok
    }

    /// Whether the check should cut now: `under` (and the alarm's bytes) rose past what the
    /// last cut check charged by the margin, or the paint would not fit beside the page and a cut can still
    /// help.
    pub(super) fn needs_cut(&self, r: &Reading) -> bool {
        let page_heap = self.config.limits.page_heap;
        r.under > self.measured.walked + MARGIN
            || (!self.measured.exhausted && r.eff + self.measured.paint_headroom() > page_heap)
            || (!self.measured.gate_open && r.eff + self.measured.gate_headroom() > page_heap)
    }

    /// Before a paint: whether it goes ahead, the page and the paint's headroom fitting
    /// together (or a cut having nothing left to give). If not, the paint waits and the page is
    /// checked again. If so, the peak is kept until [`painted`](Self::painted).
    ///
    /// The gate keeps the larger figure (`gate_headroom`), the cut the agreed one: a paint waits
    /// for a check that may cut, and what the larger figure adds to the agreed one is waived
    /// once a check cut nothing (`gate_open`: no two renders agree on the larger sample, so none
    /// is the page's own yet).
    pub(super) fn paint_gate(&mut self) -> bool {
        let Some(r) = self.measure() else {
            return true;
        };
        let page_heap = self.config.limits.page_heap;
        let h = &self.measured;
        let cut_due = r.real + h.paint_headroom() > page_heap && !h.exhausted;
        let gate_only = r.real + h.gate_headroom() > page_heap && !h.gate_open;
        if cut_due || gate_only {
            self.dirty = true;
            return false;
        }
        // The renderer's next strip may fail: wait for the one cut (`fragmented_cut`).
        if self.measured.blocked() && self.measured.frag != Frag::Released {
            if self.measured.frag == Frag::Clear {
                self.measured.frag = Frag::Held;
            }
            self.dirty = true;
            return false;
        }
        if let Some(hooks) = self.config.heap {
            self.measured.paint_start = Some(((hooks.used)(), self.measured.held_total()));
            (hooks.track_peak)(true);
        }
        true
    }

    /// After a paint that `paint_gate` let through: what it allocated and gave back, if it drew
    /// anything (`drew`). The holders were read just before (`sample_held`), as at its start.
    pub(super) fn painted(&mut self, drew: bool) {
        let (Some((start, held_start)), Some(hooks)) =
            (self.measured.paint_start.take(), self.config.heap)
        else {
            return;
        };
        let end = (hooks.used)();
        let peak = (hooks.peak)();
        (hooks.track_peak)(false);
        if drew {
            let rise = self.measured.held_total().saturating_sub(held_start);
            let sample = Measured::render_sample(start, end, peak, rise);
            if self.measured.painted(sample) {
                self.measured.exhausted = false;
                self.measured.gate_open = false;
                self.dirty = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: usize = 1 << 20;

    #[test]
    fn a_guard_adds_on_creation_and_subtracts_once_on_drop() {
        let holder = Holder::default();
        let a = holder.hold(100);
        let b = holder.hold(50);
        assert_eq!(holder.bytes(), 150);
        drop(a);
        assert_eq!(holder.bytes(), 50);
        drop(b);
        assert_eq!(holder.bytes(), 0);
    }

    #[test]
    fn the_gate_keeps_the_largest_render_and_the_cut_the_agreed_one() {
        let mut m = Measured::default();
        // Before the first render: the floor, then the last layout's surprise.
        assert_eq!(
            (m.gate_headroom(), m.paint_headroom()),
            (HEADROOM, HEADROOM)
        );
        m.before = Some((MB, 100 << 10, 0));
        m.laid_out(3 * MB, 0);
        let surprise = 2 * MB - (100 << 10);
        assert_eq!(m.paint_headroom(), surprise);
        // One render's sample is held against at once (the gate) but cuts nothing: no two
        // agree. The headroom is the more of that and the surprise.
        assert!(m.painted(3 * MB));
        assert_eq!(m.gate_headroom(), 3 * MB);
        assert_eq!(m.paint_headroom(), surprise);
        // A second within 25 % of the larger agrees: the smaller of the two is taken.
        assert!(m.painted(3 * MB * 4 / 5));
        assert_eq!(m.paint_headroom(), 3 * MB * 4 / 5);
        assert_eq!(m.gate_headroom(), 3 * MB);
        // Small repaints in between do not disturb it: they agree among themselves, the
        // large ones with each other.
        for _ in 0..3 {
            m.painted(64 << 10);
            m.painted(3 * MB);
        }
        assert_eq!(m.paint_headroom(), 3 * MB);
        // More than 25 % apart is no agreement.
        let mut m = Measured::default();
        m.painted(MB);
        m.painted(MB * 4 / 3 + 1);
        assert_eq!(m.paint_headroom(), HEADROOM);
        assert_eq!(m.gate_headroom(), MB * 4 / 3 + 1);
        // Entries age out of the ring: eight small renders push the large ones off.
        let mut m = Measured::default();
        m.painted(3 * MB);
        m.painted(3 * MB);
        assert_eq!(m.paint_headroom(), 3 * MB);
        for _ in 0..RENDERS {
            m.painted(0);
        }
        assert_eq!(
            (m.gate_headroom(), m.paint_headroom()),
            (HEADROOM, HEADROOM)
        );
    }

    #[test]
    fn a_render_that_moves_neither_figure_says_so() {
        let mut m = Measured::default();
        m.painted(0);
        assert!(!m.painted(0), "below the floor, nothing moved");
    }

    #[test]
    fn repaints_that_vary_below_what_the_last_check_saw_rearm_nothing() {
        let mut m = Measured::default();
        assert!(m.painted(2 * MB));
        m.painted(2 * MB);
        m.paint_seen();
        // A drag: samples that vary, and large ones that age out and come back.
        for i in 0..4 * RENDERS {
            let sample = if i % 5 == 0 {
                2 * MB
            } else {
                (300 + 40 * (i % 7)) << 10
            };
            assert!(!m.painted(sample), "render {i} re-armed the check");
        }
        // A rise past it does.
        assert!(m.painted(3 * MB));
    }

    #[test]
    fn a_render_sample_leaves_out_what_the_holders_gained() {
        // Another thread's 3 MB in the peak and at the end: not the render's.
        assert_eq!(
            Measured::render_sample(MB, 4 * MB, 4 * MB + 100, 3 * MB),
            100
        );
        assert_eq!(Measured::render_sample(MB, MB, 2 * MB, 0), MB);
        assert_eq!(Measured::render_sample(MB, MB, MB, 5), 0);
    }

    #[test]
    fn the_surprise_follows_layouts_beyond_their_estimate() {
        let mut m = Measured {
            before: Some((MB, 100 << 10, 0)),
            ..Measured::default()
        };
        m.laid_out(3 * MB, 0);
        assert_eq!(m.surprise, 2 * MB - (100 << 10));
        // Images decoded meanwhile are not a surprise; the old one decays.
        m.before = Some((3 * MB, 0, 0));
        m.laid_out(4 * MB, MB);
        assert_eq!(m.surprise, (2 * MB - (100 << 10)) / 2);
    }
}
