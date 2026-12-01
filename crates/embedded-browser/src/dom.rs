//! The script side of a page (docs/js/j2-design.md, sections 2-4 and 6): its script state, the
//! [`Dom`] facade over Blitz's `DocumentMutator`, the [`HostNet`] the host requests through,
//! and the tree scans that find a page's scripts.
//!
//! - **Charge:** nodes that scripts create or detach, and attribute bytes they write, are
//!   charged to the page heap (`charge`), as `cost::detached_cost` per detached node and
//!   2 B per attribute byte of connected nodes. `fit_page` recomputes it, includes it in the
//!   ledger and the cut's budget; between resolves the facade keeps it up to date and fails a
//!   call that would pass the room left.
//! - **Detach, not drop:** removals only detach; `release` frees a detached subtree, deferred
//!   to the end of an event dispatch so Blitz's driver never indexes a freed node.
//! - **Slab:** slots that the facade's nodes take beyond the parse's high-water mark are
//!   counted (`slab_extra`), so the cut charges the emptied slots of the real slab.

use std::collections::{HashMap, HashSet};

use blitz_dom::{BaseDocument, LocalName, Node, NodeData, NodeId, QualName, local_name, ns};

use crate::blob::BlobStore;
use crate::cost;
use crate::events::NodeHandle;
use crate::net::{Net, NetError, ReqId, Request};
use crate::script::{Dom, DomError, DomRect, HostNet, NodeKind, PageScript};

/// The engine's `Net` (the HTTP cache over the wire layer), which also reaches the store.
pub(crate) trait EngineNet: Net {
    fn store(&mut self) -> &mut dyn BlobStore;
}

/// Where a document's scripts are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    /// No scripts run on this document: no host, the policy, no script, or one was dropped.
    #[default]
    Off,
    /// The scripts may run; the first cut decides.
    Pending,
    /// The first cut kept every script with the reservation: collect them.
    Collect,
    /// Waiting for `src` scripts.
    Fetching,
    /// The scripts ran; `load` is still to come.
    Started,
    Loaded,
}

/// A collected script: its element, its URL if external, and its text once in (`None` while
/// it is fetched, `Some(None)` if it failed).
pub(crate) struct Slot {
    pub node: NodeId,
    pub src: Option<String>,
    pub source: Option<Option<String>>,
}

/// One document's script state. Replaced at every navigation.
#[derive(Default)]
pub(crate) struct JsPage {
    pub phase: Phase,
    /// The host started on this document: its context exists until `unload`.
    pub ran: bool,
    /// The charge counted in the ledger by the last cut check.
    pub charged: usize,
    /// `Limits::js_heap` once the scripts run, else 0: held out of the cut's budget.
    pub reserve: usize,
    pub scripts: Vec<Slot>,
    /// Bytes of script source collected.
    pub source_bytes: usize,
    /// `src` fetches in flight, by request, with their slot.
    pub script_reqs: HashMap<ReqId, usize>,
    /// Requests made by the host.
    pub reqs: HashSet<ReqId>,
    /// The document's URL: the origin requests must match.
    pub url: String,
    pub dom: DomState,
    /// For `change` on text fields: the focused field and its value when it got focus.
    pub focus_value: Option<(NodeId, String)>,
    /// For `change` on checkboxes and radios: their checkedness before a click.
    pub toggles: Vec<(NodeId, bool)>,
}

impl JsPage {
    /// Whether the host gets events, responses and tasks.
    pub fn running(&self) -> bool {
        matches!(self.phase, Phase::Started | Phase::Loaded)
    }
}

/// What the facade keeps between calls.
#[derive(Default)]
pub(crate) struct DomState {
    /// Detached subtrees that scripts created or detached (some may have been inserted since).
    pub roots: Vec<NodeId>,
    /// Their charge.
    pub detached: usize,
    /// Attribute bytes scripts added to connected nodes.
    pub attr_bytes: usize,
    /// Charge of nodes connected since the last cut check: the next one counts them as laid out.
    pub fresh: usize,
    /// Room for the charge, set before each host call: the page budget less everything else.
    pub room: usize,
    pub script_bytes: usize,
    /// Highest node slot known allocated, and the slots allocated past the parse's.
    pub slab_top: u32,
    pub slab_extra: usize,
    /// Some write happened: restyle and lay out.
    pub mutated: bool,
    /// Form controls changed without a restyle (checkedness): repaint them.
    pub touched: Vec<NodeId>,
    /// Inside an event dispatch, `release` is deferred to its end.
    pub defer_release: bool,
    pub released: Vec<NodeId>,
}

impl DomState {
    pub fn charge(&self) -> usize {
        self.detached + 2 * self.attr_bytes + self.fresh
    }

