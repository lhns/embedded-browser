//! Raster: the strip bands and the fixed overlay, converted to the panel's pixel format
//! ([`PanelPixel`]).

use std::time::Instant;

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, NodeId};

use super::damage::visual_rect;
use super::{Engine, PageRect};
use crate::net::EngineNet;
use crate::phase::{Phase, timed};
use crate::pixel::PanelPixel;
use crate::script::{LogLevel, LogLine};
use crate::strips::{NoMem, Strips, grow};
use crate::{Config, DamageRects, FrameKind, Rect};

/// The raster state that depends on the pixel format, owned by `Browser`: the strip cache and
/// the buffer a raster converts into.
pub(crate) struct Raster<P: PanelPixel> {
    strips: Strips<P::Px>,
    px: Vec<P::Px>,
}

impl<P: PanelPixel> Raster<P> {
    pub fn new(config: &Config) -> Self {
        Self {
            strips: Strips::new(
                usize::from(config.width),
                usize::from(config.band_height.max(1)),
            ),
            px: Vec::new(),
        }
    }

    /// Bytes held by the strip cache.
    pub fn cache_bytes(&self) -> usize {
        self.strips.allocated_bytes()
    }

    /// Bytes of one strip: the largest block a render allocates for the cache.
    pub fn strip_bytes(&self) -> usize {
        self.strips.band_bytes()
    }

    /// Drop every cached strip and give their buffers back to the heap: they refill as the
    /// page is painted.
    pub fn clear_cache(&mut self) {
        self.strips.release();
    }

    /// Forget the converted-pixel buffer, as a heap that took it back (tests of allocation
    /// failure).
    #[cfg(test)]
    pub fn drop_buffers(&mut self) {
        self.px = Vec::new();
    }

    /// Room for a raster of a `w` x `h` canvas (at least a band: a small rect would otherwise
    /// grow the buffers in steps): the RGBA canvas, the converted pixels and, as `slot` asks, a
    /// strip buffer. Visible strips are never freed: that would blank the screen.
    /// - A strip buffer that cannot be had evicts the bands outside `vis` (and the pool) and
    ///   tries once more; nothing else is touched.
    /// - A canvas that cannot be had also drops the scratch buffers and tries once more; only
    ///   as the last resort the renderer goes too (it holds a canvas-sized pixmap).
    /// - A renderer that is gone is made again here, after a block of the canvas size was
    ///   found: its own allocations are not fallible.
    ///
    /// Returns whether a strip buffer is reserved; `Slot::Required` fails without one.
    fn room(
        &mut self,
        rgba: &mut Vec<u8>,
        renderer: &mut Option<(u16, u16, VelloCpuImageRenderer)>,
        (w, h): (u16, u16),
        vis: (u32, u32),
        slot: Slot,
    ) -> Result<bool, NoMem> {
        let n = (usize::from(w) * usize::from(h)).max(self.strips.band_px());
        let canvas = |pix: &mut Self, rgba: &mut Vec<u8>| {
            grow(rgba, n * 4)?;
            grow(&mut pix.px, n)
        };
        if canvas(self, rgba).is_err() {
            self.evict_off_screen(vis);
            self.px = Vec::new();
            *rgba = Vec::new();
            if canvas(self, rgba).is_err() {
                // Nothing else to free but the renderer's pixmap: tried only now, and given
                // back if it does not help. A renderer that is already gone is not a loss.
                let held = renderer.take();
                if canvas(self, rgba).is_err() {
                    *renderer = held;
                    return Err(NoMem);
                }
            }
        }
        if renderer.is_none() {
            let mut probe: Vec<u8> = Vec::new();
            grow(&mut probe, n * 4)?;
            drop(probe);
            *renderer = Some((w, h, new_renderer(w, h)));
        }
        if slot == Slot::No {
            return Ok(false);
        }
        let mut got = self.strips.prepare().is_ok();
        if !got {
            self.evict_off_screen(vis);
            got = self.strips.prepare().is_ok();
        }
        if slot == Slot::Required && !got {
            return Err(NoMem);
        }
        Ok(got)
    }

    /// Free the bands outside `vis` and the buffers waiting in the pool.
    fn evict_off_screen(&mut self, vis: (u32, u32)) {
        self.strips.retain_window(vis.0, vis.1);
        self.strips.drop_pool();
    }

    #[cfg(any(test, feature = "bench"))]
    pub fn cached_bands(&self) -> usize {
        self.strips.len()
    }
}

