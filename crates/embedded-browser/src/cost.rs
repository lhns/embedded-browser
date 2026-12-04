//! The heap ledger (docs/m1/truncate.md): what a page will cost, estimated from what the engine
//! can count. Deterministic: the counts come from the parser, the tree and the computed styles,
//! never from the allocator.
//!
//! A page is cut in two steps. The parse stops when a bound on the parsed and styled tree
//! (`style_cost`) reaches the budget. Once the page's stylesheets are in, the tree is styled
//! and `trim` cuts it where a bound on the laid-out page (`layout_cost`, which knows what is
//! `display: none` and what makes a box) reaches the budget, before anything is laid out.

use blitz_dom::{BaseDocument, CopyStyleGetters, Node, NodeId};
use style::values::specified::box_::{DisplayInside, DisplayOutside};

// Weights, wasm32 bytes, each the smallest linear bound at or above the measured heap of the fit
// pages, rounded up (docs/m1/truncate.md, "Style, then cut"). The fixed part (about 2 MB: UA
// sheet, Stylo globals, raster scratch) is outside `Limits::page_heap`.

/// Per CSS rule, inline or linked.
pub(crate) const RULE_COST: usize = 790;

// While parsing: the parsed tree and, once the linked sheets are in, its computed styles, before
// layout (the document's bytes are charged apart). The fit gave text no weight of its own
// (the fixed part covers it on the pages measured); 2 B per byte covers a text node's buffer.
const PARSE_NODE: usize = 770;
const PARSE_TEXT: usize = 2;

// Once styled: the page after layout, first screen and scrolling, per `PageCounts` field. Text
// nodes with text, list items and boxes with text of their own got no weight of their own in
// the fit: boxes, inline elements and text bytes cover them.
const HIDDEN: usize = 380;
const INLINE: usize = 1610;
const BOX: usize = 2910;
/// A `::before` or `::after` box.
const PSEUDO: usize = 980;
/// A text node of only whitespace (between blocks it lays out to nothing).
const WS_TEXT_NODE: usize = 280;
const TEXT: usize = 41;
/// Layout keeps scratch buffers sized to the longest block of text it laid out: per byte of
/// the longest block's text, in all its text nodes. On wasm32 one block held 84 B a byte at
/// any length from 1 KB to 256 KB, linearly; the same bytes in blocks of 1 KB held 38, and
/// two blocks of 16 KB as much as one of 16 KB and 16 KB more text (docs/js/budget-gap.md).
const LONGEST_BLOCK: usize = 48;

/// Painting does not cull inside a line: each band a line crosses paints all of its glyphs,
/// and the renderer keeps the buffers of the band that painted the most, 77 B a glyph on
/// wasm32 (a 256 KB word held 20 MB of them, 64 KB of `nowrap` text 5 MB, four lines of
/// 64 KB in a `pre` 20 MB; text in lines of a screen's width holds none of this). Per byte of
/// the `LINES` longest lines over 256 bytes (`long_lines`, as many as a screen shows),
/// counted between break opportunities; text in a box wider than any screen does not break.
const LONG_LINE: usize = 80;
const LONG_LINE_FROM: usize = 256;
const LINES: usize = 48;
/// Wider than any panel, in px.
const WIDE: f32 = 4096.0;

/// The renderer keeps each glyph it draws, per font and size, in its outline cache (glifo's
/// `OutlineCache`, dropped after 64 renders unused), and the buffers of its busiest render:
/// per distinct pair of font and character in shown text (`glyphs`), and once for any. On
/// wasm32 1 240 such glyphs held 2.1 MB at rest, 140 at 20 sizes 0.35 MB, a screen of one
/// font's text 0.11 MB; the corpus pages 1.4 to 3 KB a glyph (docs/js/budget-gap.md).
const GLYPH: usize = 2600;
const RASTER: usize = 96 << 10;
/// And per glyph drawn on screen (its strips): per byte of shown text, up to 256 KB. A screen
/// of 4 px text held 0.75 MB.
const DRAWN: usize = 6;
const DRAWN_UP_TO: usize = 256 << 10;

