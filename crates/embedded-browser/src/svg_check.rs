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
/// Heap per byte of source while it is parsed: the XML tree Blitz parses it into first, held
/// beside usvg's budget and dropped after (measured 1-6, charged as usvg charges nested XML).
pub(crate) const BYTE: usize = 16;
/// The XML parse stops past this many nodes (usvg's own limit is far higher).
const XML_NODES: u32 = 200_000;

/// An SVG file, as `deliver` sees it.
pub(crate) enum File {
    /// Not an SVG usvg would take: Blitz fails on it too.
    NotSvg,
    /// An SVG that is refused (a placeholder).
    Refused,
    /// An SVG, as Blitz gets it (SVGZ decompressed).
    Svg(Vec<u8>),
}

/// Read `body` as Blitz's `SvgImageData::from_data` does (SVGZ decompressed, UTF-8, XML with
/// a DTD), but within `image_bytes` and a node limit.
pub(crate) fn file(body: &[u8], limits: &Limits) -> File {
    let data = if body.starts_with(&[0x1f, 0x8b]) {
        match crate::encoding::decode("gzip", body, limits.image_bytes, false, false) {
            Ok((data, _)) => data,
            Err(_) => return File::Refused,
        }
    } else {
        body.to_vec()
    };
    let Ok(text) = std::str::from_utf8(&data) else {
        return File::NotSvg;
    };
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: XML_NODES,
        ..Default::default()
    };
    match roxmltree::Document::parse_with_options(text, options) {
        Ok(doc) if doc.root_element().tag_name().name() == "svg" => {}
        Err(roxmltree::Error::NodesLimitReached) => return File::Refused,
        _ => return File::NotSvg,
    }
    if data.len() > limits.image_bytes {
        return File::Refused;
    }
    File::Svg(data)
}

/// The limits for an SVG file of `len` bytes with `room` left on the page, or `None` if it
/// cannot fit.
pub(crate) fn file_limits(len: usize, room: usize, limits: &Limits) -> Option<SvgLimits> {
    let room = room.checked_sub(BYTE.saturating_mul(len))?;
    Some(SvgLimits {
        budget: Arc::new(SvgBudget::new(MAX_NODES, MAX_BYTES.min(room as u64))),
        image_pixels: limits.image_pixels,
    })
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
}

fn inline(doc: &BaseDocument, node: &Node) -> Inline {
    let mut s = Inline::default();
    let mut stack = vec![node.id];
    while let Some(id) = stack.pop() {
        let Some(n) = doc.get_node(id) else { continue };
        let Some(e) = n.element_data() else {
            if let Some(t) = n.text_data() {
                s.bytes += t.content.len() as u64;
            }
            continue;
        };
        s.elements += 1;
        if matches!(&*e.name.local, "text" | "tspan" | "textPath") {
            let chars = (n.children.iter())
                .filter_map(|&c| doc.get_node(c)?.text_data())
                .map(|t| t.content.chars().filter(|c| !c.is_whitespace()).count())
                .sum::<usize>();
            s.text += chars as u64;
        }
        let attrs = e.attrs();
        s.bytes += (8 + e.name.local.len() + attrs.iter().map(|a| a.value.len() + 8).sum::<usize>())
            as u64;
        stack.extend(n.children.iter().copied());
    }
    s
}

/// The most usvg may build for an inline `<svg>`: in proportion to its size, so the cut can
/// charge it before Blitz parses it (`inline_charge`, the same numbers).
fn inline_budget(s: &Inline) -> (u64, u64) {
    let nodes = (4 * s.elements + 16).min(MAX_NODES);
    let bytes =
        INLINE_BASE + INLINE_NODE * s.elements + INLINE_TEXT * s.text + INLINE_BYTE * s.bytes;
    (nodes, bytes.min(MAX_BYTES))
}

/// What an inline `<svg>` costs in the cut's walk: the most usvg may build for it (held), and
/// its XML while Blitz parses it (one `<svg>` at a time, so the page is charged the largest).
pub(crate) fn inline_charge(doc: &BaseDocument, node: &Node) -> (usize, usize) {
    let s = inline(doc, node);
    let (_, bytes) = inline_budget(&s);
    let xml = (BYTE as u64).saturating_mul(s.bytes);
    (
        usize::try_from(bytes).unwrap_or(usize::MAX),
        usize::try_from(xml).unwrap_or(usize::MAX),
    )
}

/// The limits Blitz parses an inline `<svg>` within (`BaseDocument::set_svg_limits`).
pub(crate) fn inline_limits(doc: &BaseDocument, id: NodeId) -> SvgLimits {
    let s = doc.get_node(id).map(|n| inline(doc, n)).unwrap_or_default();
    let (nodes, bytes) = inline_budget(&s);
    SvgLimits {
        budget: Arc::new(SvgBudget::new(nodes, bytes)),
        image_pixels: Limits::default().image_pixels,
    }
}
