//! What an SVG makes usvg build (feature `svg`), counted before Blitz hands it to usvg: for
//! SVG files in `deliver` and for inline `<svg>` in the cut's walk (`cost.rs`).
//!
//! usvg copies the target of every `<use>` into its tree, so a few KB of nested `<use>` hold
//! tens of MB; an `<image>` with SVG data is a whole document again, parsed into the tree
//! (review of PR 162: 54 and 436 MB). The count follows each `<use>` to its target, as usvg
//! expands it, and refuses what it cannot bound: a `<use>` cycle, SVG inside `<image>` data,
//! `<pattern>` (anyrender_svg renders each pattern's tile at its size in user units, 64 MB for
//! a large one), a data raster over `image_pixels` or of no known format.

use crate::Limits;

/// Heap per element usvg builds, at its parse peak, measured on the host (release) for rects,
/// paths, groups, gradients and expanded `<use>`: 370-610 B. Charged high.
pub(crate) const NODE: u64 = 800;
/// Heap per byte of the source: the XML tree usvg parses it into, and path data.
pub(crate) const BYTE: u64 = 3;
/// Heap per character of text (not whitespace) in `<text>`: usvg turns each glyph into a path
/// with the system fonts (desktop): 510-570 B measured.
pub(crate) const TEXT_BYTE: u64 = 700;
/// More elements than this after `<use>` expansion: refused, whatever the room (usvg's parse
/// time grows with them; 50 000 is about 0.4 s on the host).
pub(crate) const MAX_NODES: u64 = 50_000;
/// What a refused inline `<svg>` costs in the cut's walk: more than any page has room for, so
/// the page is cut before it; small enough that a few of them do not overflow a 32-bit sum.
pub(crate) const REFUSED: usize = 1 << 28;
/// The XML parse stops past this many nodes (usvg's own limit is far higher).
const XML_NODES: u32 = 200_000;

/// One element of an SVG, for the count.
pub(crate) struct El {
    pub kind: Kind,
    /// The `id`, for `<use>` targets.
    pub id: Option<String>,
    /// A `<use>`'s target (`#id`), or an `<image>`'s `href`.
    pub href: Option<String>,
    pub children: Vec<usize>,
    /// Characters of its own text, not whitespace (counted for text elements only).
    pub text: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Use,
    Image,
    Pattern,
    /// `text`, `tspan`, `textPath`: their characters become glyph paths.
    Text,
    Other,
}

impl Kind {
    pub fn of(local_name: &str) -> Kind {
        match local_name {
            "use" => Kind::Use,
            "image" => Kind::Image,
            "pattern" => Kind::Pattern,
            "text" | "tspan" | "textPath" => Kind::Text,
            _ => Kind::Other,
        }
    }
}

/// Heap an image from a `data:` URL costs: a raster's pixels (8 B each, decoded at every
/// paint), or `None` (SVG data, an unknown format, over the pixel cap).
fn data_image(
    href: &str,
    limits: &Limits,
    raster_pixels: &dyn Fn(&[u8]) -> Option<u64>,
) -> Option<u64> {
    let url = data_url::DataUrl::process(href.trim()).ok()?;
    if url.mime_type().subtype.contains("svg") {
        return None;
    }
    let (bytes, _) = url.decode_to_vec().ok()?;
    if bytes.len() > limits.image_bytes {
        return None;
    }
    let px = raster_pixels(&bytes)?;
    (px <= limits.image_pixels).then_some(8 * px)
}

/// Heap usvg builds for the tree rooted at `els[root]`, `<use>` expanded, or `None` if it is
/// refused. `bytes`: the source's size.
pub(crate) fn cost(
    els: &[El],
    root: usize,
    bytes: usize,
    limits: &Limits,
    raster_pixels: &dyn Fn(&[u8]) -> Option<u64>,
) -> Option<usize> {
    let ids: std::collections::HashMap<&str, usize> = (els.iter().enumerate())
        .filter_map(|(i, e)| Some((e.id.as_deref()?, i)))
        .collect();
    // Each element's own weight and what it pulls in: its children and a `<use>`'s target.
    let mut own = vec![0u64; els.len()];
    let mut deps: Vec<Vec<usize>> = Vec::with_capacity(els.len());
    for (i, e) in els.iter().enumerate() {
        own[i] = NODE + TEXT_BYTE * e.text as u64;
        let mut d = e.children.clone();
        match e.kind {
            Kind::Pattern => return None,
            Kind::Use => {
                if let Some(t) = e.href.as_deref().and_then(|h| h.strip_prefix('#')) {
                    d.extend(ids.get(t));
                }
            }
            Kind::Image => {
                if let Some(h) = e
                    .href
                    .as_deref()
                    .filter(|h| h.trim_start().starts_with("data:"))
                {
                    own[i] += data_image(h, limits, raster_pixels)?;
                }
            }
            Kind::Text | Kind::Other => {}
        }
        deps.push(d);
    }
    // Totals in post-order, without recursion (a deep document must not overflow the stack):
    // weight and element count, both saturating. A dependency still open is a cycle.
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Open,
        Done,
    }
    let mut state = vec![State::New; els.len()];
    let mut total = vec![(0u64, 0u64); els.len()];
    let mut stack = vec![root];
    while let Some(&i) = stack.last() {
        match state[i] {
            State::Done => {
                stack.pop();
            }
            State::New => {
                state[i] = State::Open;
                for &d in &deps[i] {
                    match state[d] {
                        State::Open => return None,
                        State::New => stack.push(d),
                        State::Done => {}
                    }
                }
            }
            State::Open => {
                let (mut w, mut n) = (own[i], 1u64);
                for &d in &deps[i] {
                    if state[d] != State::Done {
                        // Reached again through another path while open: a cycle.
                        return None;
                    }
                    w = w.saturating_add(total[d].0);
                    n = n.saturating_add(total[d].1);
                }
                total[i] = (w, n);
                state[i] = State::Done;
                stack.pop();
            }
        }
    }
    let (weight, nodes) = total[root];
    if nodes > MAX_NODES {
        return None;
    }
    let cost = weight.saturating_add(BYTE * bytes as u64);
    usize::try_from(cost).ok()
}

