//! What the CSSOM keeps of the sheets of `<style>` and `<link>` elements: the rules the script
//! side holds an identity for or that it inserted, and what they were charged.
//!
//! A rule of a sheet is named by a path of indexes, which is a position: an insert or delete
//! before it moves what the path names. A rule the host holds an object for gets an id here,
//! and its path follows the inserts and deletes made through the facade (the only writers), so
//! the object keeps naming its rule. A sheet that is replaced (its `<style>` got new text, or
//! the element left the document and came back) drops all its entries: the ids no more resolve.
//!
//! The charge is per rule: an inserted rule carries what its insertion took, and its
//! declarations' growth; deleting it (or the rule list it was in) gives back exactly that, so no
//! rule is ever given back more than it took, and a replaced sheet gives back each entry once.

use std::collections::HashMap;

use style::stylesheets::DocumentStyleSheet;

use super::*;

/// What an entry costs outside the sheet: its slab cell, order and id slots, and its path.
pub(crate) const ENTRY_BYTES: usize = 96;

pub(crate) fn entry_bytes(depth: usize) -> usize {
    ENTRY_BYTES + depth * std::mem::size_of::<usize>()
}

struct Entry {
    id: u64,
    path: Vec<usize>,
    /// What the entry and the rule's insertion were charged.
    base: usize,
    /// What the declarations' growth was charged.
    extra: usize,
}

impl Entry {
    fn charge(&self) -> usize {
        self.base + self.extra
    }
}

/// The tracked rules of one owner's sheet.
pub(crate) struct Owner {
    /// The sheet they are of: held, so that its address stays its identity.
    sheet: DocumentStyleSheet,
    /// The engine's sheet generation at the last check.
    generation: u64,
    slab: Vec<Option<Entry>>,
    free: Vec<usize>,
    /// Slab indexes by path, lexicographically: the rules below one rule are contiguous.
    order: Vec<usize>,
    by_id: HashMap<u64, usize>,
    /// What the entries hold charged.
    pub bytes: usize,
}

impl Owner {
    fn new(sheet: DocumentStyleSheet, generation: u64) -> Self {
        Self {
            sheet,
            generation,
            slab: Vec::new(),
            free: Vec::new(),
            order: Vec::new(),
            by_id: HashMap::new(),
            bytes: 0,
        }
    }

    fn at(&self, pos: usize) -> &Entry {
        self.slab[self.order[pos]].as_ref().expect("ordered entry")
    }

    fn at_mut(&mut self, pos: usize) -> &mut Entry {
        let slot = self.order[pos];
        self.slab[slot].as_mut().expect("ordered entry")
    }

    /// Where `path` is in the order, or where it would go.
    fn locate(&self, path: &[usize]) -> Result<usize, usize> {
        self.order.binary_search_by(|&s| {
            self.slab[s]
                .as_ref()
                .expect("entry")
                .path
                .as_slice()
                .cmp(path)
        })
    }

    /// The entries from `pos` on that are below `parent` (the same prefix), as a count.
    fn below(&self, pos: usize, parent: &[usize]) -> usize {
        (pos..self.order.len())
            .take_while(|&k| self.at(k).path.starts_with(parent))
            .count()
    }

    fn add(&mut self, pos: usize, id: u64, path: Vec<usize>, base: usize) {
        let entry = Entry {
            id,
            path,
            base,
            extra: 0,
        };
        let slot = match self.free.pop() {
            Some(s) => {
                self.slab[s] = Some(entry);
                s
            }
            None => {
                self.slab.push(Some(entry));
                self.slab.len() - 1
            }
        };
        self.order.insert(pos, slot);
        self.by_id.insert(id, slot);
        self.bytes += base;
    }

    /// The id of the rule at `path`, tracking it (at the cost of its entry) if it is not.
    /// `fresh` is the id a new entry takes.
    pub fn track(&mut self, path: &[usize], fresh: u64) -> (u64, bool) {
        match self.locate(path) {
            Ok(pos) => (self.at(pos).id, false),
            Err(pos) => {
                self.add(pos, fresh, path.to_vec(), entry_bytes(path.len()));
                (fresh, true)
            }
        }
    }

    pub fn id_of(&self, path: &[usize]) -> Option<u64> {
        self.locate(path).ok().map(|pos| self.at(pos).id)
    }

    pub fn path_of(&self, id: u64) -> Option<Vec<usize>> {
        let slot = *self.by_id.get(&id)?;
        self.slab[slot].as_ref().map(|e| e.path.clone())
    }

    /// A rule was inserted at `index` of the list at `parent`: what was there and after moves
    /// up, and the new rule is tracked with `charge` (on top of its entry).
    pub fn inserted(&mut self, parent: &[usize], index: usize, id: u64, charge: usize) {
        let mut key = parent.to_vec();
        key.push(index);
        let start = self.locate(&key).unwrap_or_else(|p| p);
        let n = self.below(start, parent);
        for k in start..start + n {
            self.at_mut(k).path[parent.len()] += 1;
        }
        let at = self.locate(&key).unwrap_or_else(|p| p);
        self.add(at, id, key, entry_bytes(parent.len() + 1) + charge);
    }

    /// The rule at `index` of the list at `parent` was deleted, with the rules below it: they
    /// are gone and what they were charged is returned, and the later rules move down.
    pub fn deleted(&mut self, parent: &[usize], index: usize) -> usize {
        let mut key = parent.to_vec();
        key.push(index);
        let start = self.locate(&key).unwrap_or_else(|p| p);
        let gone = (start..self.order.len())
            .take_while(|&k| self.at(k).path.starts_with(&key))
            .count();
        let mut back = 0;
        for slot in self.order.drain(start..start + gone).collect::<Vec<_>>() {
            let e = self.slab[slot].take().expect("entry");
            back += e.charge();
            self.by_id.remove(&e.id);
            self.free.push(slot);
        }
        self.bytes = self.bytes.saturating_sub(back);
        let n = self.below(start, parent);
        for k in start..start + n {
            self.at_mut(k).path[parent.len()] -= 1;
        }
        back
    }

