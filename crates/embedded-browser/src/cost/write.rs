//! The script-write charge: `WriteBound`, and the settled cost that resets it.

use super::estimate::*;
use super::script::*;
use blitz_dom::{BaseDocument, NodeData, NodeId};

/// A bound on what the next check counts for text that scripts write into the document
/// between checks (docs/js/budget-gap.md): the facade charges it at the write, so that the
/// scripts' room never holds what the text's layout will take. Per byte the text weight and
/// the drawn glyphs; the longest block's growth as the most any one block grew; the long lines
/// the text makes with the runs of text next to it; and the glyphs its font did not show yet.
/// Reset by every check and recount (`reset`), which count the text itself.
///
/// Where the text sits comes from its nearest styled ancestor: elements inserted since the
/// last style pass have no styles yet, so a font or `white-space` their own styles give their
/// text is seen only at the next check.
#[derive(Default, Clone)]
pub(crate) struct WriteBound {
    /// Bytes each block (its box-making element) grew by since the reset, less what left it,
    /// and the most any grew.
    blocks: IdMap<NodeId, isize>,
    most: isize,
    /// Bytes of long lines charged per text node written or moved into one since the reset: a
    /// node written again, or moved back, is charged only what its lines grew.
    lines: IdMap<NodeId, usize>,
    fonts: FontGlyphs,
    /// Whether the page shows a glyph (the raster base is charged).
    glyphs: bool,
}

/// Where written text sits, from its nearest styled ancestor.
struct Context {
    block: Option<NodeId>,
    wrap: Wrap,
    font: Option<u64>,
}

impl WriteBound {
    pub fn reset(&mut self, fonts: FontGlyphs, glyphs: bool) {
        self.blocks.clear();
        self.most = 0;
        self.lines.clear();
        self.fonts = fonts;
        self.glyphs = glyphs;
    }

    /// After a write was refused that the bound had counted: forget what it marked as charged
    /// (glyphs, lines, the most a block grew), so the write charges them again when it is
    /// retried. Later writes are charged more until the next check, never less.
    pub fn forget(&mut self) {
        self.blocks.clear();
        self.most = 0;
        self.lines.clear();
        self.fonts.clear();
        self.glyphs = false;
    }

    /// Where text in `parent` sits; `None` in an element the UA sheet hides. Text below
    /// `display: none` is bounded as if shown: a style change can show it before the next
    /// check, and nothing at the write would charge it then. A hidden element is taken as a
    /// block of its own, as it would be shown.
    fn context(doc: &BaseDocument, parent: NodeId) -> Option<Context> {
        let mut ctx = Context {
            block: None,
            wrap: Wrap::Spaces,
            font: None,
        };
        let mut styled = false;
        let mut field = false;
        let mut n = doc.get_node(parent);
        while let Some(node) = n {
            if ua_hidden(node) {
                return None;
            }
            // Text in a text field is its editor's, painted as one line (`editor_texts`).
            if ctx.block.is_none() && is_editor(node) {
                ctx.block = Some(node.id);
                field = true;
            }
            if let Some(s) = node.primary_styles() {
                if !styled {
                    styled = true;
                    ctx.wrap = if is_wide(&s) { Wrap::No } else { wrap_of(&s) };
                    ctx.font = Some(font_key(&s));
                }
                if ctx.block.is_none() && own_block(&s) {
                    ctx.block = Some(node.id);
                }
            }
            n = node.parent.and_then(|p| doc.get_node(p));
        }
        if field {
            ctx.wrap = Wrap::No;
        }
        Some(ctx)
    }

