//! Restyle and relayout: `Engine::resolve`, one pass over the styled page.

use blitz_dom::NodeId;

use super::Engine;
use super::damage::{border_rect, box_owner, collect_bounds};
use super::input::is_control;
use super::render::{fixed_boxes, in_fixed};
use crate::phase::{Phase, timed};

impl Engine {
    /// Restyle and relayout, collecting damage unless a full redraw is due anyway.
    pub(super) fn resolve(&mut self) {
        // Animation time, in seconds: the test clock when one is set.
        let now_ms = self.now_ms();
        let now = now_ms / 1000.0;
        #[cfg(test)]
        {
            self.resolves += 1;
        }
        let Some(doc) = self.doc.as_mut() else {
            self.dirty = false;
            self.animating = false;
            return;
        };
        // `resolve()` would ingest loaded resources itself, after the point where damage
        // is read; ingest them first so their restyle is seen.
        doc.handle_messages();
        if doc.has_pending_critical_resources() {
            return;
        }
        if doc.root_node().first_element_child().is_some() {
            crate::dom::DomFacade::disable_detached_sheets(doc);
            timed(Phase::Style, || doc.resolve_stylist(now));
        }
        // Styles can show what was hidden (a late stylesheet, `:hover`, `<details>`), so the
        // styled page is checked against the budget before every layout. Until the first cut,
        // nothing is laid out (`dirty` stays set, so the next tick tries again).
        if !timed(Phase::Cut, || self.fit_page()) {
            return;
        }
        let Some(doc) = self.doc.as_mut() else { return };
        let track = !self.full;
        let touched = std::mem::take(&mut self.touched);
        let fixed = fixed_boxes(doc);
        let mut restyled = Vec::new();
        if track {
            // Styles are resolved above. Only controls repaint without a restyle or resize
            // (caret, checkmark); a tap on the page itself must not damage the whole body.
            let mut candidates: Vec<NodeId> = touched
                .iter()
                .copied()
                .filter(|&id| is_control(doc, box_owner(doc, id)))
                .collect();
            candidates.extend(
                doc.tree()
                    .iter()
                    .filter(|(_, n)| n.damage().is_some_and(|d| !d.is_empty()))
                    .map(|(id, _)| id),
            );
            for id in candidates {
                if in_fixed(doc, &fixed, id) {
                    self.fixed_dirty = true;
                } else {
                    restyled.push(box_owner(doc, id));
                }
            }
        }
        let old: Vec<_> = restyled
            .iter()
            .map(|&id| (self.bounds.get(id), self.bounds.ink(id)))
            .collect();
        timed(Phase::Layout, || doc.resolve(now));
        self.measure_layout(now);
        let Some(doc) = self.doc.as_mut() else { return };
        let bounds = collect_bounds(doc);
        if track {
            for (&id, (was, ink)) in restyled.iter().zip(old) {
                let now = bounds.get(id);
                // A box with a shadow or outline that kept its place and what it paints
                // outside its border box (a background change, a transition frame) repaints
                // its border box only. Other boxes keep their visual rect, which is barely
                // larger, so their damage stays as it was.
                if was.is_some() && was == now && ink.is_some() && ink == bounds.ink(id) {
                    let rect = doc.get_node(id).and_then(|node| border_rect(doc, node));
                    self.damage.extend(rect);
                } else {
                    self.damage.extend(was.into_iter().chain(now));
                }
            }
            let mut moved = Vec::new();
            self.bounds.diff(&bounds, &mut moved);
            for (id, r) in moved {
                if in_fixed(doc, &fixed, id) {
                    self.fixed_dirty = true;
                } else {
                    self.damage.push(r);
                }
            }
            self.damage.retain(|r| !r.is_empty());
        }
        self.bounds = bounds;
        self.dirty = false;
        self.animating = doc.is_animating();
        self.resolved_at = now_ms;
    }
}