/// The "page cut short" note once styled: a box and up to 64 bytes of text in a block of its
/// own, in a font of its own (29 distinct glyphs at most), maybe the page's first.
pub(crate) const NOTE: usize = BOX + 64 * (TEXT + LONGEST_BLOCK + DRAWN) + 32 * GLYPH + RASTER;

/// Held back while parsing, for linked stylesheets (Wikipedia's: about 1.1 MB) and images.
pub(crate) const CSS_RESERVE: usize = 5 << 18;
pub(crate) const IMAGE_RESERVE: usize = 1 << 20;

/// The stylesheet reserve for a `page_heap`: the P4's, but at most a quarter of the budget, so
/// that a small tier (the S3's 2 MB) keeps room for text while a sheet is in flight.
pub(crate) fn css_reserve(page_heap: usize) -> usize {
    CSS_RESERVE.min(page_heap / 4)
}

/// The image reserve for a `page_heap`: the P4's, at most an eighth of the budget.
pub(crate) fn image_reserve(page_heap: usize) -> usize {
    IMAGE_RESERVE.min(page_heap / 8)
}

/// Heap an image costs per pixel at the raster peak: Blitz's RGBA (4 B) plus vello_cpu's
/// premultiplied copy of the images a band draws (4 B). The decode itself peaks lower, at 7 B
/// (RGB and RGBA alive together). Measured: 8.0 B/px (docs/m1/streaming-and-images.md).
pub(crate) const IMAGE_PIXEL: usize = 8;

/// Bound on the parsed tree and its styles, from the parser's counts.
pub(crate) fn style_cost(p: &blitz_html::ParseProgress) -> usize {
    PARSE_NODE * p.nodes + PARSE_TEXT * p.text_bytes + RULE_COST * p.style_rules
}

/// How far the parse reads ahead of the cut: the parsed tree's layout bound from the parser's
/// counts alone (the ledger before styles were counted: 1140 B per node, 780 per box, 41 per
/// text byte), at 4/5, so that it reaches the budget at 1.25 times the content that bound would
/// let through: some room for hidden content, which the parser cannot see. Parsing further
/// would mostly fill node slots that the cut empties again (`slab_cost`).
pub(crate) fn parse_ahead(p: &blitz_html::ParseProgress) -> usize {
    (1140 * p.nodes + 780 * p.boxes + 41 * p.text_bytes) * 4 / 5
}

/// CSS rules of a stylesheet, counted as `{`.
pub(crate) fn count_rules(css: &[u8]) -> usize {
    css.iter().filter(|&&b| b == b'{').count()
}