    /// Recount the detached subtrees, forget the ones inserted or freed since, and count the
    /// fresh nodes as laid out (the cut check that calls this counts them).
    pub fn recount(&mut self, doc: &BaseDocument) {
        self.roots.retain(|&id| {
            doc.get_node(id)
                .is_some_and(|n| n.parent.is_none() && !n.flags.is_in_document())
        });
        self.roots.sort_unstable_by_key(|id| id.as_u64());
        self.roots.dedup();
        self.detached = self.roots.iter().map(|&r| subtree_cost(doc, r)).sum();
        self.fresh = 0;
    }

    fn note_slot(&mut self, id: NodeId) {
        let slot = id.as_u64() as u32;
        if slot > self.slab_top {
            self.slab_extra += (slot - self.slab_top) as usize;
            self.slab_top = slot;
        }
    }
}

/// The highest slot of the document's slab in use.
pub(crate) fn slab_top(doc: &BaseDocument) -> u32 {
    doc.tree()
        .iter()
        .map(|(id, _)| id.as_u64() as u32)
        .max()
        .unwrap_or(0)
}

pub(crate) fn id_of(h: NodeHandle) -> NodeId {
    NodeId::from_u64(h.raw())
}

pub(crate) fn handle(id: NodeId) -> NodeHandle {
    NodeHandle::from_raw(id.as_u64())
}

const FRAGMENT: &str = "#document-fragment";

/// Charge of a subtree: each node at `cost::detached_cost`.
fn subtree_cost(doc: &BaseDocument, root: NodeId) -> usize {
    let mut total = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        total += cost::detached_cost(node);
        stack.extend(node.children.iter().copied());
    }
    total
}

/// Attribute bytes of a subtree.
fn subtree_attr_bytes(doc: &BaseDocument, root: NodeId) -> usize {
    let mut total = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        total += attr_bytes(node);
        stack.extend(node.children.iter().copied());
    }
    total
}

pub(crate) fn attr_bytes(node: &Node) -> usize {
    node.attrs().map_or(0, |a| {
        a.iter().map(|a| a.name.local.len() + a.value.len()).sum()
    })
}

fn subtree_ids(doc: &BaseDocument, root: NodeId, out: &mut Vec<NodeId>) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        out.push(id);
        stack.extend(node.children.iter().copied());
    }
}

fn qual(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

fn html_name(tag: &str) -> QualName {
    QualName::new(None, ns!(html), LocalName::from(tag.to_ascii_lowercase()))
}

fn kind_of(node: &Node) -> Option<NodeKind> {
    Some(match &node.data {
        NodeData::Document(_) => NodeKind::Document,
        NodeData::Element(e) if &*e.name.local == FRAGMENT => NodeKind::Fragment,
        NodeData::Element(_) => NodeKind::Element,
        NodeData::Text(_) => NodeKind::Text,
        NodeData::Comment { .. } => NodeKind::Comment,
        _ => return None,
    })
}

/// The facade over one document, for one host call.
pub(crate) struct DomFacade<'a> {
    pub doc: &'a mut BaseDocument,
    pub st: &'a mut DomState,
}

