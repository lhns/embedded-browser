//! The ledger's terms: weights, reserves, the counting walks and their totals.
use blitz_dom::{BaseDocument, CopyStyleGetters, Node, NodeData, NodeId};
use style::values::specified::box_::{DisplayInside, DisplayOutside};

// Weights, wasm32 bytes, each the smallest linear bound at or above the measured heap of the fit
// pages, rounded up (docs/m1/truncate.md, "Style, then cut"). Outside `Limits::page_heap`: the
// document's fixed part and the renderer's band buffers (0.42 MB measured, `DOC_FIXED`); what the
// renderer keeps per page (glyphs, image copies) and its paint peak are inside (ADR 0030,
// amendment 2026-12-28).

// A style sheet (2026-12-31, docs/js/budget-gap.md "Style sheets against their bytes"): its rules
// (`SHEET_RULE` per `{`, `SHEET_SELECTOR` per selector, `SHEET_DECL` per declaration, which a
// shorthand expands into longhands, `SHEET_BYTE` per byte of its text, for values that keep
// theirs), the cascade data that indexes each selector (`CASCADE_SELECTOR`: once per sheet list
// a shadow root builds, once in the document for a page sheet, plus `PAGE_SHEET`), and an inline
// sheet's text node (`STYLE_TEXT` per byte). Upper bounds on wasm32 over synthetic sheets and
// real ones (Wikipedia, Bootstrap, Servo's, bigpage's, Home Assistant's): real sheets are
// charged 1.0 to 1.35 times their bytes, short synthetic declarations up to 3.6 times.
const SHEET_RULE: usize = 210;
const SHEET_SELECTOR: usize = 25;
const SHEET_DECL: usize = 170;
const SHEET_BYTE: usize = 2;
/// A custom property beside its declaration: Home Assistant's theme styles (650 of them in 37
/// KB) held 4 % more than the other weights charged, linked.
const SHEET_CUSTOM: usize = 24;
/// Cascade data per selector: 110 to 170 B for class selectors (the hash maps' load), 255 for
/// attribute selectors, 104 to 142 on real sheets (`measure page-gap`, wasm32).
pub(crate) const CASCADE_SELECTOR: usize = 260;
/// A page sheet's selectors without an attribute selector, which its count tells apart (the
/// fork's count of a shadow list does not): 171 B at most measured (a class selector at a
/// hash map's low load), 102 to 149 on real sheets.
const CASCADE_PLAIN: usize = 185;
/// A page sheet's own share of the document's cascade: a one-rule sheet of a 24 KB data URL
/// held 2 KB more linked than constructed.
const PAGE_SHEET: usize = 2048;
/// A `<style>` element's sheet, its own share beside its rules: 1 000 script-made `<style>`s in
/// the head held 0.60 KB each empty, 1.56 KB with one rule and 2.07 KB with two (`measure
/// page-gap`, wasm32), so a one-rule sheet is charged 1.26 KB and an empty one 0.64 KB (a
/// library that makes one `<style>` per rule is not charged a linked sheet's 2 KB a rule).
const STYLE_SHEET: usize = 640;
/// The least a one-selector, one-declaration rule is charged (tests).
#[cfg(test)]
pub(crate) const RULE_COST: usize = SHEET_RULE + SHEET_SELECTOR + SHEET_DECL + CASCADE_PLAIN;
/// The hidden text node of an inline `<style>`: 1.0 to 1.9 B a byte (its buffer's growth).
const STYLE_TEXT: usize = 2;

// While parsing: the parsed tree and, once the linked sheets are in, its computed styles, before
// layout (the document's bytes are charged apart). The fit gave text no weight of its own
// (the fixed part covers it on the pages measured); 2 B per byte covers a text node's buffer.
const PARSE_NODE: usize = 770;
pub(super) const PARSE_TEXT: usize = 2;

// Once styled: the page after layout, first screen and scrolling, per `PageCounts` field. Text
// nodes with text, list items and boxes with text of their own got no weight of their own in
// the fit: boxes, inline elements and text bytes cover them.
pub(super) const HIDDEN: usize = 380;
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
pub(super) const TEXT: usize = 41;
/// A text node right after another (comments between do not count): the parse merges adjacent
/// text, so the weights above hold one text node per run, but scripts can append thousands of
/// separate ones to one element, each its own run in the layout. With content, and of only
/// whitespace. On wasm32 8 000 such nodes of `x` in one element, copied without their
/// wrappers, held 0.51 KB each, empty ones 0.38 KB (`measure page-gap`).
pub(super) const TEXT_AFTER_TEXT: usize = 400;
pub(super) const WS_AFTER_TEXT: usize = 150;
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
pub(super) const LONGEST_BLOCK: usize = 48;

