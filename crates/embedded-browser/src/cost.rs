//! The heap ledger (docs/m1/truncate.md): what a page will cost, estimated from what the engine
//! can count. Deterministic: the counts come from the parser, the tree and the computed styles,
//! never from the allocator.
//!
//! A page is cut in two steps. The parse stops when a bound on the parsed and styled tree
//! (`style_cost`) reaches the budget. Once the page's stylesheets are in, the tree is styled
//! and `trim` cuts it where a bound on the laid-out page (`layout_cost`, which knows what is
//! `display: none` and what makes a box) reaches the budget, before anything is laid out.

use blitz_dom::{BaseDocument, CopyStyleGetters, Node, NodeData, NodeId};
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
/// An element that is itself `display: none` (not below one) has computed styles, which
/// `HIDDEN` (fit on hidden subtrees) does not hold: on wasm32 1 500 hidden `div`s over text
/// held 0.69 KB each more than they were charged, 2 667 `b hidden` between runs of text 0.44 KB.
const HIDDEN_STYLED: usize = 900;
const INLINE: usize = 1610;
const BOX: usize = 2910;
/// A `::before` or `::after` box. On wasm32 4 000 `p`s with both held 5.5 KB each, 1.5 KB a
/// pseudo more than a `p` of short text (`measure page-gap`, docs/js/budget-gap.md).
const PSEUDO: usize = 1260;
/// A text node of only whitespace (between blocks it lays out to nothing).
const WS_TEXT_NODE: usize = 280;
const TEXT: usize = 41;
/// A text node right after another (comments between do not count): the parse merges adjacent
/// text, so the weights above hold one text node per run, but scripts can append thousands of
/// separate ones to one element, each its own run in the layout. With content, and of only
/// whitespace. On wasm32 8 000 such nodes of `x` in one element, copied without their
/// wrappers, held 0.51 KB each, empty ones 0.38 KB (`measure page-gap`).
const TEXT_AFTER_TEXT: usize = 400;
const WS_AFTER_TEXT: usize = 150;
/// An anonymous block Blitz makes around a run of inline content: in a flex or grid container
/// around each run of text, in a block container with a block-level child around each run of
/// inline content between block-level (or hidden) children. Its node, style and text layout:
/// on wasm32 2 667 runs between hidden `span`s with a block-level child, or in a flex
/// container, held 2.1 to 2.5 KB more a run than in an inline container (`measure page-gap`,
/// docs/js/budget-gap.md).
const ANON_BLOCK: usize = 3000;
/// A text field (`input` of a text type, `textarea`): its editor, beyond its box. On wasm32
/// 8 000 `input`s held 5.1 KB each, parsed or made by scripts 5.4 KB with their wrappers.
const EDITOR: usize = 2700;
/// A list item (`li`, `summary`): its marker. On wasm32 2 000 open `details` held 6.5 KB each,
/// 0.19 KB above the rest of their weights.
const LIST_ITEM: usize = 400;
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
/// own, in a font of its own (29 distinct glyphs at most: page CSS can restyle it, so the
/// page's glyphs may not cover them), maybe the page's first.
pub(crate) const NOTE: usize = BOX + 64 * (TEXT + LONGEST_BLOCK + DRAWN) + 32 * GLYPH + RASTER;

/// The room a later cut's note needs beside a page whose laid-out terms are counted: without the
/// glyph base when they hold it already (a cut that drops every glyph drops that base with it).
/// The cut search itself keeps the whole `NOTE`.
pub(crate) fn note_room(laid_glyphs: bool) -> usize {
    NOTE - if laid_glyphs { RASTER } else { 0 }
}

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
    /// Heap usvg may build for shown inline `<svg>` (feature `svg`, `svg_check::inline_charge`),
    /// and the largest XML tree Blitz parses one from; 0 without it.
    pub svg: usize,
    pub svg_xml: usize,
    /// Distinct pairs of font (family, size, weight, style) and character in shown text, not
    /// whitespace: what the renderer's glyph outline cache can hold.
    pub glyphs: usize,
    /// Distinct fonts among them.
    pub fonts: usize,
    /// Shown text nodes right after another text node (comments between do not count), with
    /// content and of only whitespace.
    pub text_after_text: usize,
    pub ws_after_text: usize,
    /// Anonymous blocks around runs of inline content (`ANON_BLOCK`).
    pub anon_blocks: usize,
    /// Elements that are themselves `display: none`.
    pub hidden_styled: usize,
    /// Shown text fields and list items.
    pub editors: usize,
    pub list_items: usize,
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
    match node.primary_styles() {
        Some(styles) => shown_by(&styles),
        // Unstyled: below `display: none`, or not an element.
        None => Shown::No,
    }
}

