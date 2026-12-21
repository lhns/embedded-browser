//! `getComputedStyle`'s values: Stylo's resolved values plus the used values of the last layout.
//!
//! Modelled on CSSOM "resolved value" and Servo's `process_resolved_style_request`:
//! - `width`/`height` of a rendered box that they apply to are the used size (content box, or
//!   border box with `box-sizing: border-box`); otherwise the computed value (`auto`).
//! - `margin-*`/`padding-*` that are not a plain length (a percentage, `calc()`, `auto`) are the
//!   used px of a laid-out box; a plain length is always fresh.
//! - Everything else is Stylo's resolved value. Insets (`top`...) stay the computed value: a
//!   percentage or `auto` on a positioned box is not resolved to px (gap).
//!
//! No layout runs here (docs/js/j2-design.md, "No layout inside JS"): used values may be a frame
//! old, and an element not laid out yet gets its computed values.

use blitz_dom::{BaseDocument, Node};
use style::properties::declaration_block::Importance;
use style::properties::longhands::box_sizing::computed_value::T as BoxSizing;
use style::properties::{
    ComputedValues, LonghandId, NonCustomPropertyId, PropertyDeclarationBlock,
    PropertyDeclarationId, PropertyId, ShorthandId,
};
use style::selector_parser::{PseudoElement, RestyleDamage};
use style::servo_arc::Arc;
use style::values::computed::CSSPixelLength;
use style::values::resolved;
use style_traits::ToCss;

use crate::script::Pseudo;

/// A cascade a computed-style object keeps for its own lifetime: the style of an element inside
/// `display: none`, or of a pseudo-element with no box, which has to be computed on demand. It
/// goes when the DOM's style generation (`DomState::style_gen`) moves on, and with the object.
#[derive(Default)]
pub struct StyleCache {
    slot: Option<(u64, Arc<ComputedValues>)>,
    /// The names of the custom properties that have a value, for `item(i)`: Stylo can only reach
    /// the i-th by walking, so a loop over `item` would be quadratic without it.
    customs: Option<(u64, Vec<style::custom_properties::Name>)>,
}

/// What a cached cascade is counted at: the style of an element in `display: none` or of a
/// missing pseudo-element is a `ComputedValues` (about 30 pointers to shared style structs, the
/// custom-property maps and the rule-tree link, some 0.5 KB) plus new copies of the few structs
/// the element's rules change (Font, Box, Position and Text, a few hundred bytes each): 2 KB
/// covers a typical one.
const CASCADE_BYTES: usize = 2048;

impl StyleCache {
    /// What the cache holds, in bytes (an estimate): the owner counts it.
    pub fn bytes(&self) -> usize {
        let names = self.customs.as_ref().map_or(0, |(_, v)| {
            v.len() * std::mem::size_of::<style::custom_properties::Name>() + 32
        });
        names
            + if self.slot.is_some() {
                CASCADE_BYTES
            } else {
                0
            }
    }

    /// Drops what is held (the owner had no room for it).
    pub fn clear(&mut self) {
        self.slot = None;
        self.customs = None;
    }
}

