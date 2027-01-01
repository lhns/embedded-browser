//! The sheets of the `<style>` elements scripts write (docs/js/budget-gap.md, "Style sheets
//! against their bytes"): Blitz parses a `<style>`'s sheet when its text changes or it is built
//! (a clone, a parse), connected or not, and keeps it while the element lives (a detached one's
//! is turned off, not dropped). So a write that changes one is charged its sheet then, and
//! refused past the room, as a constructed sheet's `replaceSync` is.
//!
//! In the document each `<style>` has a sheet of its own; in a shadow tree the engine shares one
//! sheet among the `<style>`s of the same text (shadow-dom.md), so those are counted once per
//! distinct text, and each `<style>` that uses it for what its root holds beside
//! (`cost::shadow_style_use_cost`). The text itself is charged where every text node is (written or detached
//! bytes), so it is not counted here. A `<style>` the parse made is in the engine's rules: it
//! is seeded with that charge as its base, so only what a script adds beyond it counts.
//!
//! The charge (`StyleSheets::bytes`) is part of the scripts' charge (`DomState::charge`). It
//! follows the element, not where it is: a removed or detached `<style>` keeps its sheet's
//! charge while the element lives (JS holds it), and gives it back at the recount after the
//! element is freed.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use super::*;

/// What a `<style>`'s sheet is keyed by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Key {
    /// A sheet of its own (in the document, or detached).
    Own,
    /// The shared sheet of a shadow tree's `<style>`s of this text (its hash).
    Shared(u64),
}

#[derive(Clone, Copy, Debug)]
struct Elem {
    key: Key,
    cost: usize,
    /// What the parse charged for it (in the engine's rules): what it holds beyond that counts.
    base: usize,
}

/// The `<style>`s scripts wrote, and their sheets' charge.
#[derive(Default)]
pub(crate) struct StyleSheets {
    elems: HashMap<NodeId, Elem>,
    /// Shared sheets: the `<style>`s of each, its cost, and each use's.
    shared: HashMap<u64, (usize, usize, usize)>,
    /// The charge: each own sheet beyond its base, each shared sheet once.
    pub bytes: usize,
}

impl StyleSheets {
    fn held(&self, e: &Elem) -> usize {
        match e.key {
            Key::Own => e.cost.saturating_sub(e.base),
            Key::Shared(h) => self.shared.get(&h).map_or(0, |&(_, c, u)| c + u),
        }
    }

    /// What the charge grows by if `id`'s sheet becomes `key`, `cost`, `uses` (a shared
    /// sheet's cost per use).
    pub fn growth(&self, id: NodeId, key: Key, cost: usize, uses: usize) -> usize {
        let old = self.elems.get(&id).copied();
        if old.is_some_and(|e| e.key == key && key != Key::Own) {
            return 0;
        }
        let freed = match old {
            Some(e @ Elem { key: Key::Own, .. }) => self.held(&e),
            Some(Elem {
                key: Key::Shared(h),
                ..
            }) => self
                .shared
                .get(&h)
                .map_or(0, |&(n, c, u)| u + if n == 1 { c } else { 0 }),
            None => 0,
        };
        let added = match key {
            Key::Own => cost.saturating_sub(old.map_or(0, |e| e.base)),
            Key::Shared(h) if self.refs(h) > 0 => uses,
            Key::Shared(_) => cost + uses,
        };
        added.saturating_sub(freed)
    }

    /// Whether a shared sheet of hash `h` is in use.
    pub fn shares(&self, h: u64) -> bool {
        self.refs(h) > 0
    }

    fn refs(&self, h: u64) -> usize {
        self.shared.get(&h).map_or(0, |&(n, _, _)| n)
    }

    /// `id`'s sheet is now `key`, `cost` (`uses` per use of a shared one).
    pub fn set(&mut self, id: NodeId, key: Key, cost: usize, uses: usize) {
        let base = self.remove(id).map_or(0, |e| e.base);
        self.insert(id, Elem { key, cost, base }, uses);
    }

    /// A `<style>` the parse made and charged (in the engine's rules).
    pub fn seed(&mut self, id: NodeId, cost: usize) {
        self.insert(
            id,
            Elem {
                key: Key::Own,
                cost,
                base: cost,
            },
            0,
        );
    }