    /// The rule at `path` grew its declarations from `before` to `after` bytes; the charge
    /// follows (never below what it took at its insertion). Returns the change in the charge.
    pub fn grew(
        &mut self,
        path: &[usize],
        fresh: u64,
        before: usize,
        after: usize,
    ) -> (isize, bool) {
        let (_, new) = self.track(path, fresh);
        let pos = self.locate(path).expect("tracked");
        let e = self.at_mut(pos);
        let was = e.extra;
        e.extra = (e.extra + after).saturating_sub(before);
        let delta = e.extra as isize - was as isize;
        self.bytes = (self.bytes as isize + delta) as usize;
        (delta, new)
    }
}

/// The sheet of `id` as the engine holds it now: what tells that it was replaced.
fn sheet_of(doc: &BaseDocument, id: NodeId) -> Option<DocumentStyleSheet> {
    use blitz_dom::node::SpecialElementData;
    match &doc.get_node(id)?.element_data()?.special_data {
        SpecialElementData::Stylesheet(s) => Some(s.clone()),
        _ => None,
    }
}

impl DomState {
    /// Drop `id`'s entries (and give back their charge) if its sheet is not the one they are of.
    pub fn cssom_check(&mut self, doc: &BaseDocument, id: NodeId) {
        let generation = doc.stylesheet_generation();
        let Some(o) = self.cssom.get_mut(&id) else {
            return;
        };
        if o.generation == generation {
            return;
        }
        o.generation = generation;
        if sheet_of(doc, id).is_some_and(|s| s == o.sheet) {
            return;
        }
        if let Some(o) = self.cssom.remove(&id) {
            self.frees += 1;
            self.cssom_bytes = self.cssom_bytes.saturating_sub(o.bytes);
        }
    }

    /// `check`, then `f` on `id`'s entries (made if it has none), with the total kept.
    fn cssom_with<R>(
        &mut self,
        doc: &BaseDocument,
        id: NodeId,
        f: impl FnOnce(&mut Owner, &mut u64) -> R,
    ) -> Option<R> {
        self.cssom_check(doc, id);
        let o = match self.cssom.entry(id) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let sheet = sheet_of(doc, id)?;
                e.insert(Owner::new(sheet, doc.stylesheet_generation()))
            }
        };
        let before = o.bytes;
        let r = f(o, &mut self.cssom_next);
        self.cssom_bytes = (self.cssom_bytes + o.bytes).saturating_sub(before);
        Some(r)
    }

    /// The id of the rule at `path` if it is tracked.
    pub fn cssom_find(&self, id: NodeId, path: &[usize]) -> Option<u64> {
        self.cssom.get(&id)?.id_of(path)
    }

    /// The id of the rule at `path`, tracked from now on.
    pub fn cssom_track(&mut self, doc: &BaseDocument, id: NodeId, path: &[usize]) -> Option<u64> {
        self.cssom_with(doc, id, |o, next| {
            let (rule, new) = o.track(path, *next + 1);
            if new {
                *next += 1;
            }
            rule
        })
    }

    /// The path of rule `rule` of `id`'s sheet now; `None` once it is deleted or the sheet is
    /// replaced.
    pub fn cssom_path(&mut self, doc: &BaseDocument, id: NodeId, rule: u64) -> Option<Vec<usize>> {
        self.cssom_check(doc, id);
        self.cssom.get(&id)?.path_of(rule)
    }

    /// A rule of `charge` bytes was inserted at `index` of the list at `parent`.
    pub fn cssom_inserted(
        &mut self,
        doc: &BaseDocument,
        id: NodeId,
        parent: &[usize],
        index: usize,
        charge: usize,
    ) {
        self.cssom_with(doc, id, |o, next| {
            *next += 1;
            o.inserted(parent, index, *next, charge);
        });
    }

    /// The rule at `index` of the list at `parent` was deleted.
    pub fn cssom_deleted(
        &mut self,
        doc: &BaseDocument,
        id: NodeId,
        parent: &[usize],
        index: usize,
    ) {
        self.cssom_check(doc, id);
        if let Some(o) = self.cssom.get_mut(&id) {
            let before = o.bytes;
            o.deleted(parent, index);
            self.frees += 1;
            self.cssom_bytes = (self.cssom_bytes + o.bytes).saturating_sub(before);
        }
    }

    /// The declarations of the rule at `path` went from `before` to `after` bytes.
    pub fn cssom_grew(
        &mut self,
        doc: &BaseDocument,
        id: NodeId,
        path: &[usize],
        before: usize,
        after: usize,
    ) {
        self.cssom_with(doc, id, |o, next| {
            let (_, new) = o.grew(path, *next + 1, before, after);
            if new {
                *next += 1;
            }
        });
    }

    /// The recount's part: owners that lost their sheet or got another go, and the total is
    /// what the rest hold.
    pub fn cssom_recount(&mut self, doc: &BaseDocument) {
        self.frees += 1;
        self.cssom.retain(|&id, _| doc.node_has_stylesheet(id));
        let owners: Vec<NodeId> = self.cssom.keys().copied().collect();
        for id in owners {
            self.cssom_check(doc, id);
        }
        self.cssom_bytes = self.cssom.values().map(|o| o.bytes).sum();
    }
}