/// Selectors of a stylesheet: each comma-separated selector of a rule's prelude (outside
/// parentheses, strings and comments) counts, as each is its own entry in the cascade data;
/// an at-rule's block counts one. An upper bound: commas in at-rule preludes count too.
#[cfg(feature = "shadow-dom")]
pub(crate) fn count_selectors(css: &[u8]) -> usize {
    let (mut n, mut commas, mut parens, mut i) = (0, 0, 0usize, 0);
    while i < css.len() {
        match css[i] {
            b'/' if css.get(i + 1) == Some(&b'*') => {
                i = (i + 2..css.len().saturating_sub(1))
                    .find(|&j| css[j] == b'*' && css[j + 1] == b'/')
                    .map_or(css.len(), |j| j + 1);
            }
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < css.len() && css[i] != q {
                    i += if css[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\\' => i += 1,
            b'(' | b'[' => parens += 1,
            b')' | b']' => parens = parens.saturating_sub(1),
            b',' if parens == 0 => commas += 1,
            b'{' => {
                n += 1 + commas;
                (commas, parens) = (0, 0);
            }
            b'}' | b';' => (commas, parens) = (0, 0),
            _ => {}
        }
        i += 1;
    }
    n
}

/// What a styled page shows, counted from the tree and the computed styles (and, once laid
/// out, its text layouts), for the ledger and for measurement tools.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageCounts {
    /// DOM nodes.
    pub nodes: usize,
    /// Nodes that make nothing: below or at a `display: none` element (head content
    /// included), the document, comments.
    pub hidden: usize,
    /// Shown inline elements (`span`, `a`, and `display: contents`).
    pub inline: usize,
    /// Shown elements that make a box: block-level, table parts, atomic inlines.
    pub boxes: usize,
    /// `::before` and `::after` styles of shown elements.
    pub pseudos: usize,
    /// Shown text nodes with text, and those of only whitespace.
    pub text_nodes: usize,
    pub ws_text_nodes: usize,
    /// Shown text bytes, and those of the block with the most.
    pub text: usize,
    pub longest_block: usize,
    /// Bytes of the `LINES` (48) longest lines over 256 bytes (runs of text with no break
    /// opportunity, across the text nodes of a block).
    pub long_lines: usize,
    /// Once laid out: text layouts (inline roots), their text bytes and lines.
    pub inline_roots: usize,
    pub layout_text: usize,
    pub lines: usize,
    /// Heap held beside the node slots by Shadow DOM state (`shadow_weight`); 0 without it.
    pub shadow: usize,
    /// Distinct pairs of font (family, size, weight, style) and character in shown text, not
    /// whitespace: what the renderer's glyph outline cache can hold.
    pub glyphs: usize,
    /// Distinct fonts among them.
    pub fonts: usize,
}

/// The page budget's terms at one moment, for measurement tools: the cut and the facade keep
/// `rules + images + laid + charge + css_reserve + js_reserve + note + js_used + slack +
/// crossing2` within `page_heap`.
#[doc(hidden)]
#[cfg(feature = "alloc-tag")]
#[derive(Clone, Copy, Debug, Default)]
pub struct LedgerTerms {
    pub page_heap: usize,
    pub rules: usize,
    pub images: usize,
    /// The layout and slab terms as of the last cut check or recount.
    pub laid: usize,
    pub charge: usize,
    pub css_reserve: usize,
    pub js_reserve: usize,
    pub note: usize,
    pub js_used: usize,
    pub js_limit: usize,
    pub slack: usize,
    pub crossing2: usize,
}

#[cfg(feature = "alloc-tag")]
impl LedgerTerms {
    /// What the budget holds charged.
    pub fn total(&self) -> usize {
        self.rules
            + self.images
            + self.laid
            + self.charge
            + self.css_reserve
            + self.js_reserve
            + self.note
            + self.js_used
            + self.slack
            + self.crossing2
    }
}

enum Shown {
    No,
    Inline,
    Box,
}

fn shown(node: &Node) -> Shown {
    let Some(styles) = node.primary_styles() else {
        // Unstyled: below `display: none`, or not an element.
        return Shown::No;
    };
    let d = styles.clone_display();
    match (d.outside(), d.inside()) {
        (DisplayOutside::None, DisplayInside::Contents) => Shown::Inline,
        (DisplayOutside::None, _) => Shown::No,
        (DisplayOutside::Inline, DisplayInside::Flow) => Shown::Inline,
        _ => Shown::Box,
    }
}

fn is_ws(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_whitespace())
}

/// The block a text node's text is laid out in: its nearest box-making ancestor (across a
/// shadow root, the host's), or the root.
fn block_of(doc: &BaseDocument, node: &Node) -> NodeId {
    let mut p = node.parent;
    while let Some(n) = p.and_then(|p| doc.get_node(p)) {
        if n.is_element() && !n.is_shadow_root() && matches!(shown(n), Shown::Box) {
            return n.id;
        }
        p = n.parent;
    }
    doc.root_node().id
}

/// How a text's lines may break, from its `white-space`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrap {
    /// At spaces (and between CJK characters).
    Spaces,
    /// At newlines only (`pre`).
    Newlines,
    /// Nowhere (`nowrap`).
    No,
}

/// The nearest styled ancestor's styles (a shadow root has none of its own).
fn parent_styles(
    doc: &BaseDocument,
    node: &Node,
) -> Option<style::servo_arc::Arc<style::properties::ComputedValues>> {
    let mut p = node.parent;
    while let Some(n) = p.and_then(|p| doc.get_node(p)) {
        if let Some(s) = n.primary_styles() {
            return Some(s.clone());
        }
        p = n.parent;
    }
    None
}

fn wrap_of(s: &style::properties::ComputedValues) -> Wrap {
    use style::computed_values::text_wrap_mode::T as TextWrapMode;
    use style::computed_values::white_space_collapse::T as Collapse;
    match (s.clone_text_wrap_mode(), s.clone_white_space_collapse()) {
        (TextWrapMode::Wrap, _) => Wrap::Spaces,
        (TextWrapMode::Nowrap, Collapse::Collapse) => Wrap::No,
        (TextWrapMode::Nowrap, _) => Wrap::Newlines,
    }
}