/// Whether a raster reserves a strip buffer for the band it paints.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// Not a band (damage inside a cached band, a fixed box).
    No,
    /// Paint the band even if it cannot be cached.
    Allowed,
    /// Do not paint a band that cannot be cached.
    Required,
}

/// Page rect of band `b`.
fn band_rect(width: u16, bh: usize, b: u32) -> PageRect {
    PageRect {
        x0: 0.0,
        y0: (b as usize * bh) as f32,
        x1: f32::from(width),
        y1: ((b as usize + 1) * bh) as f32,
    }
}

/// Why [`gather`] left the screen alone.
#[derive(Debug, PartialEq)]
enum Gather {
    NoMem,
    Missing,
}

/// A band that could not be allocated is skipped: one line per page.
fn note_skipped(logs: &mut Vec<LogLine>, logged: &mut bool) {
    if !std::mem::replace(logged, true) {
        logs.push(LogLine::new(
            LogLevel::Warn,
            "paint allocation failed after freeing the off-screen strips: the bands are retried after a wait",
        ));
    }
}

/// After a paint allocation failure: ticks to wait before the next try, the failures in a
/// row (the wait doubles up to 64), the bands whose damage waits for the end of the wait
/// and whether the fixed boxes do.
#[derive(Default)]
pub(super) struct PaintWait {
    backoff: u32,
    streak: u32,
    parked_bands: Vec<u32>,
    parked_fixed: bool,
}

impl Engine {
    /// A paint allocation failed for `bands` (and the fixed boxes): their damage waits, and
    /// so does every try, twice as long each time in a row, so a heap that stays short is not
    /// asked at every tick.
    fn park(&mut self, bands: &[u32], fixed: bool) {
        let h = &mut self.measured.paint_wait;
        h.streak = (h.streak + 1).min(6);
        h.backoff = 1 << h.streak;
        for &b in bands {
            if !h.parked_bands.contains(&b) {
                h.parked_bands.push(b);
            }
        }
        h.parked_fixed |= fixed;
    }

    /// The parked damage is due again.
    fn release_parked(&mut self) {
        let bh = usize::from(self.config.band_height.max(1));
        for b in std::mem::take(&mut self.measured.paint_wait.parked_bands) {
            self.damage.push(band_rect(self.config.width, bh, b));
        }
        self.fixed_dirty |= std::mem::take(&mut self.measured.paint_wait.parked_fixed);
    }

    /// End the wait at once: memory was there (a raster went through) or the user is
    /// scrolling and will not wait.
    pub(super) fn cancel_wait(&mut self) {
        self.measured.paint_wait.backoff = 0;
        self.measured.paint_wait.streak = 0;
        self.release_parked();
    }

    /// One tick of the wait; at its end the parked damage is due again.
    pub(super) fn unpark(&mut self) {
        if self.measured.paint_wait.backoff == 0 {
            return;
        }
        self.measured.paint_wait.backoff -= 1;
        if self.measured.paint_wait.backoff == 0 {
            self.release_parked();
        }
    }

    /// Pretend a scroll left a fixed box's old rect over an unfilled strip (tests).
    #[cfg(test)]
    pub fn leave_fixed_rect(&mut self) {
        self.measured.fixed_left = true;
    }

    /// Whether the paint waits for a retry of an allocation.
    pub(super) fn alloc_waiting(&self) -> bool {
        self.measured.paint_wait.backoff > 0
    }

    /// Below PSRAM's block line the strip cache goes first, once an episode: its strips are
    /// the engine's own large blocks and refill themselves, where a cut is lost for the page.
    pub(super) fn evict_for_block<P: PanelPixel>(&mut self, pix: &mut Raster<P>) {
        if self.measured.blocked() && !self.measured.evicted && pix.cache_bytes() > 0 {
            pix.clear_cache();
            self.measured.strips = 0;
            self.measured.evicted = true;
            self.full = true;
        }
    }