    /// The bound for text node `node`, `text`, joining connected `parent` between the siblings
    /// `left` (the children before it, nearest first) and `right` (after it). `counted`: the
    /// text is connected already and moves (its weight is counted); its long lines are charged
    /// once per check however often it moves.
    #[allow(clippy::too_many_arguments)]
    pub fn text<'a>(
        &mut self,
        doc: &BaseDocument,
        parent: NodeId,
        left: impl Iterator<Item = &'a NodeId>,
        right: impl Iterator<Item = &'a NodeId>,
        node: NodeId,
        text: &str,
        counted: bool,
    ) -> usize {
        let Some(ctx) = Self::context(doc, parent) else {
            return 0;
        };
        let (l, r) = (
            run_next_to(doc, left, ctx.wrap, true),
            run_next_to(doc, right, ctx.wrap, false),
        );
        // A moving node is keyed so that its lines count once; a new one joins once anyway.
        let key = counted.then_some(node);
        let bound = self.bytes(&ctx, text, text.len() as isize, l, r, key);
        bound.saturating_sub(if counted { weight(text.len()) } else { 0 })
    }

    /// Text that leaves connected `parent`: of `node` and its subtree, what sits in `parent`'s
    /// block. Text in a block of its own (a box, a hidden element) or that the UA sheet hides
    /// was never in it: taking it off would let later writes to the block go uncharged.
    pub fn remove(&mut self, doc: &BaseDocument, parent: NodeId, node: NodeId) {
        let mut bytes = 0;
        let mut stack = vec![node];
        while let Some(id) = stack.pop() {
            let Some(n) = doc.get_node(id) else { continue };
            if ua_hidden(n) || n.primary_styles().is_some_and(|s| own_block(&s)) {
                continue;
            }
            bytes += n.text_data().map_or(0, |t| t.content.len());
            crate::dom::push_children(doc, n, &mut stack);
        }
        if bytes > 0
            && let Some(ctx) = Self::context(doc, parent)
        {
            *self.block(ctx.block) -= bytes as isize;
        }
    }

    fn block(&mut self, block: Option<NodeId>) -> &mut isize {
        (self.blocks)
            .entry(block.unwrap_or(NodeId::from_u64(0)))
            .or_default()
    }

    /// The bound for `text` written over the `old` bytes of connected text node `node`.
    pub fn rewrite(&mut self, doc: &BaseDocument, node: NodeId, text: &str, old: usize) -> usize {
        let Some(parent) = doc.get_node(node).and_then(|n| n.parent) else {
            return 0;
        };
        let Some(kids) = doc.get_node(parent).map(|p| &p.children) else {
            return 0;
        };
        let Some(i) = kids.iter().position(|&k| k == node) else {
            return 0;
        };
        let Some(ctx) = Self::context(doc, parent) else {
            return 0;
        };
        let (l, r) = (
            run_next_to(doc, kids[..i].iter().rev(), ctx.wrap, true),
            run_next_to(doc, kids[i + 1..].iter(), ctx.wrap, false),
        );
        self.bytes(
            &ctx,
            text,
            text.len() as isize - old as isize,
            l,
            r,
            Some(node),
        )
    }

    /// The bound for the text of a subtree that joins connected `parent` (its text between
    /// elements, which count as breaks; the subtree's own boxes as part of `parent`'s block).
    /// `counted`: the subtree is connected already and moves (its text's weight is counted):
    /// its styled boxes and hidden elements take their blocks along, as `remove` leaves them.
    pub fn subtree(
        &mut self,
        doc: &BaseDocument,
        parent: NodeId,
        root: NodeId,
        counted: bool,
    ) -> usize {
        let Some(ctx) = Self::context(doc, parent) else {
            return 0;
        };
        let mut total = 0;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(node) = doc.get_node(id) else {
                continue;
            };
            if ua_hidden(node) || counted && node.primary_styles().is_some_and(|s| own_block(&s)) {
                continue;
            }
            if is_editor(node) {
                let (value, placeholder, _) = editor_texts(node);
                let b = self.field(doc, id, &value, (0, value.len()), false)
                    + self.field(doc, id, placeholder, (0, placeholder.len()), true);
                let w = if counted {
                    weight(value.len() + placeholder.len())
                } else {
                    0
                };
                total += b.saturating_sub(w);
                continue;
            }
            let kids = &node.children;
            for (i, &k) in kids.iter().enumerate() {
                if let Some(t) = doc.get_node(k).and_then(|n| n.text_data()) {
                    let l = run_next_to(doc, kids[..i].iter().rev(), ctx.wrap, true);
                    let r = run_next_to(doc, kids[i + 1..].iter(), ctx.wrap, false);
                    let b = self.bytes(&ctx, &t.content, t.content.len() as isize, l, r, None);
                    total += b.saturating_sub(if counted { weight(t.content.len()) } else { 0 });
                }
            }
            crate::dom::push_children(doc, node, &mut stack);
        }
        total
    }

    /// The bound for a text field's text (its value, or its placeholder if `placeholder`)
    /// going from `old` bytes to `new`, `added` among them (whose glyphs may be new): its
    /// editor lays it out apart from the tree, in a block of its own, painted as one line
    /// (`editor_texts`). Only what the line grew is charged: the check counted the rest.
    pub fn field(
        &mut self,
        doc: &BaseDocument,
        field: NodeId,
        added: &str,
        (old, new): (usize, usize),
        placeholder: bool,
    ) -> usize {
        let Some(ctx) = Self::context(doc, field) else {
            return 0;
        };
        let line = |n: usize| if n > LONG_LINE_FROM { n } else { 0 };
        let long = if placeholder || line(new) == 0 {
            line(new).saturating_sub(line(old))
        } else {
            // Keyed by the field, from its line at the check: keystrokes add up to the growth.
            let seen = self.lines.entry(field).or_insert(line(old));
            let more = line(new).saturating_sub(*seen);
            *seen = (*seen).max(line(new));
            more
        };
        let delta = new as isize - old as isize;
        weight(delta.max(0) as usize)
            .saturating_add(self.grow(Some(field), delta))
            .saturating_add(LONG_LINE.saturating_mul(long))
            .saturating_add(self.new_glyphs(ctx.font, added))
    }

    /// `field`, kept only if `fits` takes its bound: else the bound is left as it was (only
    /// what `field` touches is saved, not the whole bound).
    pub fn field_if(
        &mut self,
        doc: &BaseDocument,
        field: NodeId,
        added: &str,
        range: (usize, usize),
        fits: impl FnOnce(usize) -> bool,
    ) -> Option<usize> {
        let font = Self::context(doc, field).and_then(|c| c.font);
        let saved = (
            self.lines.get(&field).copied(),
            self.blocks.get(&field).copied(),
            self.most,
            self.glyphs,
            font.map(|k| (k, self.fonts.get(&k).cloned())),
        );
        let bound = self.field(doc, field, added, range, false);
        if fits(bound) {
            return Some(bound);
        }
        let (line, block, most, glyphs, font) = saved;
        match line {
            Some(v) => self.lines.insert(field, v),
            None => self.lines.remove(&field),
        };
        match block {
            Some(v) => self.blocks.insert(field, v),
            None => self.blocks.remove(&field),
        };
        (self.most, self.glyphs) = (most, glyphs);
        if let Some((k, set)) = font {
            match set {
                Some(set) => self.fonts.insert(k, set),
                None => self.fonts.remove(&k),
            };
        }
        None
    }

    /// `block` grew by `delta` bytes: the longest block's growth, charged as the most any one
    /// block grew.
    fn grow(&mut self, block: Option<NodeId>, delta: isize) -> usize {
        let most = self.most;
        let b = self.block(block);
        *b = b.saturating_add(delta);
        let b = *b;
        if b <= most {
            return 0;
        }
        self.most = b;
        LONGEST_BLOCK.saturating_mul(b.abs_diff(most))
    }

    /// The glyphs `text` adds to font `font`, and the raster base if the page showed none.
    fn new_glyphs(&mut self, font: Option<u64>, text: &str) -> usize {
        let Some(key) = font else { return 0 };
        let new = self.fonts.entry(key).or_default().add(text);
        if new == 0 {
            return 0;
        }
        let base = if self.glyphs { 0 } else { RASTER };
        self.glyphs = true;
        GLYPH.saturating_mul(new) + base
    }

    /// `text`, which made its block `delta` bytes longer, between runs of `left` and `right`
    /// bytes; `node`: the text node rewritten, if any.
    fn bytes(
        &mut self,
        ctx: &Context,
        text: &str,
        delta: isize,
        left: usize,
        right: usize,
        node: Option<NodeId>,
    ) -> usize {
        let bound = weight(delta.max(0) as usize).saturating_add(self.grow(ctx.block, delta));
        let long = long_bytes(text.as_bytes(), ctx.wrap, left, right);
        let long = match node {
            // Only nodes in long lines get an entry: a flood of short text nodes would hold
            // one each (8 000 held 0.26 MB on wasm32).
            Some(id) if long > 0 => {
                let seen = self.lines.entry(id).or_default();
                let more = long.saturating_sub(*seen);
                *seen = (*seen).max(long);
                more
            }
            _ => long,
        };
        bound
            .saturating_add(LONG_LINE.saturating_mul(long))
            .saturating_add(self.new_glyphs(ctx.font, text))
    }
}

