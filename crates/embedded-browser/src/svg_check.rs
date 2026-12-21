//! SVG files and inline `<svg>` through Blitz's usvg (feature `svg`): the limits usvg builds
//! them within (docs/m1/svg-icons.md, "SVG files").
//!
//! usvg copies the target of every `<use>` into its tree and a marker's content at every
//! vertex, and an `<image>` of SVG data is a whole document again, so a few KB can build
//! hundreds of MB. Our usvg fork (ADR 0009) charges every node it builds to a budget and stops
//! past it; the Blitz fork passes one in per SVG and refuses `<pattern>` (anyrender_svg
//! renders each tile at its size) and `data:` rasters over the pixel cap. What is checked here
//! is only what Blitz would do before usvg: the SVG read as Blitz reads it.

use std::sync::Arc;

use blitz_dom::util::{SvgBudget, SvgLimits};
use blitz_dom::{BaseDocument, Node, NodeId};

use crate::Limits;

/// More nodes than this in one SVG's tree: refused, whatever the room (usvg's parse time grows
/// with them; 50 000 is about 0.4 s on the host).
pub(crate) const MAX_NODES: u64 = 50_000;
/// The most one SVG file may build.
pub(crate) const MAX_BYTES: u64 = 16 << 20;
/// The XML parse stops past this many nodes (usvg's own limit is far higher).
const XML_NODES: u32 = 200_000;

/// An SVG file, as `deliver` sees it.
pub(crate) enum File {
    /// Not an SVG usvg would take: Blitz fails on it too. The body is handed back.
    NotSvg(Vec<u8>),
    /// An SVG that is refused (a placeholder).
    Refused,
    /// An SVG, as Blitz gets it (SVGZ decompressed).
    Svg(Vec<u8>),
}

/// What the XML tree of `text` holds while it is parsed (`SvgBudget::xml_bytes`: roxmltree
/// reserves a node per `<` and an attribute per `=` before it starts).
pub(crate) fn xml_bytes(text: &str) -> usize {
    usize::try_from(SvgBudget::xml_bytes(text)).unwrap_or(usize::MAX)
}

/// Read `body` as Blitz's `SvgImageData::from_data` does (SVGZ decompressed, UTF-8, XML with
/// a DTD), but within `image_bytes`, a node limit and, for its XML tree, `room`. The body is
/// taken so a plain SVG is handed on without a copy.
pub(crate) fn file(body: Vec<u8>, limits: &Limits, room: usize) -> File {
    if !body.starts_with(&[0x1f, 0x8b]) {
        return match verdict(&body, limits, room) {
            Verdict::NotSvg => File::NotSvg(body),
            Verdict::Refused => File::Refused,
            Verdict::Svg => File::Svg(body),
        };
    }
    match crate::encoding::decode("gzip", &body, limits.image_bytes, false, false) {
        Ok((data, _)) => match verdict(&data, limits, room) {
            Verdict::NotSvg => File::NotSvg(body),
            Verdict::Refused => File::Refused,
            Verdict::Svg => File::Svg(data),
        },
        Err(_) => File::Refused,
    }
}

enum Verdict {
    NotSvg,
    Refused,
    Svg,
}

/// `file` for `data` as it is read (SVGZ decompressed).
fn verdict(data: &[u8], limits: &Limits, room: usize) -> Verdict {
    let Ok(text) = std::str::from_utf8(data) else {
        return Verdict::NotSvg;
    };
    // Too large to parse here or in Blitz (which charges the XML tree too): an SVG if it says
    // so. The length is checked first: nothing over `image_bytes` is parsed.
    if data.len() > limits.image_bytes || xml_bytes(text) > room {
        return if text.contains("<svg") {
            Verdict::Refused
        } else {
            Verdict::NotSvg
        };
    }
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: XML_NODES,
        ..Default::default()
    };
    match roxmltree::Document::parse_with_options(text, options) {
        Ok(doc) if doc.root_element().tag_name().name() == "svg" => Verdict::Svg,
        Err(roxmltree::Error::NodesLimitReached) => Verdict::Refused,
        _ => Verdict::NotSvg,
    }
}

/// The limits an SVG file is parsed within, with `room` left on the page: Blitz charges its
/// XML tree to the budget too, while it is held, and shows `placeholder` if it goes over.
pub(crate) fn file_limits(
    room: usize,
    limits: &Limits,
    placeholder: Option<blitz_traits::net::Bytes>,
) -> SvgLimits {
    SvgLimits {
        budget: Arc::new(SvgBudget::new(MAX_NODES, MAX_BYTES.min(room as u64))),
        image_pixels: limits.image_pixels,
        placeholder,
    }
}