thread_local! {
    static CASCADES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// On-demand cascades made on this thread so far (tests count cache hits with it).
#[doc(hidden)]
pub fn style_cascades() -> usize {
    CASCADES.with(|c| c.get())
}

/// The style of an element or of its `::before`/`::after` (`pseudo`); `None` without one: not
/// an element, or not in the document.
///
/// An element inside `display: none` has no stored style: it is resolved on demand (Blitz's
/// `resolve_undisplayed_style` stores nothing). A pseudo-element with no box is what a browser
/// gives, its initial values plus what it inherits: the element's placeholder style is exactly
/// that when no `::placeholder` rule targets the element.
fn style_of(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    cache: &mut StyleCache,
    generation: u64,
) -> Option<Arc<ComputedValues>> {
    if !node.is_element() || !node.flags.is_in_document() {
        return None;
    }
    let stored = node
        .try_stylo_element_data()
        .and_then(|d| d.get())
        .and_then(|data| match pseudo {
            None => data.styles.get_primary().cloned(),
            Some(Pseudo::Before) => data.styles.pseudos.get(&PseudoElement::Before).cloned(),
            Some(Pseudo::After) => data.styles.pseudos.get(&PseudoElement::After).cloned(),
        });
    if stored.is_some() {
        cache.slot = None;
        return stored;
    }
    if let Some((g, s)) = &cache.slot
        && *g == generation
    {
        return Some(s.clone());
    }
    CASCADES.with(|c| c.set(c.get() + 1));
    let made = match pseudo {
        None => doc.resolve_undisplayed_style(node.id),
        Some(_) => doc.lazy_pseudo_style(node.id, &PseudoElement::Placeholder),
    };
    cache.slot = made.clone().map(|s| (generation, s));
    made
}

/// The node whose layout holds the box of `node` or of its pseudo-element, if it has one.
fn box_node<'a>(doc: &'a BaseDocument, node: &'a Node, pseudo: Option<Pseudo>) -> Option<&'a Node> {
    let n = match pseudo {
        None => node,
        Some(Pseudo::Before) => doc.get_node(node.before()?)?,
        Some(Pseudo::After) => doc.get_node(node.after()?)?,
    };
    n.try_layout_data().map(|_| n)
}

/// Replaced and form elements: `width` and `height` apply to them even when `inline`.
const REPLACED: &[&str] = &[
    "img", "video", "canvas", "svg", "iframe", "object", "embed", "input", "select", "textarea",
    "audio", "meter", "progress",
];

/// Whether the box generated here has a size of its own from layout: not `none`/`contents`,
/// and not an inline box of text flow (layout holds no box for it).
fn sized(style: &ComputedValues, node: &Node, pseudo: Option<Pseudo>) -> bool {
    use style::values::specified::box_::{Display, DisplayInside, DisplayOutside};
    let d: Display = style.get_box().display;
    if d == Display::None || d == Display::Contents {
        return false;
    }
    let inline = d.outside() == DisplayOutside::Inline && d.inside() == DisplayInside::Flow;
    !inline
        || (pseudo.is_none()
            && node
                .element_data()
                .is_some_and(|e| REPLACED.contains(&&*e.name.local)))
}

fn px(v: f32) -> String {
    CSSPixelLength::new(v).to_css_string()
}

/// A plain length such as `12px`, `0px` or `1.5px`. It reads Stylo's serialisation, which
/// never writes an exponent.
fn is_px(s: &str) -> bool {
    s.strip_suffix("px").is_some_and(|n| {
        !n.is_empty()
            && n.bytes()
                .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
    })
}

#[derive(Clone, Copy)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

/// The four sides of `padding` and `margin`, top first, clockwise.
const PADDING: [LonghandId; 4] = [
    LonghandId::PaddingTop,
    LonghandId::PaddingRight,
    LonghandId::PaddingBottom,
    LonghandId::PaddingLeft,
];
const MARGIN: [LonghandId; 4] = [
    LonghandId::MarginTop,
    LonghandId::MarginRight,
    LonghandId::MarginBottom,
    LonghandId::MarginLeft,
];

/// The resolved value of one longhand, with used values where they apply.
fn longhand(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    style: &ComputedValues,
    id: LonghandId,
) -> String {
    let resolved = || style.computed_value_to_string(PropertyDeclarationId::Longhand(id));
    let phys = id.to_physical(style.writing_mode);
    let side = |[t, r, b, l]: [LonghandId; 4]| match phys {
        p if p == t => Some(Side::Top),
        p if p == r => Some(Side::Right),
        p if p == b => Some(Side::Bottom),
        p if p == l => Some(Side::Left),
        _ => None,
    };
    let used = || {
        sized(style, node, pseudo)
            .then(|| box_node(doc, node, pseudo))
            .flatten()
    };
    if let LonghandId::Width | LonghandId::Height = phys {
        let Some(b) = used() else { return resolved() };
        // A restyle the last layout has not seen (layout damage is still on the node, as after a
        // write in this call; repaint-only damage leaves the size alone): a definite length is
        // the new value, the layout's is stale.
        let fresh = b
            .damage()
            .is_some_and(|d| d.contains(RestyleDamage::RELAYOUT));
        let r = resolved();
        if fresh && is_px(&r) {
            return r;
        }
        let l = b.final_layout();
        let border_box = style.get_position().box_sizing == BoxSizing::BorderBox;
        return px(match (phys, border_box) {
            (LonghandId::Width, true) => l.size.width,
            (_, true) => l.size.height,
            (LonghandId::Width, false) => {
                l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right
            }
            (_, false) => {
                l.size.height - l.padding.top - l.padding.bottom - l.border.top - l.border.bottom
            }
        }
        .max(0.0));
    }
    if phys == LonghandId::Content && pseudo.is_some() {
        // `normal` computes to `none` on `::before` and `::after`; a pseudo-element with no box
        // has its style from the element's, where it is `normal`.
        let r = resolved();
        return if r == "normal" { "none".into() } else { r };
    }
    if phys == LonghandId::Transform {
        return transform(doc, node, pseudo, style).unwrap_or_else(resolved);
    }
    let padding = side(PADDING);
    let margin = side(MARGIN);
    let s = resolved();
    if is_px(&s) {
        return s;
    }
    let (Some(side), Some(b)) = (padding.or(margin), used()) else {
        return s;
    };
    let l = b.final_layout();
    let rect = if padding.is_some() {
        l.padding
    } else {
        l.margin
    };
    px(match side {
        Side::Top => rect.top,
        Side::Right => rect.right,
        Side::Bottom => rect.bottom,
        Side::Left => rect.left,
    })
}

/// The resolved `transform`: `matrix(...)` or `matrix3d(...)` for a list of functions, as
/// CSSOM has it (`none` stays `none`). Percentages use the last layout's border box; `None`
/// when there is none to resolve them against, which keeps Stylo's own text.
fn transform(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    style: &ComputedValues,
) -> Option<String> {
    use style::values::computed::transform::{Matrix, Matrix3D, TransformOperation};
    let t = &style.get_box().transform;
    if t.0.is_empty() {
        return Some("none".into());
    }
    let size = box_node(doc, node, pseudo).map(|b| b.final_layout().size);
    let reference = size.map(|s| {
        euclid::default::Rect::new(
            euclid::default::Point2D::new(CSSPixelLength::new(0.0), CSSPixelLength::new(0.0)),
            euclid::default::Size2D::new(
                CSSPixelLength::new(s.width),
                CSSPixelLength::new(s.height),
            ),
        )
    });
    let (m, is_3d) = t.to_transform_3d_matrix(reference.as_ref()).ok()?;
    let op = match is_3d {
        true => TransformOperation::Matrix3D(Matrix3D::from(m)),
        false => TransformOperation::Matrix(Matrix {
            a: m.m11,
            b: m.m12,
            c: m.m21,
            d: m.m22,
            e: m.m41,
            f: m.m42,
        }),
    };
    Some(op.to_css_string())
}

/// A box shorthand (`margin`, `padding`) from its four sides' values, in the shortest form.
fn box_shorthand(sides: [String; 4]) -> String {
    let [t, r, b, l] = sides;
    if l == r {
        if t == b {
            if t == l {
                return t;
            }
            return format!("{t} {r}");
        }
        return format!("{t} {r} {b}");
    }
    format!("{t} {r} {b} {l}")
}

/// A shorthand from its longhands' resolved declarations (Servo's way); `""` when they cannot
/// be written as the shorthand.
fn shorthand(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    style: &ComputedValues,
    id: ShorthandId,
) -> String {
    // `padding` and `margin` carry used values; the rest are as Stylo resolves them.
    let sides = match id {
        ShorthandId::Padding => Some(PADDING),
        ShorthandId::Margin => Some(MARGIN),
        _ => None,
    };
    if let Some(sides) = sides {
        return box_shorthand(sides.map(|l| longhand(doc, node, pseudo, style, l)));
    }
    let mut block = PropertyDeclarationBlock::new();
    for l in id.longhands() {
        let mut cx = resolved::Context {
            style,
            for_property: PropertyId::NonCustom(NonCustomPropertyId::from(l)),
            current_longhand: Some(l),
        };
        block.push(
            style.computed_or_resolved_declaration(l, Some(&mut cx)),
            Importance::Normal,
        );
    }
    let mut s = String::new();
    let _ = block.shorthand_to_css(id, &mut s);
    s
}

/// Whether `name` is a property `getComputedStyle` answers: a custom property (`--x`, as
/// written) or a longhand or shorthand enabled for content.
pub(crate) fn is_property(name: &str) -> bool {
    match name.starts_with("--") {
        true => style::custom_properties::parse_name(name).is_ok(),
        false => PropertyId::parse_enabled_for_all_content(&name.to_ascii_lowercase()).is_ok(),
    }
}

/// The resolved value of `name` for `node` (or its pseudo-element): `None` when `name` is no
/// property, `""` when it has no value or the element no style.
pub(crate) fn value(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    name: &str,
    cache: &mut StyleCache,
    generation: u64,
) -> Option<String> {
    // Parsed once: a custom property's name, or a standard property's id.
    let parsed = match name.starts_with("--") {
        true => Err(style::Atom::from(
            style::custom_properties::parse_name(name).ok()?,
        )),
        false => Ok(PropertyId::parse_enabled_for_all_content(&name.to_ascii_lowercase()).ok()?),
    };
    let Some(style) = style_of(doc, node, pseudo, cache, generation) else {
        return Some(String::new());
    };
    let id = match parsed {
        Ok(id) => id,
        Err(n) => {
            return Some(style.computed_value_to_string(PropertyDeclarationId::Custom(&n)));
        }
    };
    Some(match id.as_shorthand() {
        Ok(sh) => shorthand(doc, node, pseudo, &style, sh),
        Err(PropertyDeclarationId::Longhand(l)) => longhand(doc, node, pseudo, &style, l),
        Err(PropertyDeclarationId::Custom(_)) => String::new(),
    })
}

/// The names of the custom properties of a style that have a value (a name whose value is
/// guaranteed-invalid is not listed), made once per generation for an object.
fn custom_names<'c>(
    style: &ComputedValues,
    cache: &'c mut StyleCache,
    generation: u64,
) -> &'c [style::custom_properties::Name] {
    if cache.customs.as_ref().is_none_or(|(g, _)| *g != generation) {
        let c = style.custom_properties();
        let names = c
            .inherited
            .iter()
            .chain(c.non_inherited.iter())
            .filter(|(_, v)| v.is_some())
            .map(|(n, _)| n.clone())
            .collect();
        cache.customs = Some((generation, names));
    }
    cache.customs.as_ref().map_or(&[], |(_, v)| v)
}

/// What `length` and `item` list: every longhand `all` covers, in Stylo's order, then the
/// custom properties of the element (its own and inherited) that have a value, as `--name`.
/// Nothing is built: the longhands are a fixed list and a read walks the custom properties.
pub(crate) fn count(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    cache: &mut StyleCache,
    generation: u64,
) -> usize {
    let Some(style) = style_of(doc, node, pseudo, cache, generation) else {
        return 0;
    };
    ShorthandId::All.longhands().count() + custom_names(&style, cache, generation).len()
}

/// The `i`th name of [`count`].
pub(crate) fn name(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    i: usize,
    cache: &mut StyleCache,
    generation: u64,
) -> Option<String> {
    let style = style_of(doc, node, pseudo, cache, generation)?;
    let n = ShorthandId::All.longhands().count();
    if i < n {
        return ShorthandId::All
            .longhands()
            .nth(i)
            .map(|l| NonCustomPropertyId::from(l).name().to_owned());
    }
    custom_names(&style, cache, generation)
        .get(i - n)
        .map(|name| format!("--{name}"))
}
