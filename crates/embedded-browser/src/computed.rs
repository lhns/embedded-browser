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
use style::selector_parser::PseudoElement;
use style::servo_arc::Arc;
use style::values::computed::CSSPixelLength;
use style::values::resolved;
use style_traits::ToCss;

use crate::script::Pseudo;

/// The style of an element or of its `::before`/`::after`; `None` without one: not an element,
/// not in the document, inside `display: none`, or no such pseudo-element.
fn style_of(node: &Node, pseudo: Option<Pseudo>) -> Option<Arc<ComputedValues>> {
    if !node.is_element() || !node.flags.is_in_document() {
        return None;
    }
    let data = node.try_stylo_element_data()?.get()?;
    match pseudo {
        None => data.styles.get_primary().cloned(),
        Some(Pseudo::Before) => data.styles.pseudos.get(&PseudoElement::Before).cloned(),
        Some(Pseudo::After) => data.styles.pseudos.get(&PseudoElement::After).cloned(),
    }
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

/// A plain length such as `12px`, `0px` or `1.5px`.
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
    let side = |t, r, b, l| match phys {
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
    let padding = side(
        LonghandId::PaddingTop,
        LonghandId::PaddingRight,
        LonghandId::PaddingBottom,
        LonghandId::PaddingLeft,
    );
    let margin = side(
        LonghandId::MarginTop,
        LonghandId::MarginRight,
        LonghandId::MarginBottom,
        LonghandId::MarginLeft,
    );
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
        ShorthandId::Padding => Some([
            LonghandId::PaddingTop,
            LonghandId::PaddingRight,
            LonghandId::PaddingBottom,
            LonghandId::PaddingLeft,
        ]),
        ShorthandId::Margin => Some([
            LonghandId::MarginTop,
            LonghandId::MarginRight,
            LonghandId::MarginBottom,
            LonghandId::MarginLeft,
        ]),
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

/// The resolved value of `name` for `node` (or its pseudo-element); `None` without a style.
pub(crate) fn value(
    doc: &BaseDocument,
    node: &Node,
    pseudo: Option<Pseudo>,
    name: &str,
) -> Option<String> {
    let style = style_of(node, pseudo)?;
    if name.starts_with("--") {
        let Ok(n) = style::custom_properties::parse_name(name) else {
            return Some(String::new());
        };
        let n = style::Atom::from(n);
        return Some(style.computed_value_to_string(PropertyDeclarationId::Custom(&n)));
    }
    let Ok(id) = PropertyId::parse_enabled_for_all_content(&name.to_ascii_lowercase()) else {
        return Some(String::new());
    };
    Some(match id.as_shorthand() {
        Ok(sh) => shorthand(doc, node, pseudo, &style, sh),
        Err(PropertyDeclarationId::Longhand(l)) => longhand(doc, node, pseudo, &style, l),
        Err(PropertyDeclarationId::Custom(_)) => String::new(),
    })
}

/// The names listed by `length` and `item`: every longhand `all` covers, in Stylo's order,
/// then the custom properties of the element (its own and inherited), as `--name`.
pub(crate) fn names(node: &Node, pseudo: Option<Pseudo>) -> Vec<String> {
    let Some(style) = style_of(node, pseudo) else {
        return Vec::new();
    };
    let mut out: Vec<String> = ShorthandId::All
        .longhands()
        .map(|l| NonCustomPropertyId::from(l).name().to_owned())
        .collect();
    let custom = style.custom_properties();
    let mut i = 0;
    while let Some((name, value)) = custom.property_at(i) {
        if value.is_some() {
            out.push(format!("--{name}"));
        }
        i += 1;
    }
    out
}