/// How `node`'s text breaks (`styles` its parent's): not at all inside a box wider than any
/// screen.
fn wrap_at(
    doc: &BaseDocument,
    node: &Node,
    styles: Option<&style::properties::ComputedValues>,
) -> Wrap {
    use style::values::generics::length::GenericSize;
    let wide = |s: &style::properties::ComputedValues| {
        let p = s.get_position();
        [&p.width, &p.min_width].into_iter().any(|w| match w {
            GenericSize::LengthPercentage(lp) => lp.0.to_length().is_some_and(|l| l.px() > WIDE),
            GenericSize::MaxContent => true,
            _ => false,
        })
    };
    let mut p = node.parent;
    while let Some(n) = p.and_then(|p| doc.get_node(p)) {
        if n.primary_styles().is_some_and(|s| wide(&s)) {
            return Wrap::No;
        }
        p = n.parent;
    }
    styles.map_or(Wrap::Spaces, wrap_of)
}

/// Whether `b` may end a line. An upper bound on the runs between: a byte of a three- or
/// four-byte UTF-8 sequence from U+3000 on (CJK) breaks, other non-ASCII characters do not.
fn breaks(b: u8, wrap: Wrap) -> bool {
    match wrap {
        Wrap::Spaces => b.is_ascii_whitespace() || b >= 0xe3,
        Wrap::Newlines => b == b'\n',
        Wrap::No => false,
    }
}

/// A block's text so far, and the bytes since its last break opportunity.
#[derive(Default, Clone)]
struct Block {
    text: usize,
    run: usize,
}

/// A font's glyphs seen: ASCII in a bit set.
#[derive(Default, Clone)]
struct Glyphs {
    ascii: u128,
    other: std::collections::HashSet<char>,
}

impl Glyphs {
    /// Add `text`'s glyphs (not whitespace); returns how many were new.
    fn add(&mut self, text: &str) -> usize {
        let before = self.len();
        for ch in text.chars().filter(|c| !c.is_whitespace()) {
            if ch.is_ascii() {
                self.ascii |= 1 << ch as u32;
            } else {
                self.other.insert(ch);
            }
        }
        self.len() - before
    }

    fn len(&self) -> usize {
        self.ascii.count_ones() as usize + self.other.len()
    }
}

/// A font's key for `Glyphs`: family, size, weight and whether it is upright.
fn font_key(s: &style::properties::ComputedValues) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let font = s.get_font();
    let mut h = DefaultHasher::new();
    font.font_family.hash(&mut h);
    font.font_size.computed_size().px().to_bits().hash(&mut h);
    font.font_weight.value().to_bits().hash(&mut h);
    (font.font_style == style::values::computed::font::FontStyle::NORMAL).hash(&mut h);
    h.finish()
}

/// What a walk keeps beside the counts: each block's text (`block_of`), the longest block's,
/// the `LINES` longest lines (ended ones, or a block's last one, `Some(block)`, which may
/// grow), and each font's glyphs.
struct Blocks {
    blocks: std::collections::HashMap<NodeId, Block>,
    longest: usize,
    top: [(usize, Option<NodeId>); LINES],
    fonts: std::collections::HashMap<u64, Glyphs>,
}

impl Default for Blocks {
    fn default() -> Self {
        Blocks {
            blocks: Default::default(),
            longest: 0,
            top: [(0, None); LINES],
            fonts: Default::default(),
        }
    }
}

impl Blocks {
    /// Count `text` into `block`; returns the new `longest_block` and `long_lines`.
    fn add(&mut self, block: NodeId, text: &[u8], wrap: Wrap) -> (usize, usize) {
        let b = self.blocks.entry(block).or_default();
        b.text += text.len();
        self.longest = self.longest.max(b.text);
        let mut run = b.run;
        for &c in text {
            if !breaks(c, wrap) {
                run += 1;
            } else if run > 0 {
                self.line(block, run, true);
                run = 0;
            }
        }
        self.line(block, run, false);
        self.blocks.get_mut(&block).unwrap().run = run;
        (self.longest, self.long_lines())
    }

