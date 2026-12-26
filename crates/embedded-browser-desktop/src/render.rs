//! Producing pixels: the window pixel format, painting both browsers into the window buffer,
//! the progress bar, presenting, and the `--screenshot` PNG.

use std::num::NonZeroU32;
use std::path::Path;
use std::time::{Duration, Instant};

use embedded_browser::embedded_graphics_core::Pixel;
use embedded_browser::embedded_graphics_core::draw_target::DrawTarget;
use embedded_browser::embedded_graphics_core::geometry::{OriginDimensions, Size};
use embedded_browser::embedded_graphics_core::pixelcolor::{IntoStorage, Rgb565, Rgb888};
use embedded_browser::embedded_graphics_core::primitives::Rectangle;
use embedded_browser::{DamageRects, LoadStatus, PanelPixel};

use crate::options::Options;
use crate::{App, Page, chrome, heap};

/// The page's pixel format as the window wants it: `0x00RRGGBB`.
pub(crate) trait WindowPixel: PanelPixel {
    fn render(page: &mut Page<Self>, fb: &mut [u32], width: usize, height: usize) -> DamageRects;
}

impl WindowPixel for Rgb888 {
    fn render(page: &mut Page<Self>, fb: &mut [u32], width: usize, _: usize) -> DamageRects {
        page.render_raw(fb, width)
    }
}

/// RGB565 (`--rgb565`) is widened as it is written: no buffer of its own.
impl WindowPixel for Rgb565 {
    fn render(page: &mut Page<Self>, fb: &mut [u32], width: usize, height: usize) -> DamageRects {
        let mut target = Widen { fb, width, height };
        match page.render(&mut target) {
            Ok(d) => d,
            Err(e) => match e {},
        }
    }
}

struct Widen<'a> {
    fb: &'a mut [u32],
    width: usize,
    height: usize,
}

fn widen(c: Rgb565) -> u32 {
    let p = c.into_storage();
    let (r, g, b) = (
        u32::from(p >> 11),
        u32::from((p >> 5) & 0x3f),
        u32::from(p & 0x1f),
    );
    (((r << 3) | (r >> 2)) << 16) | (((g << 2) | (g >> 4)) << 8) | ((b << 3) | (b >> 2))
}

impl OriginDimensions for Widen<'_> {
    fn size(&self) -> Size {
        Size::new(self.width as u32, self.height as u32)
    }
}

impl DrawTarget for Widen<'_> {
    type Color = Rgb565;
    type Error = std::convert::Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(
        &mut self,
        pixels: I,
    ) -> Result<(), Self::Error> {
        for Pixel(p, c) in pixels {
            if let (Ok(x), Ok(y)) = (usize::try_from(p.x), usize::try_from(p.y))
                && x < self.width
                && y < self.height
            {
                self.fb[y * self.width + x] = widen(c);
            }
        }
        Ok(())
    }

    fn fill_contiguous<I: IntoIterator<Item = Rgb565>>(
        &mut self,
        area: &Rectangle,
        colors: I,
    ) -> Result<(), Self::Error> {
        let (x0, y0) = (area.top_left.x as usize, area.top_left.y as usize);
        let w = area.size.width as usize;
        let mut it = colors.into_iter();
        for y in y0..y0 + area.size.height as usize {
            let row = &mut self.fb[y * self.width + x0..y * self.width + x0 + w];
            for (px, c) in row.iter_mut().zip(&mut it) {
                *px = widen(c);
            }
        }
        Ok(())
    }
}