impl DomFacade<'_> {
    fn node(&self, h: NodeHandle) -> Option<&Node> {
        let node = self.doc.get_node(id_of(h))?;
        kind_of(node).map(|_| node)
    }

    fn element(&self, h: NodeHandle) -> Option<&Node> {
        self.node(h).filter(|n| n.is_element())
    }

    fn connected(&self, id: NodeId) -> bool {
        self.doc
            .get_node(id)
            .is_some_and(|n| n.flags.is_in_document())
    }

    /// Fail unless `extra` more bytes of charge fit.
    fn room_for(&self, extra: usize) -> Result<(), DomError> {
        if self.st.charge() + extra > self.st.room {
            Err(DomError::HeapExhausted)
        } else {
            Ok(())
        }
    }

    fn check_len(&self, s: &str) -> Result<(), DomError> {
        if s.len() > self.st.script_bytes {
            Err(DomError::HeapExhausted)
        } else {
            Ok(())
        }
    }

    /// A node the facade made: charge it as detached and note its slots.
    fn created(&mut self, id: NodeId) {
        let mut ids = Vec::new();
        subtree_ids(self.doc, id, &mut ids);
        for &i in &ids {
            self.st.note_slot(i);
        }
        self.st.detached += subtree_cost(self.doc, id);
        self.st.roots.push(id);
        self.st.mutated = true;
    }

    /// Move a subtree's charge for leaving or joining the document. `cost` and `attrs` were
    /// measured before the move.
    fn moved(&mut self, id: NodeId, was_connected: bool, cost: usize, attrs: usize) {
        let now = self.connected(id);
        match (was_connected, now) {
            (false, true) => {
                self.st.detached = self.st.detached.saturating_sub(cost);
                self.st.fresh += cost;
                self.st.attr_bytes += attrs;
            }
            (true, false) => {
                self.st.detached += cost;
                self.st.attr_bytes = self.st.attr_bytes.saturating_sub(attrs);
                self.st.roots.push(id);
            }
            _ => {}
        }
    }

    /// Detach `id` from its parent, moving its charge.
    fn detach_id(&mut self, id: NodeId) {
        let Some(node) = self.doc.get_node(id) else {
            return;
        };
        if node.parent.is_none() {
            return;
        }
        let was = node.flags.is_in_document();
        let (cost, attrs) = (subtree_cost(self.doc, id), subtree_attr_bytes(self.doc, id));
        self.doc.mutate().remove_node(id);
        self.st.roots.push(id);
        self.moved(id, was, cost, attrs);
        self.st.mutated = true;
    }

    /// Change an attribute's charge by its new length against its old one.
    fn charge_attr(&mut self, id: NodeId, old: usize, new: usize) -> Result<(), DomError> {
        let connected = self.connected(id);
        if new > old {
            let extra = new - old;
            self.room_for(2 * extra)?;
            if connected {
                self.st.attr_bytes += extra;
            } else {
                self.st.detached += 2 * extra;
            }
        } else if connected {
            self.st.attr_bytes = self.st.attr_bytes.saturating_sub(old - new);
        } else {
            self.st.detached = self.st.detached.saturating_sub(2 * (old - new));
        }
        Ok(())
    }

    fn is_ancestor_or_self(&self, a: NodeId, mut n: NodeId) -> bool {
        loop {
            if n == a {
                return true;
            }
            match self.doc.get_node(n).and_then(|n| n.parent) {
                Some(p) => n = p,
                None => return false,
            }
        }
    }

    /// Parse `html` as children of `id` (in its context), charging what it made. On a charge
    /// over the room, the new children are dropped again.
    fn parse_into(&mut self, id: NodeId, html: &str) -> Result<(), DomError> {
        let before = self.doc.get_node(id).map_or(0, |n| n.children.len());
        {
            let mut m = self.doc.mutate();
            blitz_html::DocumentHtmlParser::parse_inner_html_into_mutator(&mut m, id, html);
        }
        let new: Vec<NodeId> = self
            .doc
            .get_node(id)
            .map(|n| n.children[before..].to_vec())
            .unwrap_or_default();
        let cost: usize = new.iter().map(|&c| subtree_cost(self.doc, c)).sum();
        if self.room_for(cost).is_err() {
            let mut m = self.doc.mutate();
            for c in new {
                m.remove_and_drop_node(c);
            }
            return Err(DomError::HeapExhausted);
        }
        let mut ids = Vec::new();
        for &c in &new {
            subtree_ids(self.doc, c, &mut ids);
        }
        for i in ids {
            self.st.note_slot(i);
        }
        if self.connected(id) {
            self.st.fresh += cost;
            self.st.attr_bytes += new
                .iter()
                .map(|&c| subtree_attr_bytes(self.doc, c))
                .sum::<usize>();
        } else {
            self.st.detached += cost;
        }
        self.st.mutated = true;
        Ok(())
    }

    fn selector<T>(&self, r: Result<T, impl std::fmt::Debug>, sel: &str) -> Result<T, DomError> {
        r.map_err(|_| DomError::Syntax(sel.to_owned()))
    }

    fn style_block<R>(
        &self,
        h: NodeHandle,
        f: impl FnOnce(&style::properties::PropertyDeclarationBlock) -> R,
    ) -> Option<R> {
        let el = self.element(h)?.element_data()?;
        let block = el.style_attribute.as_ref()?;
        let guard = self.doc.guard().read();
        Some(f(block.read_with(&guard)))
    }

    /// Mark the radio buttons of `id`'s group other than `id` unchecked.
    fn uncheck_group(&mut self, id: NodeId) {
        let radio = |node: &Node| {
            let el = node.element_data()?;
            (el.name.local == local_name!("input") && el.attr(local_name!("type")) == Some("radio"))
                .then(|| el.attr(local_name!("name")).map(str::to_owned))
                .flatten()
        };
        let Some(group) = self.doc.get_node(id).and_then(radio) else {
            return;
        };
        let peers: Vec<NodeId> = self
            .doc
            .tree()
            .iter()
            .filter(|(i, n)| *i != id && radio(n).is_some_and(|g| g == group))
            .map(|(i, _)| i)
            .collect();
        for p in peers {
            if let Some(c) = self
                .doc
                .get_node_mut(p)
                .and_then(|n| n.element_data_mut())
                .and_then(|e| e.checkbox_input_checked_mut())
                && *c
            {
                *c = false;
                self.st.touched.push(p);
            }
        }
    }
}