/// An SVG file, as `deliver` sees it.
pub(crate) enum File {
    /// Not an SVG usvg would take: Blitz fails on it too.
    NotSvg,
    /// An SVG that is refused (a placeholder).
    Refused,
    /// An SVG and what it costs; `text` is what Blitz gets (SVGZ decompressed).
    Svg { text: Vec<u8>, cost: usize },
}

/// Read `body` as Blitz's `SvgImageData::from_data` does (SVGZ decompressed, UTF-8, XML with
/// a DTD), but within `image_bytes` and a node limit, and count it.
pub(crate) fn file(
    body: &[u8],
    limits: &Limits,
    raster_pixels: &dyn Fn(&[u8]) -> Option<u64>,
) -> File {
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
    let doc = match roxmltree::Document::parse_with_options(text, options) {
        Ok(doc) => doc,
        Err(roxmltree::Error::NodesLimitReached) => return File::Refused,
        Err(_) => return File::NotSvg,
    };
    if doc.root_element().tag_name().name() != "svg" {
        return File::NotSvg;
    }
    if data.len() > limits.image_bytes {
        return File::Refused;
    }
    let mut els = Vec::new();
    let mut index = std::collections::HashMap::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        index.insert(node.id(), els.len());
        els.push(El {
            kind: Kind::of(node.tag_name().name()),
            id: node.attribute("id").map(str::to_owned),
            href: node
                .attributes()
                .find(|a| a.name() == "href")
                .map(|a| a.value().to_owned()),
            children: Vec::new(),
            text: if Kind::of(node.tag_name().name()) == Kind::Text {
                visible_chars(node.children().filter_map(|c| c.text()))
            } else {
                0
            },
        });
    }
    for node in doc.descendants().filter(|n| n.is_element()) {
        let kids: Vec<usize> = (node.children().filter(|c| c.is_element()))
            .map(|c| index[&c.id()])
            .collect();
        els[index[&node.id()]].children = kids;
    }
    match cost(&els, 0, data.len(), limits, raster_pixels) {
        Some(cost) => File::Svg { text: data, cost },
        None => File::Refused,
    }
}

/// Characters that are not whitespace, over text pieces.
pub(crate) fn visible_chars<'a>(texts: impl Iterator<Item = &'a str>) -> usize {
    texts
        .map(|t| t.chars().filter(|c| !c.is_whitespace()).count())
        .sum()
}

/// What usvg builds for an inline `<svg>` (`node`, outermost), from the DOM Blitz serializes
/// for it: as for a file, with the default limits for its data images; `REFUSED` when the file
/// would be refused.
pub(crate) fn inline_cost(doc: &blitz_dom::BaseDocument, node: &blitz_dom::Node) -> usize {
    let mut els: Vec<El> = Vec::new();
    let mut bytes = 0usize;
    // Pre-order, parents before children: each element's index is known when its children
    // are added.
    let mut stack = vec![(node.id, usize::MAX)];
    while let Some((id, parent)) = stack.pop() {
        let Some(n) = doc.get_node(id) else { continue };
        let Some(e) = n.element_data() else {
            if let Some(t) = n.text_data() {
                bytes += t.content.len();
            }
            continue;
        };
        let kind = Kind::of(&e.name.local);
        let text = if kind == Kind::Text {
            visible_chars(
                (n.children.iter())
                    .filter_map(|&c| doc.get_node(c)?.text_data())
                    .map(|t| t.content.as_str()),
            )
        } else {
            0
        };
        let attrs = e.attrs();
        bytes += 8 + e.name.local.len() + attrs.iter().map(|a| a.value.len() + 8).sum::<usize>();
        let i = els.len();
        els.push(El {
            kind,
            id: e.attr(blitz_dom::local_name!("id")).map(str::to_owned),
            href: (attrs.iter())
                .find(|a| &*a.name.local == "href")
                .map(|a| a.value.to_string()),
            children: Vec::new(),
            text,
        });
        if parent != usize::MAX {
            els[parent].children.push(i);
        }
        stack.extend(n.children.iter().rev().map(|&c| (c, i)));
    }
    let limits = Limits::default();
    cost(&els, 0, bytes, &limits, &crate::engine::load::image_pixels).unwrap_or(REFUSED)
}
