//! The facade's accounting of the page's charge: the room check before a write, the recount that
//! settles the running count, and the charge and refund of the nodes and bytes a write moves.

use super::*;

impl DomFacade<'_> {
    /// Fail unless `extra` more bytes of charge fit beside the live JS bytes and their slack;
    /// recount the page first if they do not.
    pub(super) fn room_for(&mut self, extra: usize) -> Result<(), DomError> {
        self.room_for_in_tree(extra, false).map(|_| ())
    }

    /// `room_for` for `extra` bytes of nodes already in the tree (`in_tree`): a recount counts
    /// them itself, and then only it has to fit. Returns whether a recount counted them.
    pub(super) fn room_for_in_tree(
        &mut self,
        extra: usize,
        in_tree: bool,
    ) -> Result<bool, DomError> {
        if self.st.fits(extra) {
            return Ok(false);
        }
        let recounted = self.settle_with(if in_tree { extra } else { 0 });
        if in_tree && recounted && self.st.fits(0) {
            Ok(true)
        } else if self.st.fits(extra) {
            Ok(false)
        } else {
            #[allow(unused_mut)]
            let mut detail = format!(
                "page heap exhausted: {extra} B more needed, charge {} B, JS live {} B, room {} B",
                self.st.charge(),
                self.st.meter.used(),
                self.st.room()
            );
            // The claim's terms, for measurement tools.
            #[cfg(feature = "alloc-tag")]
            detail.push_str(&format!(
                " (laid {} B, detached {} B, written {} B, fresh {} B, slack {} B, crossing {} B)",
                self.st.laid,
                self.st.detached,
                self.st.written_connected,
                self.st.fresh,
                js_slack(self.st.meter.used()),
                self.st.crossing.get()
            ));
            Err(self.refuse(Refusal::Heap, detail))
        }
    }

    /// `room_for` for a create of up to `nodes` nodes and `extra` bytes: the slots they would
    /// take past the free ones count against `Limits::dom_nodes`, and a slab buffer they would
    /// grow needs room for the new buffer (allocated while the old one is still alive).
    pub(super) fn room_for_nodes(&mut self, nodes: usize, extra: usize) -> Result<(), DomError> {
        let top = self.st.top as usize;
        let vacant = top.saturating_sub(self.doc.tree().len());
        let new = nodes.saturating_sub(vacant);
        if new == 0 {
            return self.room_for(extra);
        }
        if top + new > self.st.dom_nodes {
            return Err(self.refuse(
                Refusal::Slots,
                format!(
                    "node slots exhausted: {top} in use, {new} more needed, cap {}",
                    self.st.dom_nodes
                ),
            ));
        }
        // Slot 0 is the slab's sentinel.
        let len = top + 1;
        let growth = if len + new > cost::slab_capacity(len) {
            cost::slab_capacity(len + new) * cost::SLOT
        } else {
            0
        };
        self.room_for(extra + growth)
    }

    /// Recount the charge and the page's terms from the tree, if they changed since the last
    /// recount: what `fresh` and the ledger kept of nodes that left the page goes. Only ever
    /// lowers the total (the running count is an upper bound, and lowering the page's terms
    /// under JS bytes already taken would pass the budget).
    /// Returns whether the recount was taken.
    pub(crate) fn settle(&mut self) -> bool {
        self.settle_with(0)
    }

    /// `settle`, where the tree holds `pending` bytes of charge more than the running count
    /// (nodes just parsed in, about to be charged): a recount up to that much higher is taken.
    pub(super) fn settle_with(&mut self, pending: usize) -> bool {
        if self.st.settled_at == self.st.changes {
            return false;
        }
        self.recount_with(pending)
    }

    /// The recount before a keystroke is refused: typing changes no script count, so it is taken
    /// whatever `changes` says, with the `typed` bytes the bound held for it (the recount now
    /// counts the field's text). Returns whether it was taken.
    pub(crate) fn settle_typed(&mut self, typed: usize) -> bool {
        self.recount_with(typed)
    }

    pub(super) fn recount_with(&mut self, pending: usize) -> bool {
        if self.st.room == usize::MAX {
            return false;
        }
        #[cfg(test)]
        RECOUNTS.with(|r| r.set(r.get() + 1));
        let st = &mut *self.st;
        let before = (
            st.detached,
            st.written_connected,
            st.fresh,
            st.laid,
            st.laid_glyphs,
        );
        let total = st.charge() + st.laid;
        st.recount(self.doc);
        let (laid, glyphs) = cost::settled_cost(self.doc, &mut st.bound);
        st.laid = laid + cost::slab_cost(st.parsed + st.slab_extra, st.parsed, self.doc);
        st.laid_glyphs = glyphs;
        let taken = st.charge() + st.laid <= total.saturating_add(pending);
        if !taken {
            (
                st.detached,
                st.written_connected,
                st.fresh,
                st.laid,
                st.laid_glyphs,
            ) = before;
        }
        st.sync();
        st.settled_at = st.changes;
        taken
    }

    /// A node the facade made: charge it as detached, note its slots, and count its
    /// attributes and comment text as written by the script.
    pub(super) fn created(&mut self, id: NodeId) {
        let mut ids = Vec::new();
        subtree_ids(self.doc, id, &mut ids);
        for &i in &ids {
            self.st.note_slot(i);
            if let Some(n) = self.doc.get_node(i) {
                let w = written_of(n);
                if w > 0 {
                    self.st.written.insert(i, w);
                }
            }
        }
        self.st.detached += subtree_cost(self.doc, id);
        self.st.roots.push(id);
        self.st.touch();
        self.sync();
    }

    /// Move a subtree's charge for leaving or joining the document. `cost` and `written` were
    /// measured before the move. Joining is charge-neutral: what was detached becomes fresh
    /// (laid out at the next cut check) and written.
    pub(super) fn moved(&mut self, id: NodeId, was_connected: bool, cost: usize, written: usize) {
        self.st.tree += 1;
        let now = self.connected(id);
        match (was_connected, now) {
            (false, true) => {
                self.st.detached = self.st.detached.saturating_sub(cost);
                self.st.fresh += cost.saturating_sub(2 * written);
                self.st.written_connected += written;
            }
            (true, false) => {
                self.st.detached += cost;
                self.st.written_connected = self.st.written_connected.saturating_sub(written);
                self.st.roots.push(id);
            }
            _ => {}
        }
        self.sync();
    }

    /// Measure a subtree before a move.
    pub(super) fn measure(&self, id: NodeId) -> (bool, usize, usize) {
        (
            self.connected(id),
            subtree_cost(self.doc, id),
            self.st.subtree_written(self.doc, id),
        )
    }

    /// The bound (`cost::WriteBound::field`) on what setting attribute `name` of connected
    /// element `id` to `value` makes its text field lay out: Blitz lays a field's `value` out
    /// as it is set, inside the script's call; the placeholder and a `type` that makes a text
    /// field are laid out after the next check.
    /// `value` is `None` for a removal (which a `type` makes a text field too).
    pub(super) fn field_bound(&mut self, id: NodeId, name: &str, value: Option<&str>) -> usize {
        let Some(node) = self.doc.get_node(id) else {
            return 0;
        };
        let Some(e) = node.element_data() else {
            return 0;
        };
        let field = cost::is_editor(node);
        let bound = &mut self.st.bound;
        match name {
            "value" if field => {
                let (old, _, multiline) = cost::editor_texts(node);
                // A textarea shows its text until its editor exists; then `value` is its text.
                if multiline && e.text_input_data().is_none() {
                    return 0;
                }
                let value = value.unwrap_or("");
                bound.field(self.doc, id, value, (old.len(), value.len()), false)
            }
            "placeholder" if field => {
                let old = e.attr(local_name!("placeholder")).map_or(0, str::len);
                let value = value.unwrap_or("");
                bound.field(self.doc, id, value, (old, value.len()), true)
            }
            "type"
                if !field && e.name.local == local_name!("input") && cost::is_text_type(value) =>
            {
                let (v, p, _) = cost::editor_texts(node);
                bound.field(self.doc, id, &v, (0, v.len()), false)
                    + bound.field(self.doc, id, p, (0, p.len()), true)
            }
            _ => 0,
        }
    }

    /// Charge `new` written bytes of a node in place of `old`: room-checked when they grow.
    pub(super) fn charge_written(
        &mut self,
        id: NodeId,
        old: usize,
        new: usize,
    ) -> Result<(), DomError> {
        if new > old {
            self.room_for(2 * (new - old))?;
        }
        let connected = self.connected(id);
        let w = self.st.written.entry(id).or_default();
        let before = *w;
        *w = (*w + new).saturating_sub(old);
        let after = *w;
        if connected {
            self.st.written_connected = (self.st.written_connected + after).saturating_sub(before);
        } else {
            self.st.detached = (self.st.detached + 2 * new).saturating_sub(2 * old);
        }
        self.sync();
        Ok(())
    }
}