    /// Rasterize one missing band of the cache window: a visible one first, then the
    /// nearest, ahead of the scroll direction before behind. One band per tick keeps a
    /// tick short. A tick in which the finger moved the page is a drag frame that only
    /// blits: it rasterizes a band only if the last one fitted the scroll budget. A fling
    /// keeps one band per tick, or a long flick would leave the whole screen to the first
    /// render at rest.
    pub(super) fn prefetch<P: PanelPixel>(&mut self, pix: &mut Raster<P>) {
        let Some(doc) = self.doc.as_mut() else { return };
        let at = doc.viewport_scroll().y;
        let dragging = self.touch.as_ref().is_some_and(|t| t.dragged);
        let moved = std::mem::replace(&mut self.prefetch_scroll, at) != at && dragging;
        if self.dirty
            || self.animating
            || self.full
            || self.measured.paint_wait.backoff > 0
            || doc.has_pending_critical_resources()
        {
            return;
        }
        if moved && self.band_us > u64::from(self.config.scroll_raster_budget_us) {
            return;
        }
        let scroll = scroll_row_of(&self.config, doc);
        let (lo, hi) = window(&self.config, scroll);
        let (vlo, vhi) = visible(&self.config, scroll);
        pix.strips.retain_window(lo, hi);
        let bh = u32::from(self.config.band_height.max(1));
        let content = content_height(doc).ceil() as u32;
        let limit = hi.min(content.div_ceil(bh).max(vhi));
        let down = self.scroll_dir > 0.0;
        let next = (lo..limit)
            .filter(|b| !pix.strips.contains(*b))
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
        let slot = Slot::Required;
        let vis = (vlo, vhi);
        if raster::<P>(
            doc,
            &mut self.renderer,
            &mut self.rgba,
            pix,
            &fixed,
            r,
            vis,
            slot,
        )
        .is_err()
        {
            // Nothing was painted, for want of a block for the band and its strip. A visible
            // band is damage that waits; any band waits for the next try.
            note_skipped(&mut self.logs, &mut self.measured.alloc_logged);
            let visible = (vlo..vhi).contains(&band);
            self.park(&[band][..usize::from(visible)], false);
            return;
        }
        self.cancel_wait();
        self.band_us = t.elapsed().as_micros() as u64;
        pix.strips.insert(band, &pix.px);
        if (vlo..vhi).contains(&band) {
            self.ready.push(band);
        }
    }

    /// Bring the screen up to date, writing only what changed to `sink` as screen
    /// rects with their pixels (row-major, `rect.width` per row).
    ///
    /// - Damage re-rasters the damaged part of each cached band and writes that.
    /// - A scroll (or a full redraw) writes the whole screen, copied from the strips.
    ///   Strips that are not ready show the background while scrolling, and are
    ///   rasterized here when the page is at rest.
    /// - Fixed boxes are painted last, over whatever was written.
    pub(crate) fn render<P: PanelPixel, E>(
        &mut self,
        net: &mut dyn EngineNet,
        pix: &mut Raster<P>,
        sink: impl FnMut(Rect, &[P::Px]) -> Result<(), E>,
    ) -> Result<DamageRects, E> {
        // The paint waits while the page and the paint's own peak do not fit together
        // (docs/adr/0030): nothing is taken, the damage stays and the page is checked again.
        self.measured.strips = pix.cache_bytes();
        self.measured.strip = pix.strip_bytes();
        self.evict_for_block(pix);
        self.sample_held(net);
        if !self.paint_gate() {
            // The gate's reading may be the first to see the block line.
            self.evict_for_block(pix);
            return Ok(DamageRects::default());
        }
        let out = self.render_page(pix, sink);
        self.measured.strips = pix.cache_bytes();
        self.sample_held(net);
        self.painted(out.as_ref().is_ok_and(|d| !d.is_empty()));
        out
    }