impl<P: WindowPixel> App<P> {
    /// Render what changed into the window and present it.
    pub(crate) fn draw(&mut self) {
        // A resize may arrive between `about_to_wait` and the redraw: the buffer and the
        // layout must agree before anything is written.
        self.apply_resize();
        let (Some(s), Some(page), Some(toolbar)) = (
            self.surface.as_mut(),
            self.page.as_mut(),
            self.toolbar.as_mut(),
        ) else {
            return;
        };
        let Ok(mut buf) = s.surface.buffer_mut() else {
            return;
        };
        let (w, h) = (usize::from(self.size.0), usize::from(self.size.1));
        let zoom = self.zoom as usize;
        if buf.len() != self.physical.0 * self.physical.1
            || self.physical.0 < w * zoom
            || self.physical.1 < h * zoom
        {
            // The window system has not resized the buffer yet (the next frame will), or the
            // window is shorter than the toolbar and a row of page: nothing to draw.
            return;
        }
        // softbuffer keeps the last frame only when the age is 1 (Wayland swaps two buffers;
        // a resize starts empty): then write everything, from the strip caches. A new
        // logical frame (`layout`) starts empty too.
        let reset = std::mem::take(&mut self.reset);
        let fresh = buf.age() != 1 || reset;
        let mut rects: Vec<(usize, usize, usize, usize)> = Vec::new();
        {
            let target: &mut [u32] = if zoom == 1 { &mut buf } else { &mut self.frame };
            if (fresh && zoom == 1) || reset {
                target.fill(0x00ff_ffff);
                toolbar.redraw();
                page.redraw();
            }
            if self.bar_shown && !self.loading {
                toolbar.redraw();
                self.bar_shown = false;
            }
            let top = usize::from(chrome::HEIGHT);
            let (bar, rest) = target.split_at_mut(top * w);
            for r in toolbar.render(bar, w).iter() {
                rects.push((r.x.into(), r.y.into(), r.width.into(), r.height.into()));
            }
            let ph = h - top;
            for r in P::render(page, &mut rest[..ph * w], w, ph).iter() {
                rects.push((
                    r.x.into(),
                    usize::from(r.y) + top,
                    r.width.into(),
                    r.height.into(),
                ));
            }
            if self.loading {
                progress(bar, w, top, self.start.elapsed());
                rects.push((0, top - 2, w, 2));
                self.bar_shown = true;
            }
        }
        if zoom > 1 {
            if fresh {
                rects = vec![(0, 0, w, h)];
            }
            // The buffer is the window's physical size, which need not be a multiple of the
            // zoom: its stride is the physical width, and the right and bottom edges keep
            // what fits.
            let (pw, ph) = self.physical;
            for &(x, y, rw, rh) in &rects {
                for ly in y..y + rh {
                    let src = &self.frame[ly * w + x..ly * w + x + rw];
                    for dy in 0..zoom {
                        let py = ly * zoom + dy;
                        if py >= ph {
                            break;
                        }
                        let (x0, x1) = ((x * zoom).min(pw), ((x + rw) * zoom).min(pw));
                        let dst = &mut buf[py * pw + x0..py * pw + x1];
                        for (d, &p) in dst.chunks_mut(zoom).zip(src) {
                            d.fill(p);
                        }
                    }
                }
            }
        }
        if screenshot_due(&self.opts, self.loaded_at)
            && let Some(out) = self.opts.screenshot.clone()
        {
            let logical: &[u32] = if zoom == 1 { &buf } else { &self.frame };
            if let Err(e) = save_png(&out, logical, w, h) {
                eprintln!("error: {}: {e}", out.display());
                self.exit_code = 1;
            }
            self.opts.screenshot = None;
            self.screenshot_taken = true;
            // For the smoke test: what loaded, and the title (scripts may set it).
            println!(
                "loaded {} title {:?}",
                page.url().unwrap_or_default(),
                page.title().unwrap_or_default()
            );
            if let Some(c) = page.net().census() {
                println!("{}", c.line());
                #[cfg(feature = "report")]
                {
                    let (shown, placeholders) = page.image_counts();
                    println!("core: images shown {shown}, placeholders {placeholders}");
                }
                println!("heap peak {} bytes", heap::peak());
            }
            match page.load_status() {
                LoadStatus::Loaded => {}
                other => {
                    eprintln!("error: the page did not load: {other:?}");
                    self.exit_code = 1;
                }
            }
        }
        if rects.is_empty() && !fresh {
            return;
        }
        let damage: Vec<softbuffer::Rect> = rects
            .iter()
            .filter_map(|&(x, y, rw, rh)| {
                Some(softbuffer::Rect {
                    x: (x * zoom) as u32,
                    y: (y * zoom) as u32,
                    width: NonZeroU32::new((rw * zoom) as u32)?,
                    height: NonZeroU32::new((rh * zoom) as u32)?,
                })
            })
            .collect();
        let _ = if fresh {
            buf.present()
        } else {
            buf.present_with_damage(&damage)
        };
    }
}

/// `--screenshot` is set and the page has been in for `--wait`. (Not a method: `draw` holds
/// borrows of the app's fields.)
pub(crate) fn screenshot_due(opts: &Options, loaded_at: Option<Instant>) -> bool {
    opts.screenshot.is_some()
        && loaded_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(opts.wait_ms))
}

/// The indeterminate progress bar: a segment moving along the toolbar's bottom 2 rows.
fn progress(bar: &mut [u32], w: usize, top: usize, t: Duration) {
    const TRACK: u32 = 0x00c6_dafc;
    const FILL: u32 = 0x001a_73e8;
    let seg = (w / 4).max(1);
    let pos = ((t.as_millis() as usize / 4) % (w + seg)) as isize - seg as isize;
    for y in top - 2..top {
        let row = &mut bar[y * w..(y + 1) * w];
        for (x, px) in row.iter_mut().enumerate() {
            let x = x as isize;
            *px = if x >= pos && x < pos + seg as isize {
                FILL
            } else {
                TRACK
            };
        }
    }
}

fn save_png(path: &Path, px: &[u32], w: usize, h: usize) -> Result<(), String> {
    let rgb: Vec<u8> = px[..w * h]
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    image::save_buffer(
        path,
        &rgb,
        w as u32,
        h as u32,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())
}