/// Free a detached subtree and its charge.
pub(crate) fn release_now(doc: &mut BaseDocument, st: &mut DomState, id: NodeId) {
    let Some(n) = doc.get_node(id) else { return };
    if n.parent.is_some() || n.flags.is_in_document() {
        return;
    }
    // Templates in the subtree take their content with them.
    let mut ids = Vec::new();
    subtree_ids(doc, id, &mut ids);
    let contents: Vec<NodeId> = ids
        .iter()
        .filter_map(|&i| doc.get_node(i)?.element_data()?.template_contents)
        .collect();
    let cost = subtree_cost(doc, id);
    #[cfg(feature = "js-modules")]
    st.scripts_new.retain(|s| !ids.contains(s));
    doc.mutate().remove_and_drop_node(id);
    st.detached = st.detached.saturating_sub(cost);
    st.roots.retain(|&r| r != id);
    st.sync();
    for c in contents {
        st.contents.remove(&c);
        release_now(doc, st, c);
    }
}

/// A `<style>` whose text becomes `css`; `joining` when it joins the page with this write (a
/// script made it, so no parse charged it).
pub(super) struct StyleChange {
    pub id: NodeId,
    /// Where it is or goes: what decides whether it is a page's sheet or a shadow tree's.
    pub at: NodeId,
    pub css: String,
    pub joining: bool,
}

