//! The simulator's panel backend (e-paper chunk E4, ADR 0013, docs/plat/epaper.md section 8):
//! a [`Panel`] with the caps of a real backend, whose glass shows what the refresh policy
//! does. It models the policy's consequences, not a panel's physics:
//! - a write is visible at once on an LCD, and on e-paper only once a refresh covers it;
//! - a refresh takes its time from the caps, and the panel is busy until it is over;
//! - a flashing refresh shows its area black, then white, then the image (a third of its time
//!   each), and leaves no trace;
//! - a non-flashing one leaves [`GHOST`] of each changed pixel's previous shade, which adds up
//!   until a flashing refresh clears it.
//!
//! Time comes from the caller ([`SimPanel::advance_to`], [`SimPanel::finish`]), so headless
//! runs skip a 20 s Spectra refresh instead of sleeping through it.

use embedded_browser::embedded_graphics_core::pixelcolor::{Rgb888, RgbColor};
use embedded_browser::{Area, GhostBudget, Panel, PanelCaps, PanelKind, PanelPixel, Rect};
use embedded_browser::{RefreshMs, Shape};

/// The share of a changed pixel's previous shade a non-flashing refresh leaves behind.
pub const GHOST: f32 = 0.2;

/// Which backend's caps the panel has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Lcd,
    /// FastEPD on the PaperS3's ED047TC1: row-span partials at `Gray2` and `BinaryColor`,
    /// flashing updates only at `Gray4`.
    FastEpd,
    /// epdiy on the same panel: rect partials (`GL16`) at `Gray4` and `BinaryColor`.
    Epdiy,
    /// An E Ink Spectra 6 panel: every update is a flashing whole-screen one.
    Spectra,
}

/// The browser's pixel format ([`PanelPixel`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Rgb565,
    Gray4,
    Gray2,
    Binary,
}

impl Format {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "rgb565" => Self::Rgb565,
            "gray4" => Self::Gray4,
            "gray2" => Self::Gray2,
            "bw" => Self::Binary,
            _ => return None,
        })
    }
}

/// The ghost budget of the parallel panels: a placeholder until measured (hardware gate H-E).
const GHOST_BUDGET: GhostBudget = GhostBudget {
    partials: 20,
    screens: 5,
};

/// The ED047TC1's times in ms: the old M5Paper's figures (DU 260, GC16 450) and a guessed
/// flash; not measured on the PaperS3 (docs/plat/epaper.md, Boards).
const ED047_MS: RefreshMs = RefreshMs {
    flash: 1000,
    full: 450,
    partial: 260,
};

impl Profile {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "lcd" => Self::Lcd,
            "fastepd" => Self::FastEpd,
            "epdiy" => Self::Epdiy,
            "spectra" => Self::Spectra,
            _ => return None,
        })
    }

    pub fn is_epaper(self) -> bool {
        self != Self::Lcd
    }

    /// The format a board with this backend uses. Spectra has no 6-colour format yet
    /// (`Palette6` is later), so it shows RGB565 colours.
    pub fn default_format(self) -> Format {
        match self {
            Self::Lcd | Self::Spectra => Format::Rgb565,
            Self::FastEpd => Format::Gray2,
            Self::Epdiy => Format::Gray4,
        }
    }

    /// The screen of the profile's board, for when no size is given: the PaperS3's
    /// 960x540, a 7.3" Spectra's 800x480.
    pub fn default_size(self) -> Option<(u16, u16)> {
        match self {
            Self::Lcd => None,
            Self::FastEpd | Self::Epdiy => Some((960, 540)),
            Self::Spectra => Some((800, 480)),
        }
    }

    /// The caps of this backend in `format` on a `w` x `h` screen (docs/plat/epaper.md,
    /// section 2). Times and ghost budgets are estimates.
    pub fn caps(self, format: Format, w: u16, h: u16) -> Result<PanelCaps, String> {
        let px = usize::from(w) * usize::from(h);
        let epaper = |partial, flash_area, refresh_ms, ghost, buffer_bytes| PanelCaps {
            kind: PanelKind::Epaper,
            partial,
            flash_area,
            refresh_ms,
            ghost,
            buffer_bytes,
        };
        let budget = Some(GHOST_BUDGET);
        Ok(match (self, format) {
            (Self::Lcd, _) => PanelCaps::lcd(0),
            // pCurrent (w·h/2) and pTemp (w·h/4).
            (Self::FastEpd, Format::Gray2 | Format::Binary) => epaper(
                Some(Shape::Rows),
                Shape::Rects,
                ED047_MS,
                budget,
                px * 3 / 4,
            ),
            (Self::FastEpd, Format::Gray4) => {
                epaper(None, Shape::Rects, ED047_MS, None, px * 3 / 4)
            }
            // Front and back framebuffers at 4 bpp and a 1-byte difference buffer.
            (Self::Epdiy, Format::Gray4 | Format::Binary) => {
                epaper(Some(Shape::Rects), Shape::Rects, ED047_MS, budget, px * 2)
            }
            // 15-30 s per update (vendor and third-party figures); the frame is in the
            // controller's RAM.
            (Self::Spectra, _) => {
                let ms = RefreshMs {
                    flash: 20_000,
                    full: 20_000,
                    partial: 20_000,
                };
                epaper(None, Shape::Screen, ms, None, 0)
            }
            (profile, format) => return Err(format!("{profile:?} does not take {format:?}")),
        })
    }
}

