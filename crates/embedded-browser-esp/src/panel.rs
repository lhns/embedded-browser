//! An `esp_lcd` panel as a [`Panel`] (for [`Browser::present`]) and a
//! `DrawTarget<Color = Rgb565>` (for [`Browser::render`]), so the damaged bands go straight to
//! the display without a full framebuffer.
//!
//! [`Browser::present`]: embedded_browser::Browser::present
//! [`Browser::render`]: embedded_browser::Browser::render

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use embedded_browser::embedded_graphics_core::Pixel;
use embedded_browser::embedded_graphics_core::draw_target::DrawTarget;
use embedded_browser::embedded_graphics_core::geometry::{
    Dimensions, OriginDimensions, Point, Size,
};
use embedded_browser::embedded_graphics_core::pixelcolor::Rgb565;
use embedded_browser::embedded_graphics_core::pixelcolor::raw::{RawData, RawU16};
use embedded_browser::embedded_graphics_core::primitives::{PointsIter, Rectangle};
use embedded_browser::{Area, Panel, PanelCaps, Rect};
use esp_idf_svc::sys::{self, EspError};

/// An `esp_lcd` panel (RGB, MIPI-DSI, SPI, I80 or QEMU's virtual RGB panel).
///
/// The engine's bands live in PSRAM, which panel DMA often cannot read (QEMU's panel
/// cannot either), so each rect goes through a bounce buffer in internal DMA-capable RAM,
/// `bounce_rows` rows at a time, with one `esp_lcd_panel_draw_bitmap` per chunk.
///
/// The RGB, DSI and QEMU panels copy the buffer into their own framebuffer before
/// `draw_bitmap` returns. SPI and I80 panel IO queue the transfer instead: give the panel its
/// IO with [`with_panel_io`](Self::with_panel_io), and the IO's `on_color_trans_done` clears
/// an in-flight flag. [`Panel::busy`] reads it, and the bounce buffer is refilled only once it
/// is clear: a write of several chunks waits for each chunk's transfer, yielding, for at
/// most a second (the one bounded wait, ADR 0013).
pub struct EspLcdPanel {
    handle: sys::esp_lcd_panel_handle_t,
    size: Size,
    bounce: *mut u16,
    bounce_px: usize,
    swap_bytes: bool,
    caps: PanelCaps,
    /// A queued transfer may still read the bounce buffer. Boxed: the IO's callback holds its
    /// address.
    in_flight: Box<AtomicBool>,
    /// The panel IO whose transfers are queued, once registered.
    io: Option<sys::esp_lcd_panel_io_handle_t>,
}

/// The longest a refill of the bounce buffer waits for the previous transfer.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(1);

