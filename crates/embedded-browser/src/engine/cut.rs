//! The heap fit: cutting a styled page to the page budget (docs/m1/truncate.md).

use blitz_dom::BaseDocument;

use super::damage::Bounds;
use super::measured::PageBudget;
use super::{Engine, Held, lock};
use crate::cost;
use crate::dom::{self};
use crate::phase::{Phase, timed};
use crate::script::{LogLevel, LogLine};

/// The `id` of the note at the end of a page that was cut short (docs/m1/truncate.md). Its
/// `data-shown` attribute is the number of the document's bytes shown; a note written after
/// the page's scripts ran has none.
pub const CUT_SHORT_ID: &str = "embedded-browser-cut-short";

/// How long the first cut waits for the subresources still in flight once the page is styled
/// (ms after the first attempt, once the head's stylesheets are in). Until they are in, the cut must hold room for them: an image
/// still loading cost a test page a quarter of its text (docs/m1/truncate.md). Meanwhile nothing
/// is laid out or drawn, and the panel keeps its last frame.
const CUT_WAIT_MS: f64 = 2000.0;

/// The most images planned together when the batch closes (`plan_batch`, at most
/// `4n(3n + 2)` fit checks of `n` steps each for `n` images), so a page of thousands of images
/// plans the first `BATCH` and takes the rest greedily.
const BATCH: usize = 64;

/// Cuts and layouts at most after one layout that the measured bytes find over (ADR 0030).
const MEASURED_ROUNDS: usize = 4;

/// What cutting a styled page needs from its parse (docs/m1/truncate.md).
pub(super) struct PageCut {
    /// Nodes created and input bytes parsed, after each parse chunk.
    pub(super) marks: Vec<(u32, u32)>,
    /// Input bytes parsed, if the parse stopped early.
    pub(super) parsed: Option<usize>,
    /// Input bytes of the document, unless the download was cut and the rest is unknown.
    pub(super) total: Option<usize>,
    /// Nodes the parse created: the node slab keeps their slots after a cut.
    pub(super) nodes: usize,
    /// Whether the page was styled and cut once; until then images are held.
    pub(super) styled: bool,
    /// When the first cut was first tried (`now_ms`).
    pub(super) since: Option<f64>,
    /// Input bytes shown, once cut.
    pub(super) shown: Option<usize>,
    /// Whether the page has its note: its layout terms hold it then.
    pub(super) noted: bool,
}

impl Engine {
    /// After a layout, before anything is painted: a layout that made more than its estimate
    /// said (or whose paint would not fit beside the page) is cut now and laid out again (ADR
    /// 0030), for a few rounds at most. The paint adds to what layout made, so its headroom
    /// stays free.
    pub(super) fn measure_layout(&mut self, now: f64) {
        let Some(mut r) = self.measure() else {
            return;
        };
        self.measured.laid_out(r.real, self.images);
        for _ in 0..MEASURED_ROUNDS {
            if !self.needs_cut(&r) {
                break;
            }
            let cuts = self.measured.cuts;
            if !timed(Phase::Cut, || self.fit_page()) {
                break;
            }
            // Nothing cut (the check found nothing left to give back): stop here. A cut is
            // always laid out before anything is painted: paint walks the layout's children.
            if self.measured.cuts == cuts {
                break;
            }
            let Some(doc) = self.doc.as_mut() else { return };
            timed(Phase::Layout, || doc.resolve(now));
            let Some(after) = self.measure() else {
                return;
            };
            self.measured.laid_out(after.real, self.images);
            r = after;
        }
        self.measured.checked = self.measured.raw;
    }