    /// `block`'s last line is `len` bytes long, and `ended` if a break follows.
    fn line(&mut self, block: NodeId, len: usize, ended: bool) {
        // Shorter lines do not count, and a block's open line in `top` is longer.
        if len <= LONG_LINE_FROM {
            return;
        }
        let open = self.top.iter().position(|t| t.1 == Some(block));
        let entry = (len, (!ended).then_some(block));
        match open {
            Some(i) => self.top[i] = entry,
            None if len > self.top[LINES - 1].0 => self.top[LINES - 1] = entry,
            None => return,
        }
        self.top.sort_unstable_by_key(|t| std::cmp::Reverse(t.0));
    }

    fn long_lines(&self) -> usize {
        self.top
            .iter()
            .map(|t| t.0)
            .filter(|&l| l > LONG_LINE_FROM)
            .sum()
    }
}

/// Count one node into `c`; returns whether its children are shown. `SHADOW`: whether any
/// node may carry shadow state (see [`walk`]).
fn count<const SHADOW: bool>(
    doc: &BaseDocument,
    node: &Node,
    visible: bool,
    c: &mut PageCounts,
    blocks: &mut Blocks,
) -> bool {
    c.nodes += 1;
    // Hosts, roots, slots, slotted nodes and custom states have shadow state.
    #[cfg(feature = "shadow-dom")]
    if SHADOW && node.shadow.is_some() {
        c.shadow += shadow_weight(node);
        if node.is_shadow_root() {
            // No box of its own: its children show as far as the host does.
            c.hidden += 1;
            return visible;
        }
    }
    if !visible {
        c.hidden += 1;
        return false;
    }
    if let Some(t) = node.text_data() {
        if is_ws(&t.content) {
            c.ws_text_nodes += 1;
        } else {
            c.text_nodes += 1;
        }
        c.text += t.content.len();
        let styles = parent_styles(doc, node);
        let wrap = wrap_at(doc, node, styles.as_deref());
        (c.longest_block, c.long_lines) =
            blocks.add(block_of(doc, node), t.content.as_bytes(), wrap);
        if let Some(s) = styles {
            let glyphs = blocks.fonts.entry(font_key(&s)).or_default();
            let new = glyphs.add(&t.content);
            c.fonts += usize::from(new > 0 && glyphs.len() == new);
            c.glyphs += new;
        }
        return true;
    }
    if !node.is_element() {
        // The document, comments.
        c.hidden += 1;
        return true;
    }
    match shown(node) {
        Shown::No => {
            c.hidden += 1;
            return false;
        }
        Shown::Inline => c.inline += 1,
        Shown::Box => c.boxes += 1,
    }
    if let Some(data) = node.try_stylo_element_data().and_then(|s| s.get()) {
        c.pseudos += data.styles.pseudos.as_array()[..2]
            .iter()
            .filter(|p| p.is_some())
            .count();
    }
    true
}

/// Whether the styles resolved since the last layout can change what `layout_cost` counts: some
/// node's restyle damage needs a relayout (a display, `::before`/`::after`, text or tree change
/// always does). Follows only the subtrees marked as damaged.
pub(crate) fn layout_may_change(doc: &BaseDocument) -> bool {
    use style::selector_parser::RestyleDamage;
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if node
            .damage()
            .is_some_and(|d| !(d - RestyleDamage::RECALCULATE_OVERFLOW).is_empty())
        {
            return true;
        }
        if node.has_damaged_descendants() {
            crate::dom::push_children(doc, node, &mut stack);
            stack.extend(node.before().into_iter().chain(node.after()));
        }
    }
    false
}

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

/// What a text node that a script made costs once laid out, beyond its text: an inline
/// element's weight. The layout bound gives text nodes none, which holds for parsed pages,
/// where adjacent text is one node; a script can append thousands of separate tiny ones to one
/// element (heap-cap's attached flood: about 1.2 KB each on x86_64 against 0.5 KB charged;
/// 1.17 KB on wasm32 for ` node N`, 0.48 KB for `x`).
///
/// Text of only whitespace (or none: the empty nodes UI libraries keep as binding anchors)
/// gets the whitespace node's weight once more instead: 8 000 such nodes in one element hold
/// 0.35 KB each on wasm32, 0.47 KB under `white-space: pre`, against 0.31 KB charged by the
/// layout bound alone (`measure page-gap`, docs/js/budget-gap.md).
pub(crate) fn script_text_unit(text: &str) -> usize {
    if is_ws(text) { WS_TEXT_NODE } else { INLINE }
}