impl Dom for DomFacade<'_> {
    fn document(&self) -> NodeHandle {
        handle(self.doc.root_node().id)
    }

    fn document_element(&self) -> Option<NodeHandle> {
        self.doc
            .root_node()
            .children
            .iter()
            .copied()
            .find(|&c| self.doc.get_node(c).is_some_and(Node::is_element))
            .map(handle)
    }

    fn head(&self) -> Option<NodeHandle> {
        let html = id_of(self.document_element()?);
        self.child_named(html, "head")
    }

    fn body(&self) -> Option<NodeHandle> {
        let html = id_of(self.document_element()?);
        self.child_named(html, "body")
    }

    fn kind(&self, node: NodeHandle) -> Option<NodeKind> {
        self.node(node).and_then(kind_of)
    }

    fn tag(&self, node: NodeHandle) -> Option<String> {
        let el = self.element(node)?.element_data()?;
        (&*el.name.local != FRAGMENT).then(|| el.name.local.to_string())
    }

    fn parent(&self, node: NodeHandle) -> Option<NodeHandle> {
        self.node(node)?.parent.map(handle)
    }

    fn children(&self, node: NodeHandle) -> Vec<NodeHandle> {
        self.node(node).map_or(Vec::new(), |n| {
            n.children
                .iter()
                .filter(|&&c| self.doc.get_node(c).and_then(kind_of).is_some())
                .map(|&c| handle(c))
                .collect()
        })
    }

    fn first_child(&self, node: NodeHandle) -> Option<NodeHandle> {
        self.children(node).first().copied()
    }

    fn last_child(&self, node: NodeHandle) -> Option<NodeHandle> {
        self.children(node).last().copied()
    }

    fn next_sibling(&self, node: NodeHandle) -> Option<NodeHandle> {
        let parent = self.parent(node)?;
        let kids = self.children(parent);
        let at = kids.iter().position(|&k| k == node)?;
        kids.get(at + 1).copied()
    }

    fn previous_sibling(&self, node: NodeHandle) -> Option<NodeHandle> {
        let parent = self.parent(node)?;
        let kids = self.children(parent);
        let at = kids.iter().position(|&k| k == node)?;
        at.checked_sub(1).map(|i| kids[i])
    }

    fn text(&self, node: NodeHandle) -> String {
        let Some(n) = self.node(node) else {
            return String::new();
        };
        match &n.data {
            NodeData::Text(t) => t.content.clone(),
            NodeData::Comment { contents } => contents.clone(),
            _ => n.text_content(),
        }
    }

    fn is_connected(&self, node: NodeHandle) -> bool {
        self.node(node).is_some_and(|n| n.flags.is_in_document())
    }

    fn exists(&self, node: NodeHandle) -> bool {
        self.node(node).is_some()
    }

    fn element_by_id(&self, id: &str) -> Option<NodeHandle> {
        self.doc.get_element_by_id(id).map(handle)
    }

    fn template_content(&mut self, node: NodeHandle) -> Option<NodeHandle> {
        let el = self.element(node)?.element_data()?;
        if el.name.local != local_name!("template") {
            return None;
        }
        let id = id_of(node);
        let content = self.doc.mutate().template_contents(id);
        self.st.note_slot(content);
        Some(handle(content))
    }

    fn attr(&self, node: NodeHandle, name: &str) -> Option<String> {
        let el = self.element(node)?.element_data()?;
        el.attr(LocalName::from(name)).map(str::to_owned)
    }

    fn attrs(&self, node: NodeHandle) -> Vec<(String, String)> {
        self.element(node)
            .and_then(Node::attrs)
            .map_or(Vec::new(), |a| {
                a.iter()
                    .map(|a| (a.name.local.to_string(), a.value.clone()))
                    .collect()
            })
    }

    fn set_attr(&mut self, node: NodeHandle, name: &str, value: &str) -> Result<(), DomError> {
        self.check_len(value)?;
        if self.element(node).is_none() || name.is_empty() {
            return Ok(());
        }
        let id = id_of(node);
        let old = self.attr(node, name).map_or(0, |v| v.len() + name.len());
        self.charge_attr(id, old, name.len() + value.len())?;
        self.doc.mutate().set_attribute(id, qual(name), value);
        self.st.mutated = true;
        Ok(())
    }

    fn remove_attr(&mut self, node: NodeHandle, name: &str) {
        let Some(old) = self.attr(node, name) else {
            return;
        };
        let id = id_of(node);
        let _ = self.charge_attr(id, old.len() + name.len(), 0);
        self.doc.mutate().clear_attribute(id, qual(name));
        self.st.mutated = true;
    }

    fn create_element(&mut self, tag: &str) -> Result<NodeHandle, DomError> {
        self.check_len(tag)?;
        self.room_for(cost::detached_unit())?;
        let id = self.doc.mutate().create_element(html_name(tag), Vec::new());
        self.created(id);
        Ok(handle(id))
    }

    fn create_text(&mut self, text: &str) -> Result<NodeHandle, DomError> {
        self.check_len(text)?;
        self.room_for(cost::detached_unit() + 2 * text.len())?;
        let id = self.doc.mutate().create_text_node(text);
        self.created(id);
        Ok(handle(id))
    }

    fn create_comment(&mut self, text: &str) -> Result<NodeHandle, DomError> {
        self.check_len(text)?;
        self.room_for(cost::detached_unit() + 2 * text.len())?;
        let id = self.doc.mutate().create_comment_node(text);
        self.created(id);
        Ok(handle(id))
    }

    fn create_fragment(&mut self) -> Result<NodeHandle, DomError> {
        self.create_element(FRAGMENT)
    }

    fn clone_node(&mut self, node: NodeHandle, deep: bool) -> Result<NodeHandle, DomError> {
        let Some(n) = self.node(node) else {
            return Err(DomError::NotFound);
        };
        if matches!(n.data, NodeData::Document(_)) {
            return Err(DomError::Hierarchy);
        }
        let id = id_of(node);
        let cost = if deep {
            subtree_cost(self.doc, id)
        } else {
            cost::detached_cost(n)
        };
        self.room_for(cost)?;
        let new = match (&n.data, deep) {
            (_, true) => self.doc.mutate().deep_clone_node(id),
            (NodeData::Element(e), false) => {
                let (name, attrs) = (e.name.clone(), e.attrs().to_vec());
                self.doc.mutate().create_element(name, attrs)
            }
            (NodeData::Text(t), false) => {
                let text = t.content.clone();
                self.doc.mutate().create_text_node(&text)
            }
            (NodeData::Comment { contents }, false) => {
                let text = contents.clone();
                self.doc.mutate().create_comment_node(&text)
            }
            _ => return Err(DomError::Hierarchy),
        };
        // A deep clone copies the flags too; the clone is detached.
        let mut ids = Vec::new();
        subtree_ids(self.doc, new, &mut ids);
        for &i in &ids {
            if let Some(n) = self.doc.get_node_mut(i) {
                n.flags
                    .set(blitz_dom::node::NodeFlags::IS_IN_DOCUMENT, false);
            }
        }
        if let Some(n) = self.doc.get_node_mut(new) {
            n.parent = None;
        }
        self.created(new);
        Ok(handle(new))
    }

    fn parse_fragment(&mut self, html: &str) -> Result<NodeHandle, DomError> {
        self.check_len(html)?;
        let frag = self.create_fragment()?;
        let id = id_of(frag);
        if let Err(e) = self.parse_into(id, html) {
            self.doc.mutate().remove_and_drop_node(id);
            self.st.detached = self.st.detached.saturating_sub(cost::detached_unit());
            return Err(e);
        }
        Ok(frag)
    }

    fn insert_before(
        &mut self,
        parent: NodeHandle,
        node: NodeHandle,
        before: Option<NodeHandle>,
    ) -> Result<(), DomError> {
        let (Some(p), Some(n)) = (self.node(parent), self.node(node)) else {
            return Err(DomError::NotFound);
        };
        let (pk, nk) = (kind_of(p), kind_of(n));
        if !matches!(
            pk,
            Some(NodeKind::Element | NodeKind::Document | NodeKind::Fragment)
        ) || nk == Some(NodeKind::Document)
        {
            return Err(DomError::Hierarchy);
        }
        let (pid, nid) = (id_of(parent), id_of(node));
        if self.is_ancestor_or_self(nid, pid) {
            return Err(DomError::Hierarchy);
        }
        let before = match before {
            Some(b) if self.parent(b) != Some(parent) => return Err(DomError::NotFound),
            Some(b) if b == node => return Ok(()),
            b => b.map(id_of),
        };
        let moving: Vec<NodeId> = if nk == Some(NodeKind::Fragment) {
            n.children.to_vec()
        } else {
            vec![nid]
        };
        let measured: Vec<(NodeId, bool, usize, usize)> = moving
            .iter()
            .map(|&c| {
                (
                    c,
                    self.connected(c),
                    subtree_cost(self.doc, c),
                    subtree_attr_bytes(self.doc, c),
                )
            })
            .collect();
        {
            let mut m = self.doc.mutate();
            match before {
                Some(b) => m.insert_nodes_before(b, &moving),
                None => m.append_children(pid, &moving),
            }
        }
        for (c, was, cost, attrs) in measured {
            self.moved(c, was, cost, attrs);
        }
        self.st.mutated = true;
        Ok(())
    }

    fn detach(&mut self, node: NodeHandle) {
        if self.node(node).is_some() {
            self.detach_id(id_of(node));
        }
    }

    fn set_text(&mut self, node: NodeHandle, text: &str) -> Result<(), DomError> {
        self.check_len(text)?;
        let Some(n) = self.node(node) else {
            return Ok(());
        };
        let id = id_of(node);
        match &n.data {
            NodeData::Text(t) => {
                let old = t.content.len();
                if !n.flags.is_in_document() {
                    self.charge_attr(id, old, text.len())?;
                }
                self.doc.mutate().set_node_text(id, text);
            }
            NodeData::Comment { .. } => {
                self.doc.mutate().set_node_text(id, text);
            }
            NodeData::Element(_) => {
                let t = (!text.is_empty()).then_some(text);
                if t.is_some() {
                    self.room_for(cost::detached_unit() + 2 * text.len())?;
                }
                let kids: Vec<NodeId> = n.children.to_vec();
                for c in kids {
                    self.detach_id(c);
                }
                if let Some(t) = t {
                    let child = self.create_text(t)?;
                    self.insert_before(node, child, None)?;
                }
            }
            _ => {}
        }
        self.st.mutated = true;
        Ok(())
    }

    fn inner_html(&self, node: NodeHandle) -> String {
        let mut out = String::new();
        if let Some(n) = self.node(node) {
            for &c in &n.children {
                if let Some(c) = self.doc.get_node(c).filter(|c| kind_of(c).is_some()) {
                    c.write_outer_html(&mut out);
                }
            }
        }
        out
    }

    fn outer_html(&self, node: NodeHandle) -> String {
        let mut out = String::new();
        if let Some(n) = self.node(node) {
            if kind_of(n) == Some(NodeKind::Fragment) {
                return self.inner_html(node);
            }
            n.write_outer_html(&mut out);
        }
        out
    }

    fn set_inner_html(&mut self, node: NodeHandle, html: &str) -> Result<(), DomError> {
        self.check_len(html)?;
        let Some(n) = self.node(node) else {
            return Ok(());
        };
        if !matches!(kind_of(n), Some(NodeKind::Element | NodeKind::Fragment)) {
            return Ok(());
        }
        let id = id_of(node);
        let old: Vec<NodeId> = n.children.to_vec();
        for &c in &old {
            self.detach_id(c);
        }
        if let Err(e) = self.parse_into(id, html) {
            // Put the old children back.
            let measured: Vec<_> = old
                .iter()
                .map(|&c| {
                    (
                        c,
                        subtree_cost(self.doc, c),
                        subtree_attr_bytes(self.doc, c),
                    )
                })
                .collect();
            self.doc.mutate().append_children(id, &old);
            for (c, cost, attrs) in measured {
                self.moved(c, false, cost, attrs);
            }
            return Err(e);
        }
        Ok(())
    }

    fn release(&mut self, node: NodeHandle) -> bool {
        let Some(n) = self.node(node) else {
            return false;
        };
        if n.parent.is_some() || n.flags.is_in_document() || matches!(n.data, NodeData::Document(_))
        {
            return false;
        }
        let id = id_of(node);
        if self.st.defer_release {
            self.st.released.push(id);
        } else {
            release_now(self.doc, self.st, id);
        }
        true
    }

    fn query_selector(
        &self,
        root: NodeHandle,
        selector: &str,
    ) -> Result<Option<NodeHandle>, DomError> {
        if self.node(root).is_none() {
            return Ok(None);
        }
        let r = self.doc.query_selector_in(id_of(root), selector);
        Ok(self.selector(r, selector)?.map(handle))
    }

    fn query_selector_all(
        &self,
        root: NodeHandle,
        selector: &str,
    ) -> Result<Vec<NodeHandle>, DomError> {
        if self.node(root).is_none() {
            return Ok(Vec::new());
        }
        let r = self.doc.query_selector_all_in(id_of(root), selector);
        Ok(self
            .selector(r, selector)?
            .into_iter()
            .map(handle)
            .collect())
    }

    fn matches(&self, node: NodeHandle, selector: &str) -> Result<bool, DomError> {
        if self.element(node).is_none() {
            return Ok(false);
        }
        let r = self.doc.matches_selector(id_of(node), selector);
        self.selector(r, selector)
    }

    fn closest(&self, node: NodeHandle, selector: &str) -> Result<Option<NodeHandle>, DomError> {
        if self.element(node).is_none() {
            return Ok(None);
        }
        let r = self.doc.closest(id_of(node), selector);
        Ok(self.selector(r, selector)?.map(handle))
    }

    fn style_property(&self, node: NodeHandle, name: &str) -> Option<String> {
        let id = style::properties::PropertyId::parse_enabled_for_all_content(name).ok()?;
        self.style_block(node, |b| {
            let mut s = String::new();
            let _ = b.property_value_to_css(&id, &mut s);
            s
        })
        .filter(|s| !s.is_empty())
    }

    fn set_style_property(&mut self, node: NodeHandle, name: &str, value: &str) {
        if self.element(node).is_none() || value.len() > self.st.script_bytes {
            return;
        }
        self.doc
            .mutate()
            .set_style_property(id_of(node), name, value);
        self.st.mutated = true;
    }

    fn remove_style_property(&mut self, node: NodeHandle, name: &str) {
        if self.element(node).is_none() {
            return;
        }
        self.doc.mutate().remove_style_property(id_of(node), name);
        self.st.mutated = true;
    }

    fn style_text(&self, node: NodeHandle) -> String {
        self.style_block(node, |b| {
            let mut s = String::new();
            let _ = b.to_css(&mut s);
            s
        })
        .unwrap_or_default()
    }

    fn value(&self, node: NodeHandle) -> Option<String> {
        let el = self.element(node)?.element_data()?;
        match el.text_input_data() {
            Some(t) => Some(t.editor.text().to_string()),
            None => el.attr(local_name!("value")).map(str::to_owned),
        }
    }

    fn set_value(&mut self, node: NodeHandle, value: &str) -> Result<(), DomError> {
        self.set_attr(node, "value", value)?;
        self.st.touched.push(id_of(node));
        Ok(())
    }

    fn checked(&self, node: NodeHandle) -> Option<bool> {
        self.element(node)?.element_data()?.checkbox_input_checked()
    }

    fn set_checked(&mut self, node: NodeHandle, checked: bool) {
        let id = id_of(node);
        let Some(c) = self
            .doc
            .get_node_mut(id)
            .and_then(|n| n.element_data_mut())
            .and_then(|e| e.checkbox_input_checked_mut())
        else {
            return;
        };
        *c = checked;
        self.st.touched.push(id);
        if checked {
            self.uncheck_group(id);
        }
    }

    fn border_box(&self, node: NodeHandle) -> Option<DomRect> {
        let n = self.node(node)?;
        if !(n.is_element() || matches!(n.data, NodeData::Document(_))) || !n.flags.is_in_document()
        {
            return None;
        }
        let p = n.absolute_position(0.0, 0.0);
        let s = n.final_layout().size;
        Some(DomRect {
            x: p.x,
            y: p.y,
            width: s.width,
            height: s.height,
        })
    }

    fn focused(&self) -> Option<NodeHandle> {
        self.doc.get_focussed_node_id().map(handle)
    }

    fn focus(&mut self, node: NodeHandle) -> bool {
        if self.element(node).is_none() {
            return false;
        }
        self.doc.set_focus_to(id_of(node))
    }

    fn blur(&mut self) {
        self.doc.clear_focus();
    }
}

