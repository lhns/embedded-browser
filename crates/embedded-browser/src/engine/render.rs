//! Raster: the strip bands, the fixed overlay and the RGBA to RGB565 conversion.

use std::time::Instant;

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, NodeId};

use super::damage::visual_rect;
use super::{Engine, PageRect};
use crate::phase::{Phase, timed};
use crate::strips::Strips;
use crate::{Config, DamageRects, Rect};

impl Engine {
    /// Rasterize one missing band of the cache window: a visible one first, then the
    /// nearest, ahead of the scroll direction before behind. One band per tick keeps a
    /// tick short. A tick in which the finger moved the page is a drag frame that only
    /// blits: it rasterizes a band only if the last one fitted the scroll budget. A fling
    /// keeps one band per tick, or a long flick would leave the whole screen to the first
    /// render at rest.
    pub(super) fn prefetch(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        let at = doc.viewport_scroll().y;
        let dragging = self.touch.as_ref().is_some_and(|t| t.dragged);
        let moved = std::mem::replace(&mut self.prefetch_scroll, at) != at && dragging;
        if self.dirty || self.full || doc.has_pending_critical_resources() {
            return;
        }
        if moved && self.band_us > u64::from(self.config.scroll_raster_budget_us) {
            return;
        }
        let scroll = scroll_row_of(&self.config, doc);
        let (lo, hi) = window(&self.config, scroll);
        let (vlo, vhi) = visible(&self.config, scroll);
        self.strips.retain_window(lo, hi);
        let bh = u32::from(self.config.band_height.max(1));
        let content = content_height(doc).ceil() as u32;
        let limit = hi.min(content.div_ceil(bh).max(vhi));
        let down = self.scroll_dir > 0.0;
        let next = (lo..limit)
            .filter(|b| !self.strips.contains(*b))
            .min_by_key(|&b| {
                let dist = if b < vlo {
                    vlo - b
                } else if b >= vhi {
                    b - vhi + 1
                } else {
                    0
                };
                (dist > 0, (b < vlo) == down, dist)
            });
        let Some(band) = next else { return };
        let fixed = fixed_boxes(doc);
        let r = PRect {
            x: 0,
            y: band * bh,
            w: self.config.width,
            h: bh as u16,
        };
        let t = Instant::now();
        raster(
            doc,
            &mut self.renderer,
            &mut self.rgba,
            &mut self.px,
            &fixed,
            r,
        );
        self.band_us = t.elapsed().as_micros() as u64;
        self.strips.insert(band, &self.px);
        if (vlo..vhi).contains(&band) {
            self.ready.push(band);
        }
    }