    fn insert(&mut self, id: NodeId, e: Elem, uses: usize) {
        match e.key {
            Key::Own => self.bytes += e.cost.saturating_sub(e.base),
            Key::Shared(h) => {
                let s = self.shared.entry(h).or_insert((0, e.cost, uses));
                if s.0 == 0 {
                    self.bytes += s.1;
                }
                s.0 += 1;
                self.bytes += s.2;
            }
        }
        self.elems.insert(id, e);
    }

    fn remove(&mut self, id: NodeId) -> Option<Elem> {
        let e = self.elems.remove(&id)?;
        match e.key {
            Key::Own => self.bytes -= e.cost.saturating_sub(e.base),
            Key::Shared(h) => {
                if let Some(s) = self.shared.get_mut(&h) {
                    s.0 -= 1;
                    self.bytes -= s.2;
                    if s.0 == 0 {
                        self.bytes -= s.1;
                        self.shared.remove(&h);
                    }
                }
            }
        }
        Some(e)
    }

    /// Forget the `<style>`s that are gone.
    pub fn retain(&mut self, doc: &BaseDocument) {
        let gone: Vec<NodeId> = (self.elems.keys())
            .filter(|&&id| !is_style(doc, id))
            .copied()
            .collect();
        for id in gone {
            self.remove(id);
        }
    }
}

/// Whether `id` is a `<style>` element.
fn is_style(doc: &BaseDocument, id: NodeId) -> bool {
    (doc.get_node(id).and_then(Node::element_data))
        .is_some_and(|e| e.name.local == local_name!("style"))
}

/// The text of a `<style>` element (its text children), or `None` for any other node.
pub(crate) fn style_text(doc: &BaseDocument, id: NodeId) -> Option<String> {
    let node = doc.get_node(id)?;
    if node.element_data()?.name.local != local_name!("style") {
        return None;
    }
    let mut css = String::new();
    for &k in &node.children {
        if let Some(t) = doc.get_node(k).and_then(Node::text_data) {
            css.push_str(&t.content);
        }
    }
    Some(css)
}

/// What a `<style>` with `css` holds at `at` (the element, or where it goes), without its text:
/// its sheet, and in a shadow tree what each use of the shared sheet holds.
pub(crate) fn sheet_at(doc: &BaseDocument, at: NodeId, css: &str) -> (Key, usize, usize) {
    let mut node = Some(at);
    while let Some(n) = node.and_then(|p| doc.get_node(p)) {
        if n.is_shadow_root() {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            css.hash(&mut h);
            let b = css.as_bytes();
            return (
                Key::Shared(h.finish()),
                cost::shadow_style_cost(b),
                cost::shadow_style_use_cost(b),
            );
        }
        node = n.parent;
    }
    (Key::Own, cost::style_sheet_cost(css.as_bytes()), 0)
}

/// The parsed document's `<style>`s, as the engine's rules charge them.
pub(crate) fn seed_styles(st: &mut DomState, doc: &BaseDocument) {
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        match style_text(doc, id) {
            Some(css) => st.styles.seed(id, sheet_at(doc, id, &css).1),
            None => stack.extend(node.children.iter().copied()),
        }
    }
}

/// A `<style>`'s sheet as `style_room` found room for it: the element, its key, its cost and
/// a shared sheet's cost per use.
pub(super) type Planned = (NodeId, Key, usize, usize);

/// A `<style>` whose text becomes `css`, priced where it is or goes (`at`).
pub(super) struct StyleWrite {
    pub id: NodeId,
    pub at: NodeId,
    pub css: String,
}