impl DomFacade<'_> {
    fn child_named(&self, parent: NodeId, tag: &str) -> Option<NodeHandle> {
        self.doc
            .get_node(parent)?
            .children
            .iter()
            .copied()
            .find(|&c| {
                self.doc
                    .get_node(c)
                    .and_then(Node::element_data)
                    .is_some_and(|e| &*e.name.local == tag)
            })
            .map(handle)
    }
}

/// Free a detached subtree and its charge.
pub(crate) fn release_now(doc: &mut BaseDocument, st: &mut DomState, id: NodeId) {
    let Some(n) = doc.get_node(id) else { return };
    if n.parent.is_some() || n.flags.is_in_document() {
        return;
    }
    let cost = subtree_cost(doc, id);
    doc.mutate().remove_and_drop_node(id);
    st.detached = st.detached.saturating_sub(cost);
    st.roots.retain(|&r| r != id);
}

/// The network for one host call.
pub(crate) struct HostIo<'a> {
    pub net: &'a mut dyn EngineNet,
    pub reqs: &'a mut HashSet<ReqId>,
    pub page: &'a str,
    pub script_bytes: usize,
}

/// Headers the core sets, which JS may not (the Fetch API's forbidden list, the part that
/// matters here).
const FORBIDDEN: [&str; 6] = [
    "cookie",
    "host",
    "accept-encoding",
    "content-length",
    "connection",
    "origin",
];