/// Painting does not cull inside a line: each band a line crosses paints all of its glyphs,
/// and the renderer keeps the buffers of the band that painted the most, 77 B a glyph on
/// wasm32 (a 256 KB word held 20 MB of them, 64 KB of `nowrap` text 5 MB, four lines of
/// 64 KB in a `pre` 20 MB; text in lines of a screen's width holds none of this). Per byte of
/// the `LINES` longest lines over 256 bytes (`long_lines`, as many as a screen shows),
/// counted between break opportunities; text in a box wider than any screen does not break.
pub(super) const LONG_LINE: usize = 80;
pub(super) const LONG_LINE_FROM: usize = 256;
const LINES: usize = 48;
/// Wider than any panel, in px.
const WIDE: f32 = 4096.0;

/// The renderer keeps each glyph it draws, per font and size, in its outline cache (glifo's
/// `OutlineCache`, dropped after 64 renders unused), and the buffers of its busiest render:
/// per distinct pair of font and character in shown text (`glyphs`), and once for any. On
/// wasm32 1 240 such glyphs held 2.1 MB at rest, 140 at 20 sizes 0.35 MB, a screen of one
/// font's text 0.11 MB; the corpus pages 1.4 to 3 KB a glyph (docs/js/budget-gap.md).
pub(super) const GLYPH: usize = 2600;
pub(super) const RASTER: usize = 96 << 10;
/// And per glyph drawn on screen (its strips): per byte of shown text, up to 256 KB. A screen
/// of 4 px text held 0.75 MB.
pub(super) const DRAWN: usize = 6;
pub(super) const DRAWN_UP_TO: usize = 256 << 10;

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

/// Held back while parsing, for linked stylesheets and images: Wikipedia's sheets hold about
/// 1.2 MB and are charged 1.85 MB by the sheet weights (2026-12-31; 1.25 MB before), and a sheet
/// past the room is refused whole.
pub(crate) const CSS_RESERVE: usize = 2 << 20;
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

/// Heap an image holds per output pixel for the page's life: Blitz's RGBA (4 B) plus
/// vello_cpu's premultiplied copy of the images a band draws (4 B). Only this stays on the
/// ledger once the decode returns; the decode's own peak (7 B/px, RGB and RGBA alive together,
/// or more) must fit the room while it runs. Measured: 8.0 B/px
/// (docs/m1/streaming-and-images.md).
pub(crate) const IMAGE_PIXEL: usize = 8;

/// Bound on the parsed tree and its styles, from the parser's counts.
pub(crate) fn style_cost(p: &blitz_html::ParseProgress) -> usize {
    PARSE_NODE * p.nodes + PARSE_TEXT * p.text_bytes + parsed_sheets_cost(p)
}

/// The inline sheets parsed so far, from the parser's counts: one selector and declaration per
/// rule, until the parse is done and their texts are counted (`inline_sheets_cost`).
pub(crate) fn parsed_sheets_cost(p: &blitz_html::ParseProgress) -> usize {
    (SHEET_RULE + SHEET_SELECTOR + SHEET_DECL + CASCADE_SELECTOR) * p.style_rules
        + (SHEET_BYTE + STYLE_TEXT) * p.style_bytes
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
#[cfg(all(test, feature = "shadow-dom"))]
pub(crate) fn count_rules(css: &[u8]) -> usize {
    css.iter().filter(|&&b| b == b'{').count()
}

/// Selectors of a stylesheet: each comma-separated selector of a rule's prelude (outside
/// parentheses, strings and comments) counts, as each is its own entry in the cascade data;
/// an at-rule's block counts one. An upper bound: commas in at-rule preludes count too.
#[cfg(feature = "shadow-dom")]
pub(crate) fn count_selectors(css: &[u8]) -> usize {
    css_counts(css).selectors
}

/// What a sheet's weights count in its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CssCounts {
    /// `{`, as `count_rules`.
    pub rules: usize,
    /// As `count_selectors`.
    pub selectors: usize,
    /// Declarations: the first `:` of each in a block (a nested rule's prelude with a pseudo
    /// class counts too).
    pub decls: usize,
    /// Of the selectors, those with an attribute selector (`[`).
    pub attrs: usize,
    /// Of the declarations, custom properties (`--name: ...`).
    pub customs: usize,
}

