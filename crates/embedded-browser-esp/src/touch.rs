//! Touch controllers to [`TouchEvent`]s. **Unverified:** compile-checked only; QEMU has no
//! I2C touch model and no board has run this yet (M2/M3).
//!
//! A [`TouchController`] reports where one finger is, if any; a [`TouchTracker`] turns
//! successive reads into down, move and up events. Poll it from the engine thread (every
//! 10-20 ms, or on the controller's interrupt line) and feed the events to
//! [`Browser::touch`](embedded_browser::Browser::touch).
//!
//! The drivers are written against `embedded_hal::i2c::I2c`, which esp-idf-hal's
//! `I2cDriver` implements, so no extra driver crates are needed.

use embedded_browser::TouchEvent;
use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_hal::i2c::I2c;

/// A touch controller reporting the first touch point in screen pixels.
pub trait TouchController {
    type Error;
    /// The current touch point, or `None` when nothing touches the panel.
    fn read(&mut self) -> Result<Option<Point>, Self::Error>;
}

/// Turns touch points into [`TouchEvent`]s: a press is `Down`, a changed point while
/// pressed is `Move`, and the release is `Up` at the last point.
#[derive(Debug, Default)]
pub struct TouchTracker {
    last: Option<Point>,
}

impl TouchTracker {
    pub fn update(&mut self, point: Option<Point>) -> Option<TouchEvent> {
        let event = match (self.last, point) {
            (None, Some(p)) => Some(TouchEvent::Down(p)),
            (Some(l), Some(p)) if l != p => Some(TouchEvent::Move(p)),
            (Some(l), None) => Some(TouchEvent::Up(l)),
            _ => None,
        };
        self.last = point;
        event
    }

    /// Read the controller once and return the resulting event, if any.
    pub fn poll<C: TouchController>(&mut self, c: &mut C) -> Result<Option<TouchEvent>, C::Error> {
        Ok(self.update(c.read()?))
    }
}

/// FocalTech FT6206/FT6236/FT6336 (FT6x36 family), I2C address 0x38. Raw controller
/// coordinates: rotate or mirror them to the screen in the caller if the panel needs it.
pub struct Ft6x36<I> {
    i2c: I,
    address: u8,
}

impl<I: I2c> Ft6x36<I> {
    pub const ADDRESS: u8 = 0x38;

    pub fn new(i2c: I) -> Self {
        Self {
            i2c,
            address: Self::ADDRESS,
        }
    }
}

impl<I: I2c> TouchController for Ft6x36<I> {
    type Error = I::Error;

    fn read(&mut self) -> Result<Option<Point>, I::Error> {
        // TD_STATUS (0x02), then P1_XH, P1_XL, P1_YH, P1_YL.
        let mut r = [0u8; 5];
        self.i2c.write_read(self.address, &[0x02], &mut r)?;
        let touches = r[0] & 0x0f;
        if touches == 0 || touches > 2 {
            return Ok(None);
        }
        let x = (u16::from(r[1] & 0x0f) << 8) | u16::from(r[2]);
        let y = (u16::from(r[3] & 0x0f) << 8) | u16::from(r[4]);
        Ok(Some(Point::new(x.into(), y.into())))
    }
}

/// Goodix GT911, I2C address 0x5D (or 0x14, depending on the INT level at reset).
pub struct Gt911<I> {
    i2c: I,
    address: u8,
    last: Option<Point>,
}

impl<I: I2c> Gt911<I> {
    pub const ADDRESS: u8 = 0x5d;
    pub const ADDRESS_ALT: u8 = 0x14;

    pub fn new(i2c: I, address: u8) -> Self {
        Self {
            i2c,
            address,
            last: None,
        }
    }
}

impl<I: I2c> TouchController for Gt911<I> {
    type Error = I::Error;

    fn read(&mut self) -> Result<Option<Point>, I::Error> {
        // Status register 0x814E: bit 7 = buffer ready, bits 0-3 = touch count.
        let mut status = [0u8; 1];
        self.i2c
            .write_read(self.address, &[0x81, 0x4e], &mut status)?;
        if status[0] & 0x80 == 0 {
            // No new report yet: the finger is where it was.
            return Ok(self.last);
        }
        self.last = if status[0] & 0x0f == 0 {
            None
        } else {
            // First point: x lo/hi at 0x8150, y lo/hi at 0x8152 (0x814F is its track id).
            let mut p = [0u8; 4];
            self.i2c.write_read(self.address, &[0x81, 0x50], &mut p)?;
            let x = u16::from_le_bytes([p[0], p[1]]);
            let y = u16::from_le_bytes([p[2], p[3]]);
            Some(Point::new(x.into(), y.into()))
        };
        // Clear the ready flag so the controller writes the next report.
        self.i2c.write(self.address, &[0x81, 0x4e, 0])?;
        Ok(self.last)
    }
}
