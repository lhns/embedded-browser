//! `heap-attr`: where one page's heap goes, by owner.
//!
//! Two views, both from the counting allocator:
//! - **Peak by phase:** parse (HTML, DOM, stylesheet parsing), style (Stylo traversal),
//!   layout (box construction, Parley, Taffy), images, raster (one screen in 32px bands).
//! - **Retained by owner:** after the screen is painted, each owner's data is taken out of
//!   the DOM in turn and the drop in live bytes is charged to it. Whatever is left when the
//!   document is dropped is the DOM itself plus the stylist (rule tree, selector maps,
//!   parsed stylesheets); a page variant without its stylesheet separates the two.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use blitz_dom::node::{SpecialElementData, TextLayout};
use blitz_dom::{BaseDocument, DocumentConfig, NodeId, StyleThreading};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use parley::PositionedLayoutItem;

use crate::alloc::{self, CATS, Cat};
use crate::engine::{self, H, LocalNet, Raster, W};
use crate::{mb, page_name};

fn live() -> isize {
    alloc::snapshot().total
}

/// Live bytes freed by `f`.
fn freed(f: impl FnOnce()) -> isize {
    let before = live();
    f();
    before - live()
}

fn ids(doc: &BaseDocument) -> Vec<NodeId> {
    doc.tree().iter().map(|(id, _)| id).collect()
}

/// Parse and resolve like `engine::load`, but with style and layout in their own phases.
pub fn load_phased(path: &Path) -> BaseDocument {
    let html = std::fs::read_to_string(path).expect("read page");
    let abs = std::path::absolute(path).expect("absolute path");
    let base_url = url::Url::from_file_path(&abs)
        .expect("file url")
        .to_string();
    let font_ctx = alloc::in_phase(Cat::Text, engine::font_ctx);
    let mut doc = alloc::in_phase(Cat::Dom, || {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(W, H, 1.0, ColorScheme::Light)),
            base_url: Some(base_url),
            net_provider: Some(Arc::new(LocalNet)),
            font_ctx: Some(font_ctx),
            style_threading: StyleThreading::Sequential,
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(&html, config).into_inner();
        doc.handle_messages();
        doc
    });
    drop(html);
    alloc::in_phase(Cat::Style, || doc.resolve_stylist(0.0));
    alloc::in_phase(Cat::Layout, || {
        doc.resolve(0.0);
        doc.resolve(0.0);
    });
    doc
}

#[derive(Default)]
struct TextStats {
    layouts: usize,
    text_bytes: usize,
    lines: usize,
    glyph_runs: usize,
    glyphs: usize,
}

fn text_stats(doc: &BaseDocument) -> TextStats {
    let mut s = TextStats::default();
    for (_, node) in doc.tree().iter() {
        let Some(t) = node
            .element_data()
            .and_then(|e| e.inline_layout_data.as_ref())
        else {
            continue;
        };
        s.layouts += 1;
        s.text_bytes += t.text.len();
        for line in t.layout.lines() {
            s.lines += 1;
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    s.glyph_runs += 1;
                    s.glyphs += run.glyphs().count();
                }
            }
        }
    }
    s
}

/// Scroll through the whole page a screen at a time, painting each screen in 32px bands
/// with one long-lived renderer (as the engine does), and report the raster heap above
/// the document for vello_cpu's default image cache and for a bounded one.
fn scroll(doc: &mut BaseDocument) {
    use anyrender::ImageRenderer;
    use anyrender_vello_cpu::{ImageCacheConfig, VelloCpuImageRenderer};
    let height = doc
        .tree()
        .iter()
        .filter(|(_, n)| n.is_element())
        .map(|(_, n)| n.absolute_position(0.0, 0.0).y + n.final_layout().size.height)
        .fold(0.0f32, f32::max) as u32;
    for (label, max_bytes) in [("default (64 MB)", None), ("bounded (0)", Some(0))] {
        let base = live();
        alloc::reset_peak();
        let mut r = match max_bytes {
            None => VelloCpuImageRenderer::new(W, 32),
            Some(max_bytes) => VelloCpuImageRenderer::with_image_cache_config(
                W,
                32,
                ImageCacheConfig {
                    max_bytes,
                    ..Default::default()
                },
            ),
        };
        let mut buf = vec![0u8; (W * 32 * 4) as usize];
        let mut worst = 0;
        for top in (0..height).step_by(H as usize) {
            for y in (0..H).step_by(32) {
                doc.set_viewport_scroll(blitz_dom::Point {
                    x: 0.0,
                    y: f64::from(top + y),
                });
                r.reset();
                r.render(
                    |scene| blitz_paint::paint_scene(scene, doc, 1.0, W, 32, 0, 0),
                    &mut buf,
                );
            }
            worst = worst.max(live() - base);
        }
        drop(r);
        println!(
            "scroll {label}: {} screens, raster peak above document {} MB, live after a screen at most {} MB",
            height.div_ceil(H),
            mb(alloc::snapshot().peak - base),
            mb(worst)
        );
    }
    doc.set_viewport_scroll(blitz_dom::Point { x: 0.0, y: 0.0 });
}