/// `on_color_trans_done`, in interrupt context: one atomic store.
unsafe extern "C" fn transfer_done(
    _io: sys::esp_lcd_panel_io_handle_t,
    _edata: *mut sys::esp_lcd_panel_io_event_data_t,
    ctx: *mut c_void,
) -> bool {
    // SAFETY: `ctx` is the panel's boxed flag, registered in `with_panel_io` and unregistered
    // in Drop before the box is freed.
    unsafe { &*(ctx as *const AtomicBool) }.store(false, Ordering::Release);
    false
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
            caps: PanelCaps::lcd(bounce_px * 2),
            in_flight: Box::new(AtomicBool::new(false)),
            io: None,
        })
    }

    /// Draw through `io`, whose transfers are queued (SPI, I80): register its
    /// `on_color_trans_done`, so [`Panel::busy`] and the bounce buffer follow the transfers.
    /// This replaces a callback registered on `io` before; the panel unregisters it on drop.
    ///
    /// # Safety
    ///
    /// `io` must be the valid panel IO handle this panel draws through, and outlive the panel.
    pub unsafe fn with_panel_io(
        mut self,
        io: sys::esp_lcd_panel_io_handle_t,
    ) -> Result<Self, EspError> {
        let cbs = sys::esp_lcd_panel_io_callbacks_t {
            on_color_trans_done: Some(transfer_done),
        };
        let ctx = &*self.in_flight as *const AtomicBool as *mut c_void;
        // SAFETY: a live IO handle (caller); `cbs` is read during the call, `ctx` lives until
        // Drop unregisters it.
        sys::esp!(unsafe { sys::esp_lcd_panel_io_register_event_callbacks(io, &cbs, ctx) })?;
        self.io = Some(io);
        Ok(self)
    }

    /// Send pixels big-endian, as most SPI panel controllers expect.
    pub fn swap_bytes(mut self, swap: bool) -> Self {
        self.swap_bytes = swap;
        self
    }

    /// Draw `rows` rows of `width` pixels from the bounce buffer at (`x`, `y`).
    fn flush(&mut self, x: i32, y: i32, width: u32, rows: u32) -> Result<(), EspError> {
        // Set before the transfer is queued, so its callback cannot come first.
        if self.io.is_some() {
            self.in_flight.store(true, Ordering::Release);
        }
        // SAFETY: the handle is a live panel and the buffer holds width * rows pixels.
        let result = sys::esp!(unsafe {
            sys::esp_lcd_panel_draw_bitmap(
                self.handle,
                x,
                y,
                x + width as i32,
                y + rows as i32,
                self.bounce as *const _,
            )
        });
        if result.is_err() {
            // Nothing was queued, so no callback will clear it.
            self.in_flight.store(false, Ordering::Release);
        }
        result
    }

    /// The bounce buffer, once no transfer reads it.
    fn bounce(&mut self) -> Result<&mut [u16], EspError> {
        self.wait_transfer()?;
        // SAFETY: allocated in `from_raw` with bounce_px pixels, freed only in Drop.
        Ok(unsafe { std::slice::from_raw_parts_mut(self.bounce, self.bounce_px) })
    }

    /// Yield until the queued transfer is done, for at most [`TRANSFER_TIMEOUT`].
    fn wait_transfer(&self) -> Result<(), EspError> {
        let start = Instant::now();
        while self.in_flight.load(Ordering::Acquire) {
            if start.elapsed() > TRANSFER_TIMEOUT {
                return Err(EspError::from_infallible::<{ sys::ESP_ERR_TIMEOUT }>());
            }
            std::thread::yield_now();
        }
        Ok(())
    }

    /// `rows` rows of `width` pixels from `colors` to (`x`, `y`), through the bounce buffer.
    fn draw_rows(
        &mut self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        mut colors: impl Iterator<Item = u16>,
    ) -> Result<(), EspError> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        let chunk_rows = (self.bounce_px / width as usize).max(1) as u32;
        let swap = self.swap_bytes;
        let mut row = 0;
        while row < height {
            let rows = chunk_rows.min(height - row);
            let n = (rows * width) as usize;
            for px in &mut self.bounce()?[..n] {
                let raw = colors.next().unwrap_or(0);
                *px = if swap { raw.swap_bytes() } else { raw };
            }
            self.flush(x, y + row as i32, width, rows)?;
            row += rows;
        }
        Ok(())
    }
}

fn raw(color: Rgb565) -> u16 {
    RawU16::from(color).into_inner()
}

impl Drop for EspLcdPanel {
    fn drop(&mut self) {
        // A transfer still queued reads the bounce buffer, and the IO (which outlives the
        // panel) would call back into the flag: wait it out, then unregister.
        let _ = self.wait_transfer();
        if let Some(io) = self.io {
            let none = sys::esp_lcd_panel_io_callbacks_t {
                on_color_trans_done: None,
            };
            // SAFETY: the IO handle outlives the panel (`with_panel_io`).
            unsafe {
                sys::esp_lcd_panel_io_register_event_callbacks(io, &none, std::ptr::null_mut())
            };
        }
        // Then the panel. (QEMU's panel implements `del`: it frees its own struct.)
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
                self.draw_rows(p.x, p.y, 1, 1, std::iter::once(raw(c)))?;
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
        let Rectangle { top_left: p, size } = *area;
        self.draw_rows(
            p.x,
            p.y,
            size.width,
            size.height,
            colors.into_iter().map(raw),
        )
    }
}

/// An LCD: writes are visible at once, so `start_refresh` does nothing, and `busy` is a
/// transfer still queued on the panel IO (never, for panels without one).
impl Panel for EspLcdPanel {
    type Format = Rgb565;
    type Error = EspError;

    fn caps(&self) -> &PanelCaps {
        &self.caps
    }

    /// The engine writes only rects on the panel; others are clipped away.
    fn write(&mut self, rect: Rect, px: &[u16]) -> Result<(), EspError> {
        let area = Rectangle::new(
            Point::new(rect.x.into(), rect.y.into()),
            Size::new(rect.width.into(), rect.height.into()),
        );
        if area.intersection(&self.bounding_box()) != area {
            let colors = px.iter().map(|&p| Rgb565::from(RawU16::new(p)));
            return self.draw_iter(area.points().zip(colors).map(|(p, c)| Pixel(p, c)));
        }
        self.draw_rows(
            area.top_left.x,
            area.top_left.y,
            area.size.width,
            area.size.height,
            px.iter().copied(),
        )
    }

    fn start_refresh(&mut self, _area: Area<'_>, _flash: bool) -> Result<(), EspError> {
        Ok(())
    }

    fn busy(&mut self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }
}