/// A detached node: the unit plus the parse bound's text weight per byte of its text and
/// attributes.
pub(crate) fn detached_cost(node: &Node) -> usize {
    let text = node.text_data().map_or(0, |t| t.content.len())
        + match &node.data {
            blitz_dom::NodeData::Comment { contents } => contents.len(),
            _ => 0,
        };
    node_unit(node) + PARSE_TEXT * (text + crate::dom::attr_bytes(node))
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

/// The out-of-line `ShadowData` of a host, a slot, a slotted node or a root, with the
/// allocator's header and rounding.
#[cfg(feature = "shadow-dom")]
pub(crate) const BOX_WEIGHT: usize = size_of::<blitz_dom::shadow::ShadowData>() + 16;
/// A root's own data (its `AuthorStyles`, three lists, the mode) and an estimate of the
/// cascade data it builds for its sheets: not a measurement (the board's heap run decides).
#[cfg(feature = "shadow-dom")]
const ROOT_WEIGHT: usize = size_of::<
    style::author_styles::AuthorStyles<style::stylesheets::DocumentStyleSheet>,
>() + 3 * 24
    + 16
    + 1024;
/// A constructed sheet: its `Arc`ed contents and lock, beside its rules (an estimate).
#[cfg(feature = "shadow-dom")]
const SHEET: usize = 320;

/// What Shadow DOM state holds beside the node slot (which `SLOT` counts), for the ledger.
#[cfg(feature = "shadow-dom")]
fn shadow_weight(node: &Node) -> usize {
    let mut w = 0;
    if node.shadow.is_some() {
        w += BOX_WEIGHT;
    }
    if node.is_shadow_root() {
        w += ROOT_WEIGHT;
    }
    w
}

#[cfg(not(feature = "shadow-dom"))]
#[inline(always)]
fn shadow_weight(_: &Node) -> usize {
    0
}

/// Whether any node may carry shadow state (`Node::shadow`): never without the feature.
fn has_shadow_state(doc: &BaseDocument) -> bool {
    #[cfg(feature = "shadow-dom")]
    return doc.has_shadow_state();
    #[cfg(not(feature = "shadow-dom"))]
    {
        let _ = doc;
        false
    }
}

/// Layout cost of what `c` counts (rules and images excluded).
fn cost_of(c: &PageCounts) -> usize {
    HIDDEN * c.hidden
        + INLINE * c.inline
        + BOX * c.boxes
        + PSEUDO * c.pseudos
        + WS_TEXT_NODE * c.ws_text_nodes
        + TEXT * c.text
        + LONGEST_BLOCK * c.longest_block
        + LONG_LINE * c.long_lines
        + if c.glyphs > 0 {
            RASTER + GLYPH * c.glyphs
        } else {
            0
        }
        + DRAWN * c.text.min(DRAWN_UP_TO)
        + c.shadow
}

/// The DOM in document order: `f` gets each node and the counts up to and including it, and
/// returns whether to go on. Returns the counts.
fn walk(doc: &BaseDocument, f: impl FnMut(&Node, &PageCounts) -> bool) -> PageCounts {
    walk_blocks(doc, None, f).0
}

/// `walk`, stopping before `before` if given, with the blocks' text where it stopped.
fn walk_blocks(
    doc: &BaseDocument,
    before: Option<NodeId>,
    f: impl FnMut(&Node, &PageCounts) -> bool,
) -> (PageCounts, Blocks) {
    // A page whose nodes never had shadow state walks without a single shadow check (the cut
    // runs this walk over every node, several times per load).
    if has_shadow_state(doc) {
        walk_in::<true>(doc, before, f)
    } else {
        walk_in::<false>(doc, before, f)
    }
}

fn walk_in<const SHADOW: bool>(
    doc: &BaseDocument,
    before: Option<NodeId>,
    mut f: impl FnMut(&Node, &PageCounts) -> bool,
) -> (PageCounts, Blocks) {
    let mut c = PageCounts::default();
    let mut blocks = Blocks::default();
    let mut stack: Vec<(NodeId, bool)> = vec![(doc.root_node().id, true)];
    while let Some((id, visible)) = stack.pop() {
        let Some(node) = doc.get_node(id).filter(|_| Some(id) != before) else {
            if Some(id) == before {
                break;
            }
            continue;
        };
        let children_visible = count::<SHADOW>(doc, node, visible, &mut c, &mut blocks);
        if !f(node, &c) {
            break;
        }
        stack.extend(node.children.iter().rev().map(|&k| (k, children_visible)));
        // A host's shadow tree comes right after the host, before its light children.
        if SHADOW && let Some(root) = crate::dom::shadow_root(doc, node) {
            stack.push((root, children_visible));
        }
    }
    (c, blocks)
}

/// Bound on the laid-out page, from the styled tree (rules and images excluded).
pub(crate) fn layout_cost(doc: &BaseDocument) -> usize {
    cost_of(&walk(doc, |_, _| true))
}

/// `layout_cost` between two cut checks, after scripts changed the tree: a shown element that
/// has no styles yet was inserted since the last style pass, and its subtree is counted as the
/// facade charges it until that pass (`fresh`: the unit and the text weight per byte of text;
/// what scripts wrote, attributes and comments, is charged apart), not as hidden. Without
/// scripts' changes it is `layout_cost`.
pub(crate) fn settled_cost(doc: &BaseDocument) -> usize {
    if has_shadow_state(doc) {
        settled_cost_in::<true>(doc)
    } else {
        settled_cost_in::<false>(doc)
    }
}

fn settled_cost_in<const SHADOW: bool>(doc: &BaseDocument) -> usize {
    let mut c = PageCounts::default();
    let mut blocks = Blocks::default();
    let mut fresh = 0;
    let mut stack: Vec<(NodeId, bool)> = vec![(doc.root_node().id, true)];
    while let Some((id, visible)) = stack.pop() {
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
            continue;
        }
        let children_visible = count::<SHADOW>(doc, node, visible, &mut c, &mut blocks);
        stack.extend(node.children.iter().map(|&k| (k, children_visible)));
        if SHADOW && let Some(root) = crate::dom::shadow_root(doc, node) {
            stack.push((root, children_visible));
        }
    }
    cost_of(&c) + fresh
}