/// One refresh, for the update log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub flash: bool,
    /// `None` for the whole screen.
    pub rects: Option<Vec<Rect>>,
    pub ms: u32,
}

impl Update {
    /// Pixels the refresh covers.
    pub fn area(&self, w: u16, h: u16) -> u32 {
        self.rects
            .as_ref()
            .map_or(u32::from(w) * u32::from(h), |r| {
                r.iter().map(Rect::area).sum()
            })
    }
}

/// A refresh that runs, from `start` to `end` on the caller's clock.
struct Running {
    update: Update,
    start: f64,
    end: f64,
}

/// A simulated panel in format `P`.
pub struct SimPanel<P: PanelPixel> {
    caps: PanelCaps,
    w: usize,
    h: usize,
    /// The driver's buffer: what was written.
    frame: Vec<P::Px>,
    /// What each pixel was last refreshed to, without ghosts.
    clean: Vec<[u8; 3]>,
    /// What the glass shows once no refresh runs.
    glass: Vec<[u8; 3]>,
    running: Option<Running>,
    now: f64,
    log: Vec<Update>,
}

impl<P: PanelPixel> SimPanel<P>
where
    Rgb888: From<P>,
{
    /// A blank (white) `w` x `h` panel with `caps`.
    pub fn new(caps: PanelCaps, w: u16, h: u16) -> Self {
        let (w, h) = (usize::from(w), usize::from(h));
        Self {
            caps,
            w,
            h,
            frame: vec![P::WHITE; w * h],
            clean: vec![[255; 3]; w * h],
            glass: vec![[255; 3]; w * h],
            running: None,
            now: 0.0,
            log: Vec::new(),
        }
    }

    /// Move the panel's clock to `ms`, finishing a refresh whose time is up.
    pub fn advance_to(&mut self, ms: f64) {
        self.now = self.now.max(ms);
        if self.running.as_ref().is_some_and(|r| self.now >= r.end) {
            let r = self.running.take().expect("running");
            self.apply(&r.update);
        }
    }

    /// Skip to the end of the running refresh, if any.
    pub fn finish(&mut self) {
        if let Some(end) = self.running.as_ref().map(|r| r.end) {
            self.advance_to(end);
        }
    }

    /// The refreshes started so far, in order.
    pub fn log(&self) -> &[Update] {
        &self.log
    }

    /// What the glass shows now, row-major RGB: during a flash its area is black for the
    /// first third, white for the second and the new image for the last.
    pub fn view(&self) -> Vec<[u8; 3]> {
        let mut out = self.glass.clone();
        if let Some(r) = &self.running {
            let part = self.flash_part();
            if part > 0 {
                self.for_area(&r.update.rects, |i| {
                    out[i] = match part {
                        1 => [0; 3],
                        2 => [255; 3],
                        _ => Self::rgb(self.frame[i]),
                    }
                });
            }
        }
        out
    }

    /// What [`view`](Self::view) depends on besides LCD writes: the part of a running flash
    /// (0 none, 1 black, 2 white, 3 the image) and the refreshes applied.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub fn phase(&self) -> (u8, usize) {
        let applied = self.log.len() - usize::from(self.running.is_some());
        (self.flash_part(), applied)
    }

    fn flash_part(&self) -> u8 {
        match &self.running {
            Some(r) if r.update.flash => {
                let t = (self.now - r.start) / (r.end - r.start).max(1.0);
                if t < 1.0 / 3.0 {
                    1
                } else if t < 2.0 / 3.0 {
                    2
                } else {
                    3
                }
            }
            _ => 0,
        }
    }

    fn rgb(px: P::Px) -> [u8; 3] {
        let c: Rgb888 = P::color(px).into();
        [c.r(), c.g(), c.b()]
    }

    fn for_area(&self, rects: &Option<Vec<Rect>>, mut f: impl FnMut(usize)) {
        let screen = [Rect {
            x: 0,
            y: 0,
            width: self.w as u16,
            height: self.h as u16,
        }];
        for r in rects.as_deref().unwrap_or(&screen) {
            for y in usize::from(r.y)..usize::from(r.y) + usize::from(r.height) {
                let row = y * self.w;
                for i in row + usize::from(r.x)..row + usize::from(r.x) + usize::from(r.width) {
                    f(i);
                }
            }
        }
    }

    /// Make the frame visible over the update's area.
    fn apply(&mut self, u: &Update) {
        let mut idx = Vec::new();
        self.for_area(&u.rects, |i| idx.push(i));
        for i in idx {
            let target = Self::rgb(self.frame[i]);
            if !u.flash && target != self.clean[i] {
                let old = self.glass[i];
                self.glass[i] = std::array::from_fn(|c| {
                    let (t, o) = (f32::from(target[c]), f32::from(old[c]));
                    (t + GHOST * (o - t)).round() as u8
                });
            } else if u.flash {
                self.glass[i] = target;
            }
            self.clean[i] = target;
        }
    }

    fn check(&self, r: &Rect) -> Result<(), String> {
        let fits = usize::from(r.x) + usize::from(r.width) <= self.w
            && usize::from(r.y) + usize::from(r.height) <= self.h;
        if fits {
            Ok(())
        } else {
            Err(format!("{r:?} is off the screen"))
        }
    }
}