/// Counts a sheet's rules, selectors and declarations in one pass.
pub(crate) fn css_counts(css: &[u8]) -> CssCounts {
    let (mut n, mut rules, mut decls, mut attrs) = (0, 0, 0, 0);
    let (mut commas, mut parens, mut depth, mut i) = (0, 0usize, 0usize, 0);
    // Whether a `:` now starts a declaration (in a block, after `{`, `;` or `}`).
    let mut open = false;
    // Whether the text since the last `,`, `{`, `}` or `;` has a `[`: a
    // selector that ends at `,` or `{` with one is an attribute selector (a value's `[` before
    // a comma counts too: an upper bound).
    let mut bracket = false;
    // Where the current declaration (or prelude) starts, and custom properties (`--name:`).
    let (mut start, mut customs) = (0, 0);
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
            b':' if open && depth > 0 && parens == 0 => {
                decls += 1;
                customs += usize::from(css[start..i].trim_ascii_start().starts_with(b"--"));
                open = false;
            }
            b'[' => {
                bracket = true;
                parens += 1;
            }
            b'(' => parens += 1,
            b')' | b']' => parens = parens.saturating_sub(1),
            b',' if parens == 0 => {
                commas += 1;
                attrs += usize::from(std::mem::take(&mut bracket));
            }
            b'{' => {
                start = i + 1;
                n += 1 + commas;
                rules += 1;
                depth += 1;
                open = true;
                attrs += usize::from(std::mem::take(&mut bracket));
                (commas, parens) = (0, 0);
            }
            b'}' => {
                start = i + 1;
                depth = depth.saturating_sub(1);
                open = true;
                bracket = false;
                (commas, parens) = (0, 0);
            }
            b';' => {
                start = i + 1;
                open = true;
                bracket = false;
                (commas, parens) = (0, 0);
            }
            _ => {}
        }
        i += 1;
    }
    CssCounts {
        rules,
        selectors: n,
        decls,
        attrs: attrs.min(n),
        customs,
    }
}

/// A parsed sheet's rules, without cascade data: what a constructed sheet holds besides its
/// `SHEET` (docs/js/budget-gap.md, "Style sheets against their bytes").
pub(crate) fn sheet_rules_cost(css: &[u8], c: CssCounts) -> usize {
    SHEET_RULE * c.rules
        + SHEET_SELECTOR * c.selectors
        + SHEET_DECL * c.decls
        + SHEET_CUSTOM * c.customs
        + SHEET_BYTE * css.len()
}

/// The document's cascade data for a page sheet's selectors.
fn page_cascade(c: CssCounts) -> usize {
    CASCADE_PLAIN * (c.selectors - c.attrs) + CASCADE_SELECTOR * c.attrs
}

/// A page sheet (`<link>`, `@import`, or a parsed `<style>`, `inline`): its rules, the
/// document's cascade data for its selectors, and an inline sheet's text node.
pub fn page_sheet_cost(css: &[u8], inline: bool) -> usize {
    let c = css_counts(css);
    let own = match inline {
        true => STYLE_SHEET + STYLE_TEXT * css.len(),
        false => PAGE_SHEET,
    };
    own + sheet_rules_cost(css, c) + page_cascade(c)
}

/// A `<style>` a script writes, in the document: its sheet and cascade data, without its text
/// (charged as text, where all text a script writes is).
pub(crate) fn style_sheet_cost(css: &[u8]) -> usize {
    page_sheet_cost(css, true) - STYLE_TEXT * css.len()
}

/// A `<style>`'s sheet in a shadow tree, without its text and the cascade data (the engine's
/// lists count it).
pub(crate) fn shadow_style_cost(css: &[u8]) -> usize {
    STYLE_SHEET + sheet_rules_cost(css, css_counts(css))
}

/// What each `<style>` of a shared shadow sheet holds beside it, per shadow root: 300 roots with
/// one `<style>` of the same text held 3.1 KB a root more for 50 selectors, 7.0 KB for 200 and
/// 23.3 KB for 800 (`measure page-gap`, wasm32; the sheet itself once): 1.8 KB and 28 B a
/// selector.
pub(crate) fn shadow_style_use_cost(css: &[u8]) -> usize {
    2048 + 32 * css_counts(css).selectors
}