impl HostNet for HostIo<'_> {
    fn fetch(&mut self, mut request: Request) -> Result<ReqId, NetError> {
        let page = url::Url::parse(self.page).map_err(|e| NetError::Failed(e.to_string()))?;
        let url = page
            .join(&request.url)
            .map_err(|e| NetError::Failed(e.to_string()))?;
        if !same_origin(&page, &url) {
            return Err(NetError::Failed(format!(
                "cross-origin request refused: {url}"
            )));
        }
        request.url = url.into();
        request.max_bytes = if request.max_bytes == 0 {
            self.script_bytes
        } else {
            request.max_bytes.min(self.script_bytes)
        };
        request.allow_stale = false;
        // The wire layer then fails a redirect hop to another origin.
        request.same_origin = true;
        request
            .headers
            .retain(|(k, _)| !FORBIDDEN.iter().any(|f| k.eq_ignore_ascii_case(f)));
        let id = self.net.fetch(request);
        self.reqs.insert(id);
        Ok(id)
    }

    fn cancel(&mut self, id: ReqId) {
        if self.reqs.remove(&id) {
            self.net.cancel(id);
        }
    }

    fn store(&mut self) -> &mut dyn BlobStore {
        self.net.store()
    }
}

/// Whether a script on `page` may reach `target`: the same host and port, `http`/`ws` on an
/// `http` page and `https`/`wss` on an `https` page; `file:` pages reach `file:` URLs only.
pub(crate) fn same_origin(page: &url::Url, target: &url::Url) -> bool {
    if page.scheme() == "file" {
        return target.scheme() == "file";
    }
    let scheme = match target.scheme() {
        "ws" => "http",
        "wss" => "https",
        s => s,
    };
    scheme == page.scheme()
        && matches!(page.scheme(), "http" | "https")
        && page.host_str() == target.host_str()
        && page.port_or_known_default() == target.port_or_known_default()
}

