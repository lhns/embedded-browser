//! The cut search: where a styled tree is cut to fit the budget, and the cut itself.

use super::estimate::*;
use blitz_dom::{BaseDocument, Node, NodeId};

/// Where a styled tree is cut.
pub(crate) struct Cut {
    /// The first node not kept whole (it goes, with everything after it).
    pub node: NodeId,
    /// For a text node: bytes of it kept, cut at a line or word break.
    pub keep_text: Option<usize>,
}

/// The first node whose layout cost would pass `budget`, moved back to a block boundary: the
/// block it is in goes too, unless that would keep less than half the budget. `None` if the whole
/// tree fits. The slots of the `parsed` nodes that the cut drops stay allocated in the node slab,
/// so they are charged too.
#[cfg(test)]
pub(crate) fn find_cut(doc: &BaseDocument, budget: usize, parsed: usize) -> Option<Cut> {
    find_cut_in(doc, budget, parsed, &layout_text(doc).1)
}

/// `find_cut` with the text terms of a text walk of the same tree (`layout_text`): its own
/// walks skip the text.
pub(crate) fn find_cut_in(
    doc: &BaseDocument,
    budget: usize,
    parsed: usize,
    text: &TextCosts,
) -> Option<Cut> {
    // A prefix's cost (counted without the text terms), with the slots of every node after it
    // charged as emptied.
    let total =
        |c: &PageCounts| cost_of(c) + text.at(c.nodes) + parsed.saturating_sub(c.nodes) * SLOT;
    let mut over = None;
    walk_plain(doc, None, |node, c| {
        if total(c) > budget {
            over = Some(node.id);
        }
        over.is_none()
    });
    let id = landing(doc, over?);
    let before = walk_plain(doc, Some(id), |_, _| true);
    // Only body content is cut: with a budget too small for the head, all of it goes. What comes
    // after the body (a comment after `</body>`) goes on its own.
    let body = body_of(doc)?;
    if before.nodes > prefix_before(doc, body).nodes && !inside_of(doc, body, id) {
        return Some(Cut {
            node: id,
            keep_text: None,
        });
    }
    let inside = |n: NodeId| inside_of(doc, body, n);
    if !inside(id) {
        return doc.get_node(body)?.children.first().map(|&node| Cut {
            node,
            keep_text: None,
        });
    }
    // A block boundary: the nearest box-making ancestor-or-self, if what comes before it is at
    // least half the budget (a cut in a long block keeps part of it instead).
    let mut block = Some(id);
    while let Some(n) = block.and_then(|b| doc.get_node(b)) {
        if n.is_element() && matches!(shown(n), Shown::Box) {
            break;
        }
        // A block is in one tree: not the host of the shadow tree the cut is in.
        if n.is_shadow_root() {
            block = None;
            break;
        }
        block = n.parent;
    }
    if let Some(b) = block.filter(|&b| inside(b)) {
        let kept = prefix_before(doc, b);
        if total(&kept) <= budget && total(&kept) * 2 >= budget {
            return Some(Cut {
                node: b,
                keep_text: None,
            });
        }
    }
    // Mid-block: keep what fits of a text node, up to its last line or word break.
    let node = doc.get_node(id)?;
    let keep_text = node.text_data().map(|t| {
        // The most bytes whose cost fits the room (the cost only grows with the length), after
        // the text of its block before it.
        let room = budget.saturating_sub(total(&before));
        // The text before it, with where it sits.
        let (seen, blocks, at) = walk_text(doc, Some(id), None, |_, _| true);
        let (longest, lines) = (blocks.longest, blocks.lines);
        // The node's new glyphs, all of them whatever is kept: an upper bound.
        let glyphs = blocks.fonts.get(at.font as usize).map_or(0, |g| {
            let new = g.clone().add(&t.content);
            GLYPH * new
                + if seen.glyphs == 0 && new > 0 {
                    RASTER
                } else {
                    0
                }
        });
        let cost = |n: usize| {
            let mut b = blocks.clone_text();
            let (now_longest, now_lines) = b.add(at.block, &t.content.as_bytes()[..n], at.wrap);
            TEXT * n
                + LONGEST_BLOCK * (now_longest - longest)
                + LONG_LINE * (now_lines - lines)
                + if n > 0 { glyphs } else { 0 }
                + DRAWN * ((seen.text + n).min(DRAWN_UP_TO) - seen.text.min(DRAWN_UP_TO))
        };
        let s = &t.content;
        let (mut lo, mut hi) = (0, s.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if cost(mid) <= room {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut end = lo;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        // A line break in the second half, else a word break there.
        let head = &s[..end];
        let late = |i: &usize| i * 2 >= end;
        (head.rfind('\n').filter(late))
            .or_else(|| head.rfind(' ').filter(late))
            .map_or(end, |i| i + 1)
    });
    Some(Cut {
        node: id,
        keep_text,
    })
}

/// For a page whose parse stopped and which fits: the block the parse stopped in, which may be
/// cut mid-sentence. It is the last box-making element in document order (the deepest open
/// one), dropped unless that would drop more than half the page.
/// `text`: the text terms of a text walk of the same tree (`layout_text`).
pub(crate) fn last_block(doc: &BaseDocument, text: &TextCosts) -> Option<Cut> {
    let cost = |c: &PageCounts| cost_of(c) + text.at(c.nodes);
    let body = body_of(doc)?;
    let mut last = None;
    let all = walk_plain(doc, None, |node, _| {
        if node.id != body && node.is_element() && matches!(shown(node), Shown::Box) {
            last = Some(node.id);
        }
        true
    });
    let b = landing(doc, last?);
    (cost(&prefix_before(doc, b)) * 2 >= cost(&all)).then_some(Cut {
        node: b,
        keep_text: None,
    })
}

/// Where a cut at `id` lands. It goes into shadow trees, at any depth, in the ledger's order
/// (`walk`): the last content of the deepest host's tree is trimmed first. A shadow root
/// itself cannot be cut (it goes only with its host): it stands for its first child, or the
/// host's first light child, which follows it, or the host when it has neither. Any other
/// node is itself.
fn landing(doc: &BaseDocument, id: NodeId) -> NodeId {
    match doc.get_node(id) {
        Some(root) if root.is_shadow_root() => {
            let host = root.parent.and_then(|h| doc.get_node(h));
            (root.children.first())
                .or_else(|| host.and_then(|h| h.children.first()))
                .copied()
                .or(root.parent)
                .unwrap_or(id)
        }
        _ => id,
    }
}

/// Whether `n` is below `ancestor`.
fn inside_of(doc: &BaseDocument, ancestor: NodeId, mut n: NodeId) -> bool {
    while let Some(p) = doc.get_node(n).and_then(|n| n.parent) {
        if p == ancestor {
            return true;
        }
        n = p;
    }
    false
}

fn body_of(doc: &BaseDocument) -> Option<NodeId> {
    let html = doc.root_element();
    html.children.iter().copied().find(|&c| {
        doc.get_node(c)
            .and_then(|n| n.element_data())
            .is_some_and(|e| &*e.name.local == "body")
    })
}

/// The counts of everything before `target` in document order, without the text terms.
fn prefix_before(doc: &BaseDocument, target: NodeId) -> PageCounts {
    walk_plain(doc, Some(target), |_, _| true)
}

/// Drop `cut.node` (or the rest of its text) and everything after it in document order.
pub(crate) fn trim(doc: &mut BaseDocument, cut: &Cut) {
    // The later siblings of the node and of each ancestor, last first.
    let mut drop = Vec::new();
    let mut id = cut.node;
    while let Some(parent) = doc.get_node(id).and_then(|n| n.parent) {
        // A shadow root is not among its host's children: go on from the host, whose light
        // children come after its shadow tree in the ledger's order (`walk`), so they go too.
        // (`landing` never picks a root.)
        if doc.get_node(id).is_some_and(Node::is_shadow_root) {
            let light = &doc.get_node(parent).expect("host").children;
            drop.extend(light.iter().rev().copied());
            id = parent;
            continue;
        }
        let children = &doc.get_node(parent).expect("parent").children;
        let at = children.iter().position(|&c| c == id).expect("child");
        drop.extend(children[at + 1..].iter().rev().copied());
        id = parent;
    }
    let mut m = doc.mutate();
    for &id in &drop {
        m.remove_and_drop_node(id);
    }
    let kept = cut.keep_text.filter(|&n| n > 0).and_then(|n| {
        let t = m.doc.get_node(cut.node)?.text_data()?;
        Some(t.content[..n].to_owned())
    });
    match kept {
        Some(text) => m.set_node_text(cut.node, &text),
        None => {
            m.remove_and_drop_node(cut.node);
        }
    }
}