impl DomFacade<'_> {
    /// Room for the sheets `writes` make: refused past the room. Returns what to record once the
    /// write is done (`style_charged`).
    pub(super) fn style_room(&mut self, writes: Vec<StyleWrite>) -> Result<Vec<Planned>, DomError> {
        let mut grow = 0;
        let mut plan = Vec::new();
        for w in writes {
            // A `<style>` in a template's content is inert, as parsed template content is.
            if self.in_template(w.at) {
                continue;
            }
            let (key, cost, uses) = sheet_at(self.doc, w.at, &w.css);
            grow += self.style_growth(Some(w.id), key, cost, uses, &w.css);
            plan.push((w.id, key, cost, uses));
        }
        if grow > 0 {
            self.room_for(grow)?;
        }
        Ok(plan)
    }

    /// What making `id`'s sheet `key`, `cost`, `uses` adds (`None`: a `<style>` not made yet):
    /// with a new shadow sheet's list, its cascade data, which the engine builds at the next
    /// flush (it must fit now, or the sheet would be made and its rules left out). Nothing
    /// when the charge does not grow: a smaller sheet's list replaces the old one's.
    fn style_growth(
        &self,
        id: Option<NodeId>,
        key: Key,
        cost: usize,
        uses: usize,
        css: &str,
    ) -> usize {
        let grow = match id {
            Some(id) => self.st.styles.growth(id, key, cost, uses),
            None => match key {
                Key::Own => cost,
                Key::Shared(h) if self.st.styles.shares(h) => uses,
                Key::Shared(_) => cost + uses,
            },
        };
        #[cfg(feature = "shadow-dom")]
        if grow > 0
            && let Key::Shared(h) = key
            && !self.st.styles.shares(h)
        {
            return grow + cost::cascade_cost(1, cost::count_selectors(css.as_bytes()));
        }
        let _ = css;
        grow
    }

    /// What the `<style>`s with `texts`, made at `at` (a parse), add: as `style_room` charges
    /// them.
    pub(super) fn style_growth_new<'a>(
        &self,
        at: NodeId,
        texts: impl Iterator<Item = &'a str>,
    ) -> usize {
        if self.in_template(at) {
            return 0;
        }
        texts
            .map(|css| {
                let (key, cost, uses) = sheet_at(self.doc, at, css);
                self.style_growth(None, key, cost, uses, css)
            })
            .sum()
    }

    /// Record what `style_room` found room for, once the write is done.
    pub(super) fn style_charged(&mut self, plan: Vec<Planned>) {
        if plan.is_empty() {
            return;
        }
        for (id, key, cost, uses) in plan {
            self.st.styles.set(id, key, cost, uses);
        }
        self.sync();
    }

    /// Re-price `id` where it is, for its current text (it lost text: no room needed).
    pub(super) fn style_repriced(&mut self, id: NodeId) {
        if let Some(css) = style_text(self.doc, id) {
            let (key, cost, uses) = sheet_at(self.doc, id, &css);
            self.style_charged(vec![(id, key, cost, uses)]);
        }
    }

    /// The `<style>`s of the subtrees at `roots`, with their texts, as going to `at`: each
    /// priced where it is if a shadow root inside the subtree holds it (a moved host's shadow
    /// `<style>`s stay its shadow tree's), at `at` otherwise.
    pub(super) fn styles_in(&self, roots: &[NodeId], at: NodeId) -> Vec<StyleWrite> {
        let mut out = Vec::new();
        for &r in roots {
            let mut ids = Vec::new();
            subtree_ids(self.doc, r, &mut ids);
            for id in ids {
                let Some(css) = style_text(self.doc, id) else {
                    continue;
                };
                // The moved root itself goes to `at`; below it, walk up to the root.
                let mut own = false;
                let mut up = (id != r)
                    .then(|| self.doc.get_node(id).and_then(|n| n.parent))
                    .flatten();
                while let Some(p) = up.and_then(|p| self.doc.get_node(p)) {
                    if p.is_shadow_root() {
                        own = true;
                        break;
                    }
                    if up == Some(r) {
                        break;
                    }
                    up = p.parent;
                }
                out.push(StyleWrite {
                    id,
                    at: if own { id } else { at },
                    css,
                });
            }
        }
        out
    }

    /// A `<style>` parent's text with `text` in place of the child `child` (or added at the end,
    /// if `child` is not one of its children).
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

    /// Whether markup parsed into `id` goes into a template's content (inert: no sheets).
    pub(super) fn in_template(&self, id: NodeId) -> bool {
        let mut at = Some(id);
        while let Some(n) = at.and_then(|p| self.doc.get_node(p)) {
            let p = at.expect("checked");
            if self.st.contents.contains_key(&p)
                || n.element_data()
                    .is_some_and(|e| e.name.local == local_name!("template"))
            {
                return true;
            }
            at = n.parent;
        }
        false
    }
}