fn shown_by(styles: &style::properties::ComputedValues) -> Shown {
    shown_of(styles.clone_display())
}

fn shown_of(d: style::values::computed::Display) -> Shown {
    match (d.outside(), d.inside()) {
        (DisplayOutside::None, DisplayInside::Contents) => Shown::Inline,
        (DisplayOutside::None, _) => Shown::No,
        (DisplayOutside::Inline, DisplayInside::Flow) => Shown::Inline,
        _ => Shown::Box,
    }
}

pub(crate) fn is_ws(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_whitespace())
}

/// A text field: Blitz gives it an editor (`textarea`, and `input` of a text type).
pub(crate) fn is_editor(node: &Node) -> bool {
    use blitz_dom::local_name;
    let Some(e) = node.element_data() else {
        return false;
    };
    // Atoms: one compare each, the walks run this per element.
    if e.name.local == local_name!("textarea") {
        return true;
    }
    e.name.local == local_name!("input") && is_text_type(e.attr(local_name!("type")))
}

fn is_password(node: &Node) -> bool {
    node.element_data()
        .is_some_and(|e| e.attr(blitz_dom::local_name!("type")) == Some("password"))
}

/// Whether an `input` of this `type` is a text field.
pub(crate) fn is_text_type(t: Option<&str>) -> bool {
    matches!(
        t,
        None | Some("text" | "password" | "email" | "number" | "search" | "tel" | "url")
    )
}