/// `same_origin` on strings; false if either does not parse.
pub(crate) fn same_origin_str(page: &str, target: &str) -> bool {
    match (url::Url::parse(page), url::Url::parse(target)) {
        (Ok(p), Ok(t)) => same_origin(&p, &t),
        _ => false,
    }
}

// ---- finding the page's scripts ----

/// What a `<script>` element is.
#[derive(PartialEq, Eq)]
enum ScriptType {
    Classic,
    Module,
    /// A data block (`application/json`, templates): not run.
    Other,
}

fn script_type(el: &blitz_dom::node::ElementData) -> ScriptType {
    let Some(t) = el.attr(local_name!("type")) else {
        return ScriptType::Classic;
    };
    let essence = t
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        ""
        | "text/javascript"
        | "application/javascript"
        | "application/ecmascript"
        | "application/x-ecmascript"
        | "application/x-javascript"
        | "text/ecmascript"
        | "text/javascript1.0"
        | "text/javascript1.1"
        | "text/javascript1.2"
        | "text/javascript1.3"
        | "text/javascript1.4"
        | "text/javascript1.5"
        | "text/jscript"
        | "text/livescript"
        | "text/x-ecmascript"
        | "text/x-javascript" => ScriptType::Classic,
        "module" => ScriptType::Module,
        _ => ScriptType::Other,
    }
}