/// The text weight and drawn glyphs of `bytes` of text: what the bound charges per byte.
fn weight(bytes: usize) -> usize {
    (TEXT + DRAWN).saturating_mul(bytes)
}

/// Whether an element with styles `s` lays out its text in a block of its own: a box, or a
/// hidden element (as it would be once shown).
fn own_block(s: &style::properties::ComputedValues) -> bool {
    !matches!(shown_by(s), Shown::Inline)
}

/// The run of text without a break next to written text: from the siblings in `sides` (nearest
/// first), through text nodes and comments, up to a break or another node (taken as a break).
/// `before`: the siblings come before it (their runs end at it).
fn run_next_to<'a>(
    doc: &BaseDocument,
    sides: impl Iterator<Item = &'a NodeId>,
    wrap: Wrap,
    before: bool,
) -> usize {
    let mut run = 0;
    for &k in sides {
        let Some(n) = doc.get_node(k) else { break };
        match &n.data {
            NodeData::Comment { .. } => continue,
            NodeData::Text(t) => {
                let b = t.content.as_bytes();
                let at = if before {
                    b.iter()
                        .rposition(|&c| breaks(c, wrap))
                        .map(|i| b.len() - 1 - i)
                } else {
                    b.iter().position(|&c| breaks(c, wrap))
                };
                match at {
                    Some(i) => return run + i,
                    None => run += b.len(),
                }
            }
            _ => break,
        }
        if run > LONG_LINE_FROM {
            break;
        }
    }
    run
}

