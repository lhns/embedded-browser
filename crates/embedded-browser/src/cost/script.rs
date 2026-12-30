//! What scripts are charged: the facade's and the host's nodes, attributes, text and
//! constructed sheets, beside the parse and layout terms of `estimate.rs`.
use blitz_dom::{BaseDocument, Node, NodeData, NodeId};

use super::estimate::*;

/// A node that scripts created or detached, without its text and attributes: the "makes
/// nothing" unit of the styled bound (docs/js/j2-design.md, "The cut and script mutations"),
/// plus what such a node holds beyond a parsed hidden one (the facade's and the host's
/// bookkeeping): 8 000 detached `div`s held 572 B each on wasm32, and 4 200 and 8 300 (either
/// side of a slab doubling) about 30 B more (`measure page-gap`).
pub(crate) fn detached_unit() -> usize {
    HIDDEN + 80
}

/// An attribute's slot in an element's attribute vector (`Attribute` with the allocator's
/// rounding, and the class list a `class` parses into). Parsed pages' weights include
/// attributes; a detached element's do not: one attribute on 8 000 detached `div`s held
/// 194 B more each on wasm32, and `class` 46 B more again (`measure page-gap`).
const ATTR_SLOT: usize = 64;

/// The slots of `node`'s attribute vector: as many as the parser gave it, or from 4 by
/// doubling once scripts add to it.
fn attr_slots(node: &Node) -> usize {
    node.element_data().map_or(0, |e| e.attrs.capacity())
}

/// What adding an attribute to `node` costs in its attribute vector (`ThinVec`'s growth).
pub(crate) fn attr_growth(node: &Node) -> usize {
    let (len, cap) = node
        .element_data()
        .map_or((0, 0), |e| (e.attrs.len(), e.attrs.capacity()));
    if len < cap {
        return 0;
    }
    ATTR_SLOT * ((len + 1).max(if cap == 0 { 4 } else { 2 * cap }) - cap)
}

/// A node's own unit when it is not laid out (detached, or inserted and not styled yet):
/// `detached_unit`, its attribute vector and its Shadow DOM state, without its text and
/// attribute bytes.
fn node_unit(node: &Node) -> usize {
    detached_unit() + ATTR_SLOT * attr_slots(node) + shadow_weight(node)
}

/// What a text node right after another costs once laid out, beyond its text
/// (`TEXT_AFTER_TEXT`, `WS_AFTER_TEXT`): the layout bound's other weights hold one text node
/// per run, as the parse makes them, while a script can append thousands of separate tiny ones
/// to one element (heap-cap's attached flood). On wasm32 8 000 nodes of ` node N` in one
/// element held 1.17 KB each, of `x` 0.48 KB; empty ones 0.35 KB, 0.47 KB under
/// `white-space: pre` (`measure page-gap`, docs/js/budget-gap.md).
pub(crate) fn script_text_unit(text: &str) -> usize {
    if is_ws(text) {
        WS_AFTER_TEXT
    } else {
        TEXT_AFTER_TEXT
    }
}

/// The units (`script_text_unit`) of the text nodes below `root` that come right after another
/// text node (comments between do not count): what the next check charges them, shown.
pub(crate) fn text_units(doc: &BaseDocument, root: NodeId) -> usize {
    let mut units = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        let mut after_text = false;
        for &k in &node.children {
            let Some(n) = doc.get_node(k) else { continue };
            match &n.data {
                NodeData::Text(t) => {
                    if after_text {
                        units += script_text_unit(&t.content);
                    }
                    after_text = true;
                }
                NodeData::Comment { .. } => {}
                _ if not_shown(n) => {}
                _ => after_text = false,
            }
        }
        crate::dom::push_children(doc, node, &mut stack);
    }
    units
}

/// A detached node: the unit plus the parse bound's text weight per byte of its text and
/// attributes.
pub(crate) fn detached_cost(node: &Node) -> usize {
    let text = node.text_data().map_or(0, |t| t.content.len()) + comment_bytes(node);
    node_unit(node) + PARSE_TEXT * (text + crate::dom::attr_bytes(node))
}

/// The bytes of a comment node's text (0 for any other node).
pub(crate) fn comment_bytes(node: &Node) -> usize {
    match &node.data {
        NodeData::Comment { contents } => contents.len(),
        _ => 0,
    }
}

/// A shadow root's charge when it is made, before the node: its out-of-line state and styles
/// (what `shadow_weight` counts for it, and the host's own box).
#[cfg(feature = "shadow-dom")]
pub(crate) const SHADOW_ROOT_UNIT: usize = ROOT_WEIGHT + BOX_WEIGHT + BOX_WEIGHT;

/// A constructed sheet's charge: the sheet and its share of rules, at `RULE_COST` per
/// selector (`count_selectors`), so a long comma-separated list is not one rule.
#[cfg(feature = "shadow-dom")]
pub(crate) fn sheet_cost(selectors: usize) -> usize {
    SHEET + RULE_COST * selectors
}

/// Cascade data shadow roots build per distinct sheet list, per selector of the list and per
/// list. First fit on x86-64 (PR #101): 428 B a selector. Refit on wasm32 with
/// `testpages/shadow-sheets.html` (41 lists) against the same page with each kind's list
/// one sheet shorter (800 selectors fewer, same lists, roots and sheets): 268 B a selector,
/// rounded up; the variants with 3 lists stay under the charge too (docs/js/budget-gap.md).
/// The per-list part is an estimate.
#[cfg(feature = "shadow-dom")]
pub(crate) const CASCADE_SELECTOR: usize = 280;
#[cfg(feature = "shadow-dom")]
const CASCADE_LIST: usize = 2048;

/// The charge of `lists` distinct lists of `selectors` selectors in all.
#[cfg(feature = "shadow-dom")]
pub(crate) fn cascade_cost(lists: usize, selectors: usize) -> usize {
    CASCADE_LIST * lists + CASCADE_SELECTOR * selectors
}

/// What the engine's shadow styles hold beside the sheets: cascade data of distinct lists and
/// the `:host-context()` registry.
#[cfg(feature = "shadow-dom")]
pub(crate) fn shadow_styles_cost(doc: &BaseDocument) -> usize {
    let c = doc.shadow_cascade_stats();
    cascade_cost(c.entries, c.selectors) + doc.host_context_bytes()
}

/// A constructed sheet: its `Arc`ed contents and lock, beside its rules (an estimate).
#[cfg(feature = "shadow-dom")]
const SHEET: usize = 320;