fn is_script(node: &Node) -> bool {
    node.element_data()
        .is_some_and(|e| e.name.local == local_name!("script"))
}

/// An inline event handler attribute (`onclick` and the like).
fn has_handler(node: &Node) -> bool {
    node.attrs().is_some_and(|a| {
        a.iter().any(|a| {
            let n = &*a.name.local;
            n.len() > 2 && n.as_bytes()[..2].eq_ignore_ascii_case(b"on")
        })
    })
}

/// The document in tree order, skipping `<noscript>` (parsed as markup, but never script
/// content when scripts run). `f` returns false to stop.
fn walk(doc: &BaseDocument, mut f: impl FnMut(&Node) -> bool) {
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if node
            .element_data()
            .is_some_and(|e| e.name.local == local_name!("noscript"))
        {
            continue;
        }
        if !f(node) {
            return;
        }
        stack.extend(node.children.iter().rev().copied());
    }
}

/// What a cut at `cut` (or none) leaves of a page's scripts.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ScriptScan {
    /// The kept part has a classic script or an inline handler.
    pub kept: bool,
    /// A classic script is at or after the cut (or the cut is inside one).
    pub dropped: bool,
}

pub(crate) fn scan(doc: &BaseDocument, cut: Option<NodeId>) -> ScriptScan {
    let mut out = ScriptScan::default();
    // A cut inside a script (its text) drops it.
    let mut inside = cut.and_then(|c| doc.get_node(c)).and_then(|n| n.parent);
    while let Some(p) = inside.and_then(|p| doc.get_node(p)) {
        if is_script(p)
            && p.element_data()
                .is_some_and(|e| script_type(e) == ScriptType::Classic)
        {
            out.dropped = true;
        }
        inside = p.parent;
    }
    let mut past = false;
    walk(doc, |node| {
        past |= Some(node.id) == cut;
        let classic = is_script(node)
            && node
                .element_data()
                .is_some_and(|e| script_type(e) == ScriptType::Classic);
        if past {
            out.dropped |= classic;
        } else {
            out.kept |= classic || has_handler(node);
        }
        !(out.dropped && past)
    });
    out
}

/// Whether the bytes after a parse stop hold a `<script` (ASCII, any case).
pub(crate) fn has_script_tag(rest: &[u8]) -> bool {
    rest.windows(7).any(|w| w.eq_ignore_ascii_case(b"<script"))
}

/// The kept tree's scripts in tree order: classic ones (modules are logged and skipped, so
/// `nomodule` ones run), inline with their text, external with their URL resolved.
pub(crate) fn collect(doc: &BaseDocument, base: &str, log: &mut Vec<String>) -> Vec<Slot> {
    let base = url::Url::parse(base).ok();
    let mut out = Vec::new();
    walk(doc, |node| {
        if !is_script(node) {
            return true;
        }
        let Some(el) = node.element_data() else {
            return true;
        };
        match script_type(el) {
            ScriptType::Module => {
                log.push("module scripts are not supported; skipped".into());
                return true;
            }
            ScriptType::Other => return true,
            ScriptType::Classic => {}
        }
        let slot = match el.attr(local_name!("src")).filter(|s| !s.trim().is_empty()) {
            Some(src) => {
                let url = base.as_ref().and_then(|b| b.join(src.trim()).ok());
                Slot {
                    node: node.id,
                    source: url.is_none().then_some(None),
                    src: Some(url.map_or_else(|| src.to_owned(), Into::into)),
                }
            }
            None => Slot {
                node: node.id,
                src: None,
                source: Some(Some(node.text_content())),
            },
        };
        out.push(slot);
        true
    });
    out
}

/// The scripts ready to hand to the host: those that arrived, in order.
pub(crate) fn page_scripts(slots: &[Slot]) -> Vec<PageScript> {
    slots
        .iter()
        .filter_map(|s| {
            Some(PageScript {
                node: handle(s.node),
                src: s.src.clone(),
                source: s.source.clone()??,
            })
        })
        .collect()
}
