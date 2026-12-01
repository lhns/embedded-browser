//! `DrawTarget<Color = Rgb565>` over an `esp_lcd` panel, so [`Browser::render`] pushes its
//! damaged bands straight to the display without a full framebuffer.
//!
//! [`Browser::render`]: embedded_browser::Browser::render

use embedded_browser::embedded_graphics_core::Pixel;
use embedded_browser::embedded_graphics_core::draw_target::DrawTarget;
use embedded_browser::embedded_graphics_core::geometry::{Dimensions, OriginDimensions, Size};
use embedded_browser::embedded_graphics_core::pixelcolor::Rgb565;
use embedded_browser::embedded_graphics_core::pixelcolor::raw::{RawData, RawU16};
use embedded_browser::embedded_graphics_core::primitives::{PointsIter, Rectangle};
use esp_idf_svc::sys::{self, EspError};

/// An `esp_lcd` panel (RGB, MIPI-DSI, SPI, I80 or QEMU's virtual RGB panel).
///
/// The engine's bands live in PSRAM, which panel DMA often cannot read (QEMU's panel
/// cannot either), so each rect goes through a bounce buffer in internal DMA-capable RAM,
/// `bounce_rows` rows at a time, with one `esp_lcd_panel_draw_bitmap` per chunk.
///
/// `draw_bitmap` must be done with the buffer when it returns. That holds for the RGB, DSI
/// and QEMU panels (they copy into their own framebuffer); SPI and I80 panel IO queue the
/// transfer, so they need a wait on `on_color_trans_done` first (not done yet, unverified).
pub struct EspLcdPanel {
    handle: sys::esp_lcd_panel_handle_t,
    size: Size,
    bounce: *mut u16,
    bounce_px: usize,
    swap_bytes: bool,
}

// SAFETY: the panel handle (deleted on drop) and the bounce buffer are owned by this value and
// nothing else keeps them; esp_lcd panels can be driven from any task as long as one task at a
// time does, and `&mut self` is that one.
unsafe impl Send for EspLcdPanel {}

impl EspLcdPanel {
    /// QEMU's virtual RGB panel (Espressif's `esp_lcd_qemu_rgb`) at 16 bpp, created, reset and
    /// initialised, with a bounce buffer of `bounce_rows` rows. Needs the board to declare that
    /// component and enable this crate's `qemu-rgb` feature (the P4 build has no such component).
    ///
    /// Safe constructors for the real panels (DSI, RGB, SPI, I80) come with the M2/M3 firmware;
    /// until then [`from_raw`](Self::from_raw) wraps a handle a driver made elsewhere.
    #[cfg(feature = "qemu-rgb")]
    pub fn qemu_rgb(width: u16, height: u16, bounce_rows: u16) -> Result<Self, EspError> {
        use sys::qemu_rgb as q;
        let cfg = q::esp_lcd_rgb_qemu_config_t {
            width: width.into(),
            height: height.into(),
            bpp: q::esp_lcd_rgb_qemu_bpp_t_RGB_QEMU_BPP_16,
        };
        let mut handle: q::esp_lcd_panel_handle_t = std::ptr::null_mut();
        // SAFETY: `cfg` and `handle` are valid for the call; on success `handle` is a new panel.
        sys::esp!(unsafe { q::esp_lcd_new_rgb_qemu(&cfg, &mut handle) })?;
        // The bindings module declares its own copy of the handle type. From here the panel
        // owns the handle, so a failed reset or init deletes it on drop.
        // SAFETY: just created, initialised below, and kept by nothing else.
        let panel = unsafe {
            Self::from_raw(
                handle as sys::esp_lcd_panel_handle_t,
                width,
                height,
                bounce_rows,
            )
        }?;
        // SAFETY: a live panel handle.
        sys::esp!(unsafe { sys::esp_lcd_panel_reset(panel.handle) })?;
        sys::esp!(unsafe { sys::esp_lcd_panel_init(panel.handle) })?;
        Ok(panel)
    }