/// A text field's texts, which its editor lays out apart from the tree, each a block of its
/// own and painted whole, as one line (`Wrap::No`): its value (the editor's text once it has
/// one; before, the `value` attribute, or a textarea's text) and its placeholder. Blitz lays
/// out both, the placeholder while the value is empty and after. A single-line field never
/// wraps; a textarea's 64 KB of words held as much as a field's 64 KB word on wasm32 (10.7
/// against 10.3 MB, `measure page-gap`): its paint is not culled by line either.
pub(crate) fn editor_texts(node: &Node) -> (std::borrow::Cow<'_, str>, &str, bool) {
    use blitz_dom::local_name;
    use std::borrow::Cow;
    let Some(e) = node.element_data() else {
        return (Cow::Borrowed(""), "", false);
    };
    let multiline = e.name.local == local_name!("textarea");
    let value = match e.text_input_data() {
        Some(t) => Cow::Borrowed(t.editor.raw_text()),
        None if multiline => Cow::Owned(node.text_content()),
        None => Cow::Borrowed(e.attr(local_name!("value")).unwrap_or("")),
    };
    let placeholder = e.attr(local_name!("placeholder")).unwrap_or("");
    (value, placeholder, multiline)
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

fn wrap_of(s: &style::properties::ComputedValues) -> Wrap {
    use style::computed_values::text_wrap_mode::T as TextWrapMode;
    use style::computed_values::white_space_collapse::T as Collapse;
    match (s.clone_text_wrap_mode(), s.clone_white_space_collapse()) {
        (TextWrapMode::Wrap, _) => Wrap::Spaces,
        (TextWrapMode::Nowrap, Collapse::Collapse) => Wrap::No,
        (TextWrapMode::Nowrap, _) => Wrap::Newlines,
    }
}

/// Whether a box with `s` is wider than any screen, so that its text does not wrap.
fn is_wide(s: &style::properties::ComputedValues) -> bool {
    use style::values::generics::length::GenericSize;
    let p = s.get_position();
    if matches!(p.width, GenericSize::Auto) && matches!(p.min_width, GenericSize::Auto) {
        return false;
    }
    [&p.width, &p.min_width].into_iter().any(|w| match w {
        GenericSize::LengthPercentage(lp) => lp.0.to_length().is_some_and(|l| l.px() > WIDE),
        GenericSize::MaxContent => true,
        _ => false,
    })
}

/// Where a node sits for the text terms, carried down by the text walks instead of looked
/// up per text node: its block (an index into `Blocks::blocks`: the nearest box-making
/// ancestor, across a shadow root the host's, or the root), whether a box around it is wider
/// than any screen, how its text wraps, and its parent's font (an index into `Blocks::fonts`,
/// and the address of the font style struct it came from).
#[derive(Clone, Copy)]
struct At {
    block: u32,
    wide: bool,
    wrap: Wrap,
    font: u32,
    font_addr: usize,
}

/// `At::font` of a node without a styled parent.
const NO_FONT: u32 = u32::MAX;

impl At {
    const ROOT: At = At {
        block: 0,
        wide: false,
        wrap: Wrap::Spaces,
        font: NO_FONT,
        font_addr: 0,
    };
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
    /// For the anonymous blocks: a flex or grid container; a block-level child seen (so its
    /// runs of inline content are wrapped); runs seen so far; inside a run.
    flex: bool,
    mixed: bool,
    runs: u32,
    in_run: bool,
}

/// A font's glyphs seen: ASCII in a bit set.
#[derive(Default, Clone)]
pub(crate) struct Glyphs {
    ascii: u128,
    other: std::collections::HashSet<char>,
    /// ASCII bytes looked at.
    scanned: usize,
}

/// Past this many bytes of ASCII text in one font, every printable ASCII character counts as
/// seen and its ASCII text is not looked at again: at most 94 glyphs more than shown, so that
/// the walks, which run at every cut check, do not scan a long page's text byte by byte.
const ASCII_SCAN: usize = 16 << 10;

impl Glyphs {
    /// Add `text`'s glyphs (not whitespace); returns how many were new.
    fn add(&mut self, text: &str) -> usize {
        if text.is_ascii() {
            const WS: u128 =
                1 << b' ' | 1 << b'\t' | 1 << b'\n' | 1 << 0x0b | 1 << 0x0c | 1 << b'\r';
            // `!` to `~`.
            const PRINTABLE: u128 = ((1 << 0x7f) - 1) & !((1 << 0x21) - 1);
            let seen = if self.scanned >= ASCII_SCAN {
                PRINTABLE
            } else {
                self.scanned += text.len();
                ascii_set(text.as_bytes()) & !WS
            };
            let new = seen & !self.ascii;
            self.ascii |= new;
            return new.count_ones() as usize;
        }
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

/// The set of bytes in ASCII `text`, as bits. The walks run this over every byte of the page's
/// text, so it is branch-free and 32-bit: long texts mark a byte table, then pack it.
fn ascii_set(text: &[u8]) -> u128 {
    let mut w = [0u32; 4];
    if text.len() < 64 {
        for &b in text {
            w[usize::from(b >> 5)] |= 1 << (b & 31);
        }
    } else {
        let mut seen = [0u8; 128];
        for &b in text {
            seen[usize::from(b & 127)] = 1;
        }
        for (i, quad) in seen.chunks_exact(4).enumerate() {
            // Bytes of 0 or 1 at bits 0, 8, 16 and 24, moved to bits 24 to 27: the other
            // products land below bit 24 on distinct bits or above bit 31, so nothing carries.
            let x = u32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]);
            let nibble = (x.wrapping_mul(1 << 24 | 1 << 17 | 1 << 10 | 1 << 3) >> 24) & 0xf;
            w[i / 8] |= nibble << (i % 8 * 4);
        }
    }
    u128::from(w[0]) | u128::from(w[1]) << 32 | u128::from(w[2]) << 64 | u128::from(w[3]) << 96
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

/// What a text walk keeps beside the counts: each block's text (in `At::block` order, the root
/// first), the longest block's, the `LINES` longest lines (ended ones, or a block's last one,
/// `Some(block)`, which may grow), and each font's glyphs.
struct Blocks {
    blocks: Vec<Block>,
    longest: usize,
    top: [(usize, Option<u32>); LINES],
    /// The sum of `top`'s lines over `LONG_LINE_FROM`.
    lines: usize,
    fonts: Vec<Glyphs>,
    /// Indices into `fonts` by `font_key`, and by the address of a font style struct (which
    /// styles share), so that a key is hashed once per struct.
    by_key: IdMap<u64, u32>,
    by_addr: IdMap<usize, u32>,
}

/// A map keyed by ids, addresses and hashes: one multiply instead of SipHash per text node
/// (the cut walks every node several times per load).
type IdMap<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<IdHash>>;

#[derive(Default)]
pub(crate) struct IdHash(u64);

impl std::hash::Hasher for IdHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

impl Default for Blocks {
    fn default() -> Self {
        Blocks {
            blocks: vec![Block::default()],
            longest: 0,
            top: [(0, None); LINES],
            lines: 0,
            fonts: Vec::new(),
            by_key: Default::default(),
            by_addr: Default::default(),
        }
    }
}

impl Blocks {
    /// A copy of the text, without the fonts.
    fn clone_text(&self) -> Blocks {
        Blocks {
            blocks: self.blocks.clone(),
            longest: self.longest,
            top: self.top,
            lines: self.lines,
            fonts: Vec::new(),
            by_key: Default::default(),
            by_addr: Default::default(),
        }
    }

    /// Each font's glyphs, by `font_key`.
    fn font_glyphs(self) -> FontGlyphs {
        let mut fonts = self.fonts;
        (self.by_key.into_iter())
            .map(|(k, i)| (k, std::mem::take(&mut fonts[i as usize])))
            .collect()
    }

    /// A new block; returns its index.
    fn open(&mut self, flex: bool) -> u32 {
        self.blocks.push(Block {
            flex,
            ..Block::default()
        });
        (self.blocks.len() - 1) as u32
    }

    /// Inline content in `block` (`text`: a text node, else an inline element or box); returns
    /// the anonymous blocks it adds.
    fn inline(&mut self, block: u32, text: bool) -> usize {
        let b = &mut self.blocks[block as usize];
        if b.flex {
            // Flex and grid items are blockified: only text is wrapped.
            if !text {
                b.in_run = false;
                return 0;
            }
            return usize::from(!std::mem::replace(&mut b.in_run, true));
        }
        if b.in_run {
            return 0;
        }
        b.in_run = true;
        b.runs += 1;
        usize::from(b.mixed)
    }

    /// A child of `block` that ends a run: block-level (`block_level`), or hidden. Returns the
    /// anonymous blocks it adds: the runs before the first block-level child of a block
    /// container are wrapped from then on.
    fn break_run(&mut self, block: u32, block_level: bool) -> usize {
        let b = &mut self.blocks[block as usize];
        b.in_run = false;
        if b.flex || !block_level || b.mixed {
            return 0;
        }
        b.mixed = true;
        b.runs as usize
    }

    /// The index in `fonts` of `s`'s font, at `addr`.
    fn font(&mut self, s: &style::properties::ComputedValues, addr: usize) -> u32 {
        if let Some(&i) = self.by_addr.get(&addr) {
            return i;
        }
        let next = self.fonts.len() as u32;
        let i = *self.by_key.entry(font_key(s)).or_insert(next);
        if i == next {
            self.fonts.push(Glyphs::default());
        }
        self.by_addr.insert(addr, i);
        i
    }

    /// Count `text`'s glyphs in font `font` into `c`.
    fn glyphs(&mut self, c: &mut PageCounts, font: u32, text: &str) {
        let glyphs = &mut self.fonts[font as usize];
        let new = glyphs.add(text);
        c.fonts += usize::from(new > 0 && glyphs.len() == new);
        c.glyphs += new;
    }

    /// Count `text` into `block`; returns the new `longest_block` and `long_lines`.
    fn add(&mut self, block: u32, text: &[u8], wrap: Wrap) -> (usize, usize) {
        let b = &mut self.blocks[block as usize];
        b.text += text.len();
        self.longest = self.longest.max(b.text);
        let run = b.run;
        if run + text.len() <= LONG_LINE_FROM {
            // No line here can count: only the run at the end matters.
            b.run = match text.iter().rposition(|&c| breaks(c, wrap)) {
                Some(i) => text.len() - 1 - i,
                None => run + text.len(),
            };
        } else {
            let run = self.long_runs(block, text, wrap, run);
            self.blocks[block as usize].run = run;
        }
        (self.longest, self.lines)
    }

    /// Record the lines of `text` over `LONG_LINE_FROM` (the first continues a run of `carry`
    /// bytes); returns the run at its end. It skips ahead: a break at most `LONG_LINE_FROM`
    /// bytes on means no long line starts before it, so in wrapping text it looks at a few
    /// bytes per `LONG_LINE_FROM`, not at every byte.
    fn long_runs(&mut self, block: u32, text: &[u8], wrap: Wrap, mut carry: usize) -> usize {
        let brk = |c: &u8| breaks(*c, wrap);
        let n = text.len();
        // The run being looked at: `carry` bytes, then `text[p..]`.
        let mut p = 0;
        loop {
            if carry <= LONG_LINE_FROM {
                // The byte that would make the run long.
                let probe = p + (LONG_LINE_FROM - carry);
                if probe >= n {
                    return match text[p..].iter().rposition(brk) {
                        Some(i) => n - p - 1 - i,
                        None => carry + n - p,
                    };
                }
                if let Some(i) = text[p..=probe].iter().rposition(brk) {
                    p += i + 1;
                    carry = 0;
                    continue;
                }
            }
            // A long line: to its break, or the end.
            let end = text[p..].iter().position(brk).map_or(n, |i| p + i);
            let len = carry + end - p;
            if end == n {
                self.line(block, len, false);
                return len;
            }
            self.line(block, len, true);
            p = end + 1;
            carry = 0;
        }
    }

    /// `block`'s last line is `len` bytes long, and `ended` if a break follows.
    fn line(&mut self, block: u32, len: usize, ended: bool) {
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
        self.lines = (self.top.iter().map(|t| t.0))
            .filter(|&l| l > LONG_LINE_FROM)
            .sum();
    }
}

/// Count one node into `c`; returns whether its children are shown, and where they sit.
/// `SHADOW`: whether any node may carry shadow state (see [`walk`]). `TEXT`: whether to count
/// the text terms (`Blocks`); without, `at` is passed down unchanged.
/// `after_text`: whether the node comes right after a text node among its siblings (only text
/// walks look).
fn count<const SHADOW: bool, const TEXT: bool>(
    node: &Node,
    visible: bool,
    at: At,
    after_text: bool,
    c: &mut PageCounts,
    blocks: &mut Blocks,
) -> (bool, At) {
    c.nodes += 1;
    // Hosts, roots, slots, slotted nodes and custom states have shadow state.
    #[cfg(feature = "shadow-dom")]
    if SHADOW && node.shadow.is_some() {
        c.shadow += shadow_weight(node);
        if node.is_shadow_root() {
            // No box of its own: its children show as far as the host does.
            c.hidden += 1;
            return (visible, at);
        }
    }
    if !visible {
        c.hidden += 1;
        return (false, at);
    }
    if let Some(t) = node.text_data() {
        c.text += t.content.len();
        // Its parent's styles, or across a shadow root the host's, as `at` carries them.
        // Whitespace is in its block's text too, and may break its lines.
        if TEXT {
            (c.longest_block, c.long_lines) = blocks.add(at.block, t.content.as_bytes(), at.wrap);
        }
        if is_ws(&t.content) {
            // No glyphs.
            c.ws_text_nodes += 1;
            c.ws_after_text += usize::from(TEXT && after_text);
            return (true, at);
        }
        c.text_nodes += 1;
        if TEXT {
            c.text_after_text += usize::from(after_text);
            c.anon_blocks += blocks.inline(at.block, true);
        }
        if TEXT && at.font != NO_FONT {
            blocks.glyphs(c, at.font, &t.content);
        }
        return (true, at);
    }
    if !node.is_element() {
        // The document, comments.
        c.hidden += 1;
        return (true, at);
    }
    let Some(styles) = node.primary_styles() else {
        // Unstyled: below `display: none`.
        c.hidden += 1;
        if TEXT {
            c.anon_blocks += blocks.break_run(at.block, false);
        }
        return (false, at);
    };
    let display = styles.clone_display();
    let shown = shown_of(display);
    match shown {
        Shown::No => {
            c.hidden += 1;
            c.hidden_styled += 1;
            if TEXT {
                c.anon_blocks += blocks.break_run(at.block, false);
            }
            return (false, at);
        }
        Shown::Inline => c.inline += 1,
        Shown::Box => c.boxes += 1,
    }
    if TEXT {
        c.anon_blocks += match shown {
            // An atomic inline (`inline-block`) is inline content.
            Shown::Box if display.outside() != DisplayOutside::Inline => {
                blocks.break_run(at.block, true)
            }
            _ => blocks.inline(at.block, false),
        };
    }
    let editor = is_editor(node).then(|| editor_texts(node));
    c.editors += usize::from(editor.is_some());
    c.list_items += usize::from(display.is_list_item());
    if let Some(data) = node.try_stylo_element_data().and_then(|s| s.get()) {
        c.pseudos += data.styles.pseudos.as_array()[..2]
            .iter()
            .filter(|p| p.is_some())
            .count();
    }
    // A text field's children are its initial value, which its editor holds: they are not
    // laid out.
    let kids = editor.is_none();
    if let Some((value, placeholder, _)) = &editor {
        c.text += value.len() + placeholder.len();
    }
    if !TEXT {
        return (kids, at);
    }
    let wide = at.wide || is_wide(&styles);
    // Styles share font structs: look up only where the struct changes.
    let font_addr = std::ptr::from_ref(styles.get_font()) as usize;
    let font = if at.font != NO_FONT && at.font_addr == font_addr {
        at.font
    } else {
        blocks.font(&styles, font_addr)
    };
    let inner = At {
        block: if matches!(shown, Shown::Box) {
            blocks.open(matches!(
                display.inside(),
                DisplayInside::Flex | DisplayInside::Grid
            ))
        } else {
            at.block
        },
        wide,
        wrap: if wide { Wrap::No } else { wrap_of(&styles) },
        font,
        font_addr,
    };
    if let Some((value, placeholder, _)) = &editor {
        for text in [value.as_ref(), placeholder] {
            if !text.is_empty() {
                let block = blocks.open(false);
                (c.longest_block, c.long_lines) = blocks.add(block, text.as_bytes(), Wrap::No);
                blocks.glyphs(c, font, text);
            }
        }
        // A password shows a bullet per character.
        if is_password(node) && !value.is_empty() {
            blocks.glyphs(c, font, "\u{2022}");
        }
    }
    (kids, inner)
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

/// An element known not to be shown: styled `display: none`, hidden by the UA sheet
/// (`ua_hidden`) or by a `hidden` attribute. It does not part the text around it.
pub(crate) fn not_shown(n: &Node) -> bool {
    match n.primary_styles() {
        Some(s) => matches!(shown_by(&s), Shown::No),
        None => {
            ua_hidden(n)
                || n.element_data()
                    .is_some_and(|e| e.attr(blitz_dom::local_name!("hidden")).is_some())
        }
    }
}

/// What the next check can charge for anonymous blocks once text joins `parent` or an element
/// is inserted into it (a bound, `ANON_BLOCK` each): `text` joining a flex or grid container,
/// or a block container with a block-level child; an element that may be block-level
/// (`element`) joining a block container without one wraps each run of its inline content.
pub(crate) fn anon_bound(doc: &BaseDocument, parent: NodeId, text: bool) -> usize {
    let Some(p) = doc.get_node(parent) else {
        return 0;
    };
    let Some(s) = p.primary_styles() else {
        // Not styled yet: its subtree is bounded as fresh (`fresh_anon`).
        return 0;
    };
    let d = s.clone_display();
    if matches!(shown_of(d), Shown::No) {
        return 0;
    }
    let flex = matches!(d.inside(), DisplayInside::Flex | DisplayInside::Grid);
    // A block-level child: a styled box that is not inline, or an element without styles yet.
    let block_level = |n: &Node| {
        n.is_element()
            && !not_shown(n)
            && n.primary_styles().is_none_or(|s| {
                let d = s.clone_display();
                matches!(shown_of(d), Shown::Box) && d.outside() != DisplayOutside::Inline
            })
    };
    let kids = || p.children.iter().filter_map(|&k| doc.get_node(k));
    if text {
        return if flex || kids().any(block_level) {
            ANON_BLOCK
        } else {
            0
        };
    }
    if flex || kids().any(block_level) {
        return 0;
    }
    // Each run of inline content becomes an anonymous block: at most one per text node with
    // content and per inline element.
    ANON_BLOCK
        * kids()
            .filter(|n| match n.text_data() {
                Some(t) => !is_ws(&t.content),
                None => n.is_element() && !not_shown(n),
            })
            .count()
}

/// The anonymous block text with content gets as the only child of `parent`: in a flex or
/// grid container.
pub(crate) fn anon_alone(doc: &BaseDocument, parent: NodeId) -> usize {
    let flex = (doc.get_node(parent).and_then(|p| p.primary_styles())).is_some_and(|s| {
        matches!(
            s.clone_display().inside(),
            DisplayInside::Flex | DisplayInside::Grid
        )
    });
    if flex { ANON_BLOCK } else { 0 }
}

/// The anonymous blocks a subtree without styles may need once styled: in each element with
/// both text with content and other elements, one per text node with content.
pub(crate) fn fresh_anon(doc: &BaseDocument, root: NodeId) -> usize {
    let mut total = 0;
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        let kids = || node.children.iter().filter_map(|&k| doc.get_node(k));
        if kids().any(|n| n.is_element() && !not_shown(n)) {
            total += ANON_BLOCK
                * kids()
                    .filter(|n| n.text_data().is_some_and(|t| !is_ws(&t.content)))
                    .count();
        }
        crate::dom::push_children(doc, node, &mut stack);
    }
    total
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
    // Saturating: an `<svg>`'s budget is capped, not small.
    (HIDDEN * c.hidden
        + INLINE * c.inline
        + BOX * c.boxes
        + PSEUDO * c.pseudos
        + WS_TEXT_NODE * c.ws_text_nodes
        + HIDDEN_STYLED * c.hidden_styled
        + EDITOR * c.editors
        + LIST_ITEM * c.list_items
        + TEXT * c.text
        + DRAWN * c.text.min(DRAWN_UP_TO)
        + c.shadow
        + text_cost(c))
    .saturating_add(c.svg)
    .saturating_add(c.svg_xml)
}

/// The text terms of `c` (`longest_block`, `long_lines`, `glyphs`, text after text): what only
/// a text walk counts.
fn text_cost(c: &PageCounts) -> usize {
    LONGEST_BLOCK * c.longest_block
        + LONG_LINE * c.long_lines
        + if c.glyphs > 0 {
            RASTER + GLYPH * c.glyphs
        } else {
            0
        }
        + TEXT_AFTER_TEXT * c.text_after_text
        + WS_AFTER_TEXT * c.ws_after_text
        + ANON_BLOCK * c.anon_blocks
}

/// The text terms after each node of a text walk, by the number of nodes counted: what the cut
/// search's later walks, which skip the text, add. It only grows along the walk. `glyphs`:
/// whether the whole walk counted a glyph (and so the glyph base).
pub(crate) struct TextCosts {
    after: Vec<u32>,
    pub glyphs: bool,
    /// Each font's glyphs, for the bound on text scripts write until the next check.
    pub fonts: FontGlyphs,
}

impl TextCosts {
    /// After `nodes` nodes. Past the end (not reached on the same tree): the last, the most.
    fn at(&self, nodes: usize) -> usize {
        (self.after.get(nodes).or(self.after.last())).map_or(0, |&v| v as usize)
    }
}

/// The DOM in document order, counting the text terms: `f` gets each node and the counts up to
/// and including it, and returns whether to go on. Returns the counts.
fn walk(doc: &BaseDocument, f: impl FnMut(&Node, &PageCounts) -> bool) -> PageCounts {
    walk_text(doc, None, None, f).0
}

/// `walk`, stopping before `before` if given, recording the text terms after each node into
/// `record` if given. Returns the counts, the blocks' text where it stopped and where `before`
/// sits.
fn walk_text(
    doc: &BaseDocument,
    before: Option<NodeId>,
    record: Option<&mut Vec<u32>>,
    f: impl FnMut(&Node, &PageCounts) -> bool,
) -> (PageCounts, Blocks, At) {
    // A page whose nodes never had shadow state walks without a single shadow check (the cut
    // runs this walk over every node, several times per load).
    if has_shadow_state(doc) {
        walk_in::<true, true>(doc, before, record, f)
    } else {
        walk_in::<false, true>(doc, before, record, f)
    }
}

/// The DOM in document order without the text terms (they stay 0 in the counts): for the cut
/// search, which takes them from a text walk's `TextCosts`.
fn walk_plain(
    doc: &BaseDocument,
    before: Option<NodeId>,
    f: impl FnMut(&Node, &PageCounts) -> bool,
) -> PageCounts {
    if has_shadow_state(doc) {
        walk_in::<true, false>(doc, before, None, f).0
    } else {
        walk_in::<false, false>(doc, before, None, f).0
    }
}

/// A node to visit: its id, whether it is shown as far as its ancestors go, where it sits, and
/// whether it comes right after a text node.
type Item = (NodeId, bool, At, bool);

/// `node`'s children in order, for a walk: with whether each comes right after a text node
/// (comments between do not count), when `TEXT`.
fn children<const TEXT: bool>(
    doc: &BaseDocument,
    node: &Node,
    visible: bool,
    at: At,
    out: &mut Vec<Item>,
) {
    let mut after_text = false;
    out.extend(node.children.iter().map(|&k| {
        let item = (k, visible, at, after_text);
        if TEXT && let Some(n) = doc.get_node(k) {
            match n.data {
                NodeData::Text(_) => after_text = true,
                NodeData::Comment { .. } => {}
                _ if not_shown(n) => {}
                _ => after_text = false,
            }
        }
        item
    }));
}

fn walk_in<const SHADOW: bool, const TEXT: bool>(
    doc: &BaseDocument,
    before: Option<NodeId>,
    mut record: Option<&mut Vec<u32>>,
    mut f: impl FnMut(&Node, &PageCounts) -> bool,
) -> (PageCounts, Blocks, At) {
    let mut c = PageCounts::default();
    let mut blocks = Blocks::default();
    if let Some(r) = record.as_deref_mut() {
        r.push(0);
    }
    // Each node, and whether the item below it on the stack is its next sibling: a text node
    // or a comment has no children, so its next sibling is the next item popped, and learns
    // there that text comes before it.
    let mut stack: Vec<(Item, bool)> = vec![((doc.root_node().id, true, At::ROOT, false), false)];
    while let Some(((id, visible, at, after_text), sibling)) = stack.pop() {
        if Some(id) == before {
            return (c, blocks, at);
        }
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        let (children_visible, inner) =
            count::<SHADOW, TEXT>(node, visible, at, after_text, &mut c, &mut blocks);
        #[cfg(feature = "svg")]
        if children_visible && is_outer_svg(doc, node) {
            let (held, xml) = crate::svg_check::inline_charge(doc, node);
            c.svg = c.svg.saturating_add(held);
            c.svg_xml = c.svg_xml.max(xml);
        }
        if let Some(r) = record.as_deref_mut() {
            r.push(u32::try_from(text_cost(&c)).unwrap_or(u32::MAX));
        }
        if !f(node, &c) {
            break;
        }
        if TEXT && sibling {
            // Comments, and elements that are not shown, do not part text: in an inline
            // layout the text on both sides stays two runs.
            let text = match node.data {
                NodeData::Text(_) => true,
                NodeData::Comment { .. } => after_text,
                NodeData::Element(_) if visible && !children_visible && !is_editor(node) => {
                    after_text
                }
                _ => false,
            };
            if text && let Some(next) = stack.last_mut() {
                next.0.3 = true;
            }
        }
        let n = node.children.len();
        stack.extend(
            (node.children.iter().enumerate().rev())
                .map(|(i, &k)| ((k, children_visible, inner, false), i + 1 < n)),
        );
        // A host's shadow tree comes right after the host, before its light children.
        if SHADOW && let Some(root) = crate::dom::shadow_root(doc, node) {
            stack.push(((root, children_visible, inner, false), false));
        }
    }
    (c, blocks, At::ROOT)
}

/// An `<svg>` element whose parent is not in the SVG namespace: Blitz hands it, serialized,
/// to usvg as one image.
#[cfg(feature = "svg")]
fn is_outer_svg(doc: &BaseDocument, node: &Node) -> bool {
    const SVG: &str = "http://www.w3.org/2000/svg";
    let Some(e) = node.element_data() else {
        return false;
    };
    &*e.name.local == "svg"
        && (node.parent)
            .and_then(|p| doc.get_node(p)?.element_data())
            .is_none_or(|p| &*p.name.ns != SVG)
}

/// Each font's glyphs by `font_key`, as a text walk saw them.
pub(crate) type FontGlyphs = IdMap<u64, Glyphs>;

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

/// An element the UA sheet hides, whatever styles it has yet: what a script puts in it is not
/// laid out. (A page's CSS can show some of them; that text is counted at the next check.)
fn ua_hidden(node: &Node) -> bool {
    node.element_data().is_some_and(|e| {
        matches!(
            &*e.name.local,
            "script" | "style" | "template" | "head" | "title" | "noscript"
        )
    })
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

/// Bound on the laid-out page, from the styled tree (rules and images excluded).
pub(crate) fn layout_cost(doc: &BaseDocument) -> usize {
    cost_of(&walk(doc, |_, _| true))
}

/// `layout_cost`, and the text terms along the walk for `find_cut` and `last_block`.
pub(crate) fn layout_text(doc: &BaseDocument) -> (usize, TextCosts) {
    let mut r = Vec::with_capacity(doc.tree().len() + 1);
    let (c, blocks, _) = walk_text(doc, None, Some(&mut r), |_, _| true);
    let glyphs = c.glyphs > 0;
    let fonts = blocks.font_glyphs();
    (
        cost_of(&c),
        TextCosts {
            after: r,
            glyphs,
            fonts,
        },
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Texts of every shape for the walk's fast scans: runs around `LONG_LINE_FROM`, breaks at
    /// the ends, carried runs, and all ASCII bytes.
    fn texts() -> Vec<(Vec<u8>, usize)> {
        let mut seed = 7u32;
        let mut out = Vec::new();
        for len in [0, 1, 5, 63, 64, 200, 256, 257, 300, 600, 2000] {
            for gap in [1, 3, 40, 255, 256, 257, 400, 5000] {
                for carry in [0, 10, 256, 257, 900] {
                    let text = (0..len)
                        .map(|i| {
                            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                            if (i + 1) % gap == 0 {
                                [b' ', b'\n', b'\t'][(seed >> 16) as usize % 3]
                            } else {
                                (seed >> 16) as u8 % 95 + 33
                            }
                        })
                        .collect();
                    out.push((text, carry));
                }
            }
        }
        out
    }

    #[test]
    fn the_skipping_line_scan_finds_what_a_byte_scan_finds() {
        for (text, carry) in texts() {
            for wrap in [Wrap::Spaces, Wrap::Newlines, Wrap::No] {
                let id = 0;
                let mut fast = Blocks::default();
                let mut slow = Blocks::default();
                let run = fast.long_runs(id, &text, wrap, carry);
                let mut r = carry;
                for &c in &text {
                    if !breaks(c, wrap) {
                        r += 1;
                    } else if r > 0 {
                        slow.line(id, r, true);
                        r = 0;
                    }
                }
                slow.line(id, r, false);
                assert_eq!((run, fast.top, fast.lines), (r, slow.top, slow.lines));
            }
        }
    }

    #[test]
    fn a_font_past_the_scan_counts_every_printable_glyph() {
        let mut g = Glyphs::default();
        let text = "ab ".repeat(ASCII_SCAN / 3 + 1);
        assert_eq!(g.add(&text), 2);
        // Never fewer than an exact count: all 94 from `!` to `~`.
        assert_eq!(g.add("c"), 92);
        assert_eq!(g.add("x~"), 0);
    }

    #[test]
    fn the_packed_byte_set_is_the_set_of_bytes() {
        for (text, _) in texts() {
            let set = text.iter().fold(0u128, |s, &b| s | 1 << (b & 127));
            assert_eq!(ascii_set(&text), set);
        }
    }
}