pub fn run(args: &[String]) {
    let page = PathBuf::from(args.first().expect("page"));
    alloc::reset_peak();
    let base = alloc::snapshot();
    let mut doc = load_phased(&page);
    let loaded = alloc::snapshot();
    alloc::in_phase(Cat::Raster, || {
        for y in (0..H).step_by(32) {
            drop(engine::render(&mut doc, Raster::VelloCpu, W, 32, y));
        }
    });
    let end = alloc::snapshot();
    if args.iter().any(|a| a == "--scroll") {
        scroll(&mut doc);
    }
    let nodes = doc.tree().len();
    let ts = text_stats(&doc);

    println!(
        "# {} (wasm32: {})",
        page_name(&page),
        cfg!(target_pointer_width = "32")
    );
    println!(
        "nodes={nodes} text_layouts={} text_bytes={} lines={} glyph_runs={} glyphs={}",
        ts.layouts, ts.text_bytes, ts.lines, ts.glyph_runs, ts.glyphs
    );
    println!(
        "peak={} MB, live after load={} MB, blocks at peak={}",
        mb(end.peak - base.total),
        mb(loaded.total - base.total),
        end.blocks_at_peak
    );
    println!("| phase | at peak MB | live after load MB |");
    println!("|---|---|---|");
    for c in CATS {
        let i = c as usize;
        println!(
            "| {} | {} | {} |",
            c.name(),
            mb(end.at_peak[i] - base.live[i]),
            mb(loaded.live[i] - base.live[i])
        );
    }

    // Retained, by owner. Each step takes one kind of data out of every node.
    let mut rows: Vec<(&str, isize)> = Vec::new();
    let all = ids(&doc);
    let retained = live() - base.total;

    // Parley: the clone of each layout has exact-capacity buffers, so original minus
    // clone is spare capacity a `shrink_to_fit` would return.
    let mut texts: Vec<Box<TextLayout>> = Vec::new();
    let parley = freed(|| {
        for &id in &all {
            if let Some(e) = doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                texts.extend(e.inline_layout_data.take());
            }
        }
        let text: usize = texts.iter().map(|t| t.text.capacity()).sum();
        let before = live();
        let clones: Vec<_> = texts.iter().map(|t| t.layout.clone()).collect();
        let exact = live() - before;
        drop(clones);
        drop(std::mem::take(&mut texts));
        println!("parley: text String capacity={text} exact-size layout clones={exact}");
    });
    rows.push((
        "Parley inline layouts (TextLayout: text, styles, shaped runs, lines)",
        parley,
    ));

    rows.push((
        "list markers (list_item_data)",
        freed(|| {
            for &id in &all {
                if let Some(e) = doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                    e.list_item_data = None;
                }
            }
        }),
    ));
    rows.push((
        "Taffy (per-box LayoutData: cache, layouts)",
        freed(|| {
            for &id in &all {
                if let Some(e) = doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                    e.layout_data = None;
                }
            }
        }),
    ));
    rows.push((
        "image references on nodes (pixels stay in Blitz's image cache: see the images phase)",
        freed(|| {
            for &id in &all {
                if let Some(e) = doc.get_node_mut(id).and_then(|n| n.element_data_mut()) {
                    if matches!(e.special_data, SpecialElementData::Image(_)) {
                        e.special_data = SpecialElementData::None;
                    }
                    e.background_images = Default::default();
                }
            }
        }),
    ));
    rows.push((
        "box tree (layout/paint children, stacking contexts)",
        freed(|| {
            for &id in &all {
                if let Some(n) = doc.get_node_mut(id) {
                    *n.layout_children.borrow_mut() = None;
                    *n.paint_children.borrow_mut() = None;
                    n.stacking_context = None;
                    *n.sc_contribution_cache.borrow_mut() = Default::default();
                }
            }
        }),
    ));
    rows.push((
        "Stylo per-element data (styles not shared with other elements)",
        freed(|| {
            for &id in &all {
                if let Some(n) = doc.get_node_mut(id) {
                    match &mut n.data {
                        blitz_dom::NodeData::Element(e)
                        | blitz_dom::NodeData::AnonymousBlock(e) => {
                            *e.stylo_element_data = None;
                        }
                        blitz_dom::NodeData::Document(d) => *d.stylo_element_data = None,
                        _ => {}
                    }
                }
            }
        }),
    ));
    let node_size = std::mem::size_of::<blitz_dom::Node>();
    let element_size = std::mem::size_of::<blitz_dom::ElementData>();
    rows.push((
        "rest of the document (DOM, stylist, rule tree, stylesheets, image cache, contexts)",
        freed(|| drop(doc)),
    ));
    println!(
        "size_of Node={node_size} ElementData={element_size} TextLayout={}",
        std::mem::size_of::<TextLayout>()
    );
    println!("| retained owner | MB | share |");
    println!("|---|---|---|");
    for (name, b) in &rows {
        println!(
            "| {name} | {} | {:.0} % |",
            mb(*b),
            100.0 * *b as f64 / retained as f64
        );
    }
    let counted: isize = rows.iter().map(|r| r.1).sum();
    println!(
        "| not freed (globals, caches) | {} | |",
        mb(retained - counted)
    );
    println!("| total retained after render | {} | |", mb(retained));
}