impl<P: PanelPixel> Panel for SimPanel<P>
where
    Rgb888: From<P>,
{
    type Format = P;
    type Error = String;

    fn caps(&self) -> &PanelCaps {
        &self.caps
    }

    fn write(&mut self, rect: Rect, px: &[P::Px]) -> Result<(), String> {
        if self.running.is_some() {
            return Err("write while a refresh runs".into());
        }
        self.check(&rect)?;
        let (x, w) = (usize::from(rect.x), usize::from(rect.width));
        if px.len() != w * usize::from(rect.height) {
            return Err(format!("{} pixels for {rect:?}", px.len()));
        }
        let lcd = self.caps.kind == PanelKind::Lcd;
        for (row, src) in px.chunks_exact(w.max(1)).enumerate() {
            let at = (usize::from(rect.y) + row) * self.w + x;
            self.frame[at..at + w].copy_from_slice(src);
            if lcd {
                for (i, &p) in src.iter().enumerate() {
                    self.glass[at + i] = Self::rgb(p);
                    self.clean[at + i] = self.glass[at + i];
                }
            }
        }
        Ok(())
    }

    fn start_refresh(&mut self, area: Area<'_>, flash: bool) -> Result<(), String> {
        if self.caps.kind == PanelKind::Lcd {
            return Ok(());
        }
        if self.running.is_some() {
            return Err("refresh while one runs".into());
        }
        let shape = if flash {
            Some(self.caps.flash_area)
        } else {
            self.caps.partial
        };
        let shape = shape.ok_or("a non-flashing refresh on a panel that has none")?;
        let rects = match area {
            Area::Screen => None,
            Area::Rects(rects) => {
                for r in rects {
                    self.check(r)?;
                    let full_width = r.x == 0 && usize::from(r.width) == self.w;
                    match shape {
                        Shape::Screen => {
                            return Err("the panel refreshes the whole screen only".into());
                        }
                        Shape::Rows if !full_width => {
                            return Err(format!("{r:?} is not a span of full-width rows"));
                        }
                        _ => {}
                    }
                }
                if shape == Shape::Rows && rects.len() > 1 {
                    return Err("more than one row span".into());
                }
                Some(rects.to_vec())
            }
        };
        let ms = &self.caps.refresh_ms;
        let ms = match (flash, &rects) {
            (true, _) => ms.flash,
            (false, None) => ms.full,
            (false, Some(_)) => ms.partial,
        };
        let update = Update { flash, rects, ms };
        self.log.push(update.clone());
        self.running = Some(Running {
            update,
            start: self.now,
            end: self.now + f64::from(ms),
        });
        Ok(())
    }

    fn busy(&mut self) -> bool {
        self.advance_to(self.now);
        self.running.is_some()
    }
}

#[cfg(test)]
mod tests {
    use embedded_browser::embedded_graphics_core::pixelcolor::{Gray2, Gray4, Rgb565};

    use super::*;

    const W: u16 = 8;
    const H: u16 = 4;

    fn all(px: u8) -> Vec<u8> {
        vec![px; usize::from(W) * usize::from(H)]
    }

