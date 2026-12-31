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
//!   counted (`slab_extra`), so the cut charges the emptied slots of the real slab. Creates
//!   stop at `Limits::dom_nodes` slots, and one that would grow the slab's buffer needs room
//!   for the new buffer.
//! - **Settling:** between two cut checks the charge only grows (`fresh` keeps what was
//!   inserted, whatever left again), so when a write would not fit, or the JS limit gets
//!   tight, the facade recounts the page from the tree (`settle`) before it decides.
//! - **The JS share:** a write must leave the scripts their live bytes and a slack more
//!   (`DomState::claim`), so the page's own writes never leave the JS heap out of memory.
mod charge;
mod cssom;
mod facade;
mod hostio;
mod scan;
#[cfg(feature = "shadow-dom")]
mod shadow;
mod state;
#[cfg(test)]
mod tests;

pub(crate) use charge::*;
pub(crate) use cssom::Owner;
pub(crate) use facade::*;
pub(crate) use hostio::*;
pub(crate) use scan::*;
pub(crate) use state::*;

use std::collections::HashMap;

use blitz_dom::{BaseDocument, LocalName, Node, NodeData, NodeId, QualName, local_name, ns};

use crate::blob::BlobStore;
use crate::computed;
use crate::cost;
use crate::engine::lock;
use crate::events::NodeHandle;
#[cfg(feature = "shadow-dom")]
use crate::events::SheetHandle;
use crate::net::{Message, NetError, ReqId, Request, StreamKind};
use crate::phase::{self, timed};
use crate::script::{Dom, DomError, DomRect, HostNet, NodeKind, PageScript, Pseudo, js_slack};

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

/// Push what a ledger walk visits below `node`: its light children and, with Shadow DOM, its
/// shadow root, so every node is visited once and a host's root goes with it.
pub(crate) fn push_children(doc: &BaseDocument, node: &Node, stack: &mut Vec<NodeId>) {
    stack.extend(node.children.iter().copied());
    if let Some(root) = shadow_root(doc, node) {
        stack.push(root);
    }
}

/// The shadow root of `node`, if it hosts one. Nodes without shadow state (every node of a
/// page without shadow roots) cost one branch: the ledger walks call this per node.
#[inline]
pub(crate) fn shadow_root(doc: &BaseDocument, node: &Node) -> Option<NodeId> {
    #[cfg(feature = "shadow-dom")]
    if node.shadow.is_some() {
        return doc.shadow_root_of(node.id);
    }
    let _ = (doc, node);
    None
}

/// The parent that tree-scoped walks follow (forms, labels, radio groups): none at a shadow
/// root, which ends its tree.
pub(crate) fn light_parent(node: &Node) -> Option<NodeId> {
    if node.is_shadow_root() {
        None
    } else {
        node.parent
    }
}

/// The parent on the event path and in paint (the composed tree): a slotted node's slot, a
/// shadow root's host, else the parent. Roots stay on the path.
pub(crate) fn composed_parent(doc: &BaseDocument, id: NodeId) -> Option<NodeId> {
    let parent = doc.get_node(id)?.parent;
    #[cfg(feature = "shadow-dom")]
    return doc.composed_parent(id).or(parent);
    #[cfg(not(feature = "shadow-dom"))]
    parent
}

/// The shadow root whose tree holds `id`, `None` in the document's tree.
pub(crate) fn scope_of(doc: &BaseDocument, id: NodeId) -> Option<NodeId> {
    #[cfg(feature = "shadow-dom")]
    return doc.containing_shadow_root(id);
    #[cfg(not(feature = "shadow-dom"))]
    {
        let _ = (doc, id);
        None
    }
}

/// The radio buttons of `id`'s group (`id` included) when `id` is a named radio button, else
/// none. A group lives in one tree: a shadow root's own, or the document's.
pub(crate) fn radio_peers(doc: &BaseDocument, id: NodeId) -> Vec<NodeId> {
    let radio = |node: &Node| {
        let el = node.element_data()?;
        let is_radio =
            el.name.local == local_name!("input") && el.attr(local_name!("type")) == Some("radio");
        let name = el.attr(local_name!("name"))?;
        is_radio.then(|| name.to_owned())
    };
    let Some(group) = doc.get_node(id).and_then(radio) else {
        return Vec::new();
    };
    let scope = scope_of(doc, id);
    doc.tree()
        .iter()
        .filter(|(_, n)| radio(n).is_some_and(|g| g == group))
        .map(|(i, _)| i)
        .filter(|&i| scope_of(doc, i) == scope)
        .collect()
}

/// The element with id `name` in the tree `scope` names (a shadow root, or the document).
pub(crate) fn element_in(doc: &BaseDocument, scope: Option<NodeId>, name: &str) -> Option<NodeId> {
    #[cfg(feature = "shadow-dom")]
    if let Some(root) = scope {
        return doc.get_element_by_id_in(root, name);
    }
    let _ = scope;
    document_element_by_id(doc, name)
}

/// The document's element with id `name`: the fork's id map also lists ids inside shadow
/// trees (it answers with the only one), which the document does not see.
pub(crate) fn document_element_by_id(doc: &BaseDocument, name: &str) -> Option<NodeId> {
    doc.get_element_by_id(name)
        .filter(|&id| scope_of(doc, id).is_none())
}

/// Charge of a subtree: each node at `cost::detached_cost`.
fn subtree_cost(doc: &BaseDocument, root: NodeId) -> usize {
    let mut total = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        total += cost::detached_cost(node);
        push_children(doc, node, &mut stack);
    }
    total
}

/// What scripts may write on a node that the layout bound does not count: its attributes and
/// comment text.
fn written_of(node: &Node) -> usize {
    attr_bytes(node) + cost::comment_bytes(node)
}

pub(crate) fn attr_bytes(node: &Node) -> usize {
    node.attrs().map_or(0, |a| {
        a.iter().map(|a| a.name.local.len() + a.value.len()).sum()
    })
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

/// What a `<style>`'s sheet holds with `css`, at `id` (the element, or where it goes): in the
/// document a page sheet; in a shadow tree its sheet and text, the cascade data being counted by
/// the engine's lists (`cost::shadow_styles_cost`). Docs: docs/js/budget-gap.md, "Style sheets
/// against their bytes".
pub(crate) fn style_cost(doc: &BaseDocument, id: NodeId, css: &str) -> usize {
    let mut at = Some(id);
    while let Some(p) = at.and_then(|p| doc.get_node(p)) {
        if p.is_shadow_root() {
            return cost::shadow_style_cost(css.as_bytes());
        }
        at = p.parent;
    }
    cost::page_sheet_cost(css.as_bytes(), true)
}

fn subtree_ids(doc: &BaseDocument, root: NodeId, out: &mut Vec<NodeId>) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        out.push(id);
        push_children(doc, node, &mut stack);
    }
}