    /// Bring the screen up to date, writing only what changed to `sink` as screen
    /// rects with their RGB565 pixels (row-major, `rect.width` per row).
    ///
    /// - Damage re-rasters the damaged part of each cached band and writes that.
    /// - A scroll (or a full redraw) writes the whole screen, copied from the strips.
    ///   Strips that are not ready show the background while scrolling, and are
    ///   rasterized here when the page is at rest.
    /// - Fixed boxes are painted last, over whatever was written.
    pub fn render<E>(
        &mut self,
        mut sink: impl FnMut(Rect, &[u16]) -> Result<(), E>,
    ) -> Result<DamageRects, E> {
        let mut out = DamageRects::default();
        let scrolling = self.scrolling();
        let held = self.cut.as_ref().is_some_and(|c| !c.styled);
        let Some(doc) = self.doc.as_mut() else {
            return Ok(out);
        };
        if doc.has_pending_critical_resources() || held {
            return Ok(out);
        }
        let (w, h) = (
            usize::from(self.config.width),
            usize::from(self.config.height),
        );
        let bh = usize::from(self.config.band_height.max(1));
        let scroll = scroll_row_of(&self.config, doc);
        let full_out = self.full || scroll != self.shown_scroll;
        if self.full {
            self.strips.clear();
            self.damage.clear();
        }
        let (lo, hi) = window(&self.config, scroll);
        let (vlo, vhi) = visible(&self.config, scroll);
        self.strips.retain_window(lo, hi);
        let fixed = fixed_boxes(doc);
        let regions = std::mem::take(&mut self.damage);
        let fixed_dirty = std::mem::take(&mut self.fixed_dirty);
        let ready = std::mem::take(&mut self.ready);

        // Screen rows of band `b`: (first row in the band, one past the last, screen y).
        let rows = |b: u32| -> Option<(usize, usize, usize)> {
            let top = b as i64 * bh as i64;
            let (a, z) = (top.max(scroll), (top + bh as i64).min(scroll + h as i64));
            (z > a).then(|| {
                (
                    (a - top) as usize,
                    (z - top) as usize,
                    (a - scroll) as usize,
                )
            })
        };

        let result: Result<(), E> = (|| {
            // 1. Damage: re-raster inside the cached bands.
            if !regions.is_empty() {
                for b in lo..hi {
                    let top = b as usize * bh;
                    let Some(r) = band_span(&regions, top, top + bh, self.config.width) else {
                        continue;
                    };
                    if !self.strips.contains(b) {
                        continue;
                    }
                    if !(vlo..vhi).contains(&b) {
                        self.strips.remove(b);
                        continue;
                    }
                    raster(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        &mut self.px,
                        &fixed,
                        r,
                    );
                    let strip = self.strips.get_mut(b).expect("cached");
                    let (rx, rw) = (usize::from(r.x), usize::from(r.w));
                    for (i, src) in self.px.chunks_exact(rw).enumerate() {
                        let row = r.y as usize - top + i;
                        strip[row * w + rx..row * w + rx + rw].copy_from_slice(src);
                    }
                    if !full_out {
                        // Visible rows of the rect only.
                        let (y0, y1) = (r.y as i64, r.y as i64 + i64::from(r.h));
                        let (a, z) = (y0.max(scroll), y1.min(scroll + h as i64));
                        if z > a {
                            let rect = Rect {
                                x: r.x,
                                y: (a - scroll) as u16,
                                width: r.w,
                                height: (z - a) as u16,
                            };
                            let px = &self.px[(a - y0) as usize * rw..(z - y0) as usize * rw];
                            sink(rect, px)?;
                            out.push(rect);
                        }
                    }
                }
            }
            // 2. Visible bands that are missing: rasterize them now unless the page is
            //    being scrolled, in which case `tick` fills them one at a time.
            if !scrolling {
                for b in vlo..vhi {
                    if self.strips.contains(b) {
                        continue;
                    }
                    let r = PRect {
                        x: 0,
                        y: b * bh as u32,
                        w: self.config.width,
                        h: bh as u16,
                    };
                    let t = Instant::now();
                    raster(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        &mut self.px,
                        &fixed,
                        r,
                    );
                    self.band_us = t.elapsed().as_micros() as u64;
                    self.strips.insert(b, &self.px);
                    if !full_out && let Some((r0, r1, y)) = rows(b) {
                        let rect = Rect {
                            x: 0,
                            y: y as u16,
                            width: self.config.width,
                            height: (r1 - r0) as u16,
                        };
                        sink(rect, &self.px[r0 * w..r1 * w])?;
                        out.push(rect);
                    }
                }
            }
            // 3. Bands that tick finished while scrolling.
            if !full_out {
                for b in ready {
                    if let (Some(strip), Some((r0, r1, y))) = (self.strips.get(b), rows(b)) {
                        let rect = Rect {
                            x: 0,
                            y: y as u16,
                            width: self.config.width,
                            height: (r1 - r0) as u16,
                        };
                        sink(rect, &strip[r0 * w..r1 * w])?;
                        out.push(rect);
                    }
                }
            }
            // 4. The whole screen from the strips.
            if full_out {
                for b in vlo..vhi {
                    let Some((r0, r1, y)) = rows(b) else { continue };
                    let rect = Rect {
                        x: 0,
                        y: y as u16,
                        width: self.config.width,
                        height: (r1 - r0) as u16,
                    };
                    match self.strips.get(b) {
                        Some(strip) => sink(rect, &strip[r0 * w..r1 * w])?,
                        None => {
                            self.px.clear();
                            self.px.resize((r1 - r0) * w, BACKGROUND);
                            sink(rect, &self.px)?;
                        }
                    }
                    out.push(rect);
                }
            }
            // 5. Fixed boxes, painted in screen space over the strips. When they changed
            //    (shrunk, moved, removed), what they covered comes back from the strips.
            let rects = fixed_rects(doc, &fixed, self.config.width, self.config.height);
            let changed = rects != self.fixed_prev;
            if full_out || fixed_dirty || changed || (!rects.is_empty() && !out.is_empty()) {
                if !full_out {
                    for old in std::mem::take(&mut self.fixed_prev) {
                        gather(&self.strips, scroll, old, (w, bh), &mut self.px);
                        sink(old, &self.px)?;
                        out.push(old);
                    }
                }
                for &rect in &rects {
                    let (x, y) = (f64::from(rect.x), f64::from(rect.y));
                    let at = blitz_dom::Point {
                        x,
                        y: scroll as f64 + y,
                    };
                    raster_at(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        &mut self.px,
                        &fixed,
                        (-(rect.x as f32), -(rect.y as f32)),
                        at,
                        (u32::from(rect.x), u32::from(rect.y)),
                        (rect.width, rect.height),
                    );
                    sink(rect, &self.px)?;
                    out.push(rect);
                }
            }
            self.fixed_prev = rects;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.full = false;
                self.shown_scroll = scroll;
                Ok(out)
            }
            Err(e) => {
                // The target is now partly stale; redraw everything next time.
                self.full = true;
                Err(e)
            }
        }
    }