    fn screen() -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: W,
            height: H,
        }
    }

    fn fastepd() -> SimPanel<Gray2> {
        SimPanel::new(Profile::FastEpd.caps(Format::Gray2, W, H).unwrap(), W, H)
    }

    #[test]
    fn an_lcd_shows_a_write_at_once_and_is_never_busy() {
        let mut p = SimPanel::<Rgb565>::new(Profile::Lcd.caps(Format::Rgb565, W, H).unwrap(), W, H);
        p.write(screen(), &vec![0; usize::from(W) * usize::from(H)])
            .unwrap();
        assert!(!p.busy());
        assert!(p.view().iter().all(|&c| c == [0; 3]));
        p.start_refresh(Area::Screen, true).unwrap();
        assert!(p.log().is_empty() && !p.busy());
    }

    #[test]
    fn e_paper_shows_a_write_after_the_refresh_and_flashes_black_then_white() {
        let mut p = fastepd();
        p.write(screen(), &all(0)).unwrap();
        assert!(p.view().iter().all(|&c| c == [255; 3]), "not refreshed yet");
        p.start_refresh(Area::Screen, true).unwrap();
        assert!(p.busy());
        p.advance_to(100.0);
        assert_eq!((p.view()[0], p.phase().0), ([0; 3], 1));
        p.advance_to(500.0);
        assert_eq!((p.view()[0], p.phase().0), ([255; 3], 2));
        assert!(p.write(screen(), &all(3)).is_err(), "write while busy");
        assert!(p.start_refresh(Area::Screen, true).is_err());
        p.advance_to(800.0);
        assert_eq!(
            (p.view()[0], p.phase().0),
            ([0; 3], 3),
            "the image, still busy"
        );
        assert!(p.busy());
        p.advance_to(1000.0);
        assert!(!p.busy());
        assert!(p.view().iter().all(|&c| c == [0; 3]));
        assert_eq!(p.log()[0].ms, 1000);
    }

    #[test]
    fn partials_leave_ghosts_that_add_up_until_a_flash() {
        let mut p = fastepd();
        let rows = [screen()];
        p.write(screen(), &all(0)).unwrap();
        p.start_refresh(Area::Rects(&rows), false).unwrap();
        p.finish();
        // White to black leaves a fifth of the white.
        assert_eq!(p.view()[0], [51; 3]);
        p.write(screen(), &all(3)).unwrap();
        p.start_refresh(Area::Rects(&rows), false).unwrap();
        p.finish();
        assert_eq!(
            p.view()[0],
            [214; 3],
            "back to white, with the ghost of the ghost"
        );
        // An unchanged pixel keeps its ghost through a partial.
        p.start_refresh(Area::Rects(&rows), false).unwrap();
        p.finish();
        assert_eq!(p.view()[0], [214; 3]);
        p.start_refresh(Area::Screen, true).unwrap();
        p.finish();
        assert_eq!(p.view()[0], [255; 3], "a flash clears it");
    }

    #[test]
    fn refreshes_must_fit_the_caps() {
        let mut p = fastepd();
        let narrow = [Rect {
            x: 1,
            y: 0,
            width: 2,
            height: 2,
        }];
        assert!(
            p.start_refresh(Area::Rects(&narrow), false).is_err(),
            "rows only"
        );
        assert!(
            p.start_refresh(Area::Rects(&narrow), true).is_ok(),
            "a flash takes a rect"
        );
        let caps = Profile::FastEpd.caps(Format::Gray4, W, H).unwrap();
        let mut gray4 = SimPanel::<Gray4>::new(caps, W, H);
        assert!(
            gray4.start_refresh(Area::Screen, false).is_err(),
            "Gray4 flashes only"
        );
        let caps = Profile::Spectra.caps(Format::Rgb565, W, H).unwrap();
        let mut spectra = SimPanel::<Rgb565>::new(caps, W, H);
        assert!(spectra.start_refresh(Area::Rects(&narrow), true).is_err());
        spectra.start_refresh(Area::Screen, true).unwrap();
        assert_eq!(spectra.log()[0].ms, 20_000);
    }

    #[test]
    fn profiles_take_the_formats_their_drivers_do() {
        assert!(Profile::FastEpd.caps(Format::Rgb565, W, H).is_err());
        assert!(Profile::Epdiy.caps(Format::Gray2, W, H).is_err());
        let epdiy = Profile::Epdiy.caps(Format::Gray4, 960, 540).unwrap();
        assert_eq!(
            (epdiy.partial, epdiy.buffer_bytes),
            (Some(Shape::Rects), 1_036_800)
        );
        let fastepd = Profile::FastEpd.caps(Format::Gray2, 960, 540).unwrap();
        assert_eq!(
            (fastepd.partial, fastepd.buffer_bytes),
            (Some(Shape::Rows), 388_800)
        );
    }
}