#[cfg(feature = "alloc-tag")]
pub(crate) fn page_counts(doc: &BaseDocument) -> PageCounts {
    let mut c = walk(doc, |_, _| true);
    // Anonymous blocks hold text layouts too, so these come from the whole slab.
    for (_, node) in doc.tree().iter() {
        if let Some(t) = node
            .element_data()
            .and_then(|e| e.inline_layout_data.as_ref())
        {
            c.inline_roots += 1;
            c.layout_text += t.text.len();
            c.lines += t.layout.len();
        }
    }
    c
}

/// Shadow DOM state of a page, for measurement tools (`ha-fit`, docs/js/ha-fit.md).
#[doc(hidden)]
#[cfg(all(feature = "alloc-tag", feature = "shadow-dom"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShadowCounts {
    /// Shadow roots and `<slot>`s in the document.
    pub roots: usize,
    pub slots: usize,
    /// Live constructed sheets.
    pub sheets: usize,
    /// Distinct sheet lists of roots (each its own cascade data), and their selectors.
    pub cascade_lists: usize,
    pub cascade_selectors: usize,
    /// The `:host-context()` registry (the fork's estimate).
    pub host_context_bytes: usize,
    /// What the facade charges the constructed sheets, and the cascade data and registry.
    pub sheet_charge: usize,
    pub styles_charge: usize,
}