impl DomFacade<'_> {
    /// Room for the sheets of the `<style>`s a write changes (or connects): refused
    /// past the room as a constructed sheet's `replaceSync` is. Returns what to record once the
    /// write is done (`style_charged`): the element, the parse's charge for it, its new charge.
    pub(super) fn style_room(
        &mut self,
        changes: Vec<StyleChange>,
    ) -> Result<Vec<(NodeId, usize, usize)>, DomError> {
        let mut plan = Vec::new();
        let mut grow = 0;
        for c in changes {
            // Blitz parses a `<style>`'s sheet when its text changes, connected or not (a
            // detached one's is turned off, not dropped): a detached `<style>` holds it too.
            let (base, old) = match self.st.styles.get(&c.id) {
                Some(&e) => e,
                None if c.joining || !self.connected(c.id) => (0, 0),
                // A parsed `<style>`: the engine's rules hold its sheet.
                None => {
                    let now =
                        style_text(self.doc, c.id).map_or(0, |t| style_cost(self.doc, c.id, &t));
                    (now, now)
                }
            };
            let new = style_cost(self.doc, c.at, &c.css);
            grow += new.saturating_sub(old);
            plan.push((c.id, base, new));
        }
        if grow > 0 {
            self.room_for(grow)?;
        }
        Ok(plan)
    }

    /// Record what `style_room` found room for, once the write is done.
    pub(super) fn style_charged(&mut self, plan: Vec<(NodeId, usize, usize)>) {
        if plan.is_empty() {
            return;
        }
        for (id, base, charge) in plan {
            self.st.styles.insert(id, (base, charge));
        }
        self.st.style_bytes = (self.st.styles.values())
            .map(|&(b, c)| c.saturating_sub(b))
            .sum();
        self.sync();
    }

    /// The `<style>`s of the subtrees at `roots`, with their texts, as going to `at`.
    pub(super) fn styles_in(&self, roots: &[NodeId], at: NodeId) -> Vec<StyleChange> {
        let mut ids = Vec::new();
        for &r in roots {
            subtree_ids(self.doc, r, &mut ids);
        }
        ids.into_iter()
            .filter_map(|id| {
                let css = style_text(self.doc, id)?;
                Some(StyleChange {
                    id,
                    at,
                    css,
                    joining: !self.st.styles.contains_key(&id),
                })
            })
            .collect()
    }

    /// A `<style>` parent's text with `text` in place of the child `child` (or added, if
    /// `child` is not one of its children).
    pub(super) fn style_text_with(
        &self,
        parent: NodeId,
        child: Option<NodeId>,
        text: &str,
    ) -> Option<String> {
        let node = self.doc.get_node(parent)?;
        style_text(self.doc, parent)?;
        let mut css = String::new();
        let mut placed = false;
        for &k in &node.children {
            if Some(k) == child {
                css.push_str(text);
                placed = true;
            } else if let Some(t) = self.doc.get_node(k).and_then(Node::text_data) {
                css.push_str(&t.content);
            }
        }
        if !placed {
            css.push_str(text);
        }
        Some(css)
    }
}