/// Per element of an inline `<svg>`: what usvg charges a shape or a group (400-600 B), with
/// room for a copy or two (`<use>` of an element in the same `<svg>`, paint order).
const INLINE_NODE: u64 = 1024;
/// Per character of text: glyph paths and their layout, at its peak (usvg charges 2 KB).
const INLINE_TEXT: u64 = 2560;
/// Per byte of source: path data (usvg charges 16 B per point; an arc of 10-14 bytes of `d`
/// becomes up to 12 points).
const INLINE_BYTE: u64 = 16;
/// The tree and its root group, for any `<svg>`.
const INLINE_BASE: u64 = 1024;

/// Size of an inline `<svg>` (`node`, outermost), from the DOM Blitz serializes it from.
#[derive(Default)]
struct Inline {
    elements: u64,
    /// Characters in text elements, not whitespace.
    text: u64,
    bytes: u64,
    /// `<` and `=` in the serialized source: roxmltree reserves an entry for each.
    marks: u64,
}

/// `<` and `=`, and the characters serialization escapes (`&`, `<`, `>`, `"`), in `s`.
fn marks(s: &str) -> (u64, u64) {
    s.bytes().fold((0, 0), |(m, e), b| match b {
        b'<' => (m + 1, e + 1),
        b'=' => (m + 1, e),
        b'&' | b'>' | b'"' => (m, e + 1),
        _ => (m, e),
    })
}

fn inline(doc: &BaseDocument, node: &Node) -> Inline {
    let mut s = Inline::default();
    let mut stack = vec![node.id];
    while let Some(id) = stack.pop() {
        let Some(n) = doc.get_node(id) else { continue };
        let Some(e) = n.element_data() else {
            if let Some(t) = n.text_data() {
                let (m, escaped) = marks(&t.content);
                s.bytes += t.content.len() as u64 + 5 * escaped;
                s.marks += m;
            }
            continue;
        };
        s.elements += 1;
        // Its start and end tags.
        s.marks += 2;
        if matches!(&*e.name.local, "text" | "tspan" | "textPath") {
            let chars = (n.children.iter())
                .filter_map(|&c| doc.get_node(c)?.text_data())
                .map(|t| t.content.chars().filter(|c| !c.is_whitespace()).count())
                .sum::<usize>();
            s.text += chars as u64;
        }
        s.bytes += 8 + 2 * e.name.local.len() as u64;
        for a in e.attrs() {
            let (m, escaped) = marks(&a.value);
            // ` prefix:name="value"`, an escape at up to 6 bytes (`&quot;`).
            s.bytes += 8 + (a.name.local.len() + a.value.len()) as u64 + 5 * escaped;
            s.marks += 1 + m;
        }

        stack.extend(n.children.iter().copied());
    }
    s
}

/// The most usvg may build for an inline `<svg>` (nodes, bytes held), and its XML tree while
/// Blitz parses it: in proportion to its size, so the cut can charge them before Blitz parses
/// it (`inline_charge` and `inline_limits`, the same numbers).
fn inline_budget(s: &Inline) -> (u64, u64, u64) {
    let nodes = (4 * s.elements + 16).min(MAX_NODES);
    let held =
        INLINE_BASE + INLINE_NODE * s.elements + INLINE_TEXT * s.text + INLINE_BYTE * s.bytes;
    // As `SvgBudget::xml_bytes` counts the serialized source.
    let xml = 80 * s.marks + s.bytes;
    (nodes, held.min(MAX_BYTES), xml)
}

/// What an inline `<svg>` costs in the cut's walk: the most usvg may build for it (held), and
/// its XML while Blitz parses it (one `<svg>` at a time, so the page is charged the largest).
pub(crate) fn inline_charge(doc: &BaseDocument, node: &Node) -> (usize, usize) {
    let (_, held, xml) = inline_budget(&inline(doc, node));
    (
        usize::try_from(held).unwrap_or(usize::MAX),
        usize::try_from(xml).unwrap_or(usize::MAX),
    )
}

/// The limits Blitz parses an inline `<svg>` within (`BaseDocument::set_svg_limits`): what the
/// cut charged for it, its XML tree included, and the page's pixel cap for its rasters.
pub(crate) fn inline_limits(doc: &BaseDocument, id: NodeId, limits: &Limits) -> SvgLimits {
    let s = doc.get_node(id).map(|n| inline(doc, n)).unwrap_or_default();
    let (nodes, held, xml) = inline_budget(&s);
    SvgLimits {
        budget: Arc::new(SvgBudget::new(nodes, held.saturating_add(xml))),
        image_pixels: limits.image_pixels,
        placeholder: None,
    }
}

/// `inline_limits` for documents loaded with `limits` (`BaseDocument::set_svg_limits`).
pub(crate) fn inline_hook(limits: &Limits) -> blitz_dom::util::SvgLimitsFn {
    let limits = limits.clone();
    Arc::new(move |doc, id| inline_limits(doc, id, &limits))
}