    /// Cut the styled page where its layout would pass the budget, and update the ledger. The
    /// first time, also deliver the images held until then. Returns false while the first cut
    /// waits for subresources (`CUT_WAIT_MS`).
    pub(super) fn fit_page(&mut self) -> bool {
        let now = self.now_ms();
        // The page's measured bytes (ADR 0030), read once per check.
        let reading = self.measure();
        self.measured.checked = self.measured.raw;
        let typed = self.typing_due();
        // Whether the measured bytes rose past what the last check charged, or the paint would
        // not fit: a check walks the tree for it.
        let over = reading.as_ref().is_some_and(|r| self.needs_cut(r));
        let connections = self.connection_charge();
        let (Some(doc), Some(cut)) = (self.doc.as_ref(), self.cut.as_ref()) else {
            return true;
        };
        let first = !cut.styled;
        // What is shown changes only with layout-relevant damage (a display, text or tree change,
        // a late stylesheet) or a delivery (which sets `full`): skip the walk otherwise, unless
        // the measured bytes rose past what the last check charged, or the paint would not fit.
        if !first && !self.full && !over && !typed && !cost::layout_may_change(doc) {
            return true;
        }
        #[cfg(test)]
        {
            self.cut_walks += 1;
        }
        let Some(PageBudget {
            idle,
            mut charge,
            js_live,
            budget,
            slots,
            mut text,
            cost,
            spare,
            loss,
            alarm_rise,
        }) = self.page_budget(first, reading.as_ref(), connections)
        else {
            return true;
        };
        let (Some(doc), Some(cut)) = (self.doc.as_mut(), self.cut.as_mut()) else {
            return true;
        };
        // Room for the note a cut appends, so that the next check does not cut the note itself.
        let room = budget.saturating_sub(cost::NOTE).saturating_sub(spare);
        let js_try = first
            && self.js.phase == dom::Phase::Pending
            && dom::scan(doc, None, self.script_modules).kept;
        let js_room = room.saturating_sub(self.config.limits.js_heap);
        // A page that loses content to the cut waits for its subresources, up to a point: past
        // it, a request that hangs costs content, not memory.
        let since = *cut.since.get_or_insert(now);
        let wait_room = if js_try { js_room } else { room };
        if first && !idle && now - since < CUT_WAIT_MS && (cut.parsed.is_some() || cost > wait_room)
        {
            return false;
        }
        #[cfg(feature = "alloc-tag")]
        if first {
            crate::phase::mark(crate::phase::Mark::Styled);
        }
        let parse_stopped = first.then_some(cut.parsed).flatten();
        // A page that fits but whose parse stopped ends on the block the parse stopped in.
        let ends = |at: Option<cost::Cut>| {
            at.or_else(|| parse_stopped.and_then(|_| cost::last_block(doc, &text)))
        };
        let mut at = None;
        let mut js_on = false;
        if js_try {
            // Cut with the reservation; the scripts run only if that keeps all of them. Else
            // the page is cut as if it had none (the tree is not trimmed yet).
            let with = ends(cost::find_cut_in(doc, js_room, slots, &text));
            let scan = dom::scan(doc, with.as_ref().map(|c| c.node), self.script_modules);
            js_on = scan.kept && !scan.dropped;
            if js_on {
                at = with;
            } else if scan.dropped {
                self.logs.push(LogLine::new(
                    LogLevel::Warn,
                    "page cut short before a script: scripts off",
                ));
            }
        }
        if first && self.js.phase == dom::Phase::Pending {
            self.js.phase = if js_on {
                self.js.reserve = self.config.limits.js_heap;
                dom::Phase::Collect
            } else {
                dom::Phase::Off
            };
        }
        // Live JS bytes would cost the page content: let the host collect first (`tick` does,
        // then resolves again), once per tick.
        if !first && cost > budget && js_live > 0 && !self.gc_tried {
            self.gc_wanted = true;
            return false;
        }
        if !js_on {
            at = ends(
                (first || cost > budget)
                    .then(|| cost::find_cut_in(doc, room, slots, &text))
                    .flatten(),
            );
        }
        // The same situation cut once already (a page down to its note, which costs more styled
        // than made): cutting again changes nothing, so nothing is left to give back.
        let situation = (cost, doc.tree().len(), budget);
        if loss && self.measured.last_cut == Some(situation) {
            at = None;
        }
        // The note: with the input bytes shown, unless scripts ran (their nodes take slots in
        // any order, so a slot no longer maps to the bytes parsed before it).
        let mut note = parse_stopped.map(Some);
        if let (Some(_), Some(r)) = (&at, &reading)
            && r.under > 0
            && (loss || alarm_rise > 0)
        {
            // Logged once per cut the measured layer made, not for one the estimate's budget did.
            self.logs.push(LogLine::new(
                LogLevel::Warn,
                format!(
                    "page over its heap budget by measurement: {} KB held, {} KB charged, {} KB not counted",
                    r.real >> 10,
                    r.made >> 10,
                    r.under >> 10
                ),
            ));
        }
        if let Some(at) = &at {
            self.measured.cuts += 1;
            self.measured.last_cut = Some(situation);
            let figure = (!self.js.ran).then(|| {
                // Input bytes before the chunk that created the node: slab slots follow
                // creation, counted from the document node's.
                let created = Bounds::slot(at.node) - Bounds::slot(doc.root_node().id);
                let i = cut
                    .marks
                    .partition_point(|&(nodes, _)| (nodes as usize) < created);
                let before = i.checked_sub(1).map_or(0, |i| cut.marks[i].1 as usize);
                // A later cut only drops more; a node created after the parse (in a reused
                // slot) must not make it claim more.
                let at_bytes = before + at.keep_text.unwrap_or(0);
                cut.shown.map_or(at_bytes, |s| s.min(at_bytes))
            });
            note = Some(figure);
            let before = doc.tree().len();
            cost::trim(doc, at);
            // A cut that drops content is never silent (a host's whole tree can go with it).
            self.logs.push(LogLine::new(
                LogLevel::Warn,
                format!(
                    "page cut to fit the heap: {} of {before} nodes kept",
                    doc.tree().len()
                ),
            ));
            self.full = true;
            // What scripts wrote on the nodes the cut dropped goes with them.
            if charge > 0 {
                self.js.dom.recount(doc);
                charge = self.js.dom.charge();
            }
        }
        // This pass counts the fields as they are now: what was typed is in its charge.
        if std::mem::take(&mut self.typed_check) {
            self.typed_at = now;
        }
        (self.typed, self.typed_recount) = (0, false);
        self.ledger = self.rules + self.images + charge;
        self.js.charged = charge;
        let mut glyphs = text.glyphs;
        let laid = if let Some(figure) = note {
            if figure.is_some() {
                cut.shown = figure;
            }
            cut_short_note(doc, figure, cut.total);
            cut.noted = true;
            glyphs = true;
            cost::layout_cost(doc) + cost::slab_cost(slots, cut.nodes, doc)
        } else {
            cost
        };
        self.ledger += laid;
        // Later checks cut again only when `under` rises past what this one charged; a paint is
        // held until a check that is still over finds nothing left to cut.
        if let Some(r) = &reading {
            self.measured.walked = r.under;
            self.measured.alarm_walked = self.measured.alarm_cut;
            let page_heap = self.config.limits.page_heap;
            self.measured.exhausted =
                at.is_none() && r.eff + self.measured.paint_headroom() > page_heap;
            self.measured.gate_open = at.is_none();
            self.measured.paint_seen();
        }
        #[cfg(test)]
        {
            let held = std::mem::take(&mut self.held_at_host);
            if held > 0 {
                self.rises.push((held, self.ledger));
            }
        }
        // What the facade recounts from between cut checks (`DomFacade::settle`).
        let st = &mut self.js.dom;
        (st.parsed, st.laid, st.laid_at_call) = (cut.nodes, laid, laid);
        st.laid_glyphs = glyphs;
        // Text written from now on is bounded against the glyphs shown; after a cut, against
        // none (the walk saw glyphs the cut dropped).
        let fonts = match at {
            Some(_) => Default::default(),
            None => std::mem::take(&mut text.fonts),
        };
        st.bound.reset(fonts, glyphs);
        st.settled_at = st.changes;
        st.frees += 1;
        if first {
            cut.styled = true;
            if idle || now - since >= CUT_WAIT_MS {
                self.close_image_batch();
            } else {
                self.drop_held_over_room();
            }
        }
        true
    }