#[cfg(all(feature = "alloc-tag", feature = "shadow-dom"))]
pub(crate) fn shadow_counts(doc: &BaseDocument) -> ShadowCounts {
    let stats = doc.shadow_cascade_stats();
    let mut c = ShadowCounts {
        sheets: doc.constructed_sheet_count(),
        cascade_lists: stats.entries,
        cascade_selectors: stats.selectors,
        host_context_bytes: doc.host_context_bytes(),
        ..ShadowCounts::default()
    };
    // Light plus shadow from the document (the slab also holds detached nodes, such as
    // template contents).
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        c.roots += usize::from(node.is_shadow_root());
        c.slots += usize::from(node.is_slot());
        stack.extend(node.children.iter().copied());
        stack.extend(doc.shadow_root_of(id));
    }
    c
}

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
pub(crate) fn find_cut(doc: &BaseDocument, budget: usize, parsed: usize) -> Option<Cut> {
    // A prefix's cost, with the slots of every node after it charged as emptied.
    let total = |c: &PageCounts| cost_of(c) + parsed.saturating_sub(c.nodes) * SLOT;
    let mut over = None;
    walk(doc, |node, c| {
        if total(c) > budget {
            over = Some(node.id);
        }
        over.is_none()
    });
    let id = landing(doc, over?);
    let before = prefix_before(doc, id);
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
        let styles = parent_styles(doc, node);
        let (block, wrap) = (block_of(doc, node), wrap_at(doc, node, styles.as_deref()));
        let (seen, blocks) = walk_blocks(doc, Some(id), |_, _| true);
        let (longest, lines) = (blocks.longest, blocks.long_lines());
        // The node's new glyphs, all of them whatever is kept: an upper bound.
        let glyphs = styles.map_or(0, |s| {
            let mut g = blocks.fonts.get(&font_key(&s)).cloned().unwrap_or_default();
            let new = g.add(&t.content);
            GLYPH * new
                + if seen.glyphs == 0 && new > 0 {
                    RASTER
                } else {
                    0
                }
        });
        let cost = |n: usize| {
            // Only this block's text counts on.
            let mut b = Blocks {
                blocks: blocks
                    .blocks
                    .get(&block)
                    .map(|b| (block, b.clone()))
                    .into_iter()
                    .collect(),
                longest,
                top: blocks.top,
                fonts: Default::default(),
            };
            let (now_longest, now_lines) = b.add(block, &t.content.as_bytes()[..n], wrap);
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
pub(crate) fn last_block(doc: &BaseDocument) -> Option<Cut> {
    let body = body_of(doc)?;
    let mut last = None;
    let all = walk(doc, |node, _| {
        if node.id != body && node.is_element() && matches!(shown(node), Shown::Box) {
            last = Some(node.id);
        }
        true
    });
    let b = landing(doc, last?);
    (cost_of(&prefix_before(doc, b)) * 2 >= cost_of(&all)).then_some(Cut {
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

/// The counts of everything before `target` in document order.
fn prefix_before(doc: &BaseDocument, target: NodeId) -> PageCounts {
    let mut before = PageCounts::default();
    walk(doc, |node, c| {
        if node.id == target {
            return false;
        }
        before = *c;
        true
    });
    before
}

/// A node's slot in the document's slab: the node and the slot's version.
pub(crate) const SLOT: usize = size_of::<Node>() + 8;

/// The node slab's buffer when it holds `len` slots (its free-list sentinel included): a
/// `Vec` that grew one push at a time, so a power of two.
pub(crate) fn slab_capacity(len: usize) -> usize {
    len.next_power_of_two()
}

/// Node slots ever filled (`slots`: the parse's, `parsed`, and the ones scripts' nodes took
/// beyond them) that a cut or a release emptied: the slab keeps them. And the spare slots of a
/// buffer scripts grew (`slab_spare`).
pub(crate) fn slab_cost(slots: usize, parsed: usize, doc: &BaseDocument) -> usize {
    slots.saturating_sub(doc.tree().len()) * SLOT + slab_spare(slots, parsed)
}

/// The spare slots of a slab buffer that scripts grew past the parse's: the weights include
/// the spare of a parsed page's buffer, not of a bigger one. 8 300 detached `div`s (a buffer
/// of 16 384 slots) held 775 B each on wasm32 against 572 B for 8 000 (8 192 slots).
pub(crate) fn slab_spare(slots: usize, parsed: usize) -> usize {
    // Slot 0 is the slab's sentinel.
    let (now, was) = (slab_capacity(slots + 1), slab_capacity(parsed + 1));
    if now > was {
        (now - (slots + 1)) * SLOT
    } else {
        0
    }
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