    /// Bytes held by the strip cache.
    pub fn cache_bytes(&self) -> usize {
        self.strips.allocated_bytes()
    }

    #[cfg(any(test, feature = "bench"))]
    pub fn cached_bands(&self) -> usize {
        self.strips.len()
    }

    /// A full-screen paint at the current scroll in one canvas, which Blitz gets right
    /// for fixed boxes; the reference for the strip composite.
    #[cfg(test)]
    pub fn reference_frame(&mut self) -> Vec<u16> {
        let doc = self.doc.as_mut().expect("document");
        let scroll = doc.viewport_scroll();
        let scroll = blitz_dom::Point {
            x: scroll.x,
            y: scroll.y.round(),
        };
        let (w, h) = (self.config.width, self.config.height);
        raster_at(
            doc,
            &mut self.renderer,
            &mut self.rgba,
            &mut self.px,
            &[],
            (0.0, 0.0),
            scroll,
            (0, scroll.y as u32),
            (w, h),
        );
        let mut frame = self.px.clone();
        // Fixed boxes are dithered in screen coordinates (they do not move with the page),
        // as their overlays are: take their rects from a second paint keyed that way.
        let fixed = fixed_boxes(doc);
        let rects = fixed_rects(doc, &fixed, w, h);
        if !rects.is_empty() {
            raster_at(
                doc,
                &mut self.renderer,
                &mut self.rgba,
                &mut self.px,
                &[],
                (0.0, 0.0),
                scroll,
                (0, 0),
                (w, h),
            );
            for r in rects {
                for y in usize::from(r.y)..usize::from(r.y) + usize::from(r.height) {
                    let i = y * usize::from(w) + usize::from(r.x);
                    let n = usize::from(r.width);
                    frame[i..i + n].copy_from_slice(&self.px[i..i + n]);
                }
            }
        }
        frame
    }
}

/// The bands of the cache window around `scroll`: one screen above to one below.
pub(super) fn window(config: &Config, scroll: i64) -> (u32, u32) {
    let (h, bh) = (
        i64::from(config.height),
        i64::from(config.band_height.max(1)),
    );
    let m = i64::from(config.strip_margin);
    let lo = (scroll - m).max(0) / bh;
    let hi = (scroll + h + m + bh - 1) / bh;
    (lo as u32, hi as u32)
}