    /// After the first cut, with the batch still open: held images that cannot fit the room the
    /// cut left even at their cheapest choice (beside the bodies kept before them, in request
    /// order) get the placeholder now, and their bodies go, instead of waiting for the batch.
    fn drop_held_over_room(&mut self) {
        let limits = self.config.limits.clone();
        let room = (limits.page_heap).saturating_sub(
            self.ledger + self.css_reserve + self.js_held() + self.measured.held_elsewhere(),
        );
        let mut held = std::mem::take(&mut self.held);
        held.sort_by_key(|h| h.order);
        let mut kept = 0usize;
        for h in held {
            let cheapest = super::load::cheapest_peak(&h.response.body, &limits, self.config.width);
            if cheapest.is_some_and(|peak| kept.saturating_add(peak) <= room) {
                kept += h.response.body.len();
                self.held.push(h);
            } else {
                let Held {
                    url,
                    handler,
                    response,
                    guard,
                    order,
                } = h;
                self.held_waiting -= response.body.len();
                self.deliver_as(&url, handler, Ok(response), Some((None, room)), order);
                drop(guard);
            }
        }
    }

    /// Whether the image batch is open and due to close: the page was cut once, and every
    /// request made so far has answered or `CUT_WAIT_MS` passed since the first cut check.
    pub(super) fn image_batch_due(&self) -> bool {
        let Some(cut) = self.cut.as_ref().filter(|c| self.image_batch && c.styled) else {
            return false;
        };
        let idle = self.pending.is_empty() && lock(&self.queue).is_empty();
        idle || cut.since.is_some_and(|s| self.now_ms() - s >= CUT_WAIT_MS)
    }

