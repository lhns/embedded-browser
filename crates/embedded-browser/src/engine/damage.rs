//! Damage: each box's visual bounds, diffed between resolves.

use std::collections::HashMap;

use blitz_dom::{BaseDocument, Node, NodeId};

use super::PageRect;

/// Each box's visual rect from the last resolve, indexed by the node's slot, and for the
/// boxes that paint outside their border box (shadows, outline) what they paint there.
#[derive(Default)]
pub(super) struct Bounds(Vec<Option<(NodeId, PageRect)>>, HashMap<NodeId, u64>);

impl Bounds {
    pub(super) fn slot(id: NodeId) -> usize {
        id.as_u64() as u32 as usize
    }

    pub(super) fn get(&self, id: NodeId) -> Option<PageRect> {
        match self.0.get(Self::slot(id)) {
            Some(Some((i, r))) if *i == id => Some(*r),
            _ => None,
        }
    }

    /// What `id` paints outside its border box, as a hash; `None` for nothing.
    pub(super) fn ink(&self, id: NodeId) -> Option<u64> {
        self.1.get(&id).copied()
    }

    fn insert(&mut self, id: NodeId, r: PageRect) {
        let s = Self::slot(id);
        if self.0.len() <= s {
            self.0.resize(s + 1, None);
        }
        self.0[s] = Some((id, r));
    }

    /// Rects of boxes that appeared, disappeared, moved or resized, with their node.
    pub(super) fn diff(&self, new: &Bounds, out: &mut Vec<(NodeId, PageRect)>) {
        let n = self.0.len().max(new.0.len());
        for s in 0..n {
            let a = self.0.get(s).copied().flatten();
            let b = new.0.get(s).copied().flatten();
            match (a, b) {
                (Some((ia, ra)), Some((ib, rb))) if ia == ib => {
                    if ra != rb {
                        out.extend([(ia, ra), (ib, rb)]);
                    }
                }
                _ => out.extend(a.into_iter().chain(b)),
            }
        }
    }
}

/// The node whose box carries `id`'s paint: inline spans and text have no box of their
/// own; their inline root does.
pub(super) fn box_owner(doc: &BaseDocument, mut id: NodeId) -> NodeId {
    while let Some(node) = doc.get_node(id) {
        if !(node.is_text_node() || node.is_non_atomic_inline()) {
            break;
        }
        match node.parent {
            Some(p) => id = p,
            None => break,
        }
    }
    id
}

fn has_box(node: &Node) -> bool {
    (node.is_element() || node.is_anonymous()) && !node.is_non_atomic_inline()
}

pub(super) fn collect_bounds(doc: &BaseDocument) -> Bounds {
    let mut bounds = Bounds::default();
    for (id, node) in doc.tree().iter() {
        if has_box(node) {
            bounds.insert(id, visual_rect(node));
            if let Some(ink) = outside_ink(node) {
                bounds.1.insert(id, ink);
            }
        }
    }
    bounds
}

/// A hash of the styles that paint outside a box's border box: its outset shadows and
/// outline, with the colour they may take as `currentColor`. `None` when it has none.
fn outside_ink(node: &Node) -> Option<u64> {
    use std::fmt::Write as _;
    use std::hash::{Hash as _, Hasher as _};
    struct Feed<'a>(&'a mut std::collections::hash_map::DefaultHasher);
    impl std::fmt::Write for Feed<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            s.hash(self.0);
            Ok(())
        }
    }
    let style = node.primary_styles()?;
    let shadows = &style.get_effects().box_shadow.0;
    let outline = style.get_outline();
    if shadows.is_empty() && outline.outline_style.none_or_hidden() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    write!(
        Feed(&mut h),
        "{shadows:?}{:?}{:?}{:?}{:?}",
        outline.outline_width,
        outline.outline_offset,
        outline.outline_style,
        outline.outline_color,
    )
    .ok()?;
    write!(Feed(&mut h), "{:?}", style.get_inherited_text().color).ok()?;
    Some(h.finish())
}

/// Border box in page coordinates, grown by a pixel for its antialiased edges.
pub(super) fn border_rect(node: &Node) -> PageRect {
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    PageRect {
        x0: p.x - 1.0,
        y0: p.y - 1.0,
        x1: p.x + s.width + 1.0,
        y1: p.y + s.height + 1.0,
    }
}

/// Border box in page coordinates, grown by outset shadows and the outline.
pub(super) fn visual_rect(node: &Node) -> PageRect {
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    let mut r = PageRect {
        x0: p.x,
        y0: p.y,
        x1: p.x + s.width,
        y1: p.y + s.height,
    };
    if r.is_empty() {
        return r;
    }
    let mut grow = 1.0f32; // antialiased edges
    if let Some(style) = node.primary_styles() {
        for shadow in style.get_effects().box_shadow.0.iter() {
            let b = &shadow.base;
            // A gaussian with std dev blur/2 is visible to about 3 std devs.
            let reach = b.horizontal.px().abs().max(b.vertical.px().abs())
                + shadow.spread.px().max(0.0)
                + 1.5 * b.blur.px();
            grow = grow.max(reach + 1.0);
        }
        let outline = style.get_outline();
        let reach =
            outline.outline_width.0.to_f32_px() + outline.outline_offset.to_f32_px().max(0.0);
        grow = grow.max(reach + 1.0);
    }
    r.x0 -= grow;
    r.y0 -= grow;
    r.x1 += grow;
    r.y1 += grow;
    r
}