/// The bands that intersect the screen.
pub(super) fn visible(config: &Config, scroll: i64) -> (u32, u32) {
    let (h, bh) = (
        i64::from(config.height),
        i64::from(config.band_height.max(1)),
    );
    ((scroll / bh) as u32, ((scroll + h + bh - 1) / bh) as u32)
}

/// A rectangle in page pixels. `y` can pass `u16::MAX` on a long page.
#[derive(Clone, Copy, Debug)]
struct PRect {
    x: u16,
    y: u32,
    w: u16,
    h: u16,
}

/// What a band shows where the strip is not ready: white, as rasters composite over white.
const BACKGROUND: u16 = 0xffff;

/// The part of band `y0..y1` (page rows) covered by `regions`: one rect spanning the
/// union of their x ranges, clipped to the band and the page width.
fn band_span(regions: &[PageRect], y0: usize, y1: usize, width: u16) -> Option<PRect> {
    let (fy0, fy1) = (y0 as f32, y1 as f32);
    let mut span: Option<(f32, f32, f32, f32)> = None;
    for r in regions {
        if r.y1 <= fy0 || r.y0 >= fy1 || r.x1 <= 0.0 || r.x0 >= f32::from(width) {
            continue;
        }
        let s = (r.x0.max(0.0), r.y0.max(fy0), r.x1, r.y1.min(fy1));
        span = Some(match span {
            None => s,
            Some(a) => (a.0.min(s.0), a.1.min(s.1), a.2.max(s.2), a.3.max(s.3)),
        });
    }
    let (x0, sy0, x1, sy1) = span?;
    let x0 = x0.floor() as u16;
    let x1 = (x1.ceil() as u16).min(width);
    let sy0 = sy0.floor() as u32;
    let sy1 = (sy1.ceil() as u32).min(y1 as u32);
    (x1 > x0 && sy1 > sy0).then_some(PRect {
        x: x0,
        y: sy0,
        w: x1 - x0,
        h: (sy1 - sy0) as u16,
    })
}

/// Paint page rect `r` into `px` as RGB565, composited over white, with the fixed boxes
/// moved out of the scene (they are painted in screen space, see the module docs).
fn raster(
    doc: &mut BaseDocument,
    renderer: &mut Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: &mut Vec<u8>,
    px: &mut Vec<u16>,
    fixed: &[NodeId],
    r: PRect,
) {
    #[cfg(test)]
    RASTERS.with(|c| c.set(c.get() + 1));
    let base = doc.viewport_scroll();
    let at = blitz_dom::Point {
        x: base.x + f64::from(r.x),
        y: f64::from(r.y),
    };
    raster_at(
        doc,
        renderer,
        rgba,
        px,
        fixed,
        (0.0, HIDDEN),
        at,
        (u32::from(r.x), r.y),
        (r.w, r.h),
    );
}