/// The inline sheets of a parsed document: every `<style>` in it (not in a template), counted
/// from their texts.
pub fn inline_sheets_cost(doc: &BaseDocument) -> usize {
    let mut cost = 0;
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        match node.element_data() {
            Some(e) if &*e.name.local == "style" => {
                let mut css = Vec::new();
                for &k in &node.children {
                    if let Some(t) = doc.get_node(k).and_then(Node::text_data) {
                        css.extend_from_slice(t.content.as_bytes());
                    }
                }
                cost += page_sheet_cost(&css, true);
            }
            _ => stack.extend(node.children.iter().copied()),
        }
    }
    cost
}

/// What a rule inserted through the CSSOM is charged: its share of a page sheet (at least one
/// rule, selector and declaration). Taken from the rule's serialisation, so a `deleteRule` gives back
/// what its `insertRule` took.
pub(crate) fn cssom_rule_cost(css: &str) -> usize {
    let mut c = css_counts(css.as_bytes());
    c.rules = c.rules.max(1);
    c.selectors = c.selectors.max(1);
    c.decls = c.decls.max(1);
    sheet_rules_cost(css.as_bytes(), c) + page_cascade(c)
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

pub(super) enum Shown {
    No,
    Inline,
    Box,
}

pub(super) fn shown(node: &Node) -> Shown {
    match node.primary_styles() {
        Some(styles) => shown_by(&styles),
        // Unstyled: below `display: none`, or not an element.
        None => Shown::No,
    }
}

pub(super) fn shown_by(styles: &style::properties::ComputedValues) -> Shown {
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
pub(super) enum Wrap {
    /// At spaces (and between CJK characters).
    Spaces,
    /// At newlines only (`pre`).
    Newlines,
    /// Nowhere (`nowrap`).
    No,
}

pub(super) fn wrap_of(s: &style::properties::ComputedValues) -> Wrap {
    use style::computed_values::text_wrap_mode::T as TextWrapMode;
    use style::computed_values::white_space_collapse::T as Collapse;
    match (s.clone_text_wrap_mode(), s.clone_white_space_collapse()) {
        (TextWrapMode::Wrap, _) => Wrap::Spaces,
        (TextWrapMode::Nowrap, Collapse::Collapse) => Wrap::No,
        (TextWrapMode::Nowrap, _) => Wrap::Newlines,
    }
}

/// Whether a box with `s` is wider than any screen, so that its text does not wrap.
pub(super) fn is_wide(s: &style::properties::ComputedValues) -> bool {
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
pub(super) struct At {
    pub(super) block: u32,
    wide: bool,
    pub(super) wrap: Wrap,
    pub(super) font: u32,
    font_addr: usize,
}

/// `At::font` of a node without a styled parent.
const NO_FONT: u32 = u32::MAX;

impl At {
    pub(super) const ROOT: At = At {
        block: 0,
        wide: false,
        wrap: Wrap::Spaces,
        font: NO_FONT,
        font_addr: 0,
    };
}

/// Whether `b` may end a line. An upper bound on the runs between: a byte of a three- or
/// four-byte UTF-8 sequence from U+3000 on (CJK) breaks, other non-ASCII characters do not.
pub(super) fn breaks(b: u8, wrap: Wrap) -> bool {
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
    pub(super) fn add(&mut self, text: &str) -> usize {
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
pub(super) fn font_key(s: &style::properties::ComputedValues) -> u64 {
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
pub(super) struct Blocks {
    blocks: Vec<Block>,
    pub(super) longest: usize,
    top: [(usize, Option<u32>); LINES],
    /// The sum of `top`'s lines over `LONG_LINE_FROM`.
    pub(super) lines: usize,
    pub(super) fonts: Vec<Glyphs>,
    /// Indices into `fonts` by `font_key`, and by the address of a font style struct (which
    /// styles share), so that a key is hashed once per struct.
    by_key: IdMap<u64, u32>,
    by_addr: IdMap<usize, u32>,
}

/// A map keyed by ids, addresses and hashes: one multiply instead of SipHash per text node
/// (the cut walks every node several times per load).
pub(super) type IdMap<K, V> =
    std::collections::HashMap<K, V, std::hash::BuildHasherDefault<IdHash>>;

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
    pub(super) fn clone_text(&self) -> Blocks {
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
    pub(super) fn font_glyphs(self) -> FontGlyphs {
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
    pub(super) fn add(&mut self, block: u32, text: &[u8], wrap: Wrap) -> (usize, usize) {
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
pub(super) fn count<const SHADOW: bool, const TEXT: bool>(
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

/// The out-of-line `ShadowData` of a host, a slot, a slotted node or a root, with the
/// allocator's header and rounding.
#[cfg(feature = "shadow-dom")]
pub(crate) const BOX_WEIGHT: usize = size_of::<blitz_dom::shadow::ShadowData>() + 16;
/// A root's own data (its `AuthorStyles`, three lists, the mode) and 128 B beside it. Its
/// cascade data is charged per distinct sheet list (`cascade_cost`). On wasm32 a root with
/// one element, against the same element as the host's light child, held 730 B (no sheet) and
/// 793 B (an adopted shared sheet) at a slab doubling, charged 848 with the node's `HIDDEN`
/// (`measure page-gap`, docs/js/budget-gap.md, "Shadow roots and detached text").
#[cfg(feature = "shadow-dom")]
pub(super) const ROOT_WEIGHT: usize = size_of::<
    style::author_styles::AuthorStyles<style::stylesheets::DocumentStyleSheet>,
>() + 3 * 24
    + 16
    + 128;

/// What Shadow DOM state holds beside the node slot (which `SLOT` counts), for the ledger.
#[cfg(feature = "shadow-dom")]
pub(super) fn shadow_weight(node: &Node) -> usize {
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
pub(super) fn shadow_weight(_: &Node) -> usize {
    0
}

/// Whether any node may carry shadow state (`Node::shadow`): never without the feature.
pub(super) fn has_shadow_state(doc: &BaseDocument) -> bool {
    #[cfg(feature = "shadow-dom")]
    return doc.has_shadow_state();
    #[cfg(not(feature = "shadow-dom"))]
    {
        let _ = doc;
        false
    }
}

/// Layout cost of what `c` counts (rules and images excluded).
pub(super) fn cost_of(c: &PageCounts) -> usize {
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
    pub(super) fn at(&self, nodes: usize) -> usize {
        (self.after.get(nodes).or(self.after.last())).map_or(0, |&v| v as usize)
    }
}

/// The DOM in document order, counting the text terms. Returns the counts.
fn walk(doc: &BaseDocument) -> PageCounts {
    walk_text(doc, None, None).0
}

/// `walk`, stopping before `before` if given, recording the text terms after each node into
/// `record` if given. Returns the counts, the blocks' text where it stopped and where `before`
/// sits.
pub(super) fn walk_text(
    doc: &BaseDocument,
    before: Option<NodeId>,
    record: Option<&mut Vec<u32>>,
) -> (PageCounts, Blocks, At) {
    // A page whose nodes never had shadow state walks without a single shadow check (the cut
    // runs this walk over every node, several times per load).
    if has_shadow_state(doc) {
        walk_in::<true, true>(doc, before, record, |_, _| true)
    } else {
        walk_in::<false, true>(doc, before, record, |_, _| true)
    }
}

/// The DOM in document order without the text terms (they stay 0 in the counts): for the cut
/// search, which takes them from a text walk's `TextCosts`.
pub(super) fn walk_plain(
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
pub(super) type Item = (NodeId, bool, At, bool);

/// `node`'s children in order, for a walk: with whether each comes right after a text node
/// (comments between do not count), when `TEXT`.
pub(super) fn children<const TEXT: bool>(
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

/// An element the UA sheet hides, whatever styles it has yet: what a script puts in it is not
/// laid out. (A page's CSS can show some of them; that text is counted at the next check.)
pub(super) fn ua_hidden(node: &Node) -> bool {
    node.element_data().is_some_and(|e| {
        matches!(
            &*e.name.local,
            "script" | "style" | "template" | "head" | "title" | "noscript"
        )
    })
}

/// Bound on the laid-out page, from the styled tree (rules and images excluded).
pub(crate) fn layout_cost(doc: &BaseDocument) -> usize {
    cost_of(&walk(doc))
}

/// `layout_cost`, and the text terms along the walk for `find_cut` and `last_block`.
pub(crate) fn layout_text(doc: &BaseDocument) -> (usize, TextCosts) {
    let mut r = Vec::with_capacity(doc.tree().len() + 1);
    let (c, blocks, _) = walk_text(doc, None, Some(&mut r));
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

#[cfg(feature = "alloc-tag")]
pub(crate) fn page_counts(doc: &BaseDocument) -> PageCounts {
    let mut c = walk(doc);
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

/// `cost_of`'s terms by name, for measurement tools.
#[doc(hidden)]
#[cfg(feature = "alloc-tag")]
pub fn term_costs(c: &PageCounts) -> Vec<(&'static str, usize)> {
    vec![
        ("hidden", HIDDEN * c.hidden),
        ("inline", INLINE * c.inline),
        ("boxes", BOX * c.boxes),
        ("pseudos", PSEUDO * c.pseudos),
        ("ws_text", WS_TEXT_NODE * c.ws_text_nodes),
        ("hidden_styled", HIDDEN_STYLED * c.hidden_styled),
        ("editors", EDITOR * c.editors),
        ("list_items", LIST_ITEM * c.list_items),
        ("text", TEXT * c.text + DRAWN * c.text.min(DRAWN_UP_TO)),
        ("shadow", c.shadow),
        ("longest_block", LONGEST_BLOCK * c.longest_block),
        ("long_lines", LONG_LINE * c.long_lines),
        (
            "glyphs",
            if c.glyphs > 0 {
                RASTER + GLYPH * c.glyphs
            } else {
                0
            },
        ),
        ("text_after_text", TEXT_AFTER_TEXT * c.text_after_text),
        ("ws_after_text", WS_AFTER_TEXT * c.ws_after_text),
        ("anon_blocks", ANON_BLOCK * c.anon_blocks),
        ("svg", c.svg.saturating_add(c.svg_xml)),
    ]
}

/// What `hidden` counts, by kind: (kind, nodes, their text or attribute bytes), for
/// measurement tools. Kinds: `document`, `shadow_root`, `comment`, `text` (below a hidden
/// element), `el_none` (itself `display: none`), `el_below` (below one, or unstyled).
#[doc(hidden)]
#[cfg(feature = "alloc-tag")]
pub fn hidden_kinds(doc: &BaseDocument) -> Vec<(&'static str, usize, usize)> {
    let ids = hidden_ids(doc);
    HIDDEN_KINDS
        .iter()
        .zip(ids)
        .map(|(k, ids)| {
            let bytes = (ids.iter().filter_map(|&i| doc.get_node(i)))
                .map(|n| match &n.data {
                    NodeData::Comment { contents } => contents.len(),
                    NodeData::Text(t) => t.content.len(),
                    _ => crate::dom::attr_bytes(n),
                })
                .sum();
            (*k, ids.len(), bytes)
        })
        .collect()
}

#[cfg(feature = "alloc-tag")]
const HIDDEN_KINDS: [&str; 6] = [
    "document",
    "shadow_root",
    "comment",
    "text",
    "el_none",
    "el_below",
];

/// The nodes `hidden` counts, by `HIDDEN_KINDS`.
#[cfg(feature = "alloc-tag")]
fn hidden_ids(doc: &BaseDocument) -> [Vec<NodeId>; 6] {
    let mut out: [Vec<NodeId>; 6] = Default::default();
    let mut last = (0, 0);
    let f = |n: &Node, c: &PageCounts| {
        if c.hidden > last.0 {
            #[cfg(feature = "shadow-dom")]
            let root = n.is_shadow_root();
            #[cfg(not(feature = "shadow-dom"))]
            let root = false;
            let k = match &n.data {
                NodeData::Document(_) => 0,
                _ if root => 1,
                NodeData::Comment { .. } => 2,
                NodeData::Text(_) => 3,
                _ if c.hidden_styled > last.1 => 4,
                _ => 5,
            };
            out[k].push(n.id);
        }
        last = (c.hidden, c.hidden_styled);
        true
    };
    if has_shadow_state(doc) {
        walk_in::<true, false>(doc, None, None, f);
    } else {
        walk_in::<false, false>(doc, None, None, f);
    }
    out
}

/// A node slot's size, for measurement tools.
#[doc(hidden)]
#[cfg(feature = "alloc-tag")]
pub const SLOT_BYTES: usize = SLOT;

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