    /// Take over an initialised panel of `width` x `height` pixels, for drivers this crate does
    /// not wrap. Allocates a bounce buffer of `width * bounce_rows` pixels in internal
    /// DMA-capable RAM. The panel deletes the handle (`esp_lcd_panel_del`) when dropped, also
    /// when this returns an error.
    ///
    /// # Safety
    ///
    /// `handle` must be a valid, initialised `esp_lcd` panel handle that nothing else uses or
    /// deletes: the returned panel owns it for its whole life.
    pub unsafe fn from_raw(
        handle: sys::esp_lcd_panel_handle_t,
        width: u16,
        height: u16,
        bounce_rows: u16,
    ) -> Result<Self, EspError> {
        let bounce_px = usize::from(width) * usize::from(bounce_rows.max(1));
        // SAFETY: plain allocation, checked for null.
        let bounce = unsafe {
            sys::heap_caps_malloc(
                bounce_px * 2,
                sys::MALLOC_CAP_DMA | sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT,
            )
        } as *mut u16;
        if bounce.is_null() {
            // SAFETY: the caller handed us the handle.
            unsafe { sys::esp_lcd_panel_del(handle) };
            return Err(EspError::from_infallible::<{ sys::ESP_ERR_NO_MEM }>());
        }
        Ok(Self {
            handle,
            size: Size::new(width.into(), height.into()),
            bounce,
            bounce_px,
            swap_bytes: false,
        })
    }

    /// Send pixels big-endian, as most SPI panel controllers expect.
    pub fn swap_bytes(mut self, swap: bool) -> Self {
        self.swap_bytes = swap;
        self
    }

    /// Draw `rows` rows of `width` pixels from the bounce buffer at (`x`, `y`).
    fn flush(&mut self, x: i32, y: i32, width: u32, rows: u32) -> Result<(), EspError> {
        // SAFETY: the handle is a live panel and the buffer holds width * rows pixels.
        sys::esp!(unsafe {
            sys::esp_lcd_panel_draw_bitmap(
                self.handle,
                x,
                y,
                x + width as i32,
                y + rows as i32,
                self.bounce as *const _,
            )
        })
    }

    fn bounce(&mut self) -> &mut [u16] {
        // SAFETY: allocated in `from_raw` with bounce_px pixels, freed only in Drop.
        unsafe { std::slice::from_raw_parts_mut(self.bounce, self.bounce_px) }
    }
}

fn raw(color: Rgb565, swap: bool) -> u16 {
    let raw = RawU16::from(color).into_inner();
    if swap { raw.swap_bytes() } else { raw }
}

impl Drop for EspLcdPanel {
    fn drop(&mut self) {
        // The panel goes first: a transfer it still has queued may read the bounce buffer.
        // (QEMU's panel implements `del`: it frees its own struct.)
        // SAFETY: the handle is owned (`from_raw`), and nothing uses it after this.
        unsafe { sys::esp_lcd_panel_del(self.handle) };
        // SAFETY: allocated with heap_caps_malloc in `from_raw`.
        unsafe { sys::heap_caps_free(self.bounce as *mut _) };
    }
}

impl OriginDimensions for EspLcdPanel {
    fn size(&self) -> Size {
        self.size
    }
}

impl DrawTarget for EspLcdPanel {
    type Color = Rgb565;
    type Error = EspError;

    /// One `draw_bitmap` per pixel: correct but slow. The engine uses `fill_contiguous`.
    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), EspError>
    where
        I: IntoIterator<Item = Pixel<Rgb565>>,
    {
        let bounds = self.bounding_box();
        for Pixel(p, c) in pixels {
            if bounds.contains(p) {
                self.bounce()[0] = raw(c, self.swap_bytes);
                self.flush(p.x, p.y, 1, 1)?;
            }
        }
        Ok(())
    }

    fn fill_contiguous<I>(&mut self, area: &Rectangle, colors: I) -> Result<(), EspError>
    where
        I: IntoIterator<Item = Rgb565>,
    {
        // Rects partly off the panel take the per-pixel path (the engine never sends them).
        if area.intersection(&self.bounding_box()) != *area {
            return self.draw_iter(area.points().zip(colors).map(|(p, c)| Pixel(p, c)));
        }
        let width = area.size.width;
        if width == 0 || area.size.height == 0 {
            return Ok(());
        }
        let chunk_rows = (self.bounce_px / width as usize).max(1) as u32;
        let mut colors = colors.into_iter();
        let mut row = 0;
        while row < area.size.height {
            let rows = chunk_rows.min(area.size.height - row);
            let n = (rows * width) as usize;
            let swap = self.swap_bytes;
            for px in &mut self.bounce()[..n] {
                *px = raw(colors.next().unwrap_or(Rgb565::new(0, 0, 0)), swap);
            }
            self.flush(area.top_left.x, area.top_left.y + row as i32, width, rows)?;
            row += rows;
        }
        Ok(())
    }
}