// Strip rasters on this thread (not fixed overlays), for tests of the cache.
#[cfg(test)]
thread_local! {
    pub(crate) static RASTERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where fixed boxes go to be culled.
const HIDDEN: f32 = -1.0e6;

/// Paint a `size` canvas with the viewport scrolled to `scroll`, after moving the fixed
/// boxes by `shift`. A fixed box lands at its layout position in the canvas whatever the
/// scroll is, so shifting it by minus the canvas origin puts it right.
#[allow(clippy::too_many_arguments)]
fn raster_at(
    doc: &mut BaseDocument,
    renderer: &mut Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: &mut Vec<u8>,
    px: &mut Vec<u16>,
    fixed: &[NodeId],
    shift: (f32, f32),
    scroll: blitz_dom::Point<f64>,
    dither: (u32, u32),
    (w, h): (u16, u16),
) {
    let saved_scroll = doc.viewport_scroll();
    let saved: Vec<(NodeId, f32, f32)> = fixed
        .iter()
        .filter_map(|&id| {
            let layout = doc.get_node_mut(id)?.final_layout_mut();
            let (x, y) = (layout.location.x, layout.location.y);
            layout.location.x = x + shift.0;
            layout.location.y = y + shift.1;
            Some((id, x, y))
        })
        .collect();
    doc.set_viewport_scroll(scroll);
    // One renderer for every canvas size: resizing keeps its glyph outline and hinting caches,
    // which a new renderer would rebuild (a damage rect or fixed box has its own size).
    let renderer = match renderer {
        Some((rw, rh, rend)) => {
            if (*rw, *rh) != (w, h) {
                ImageRenderer::resize(rend, w.into(), h.into());
                (*rw, *rh) = (w, h);
            }
            rend
        }
        slot => &mut slot.insert((w, h, new_renderer(w, h))).2,
    };
    ImageRenderer::reset(renderer);
    let n = usize::from(w) * usize::from(h);
    // vello_cpu clears or packs every byte of the canvas, so the old contents need no clear.
    rgba.resize(n * 4, 0);
    timed(Phase::Fine, || {
        renderer.render(
            |scene| {
                timed(Phase::Scene, || {
                    blitz_paint::paint_scene(scene, doc, 1.0, w.into(), h.into(), 0, 0)
                })
            },
            rgba,
        )
    });
    timed(Phase::Convert, || {
        px.clear();
        for (row, line) in rgba.chunks_exact(usize::from(w) * 4).enumerate() {
            convert_row(line, dither.0, dither.1.wrapping_add(row as u32), px);
        }
    });
    for (id, x, y) in saved {
        if let Some(node) = doc.get_node_mut(id) {
            let layout = node.final_layout_mut();
            layout.location.x = x;
            layout.location.y = y;
        }
    }
    doc.set_viewport_scroll(saved_scroll);
}

/// The page height in pixels.
pub(super) fn content_height(doc: &BaseDocument) -> f32 {
    doc.try_root_element().map_or(0.0, |root| {
        root.final_layout().size.height.max(root.scroll_height())
    })
}

pub(super) fn scroll_row_of(config: &Config, doc: &BaseDocument) -> i64 {
    let max = (content_height(doc) - f32::from(config.height)).max(0.0);
    doc.viewport_scroll().y.clamp(0.0, f64::from(max)).round() as i64
}

/// The fixed boxes that cancel the viewport scroll: those Blitz paints from the root.
pub(super) fn fixed_boxes(doc: &BaseDocument) -> Vec<NodeId> {
    let Some(root) = doc.try_root_element() else {
        return Vec::new();
    };
    let children = root.paint_children.borrow();
    let Some(children) = children.as_ref() else {
        return Vec::new();
    };
    children
        .iter()
        .copied()
        .filter(|&id| {
            doc.get_node(id)
                .is_some_and(|n| n.taffy_position() == taffy::Position::Fixed)
        })
        .collect()
}

/// Whether `id` is a fixed box or inside one.
pub(super) fn in_fixed(doc: &BaseDocument, fixed: &[NodeId], mut id: NodeId) -> bool {
    if fixed.is_empty() {
        return false;
    }
    loop {
        if fixed.contains(&id) {
            return true;
        }
        match doc.get_node(id).and_then(|n| n.parent) {
            Some(p) => id = p,
            None => return false,
        }
    }
}

/// Copy screen `rect` from the strips into `px` (background where a strip is missing).
fn gather(strips: &Strips, scroll: i64, rect: Rect, (w, bh): (usize, usize), px: &mut Vec<u16>) {
    let (rw, rh, rx) = (
        usize::from(rect.width),
        usize::from(rect.height),
        usize::from(rect.x),
    );
    px.clear();
    px.resize(rw * rh, BACKGROUND);
    for row in 0..rh {
        let page = scroll + i64::from(rect.y) + row as i64;
        let (band, in_band) = ((page / bh as i64) as u32, (page % bh as i64) as usize);
        if let Some(strip) = strips.get(band) {
            let at = in_band * w + rx;
            px[row * rw..(row + 1) * rw].copy_from_slice(&strip[at..at + rw]);
        }
    }
}

/// Screen rects of the fixed boxes, clipped to the screen.
pub(super) fn fixed_rects(
    doc: &BaseDocument,
    fixed: &[NodeId],
    width: u16,
    height: u16,
) -> Vec<Rect> {
    fixed
        .iter()
        .filter_map(|&id| {
            let r = visual_rect(doc.get_node(id)?);
            let x0 = r.x0.max(0.0).floor();
            let y0 = r.y0.max(0.0).floor();
            let x1 = r.x1.min(f32::from(width)).ceil();
            let y1 = r.y1.min(f32::from(height)).ceil();
            (x1 > x0 && y1 > y0).then_some(Rect {
                x: x0 as u16,
                y: y0 as u16,
                width: (x1 - x0) as u16,
                height: (y1 - y0) as u16,
            })
        })
        .collect()
}

/// vello_cpu keeps a premultiplied copy of every image it draws, by default up to 64 MB
/// for 64 frames (each band is a frame). With no byte budget it keeps only the images the
/// last band used; others are converted again when next drawn (docs/m1/heap.md).
pub(crate) fn new_renderer(w: u16, h: u16) -> VelloCpuImageRenderer {
    let cache = anyrender_vello_cpu::ImageCacheConfig {
        max_bytes: 0,
        ..Default::default()
    };
    VelloCpuImageRenderer::with_image_cache_config(w.into(), h.into(), cache)
}

/// 4x4 Bayer matrix. The threshold depends on the page position of a pixel only, so a strip,
/// a damage rect and a blit of the same page point agree.
pub(crate) const BAYER: [[u32; 4]; 4] =
    [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// RGB888 to RGB565 with ordered dithering: threshold `t` (0..16) shifts the rounding point
/// of each channel. 0 and 255 stay exact (white is `0xFFFF`, the not-ready background).
pub(crate) fn to_rgb565(r: u32, g: u32, b: u32, t: u32) -> u16 {
    let offset = (2 * t + 1) * 255 / 32;
    let q = |c: u32, max: u32| (c.min(255) * max + offset) / 255;
    ((q(r, 31) << 11) | (q(g, 63) << 5) | q(b, 31)) as u16
}

/// [`to_rgb565`]'s channel levels per threshold: `[t][c]` for 5 and 6 bits (8 KB of flash).
static LEVELS5: [[u8; 256]; 16] = levels(31);

static LEVELS6: [[u8; 256]; 16] = levels(63);

const fn levels(max: u32) -> [[u8; 256]; 16] {
    let mut out = [[0; 256]; 16];
    let mut t = 0;
    while t < 16 {
        let offset = (2 * t as u32 + 1) * 255 / 32;
        let mut c = 0;
        while c < 256 {
            out[t][c] = ((c as u32 * max + offset) / 255) as u8;
            c += 1;
        }
        t += 1;
    }
    out
}

/// One row of premultiplied RGBA over an opaque white canvas, as dithered RGB565 appended to
/// `out`: [`to_rgb565`] with the [`BAYER`] threshold of page point `(x0 + col, y)`, by table.
pub(crate) fn convert_row(line: &[u8], x0: u32, y: u32, out: &mut Vec<u16>) {
    let row = BAYER[(y & 3) as usize];
    // The thresholds repeat every 4 columns: one pair of tables per column of a group.
    let tables: [(&[u8; 256], &[u8; 256]); 4] = std::array::from_fn(|k| {
        let t = row[(x0 as usize + k) & 3] as usize;
        (&LEVELS5[t], &LEVELS6[t])
    });
    out.extend(
        line.chunks_exact(4)
            .enumerate()
            .map(|(col, p)| pixel(p, tables[col & 3])),
    );
}

#[inline]
pub(super) fn pixel(p: &[u8], (l5, l6): (&[u8; 256], &[u8; 256])) -> u16 {
    if p[3] == 0 {
        // Transparent: white, exact at every threshold.
        return 0xffff;
    }
    let a = 255 - p[3];
    // `c <= alpha` in premultiplied RGBA, so `c + 255 - alpha` stays within a byte; saturating
    // is `to_rgb565`'s clamp otherwise.
    let c = |v: u8| usize::from(v.saturating_add(a));
    (u16::from(l5[c(p[0])]) << 11) | (u16::from(l6[c(p[1])]) << 5) | u16::from(l5[c(p[2])])
}