    fn render_page<P: PanelPixel, E>(
        &mut self,
        pix: &mut Raster<P>,
        mut sink: impl FnMut(Rect, &[P::Px]) -> Result<(), E>,
    ) -> Result<DamageRects, E> {
        let mut out = DamageRects::default();
        let scrolling = self.scrolling();
        let held = self.cut.as_ref().is_some_and(|c| !c.styled);
        // Each placement of an SVG image records its whole tree in the band's scene: the
        // SVG images one band draws may cost the room left (docs/m1/svg-icons.md).
        #[cfg(feature = "svg")]
        let svg_room = self.decode_room();
        let Some(doc) = self.doc.as_mut() else {
            return Ok(out);
        };
        #[cfg(feature = "svg")]
        doc.set_svg_paint_allowance(Some(svg_room as u64));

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
        out.1 = if self.shown_doc != Some(doc.id()) {
            FrameKind::Navigation
        } else if scroll != self.shown_scroll {
            FrameKind::Flip
        } else {
            FrameKind::Damage
        };
        if self.full {
            pix.strips.clear();
            self.damage.clear();
        }
        let (lo, hi) = window(&self.config, scroll);
        let (vlo, vhi) = visible(&self.config, scroll);
        pix.strips.retain_window(lo, hi);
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

        // Bands that could not be allocated: their damage waits (`park`); bands to draw again
        // at the next frame; whether a raster went through.
        let doc_id = doc.id();
        let mut skipped: Vec<u32> = Vec::new();
        let mut redo: Vec<u32> = Vec::new();
        let mut fixed_failed = false;
        let mut drew = false;
        let vis = (vlo, vhi);
        let mut kept: Vec<Rect> = Vec::new();
        let result: Result<(), E> = (|| {
            // 1. Damage: re-raster inside the cached bands.
            if !regions.is_empty() {
                for b in lo..hi {
                    let top = b as usize * bh;
                    let Some(r) = band_span(&regions, top, top + bh, self.config.width) else {
                        continue;
                    };
                    if !pix.strips.contains(b) {
                        continue;
                    }
                    if !(vlo..vhi).contains(&b) {
                        pix.strips.remove(b);
                        continue;
                    }
                    let drawn = raster::<P>(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        pix,
                        &fixed,
                        r,
                        vis,
                        Slot::No,
                    );
                    if drawn.is_err() {
                        note_skipped(&mut self.logs, &mut self.measured.alloc_logged);
                        skipped.push(b);
                        continue;
                    }
                    drew = true;
                    // Visible strips are never evicted by the retry, so this is a band the
                    // window dropped; the damage is not lost, prefetch draws it whole.
                    let Some(strip) = pix.strips.get_mut(b) else {
                        continue;
                    };
                    let (rx, rw) = (usize::from(r.x), usize::from(r.w));
                    for (i, src) in pix.px.chunks_exact(rw).enumerate() {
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
                            let px = &pix.px[(a - y0) as usize * rw..(z - y0) as usize * rw];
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
                    if pix.strips.contains(b) {
                        continue;
                    }
                    let r = PRect {
                        x: 0,
                        y: b * bh as u32,
                        w: self.config.width,
                        h: bh as u16,
                    };
                    let t = Instant::now();
                    let drawn = raster::<P>(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        pix,
                        &fixed,
                        r,
                        vis,
                        Slot::Allowed,
                    );
                    let Ok(cached) = drawn else {
                        note_skipped(&mut self.logs, &mut self.measured.alloc_logged);
                        skipped.push(b);
                        continue;
                    };
                    drew = true;
                    self.band_us = t.elapsed().as_micros() as u64;
                    if cached {
                        pix.strips.insert(b, &pix.px);
                    } else {
                        // No block for the strip: shown from `px` now (a full frame draws it
                        // at the next frame, as the cache has no copy), cached by a later tick.
                        note_skipped(&mut self.logs, &mut self.measured.alloc_logged);
                        if full_out {
                            redo.push(b);
                        }
                    }
                    if !full_out && let Some((r0, r1, y)) = rows(b) {
                        let rect = Rect {
                            x: 0,
                            y: y as u16,
                            width: self.config.width,
                            height: (r1 - r0) as u16,
                        };
                        sink(rect, &pix.px[r0 * w..r1 * w])?;
                        out.push(rect);
                    }
                }
            }
            // 3. Bands that tick finished while scrolling.
            if !full_out {
                for b in ready {
                    if let (Some(strip), Some((r0, r1, y))) = (pix.strips.get(b), rows(b)) {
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
                    match pix.strips.get(b) {
                        Some(strip) => sink(rect, &strip[r0 * w..r1 * w])?,
                        None => {
                            // A visible band that is missing at rest was skipped or not cached
                            // in this frame (it is pending): the screen keeps what it shows.
                            if !scrolling {
                                continue;
                            }
                            pix.px.clear();
                            if grow(&mut pix.px, (r1 - r0) * w).is_err() {
                                skipped.push(b);
                                continue;
                            }
                            pix.px.resize((r1 - r0) * w, P::WHITE);
                            sink(rect, &pix.px)?;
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
                        match gather::<P>(&pix.strips, scroll, old, (w, bh), &mut pix.px) {
                            Ok(()) => {}
                            Err(why) => {
                                // What it covered comes back from the strips later: when
                                // prefetch has filled them (a strip not there yet while
                                // scrolling; its band is `ready` then, and `kept` makes the
                                // frame redo the rect), or after the wait.
                                kept.push(old);
                                if why == Gather::NoMem || !scrolling {
                                    fixed_failed = true;
                                } else {
                                    self.measured.fixed_left = true;
                                }
                                continue;
                            }
                        }
                        sink(old, &pix.px)?;
                        out.push(old);
                    }
                }
                for &rect in &rects {
                    let size = (rect.width, rect.height);
                    let room = pix.room(&mut self.rgba, &mut self.renderer, size, vis, Slot::No);
                    if room.is_err() {
                        note_skipped(&mut self.logs, &mut self.measured.alloc_logged);
                        fixed_failed = true;
                        continue;
                    }
                    let (x, y) = (f64::from(rect.x), f64::from(rect.y));
                    let at = blitz_dom::Point {
                        x,
                        y: scroll as f64 + y,
                    };
                    raster_at::<P>(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        &mut pix.px,
                        &fixed,
                        (-(rect.x as f32), -(rect.y as f32)),
                        at,
                        (u32::from(rect.x), u32::from(rect.y)),
                        (rect.width, rect.height),
                    );
                    sink(rect, &pix.px)?;
                    out.push(rect);
                }
            }
            self.fixed_prev = rects;
            self.fixed_prev.append(&mut kept);
            Ok(())
        })();
        let nav_missed = out.1 == FrameKind::Navigation && !skipped.is_empty();
        if skipped.is_empty() && !fixed_failed {
            if drew {
                self.cancel_wait();
            }
        } else {
            self.park(&skipped, fixed_failed);
        }
        for b in redo {
            self.damage.push(band_rect(self.config.width, bh, b));
        }
        match result {
            Ok(()) => {
                self.full = false;
                self.shown_scroll = scroll;
                // A navigation that left bands out is still one for the next frame.
                if !nav_missed {
                    self.shown_doc = Some(doc_id);
                }
                Ok(out)
            }
            Err(e) => {
                // The target is now partly stale; redraw everything next time.
                self.full = true;
                Err(e)
            }
        }
    }

    /// A full-screen paint at the current scroll in one canvas, which Blitz gets right
    /// for fixed boxes; the reference for the strip composite.
    #[cfg(test)]
    pub fn reference_frame<P: PanelPixel>(&mut self, pix: &mut Raster<P>) -> Vec<P::Px> {
        let doc = self.doc.as_mut().expect("document");
        let scroll = doc.viewport_scroll();
        let scroll = blitz_dom::Point {
            x: scroll.x,
            y: scroll.y.round(),
        };
        let (w, h) = (self.config.width, self.config.height);
        raster_at::<P>(
            doc,
            &mut self.renderer,
            &mut self.rgba,
            &mut pix.px,
            &[],
            (0.0, 0.0),
            scroll,
            (0, scroll.y as u32),
            (w, h),
        );
        let mut frame = pix.px.clone();
        // Fixed boxes are dithered in screen coordinates (they do not move with the page),
        // as their overlays are: take their rects from a second paint keyed that way.
        let fixed = fixed_boxes(doc);
        let rects = fixed_rects(doc, &fixed, w, h);
        if !rects.is_empty() {
            raster_at::<P>(
                doc,
                &mut self.renderer,
                &mut self.rgba,
                &mut pix.px,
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
                    frame[i..i + n].copy_from_slice(&pix.px[i..i + n]);
                }
            }
        }
        frame
    }
}

/// The bands of the cache window around `scroll`: [`Config::cache_margin`] rows above to as
/// many below.
fn window(config: &Config, scroll: i64) -> (u32, u32) {
    let (h, bh) = (
        i64::from(config.height),
        i64::from(config.band_height.max(1)),
    );
    let m = i64::from(config.cache_margin());
    let lo = (scroll - m).max(0) / bh;
    let hi = (scroll + h + m + bh - 1) / bh;
    (lo as u32, hi as u32)
}

/// The bands that intersect the screen.
fn visible(config: &Config, scroll: i64) -> (u32, u32) {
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

/// Paint page rect `r` into `px` in format `P`, composited over white, with the fixed boxes
/// moved out of the scene (they are painted in screen space, see the module docs). Fails,
/// painting nothing, when the buffers cannot be allocated even with the strip cache evicted.
#[allow(clippy::too_many_arguments)]
fn raster<P: PanelPixel>(
    doc: &mut BaseDocument,
    renderer: &mut Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: &mut Vec<u8>,
    pix: &mut Raster<P>,
    fixed: &[NodeId],
    r: PRect,
    vis: (u32, u32),
    slot: Slot,
) -> Result<bool, NoMem> {
    let cached = pix.room(rgba, renderer, (r.w, r.h), vis, slot)?;
    #[cfg(test)]
    RASTERS.with(|c| c.set(c.get() + 1));
    let base = doc.viewport_scroll();
    let at = blitz_dom::Point {
        x: base.x + f64::from(r.x),
        y: f64::from(r.y),
    };
    raster_at::<P>(
        doc,
        renderer,
        rgba,
        &mut pix.px,
        fixed,
        (0.0, HIDDEN),
        at,
        (u32::from(r.x), r.y),
        (r.w, r.h),
    );
    Ok(cached)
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
fn raster_at<P: PanelPixel>(
    doc: &mut BaseDocument,
    renderer: &mut Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: &mut Vec<u8>,
    px: &mut Vec<P::Px>,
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
            P::convert_row(line, dither.0, dither.1.wrapping_add(row as u32), px);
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
        match crate::dom::composed_parent(doc, id) {
            Some(p) => id = p,
            None => return false,
        }
    }
}

/// Copy screen `rect` from the strips into `px`. Fails, leaving the screen alone, when a strip
/// is missing (blank there would erase real content) or the buffer cannot be allocated.
fn gather<P: PanelPixel>(
    strips: &Strips<P::Px>,
    scroll: i64,
    rect: Rect,
    (w, bh): (usize, usize),
    px: &mut Vec<P::Px>,
) -> Result<(), Gather> {
    let (rw, rh, rx) = (
        usize::from(rect.width),
        usize::from(rect.height),
        usize::from(rect.x),
    );
    px.clear();
    grow(px, rw * rh).map_err(|_| Gather::NoMem)?;
    px.resize(rw * rh, P::WHITE);
    for row in 0..rh {
        let page = scroll + i64::from(rect.y) + row as i64;
        let (band, in_band) = ((page / bh as i64) as u32, (page % bh as i64) as usize);
        let strip = strips.get(band).ok_or(Gather::Missing)?;
        let at = in_band * w + rx;
        px[row * rw..(row + 1) * rw].copy_from_slice(&strip[at..at + rw]);
    }
    Ok(())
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
            let r = visual_rect(doc, doc.get_node(id)?)?;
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

#[cfg(test)]
mod tests {
    use embedded_graphics_core::pixelcolor::Rgb565;

    use super::*;

    /// A fixed box's old rect is not blanked where a strip is missing: the gather fails and
    /// the screen keeps what it shows.
    #[test]
    fn gather_fails_where_a_strip_is_missing() {
        let mut strips = Strips::<u16>::new(8, 4);
        let rect = Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        };
        let mut px = Vec::new();
        let missing = gather::<Rgb565>(&strips, 0, rect, (8, 4), &mut px);
        assert_eq!(missing, Err(Gather::Missing));
        strips.prepare().unwrap();
        strips.insert(0, &[1; 32]);
        strips.prepare().unwrap();
        strips.insert(1, &[2; 32]);
        assert_eq!(gather::<Rgb565>(&strips, 0, rect, (8, 4), &mut px), Ok(()));
        assert_eq!((px[0], px[63]), (1, 2));
    }

    /// A small raster reserves a band's worth at once, not a step per size.
    #[test]
    fn a_small_raster_reserves_a_band() {
        let config = Config::default();
        let mut pix = Raster::<Rgb565>::new(&config);
        let (mut rgba, mut renderer) = (Vec::new(), None);
        let n = usize::from(config.width) * usize::from(config.band_height);
        pix.room(&mut rgba, &mut renderer, (10, 1), (0, 0), Slot::No)
            .unwrap();
        assert!(pix.px.capacity() >= n && rgba.capacity() >= 4 * n);
    }

    /// A strip buffer that cannot be had evicts off-screen bands only: the renderer, the
    /// scratch buffers and the visible strips stay.
    #[test]
    fn a_failed_strip_slot_keeps_the_renderer() {
        let config = Config::default();
        let mut pix = Raster::<Rgb565>::new(&config);
        let (mut rgba, mut renderer) = (Vec::new(), None);
        let size = (config.width, config.band_height);
        pix.room(&mut rgba, &mut renderer, size, (0, 0), Slot::No)
            .unwrap();
        assert!(renderer.is_some());
        let band = usize::from(size.0) * usize::from(size.1) * 2;
        crate::testalloc::fail_sizes(band, 0, 1);
        let got = pix.room(&mut rgba, &mut renderer, size, (0, 0), Slot::Allowed);
        assert_eq!(got.ok(), Some(true), "the retry found a block");
        assert!(renderer.is_some(), "the renderer was kept");
    }
}