    /// Deliver the images held so far in request order (document order for a parsed page),
    /// the first `BATCH` of them with their scales planned together within the room
    /// (`plan_batch`): greedy, one photo could take the room and grey the rest. The rest of a
    /// larger batch, and images that arrive later, are greedy.
    pub(super) fn close_image_batch(&mut self) {
        self.image_batch = false;
        let mut held = std::mem::take(&mut self.held);
        held.sort_by_key(|h| h.order);
        let rest = held.split_off(held.len().min(BATCH));
        let limits = &self.config.limits;
        // The plan counts its own bodies still waiting; the rest's wait beside every decode.
        let rest_bodies: usize = rest.iter().map(|h| h.response.body.len()).sum();
        let room = (limits.page_heap).saturating_sub(
            self.ledger
                + self.css_reserve
                + self.js_held()
                + self.measured.held_elsewhere()
                + rest_bodies,
        );
        let bodies: Vec<&[u8]> = held.iter().map(|h| &h.response.body[..]).collect();
        let plan = super::load::plan_batch(&bodies, limits, room, self.config.width);
        for (
            Held {
                url,
                handler,
                response,
                guard,
                order,
            },
            planned,
        ) in held.into_iter().zip(plan)
        {
            self.held_waiting -= response.body.len();
            self.deliver_as(&url, handler, Ok(response), Some(planned), order);
            drop(guard);
        }
        for Held {
            url,
            handler,
            response,
            guard,
            order,
        } in rest
        {
            self.held_waiting -= response.body.len();
            self.deliver(&url, handler, Ok(response), order);
            drop(guard);
        }
    }
}

/// Append the "page cut short" note at the end of the body.
fn cut_short_note(doc: &mut BaseDocument, parsed: Option<usize>, total: Option<usize>) {
    use blitz_dom::node::Attribute;
    use blitz_dom::{QualName, local_name, ns};
    let Some(body) = doc.query_selector("body").ok().flatten() else {
        return;
    };
    let mut m = doc.mutate();
    let style = "clear:both;margin:16px;padding:8px;border-top:1px solid #999; color:#555;font:14px sans-serif";
    let attr = |name: &str, value: String| Attribute {
        name: QualName::new(None, ns!(), name.into()),
        value,
    };
    // For hosts and tools: `Browser::element_by_id(CUT_SHORT_ID)` finds the note, and its
    // `data-shown` is the input bytes shown. Without a figure (scripts ran) the note says only
    // that the page was cut.
    let mut attrs = vec![attr("style", style.into()), attr("id", CUT_SHORT_ID.into())];
    let text = match parsed {
        Some(parsed) => {
            attrs.push(attr("data-shown", parsed.to_string()));
            match total {
                Some(total) => format!(
                    "Page cut short — showing the first {} KB of {} KB.",
                    parsed >> 10,
                    total >> 10
                ),
                None => format!("Page cut short — showing the first {} KB.", parsed >> 10),
            }
        }
        None => "Page cut short.".to_owned(),
    };
    let p = m.create_element(QualName::new(None, ns!(html), local_name!("p")), attrs);
    let text = m.create_text_node(&text);
    m.append_children(p, &[text]);
    m.append_children(body, &[p]);
}