/// Bytes of `text` that can join a line over `LONG_LINE_FROM`, with runs of `left` and `right`
/// bytes next to it: its own long runs, and its first and last runs with the runs beside them
/// (those of the neighbours as well while they were too short to count).
fn long_bytes(text: &[u8], wrap: Wrap, left: usize, right: usize) -> usize {
    let side = |run: usize| if run > LONG_LINE_FROM { 0 } else { run };
    let first = text.iter().position(|&c| breaks(c, wrap));
    let Some(first) = first else {
        // One run, joined with both sides.
        let line = left + text.len() + right;
        return if line > LONG_LINE_FROM {
            text.len() + side(left) + side(right)
        } else {
            0
        };
    };
    let last = text.iter().rposition(|&c| breaks(c, wrap)).unwrap_or(first);
    let mut bytes = 0;
    if left + first > LONG_LINE_FROM {
        bytes += first + side(left);
    }
    let tail = text.len() - 1 - last;
    if tail + right > LONG_LINE_FROM {
        bytes += tail + side(right);
    }
    let mut run = 0;
    for &c in &text[first + 1..=last] {
        if breaks(c, wrap) {
            if run > LONG_LINE_FROM {
                bytes += run;
            }
            run = 0;
        } else {
            run += 1;
        }
    }
    bytes
}

/// `layout_cost` between two cut checks, after scripts changed the tree: a shown element that
/// has no styles yet was inserted since the last style pass, and its subtree is counted as the
/// facade charges it until that pass (`fresh`: the unit and the text weight per byte of text;
/// what scripts wrote, attributes and comments, is charged apart), not as hidden. Without
/// scripts' changes it is `layout_cost`.
/// Also whether it counted a glyph.
/// It resets `bound` to the counted text and adds the inserted subtrees' text to it.
pub(crate) fn settled_cost(doc: &BaseDocument, bound: &mut WriteBound) -> (usize, bool) {
    if has_shadow_state(doc) {
        settled_cost_in::<true>(doc, bound)
    } else {
        settled_cost_in::<false>(doc, bound)
    }
}

fn settled_cost_in<const SHADOW: bool>(
    doc: &BaseDocument,
    bound: &mut WriteBound,
) -> (usize, bool) {
    let mut c = PageCounts::default();
    let mut blocks = Blocks::default();
    let mut fresh = 0;
    let mut roots = Vec::new();
    let mut stack: Vec<Item> = vec![(doc.root_node().id, true, At::ROOT, false)];
    let mut kids = Vec::new();
    while let Some((id, visible, at, after_text)) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if visible && node.is_element() && !node.is_shadow_root() && node.primary_styles().is_none()
        {
            let mut sub = vec![id];
            while let Some(i) = sub.pop() {
                if let Some(n) = doc.get_node(i) {
                    // Not `node_unit`: inserted elements' attributes are about to be laid out,
                    // and laid-out weights hold them.
                    fresh += detached_unit()
                        + shadow_weight(n)
                        + PARSE_TEXT * n.text_data().map_or(0, |t| t.content.len());
                    crate::dom::push_children(doc, n, &mut sub);
                }
            }
            // Its text next to text and its anonymous blocks (bounds: whatever its styles turn
            // out to be).
            fresh += text_units(doc, id)
                + fresh_anon(doc, id)
                + node.parent.map_or(0, |p| anon_bound(doc, p, false));
            roots.extend(node.parent.map(|p| (p, id)));
            continue;
        }
        let (children_visible, inner) =
            count::<SHADOW, true>(node, visible, at, after_text, &mut c, &mut blocks);
        children::<true>(doc, node, children_visible, inner, &mut kids);
        stack.append(&mut kids);
        if SHADOW && let Some(root) = crate::dom::shadow_root(doc, node) {
            stack.push((root, children_visible, inner, false));
        }
    }
    let glyphs = c.glyphs > 0;
    bound.reset(blocks.font_glyphs(), glyphs);
    for (parent, root) in roots {
        fresh += bound.subtree(doc, parent, root, false);
    }
    (cost_of(&c) + fresh, glyphs || bound.glyphs)
}
