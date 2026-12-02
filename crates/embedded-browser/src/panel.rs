//! Panel backends and the refresh model (ADR 0013, docs/plat/epaper.md).
//!
//! A [`Panel`] owns the frame: [`Panel::write`] puts rows into it, [`Panel::start_refresh`]
//! makes it visible on e-paper, and [`Panel::busy`] says whether either is still running. The
//! core never waits on a panel. [`RefreshPolicy`] decides from the panel's [`PanelCaps`] and
//! the [`FrameKind`] of a render which refresh to start, and [`Browser::present`] runs the
//! whole step for a device loop.

use crate::{BlobStore, Browser, DamageRects, Net, PanelPixel, Rect, ScriptHost};

/// A display the browser draws into: an LCD (visible as written) or an e-paper panel
/// (visible once refreshed).
///
/// Contracts, which [`Browser::present`] keeps:
/// - nothing is written and no refresh starts while [`busy`](Self::busy) is true, because the
///   driver may still read the buffer;
/// - every written rect is covered by a later refresh, or the buffer and the panel drift.
pub trait Panel {
    /// The pixel format the panel takes (ADR 0012).
    type Format: PanelPixel;
    type Error;
    /// What the panel can do in [`Format`](Self::Format).
    fn caps(&self) -> &PanelCaps;
    /// Rows of `rect` (row-major, `rect.width` per row) into the panel's frame: the driver's
    /// buffer, packed to its bits per pixel, or the LCD. On e-paper nothing is visible until a
    /// refresh covers it.
    fn write(
        &mut self,
        rect: Rect,
        px: &[<Self::Format as PanelPixel>::Px],
    ) -> Result<(), Self::Error>;
    /// Start making the written frame visible over `area`, flashing or not; returns at once.
    /// A no-op for an LCD.
    fn start_refresh(&mut self, area: Area<'_>, flash: bool) -> Result<(), Self::Error>;
    /// A refresh or a queued transfer still runs: no write, no new refresh. Never blocks.
    fn busy(&mut self) -> bool;
}

/// The part of the screen a refresh covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area<'a> {
    Screen,
    Rects(&'a [Rect]),
}

/// Whether writes are visible at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    /// Visible on write: no refresh, no wait for rest.
    Lcd,
    /// Visible on refresh.
    Epaper,
}

/// The area an update may cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// The whole screen only.
    Screen,
    /// One span of full-width rows (FastEPD's partial update).
    Rows,
    /// Any rects (epdiy's `epd_hl_update_area`).
    Rects,
}

/// Refresh times in milliseconds. Vendor figures or estimates until measured on hardware.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefreshMs {
    /// A flashing refresh of the whole screen.
    pub flash: u32,
    /// A non-flashing refresh of the whole screen.
    pub full: u32,
    /// A small non-flashing (partial) refresh.
    pub partial: u32,
}

/// How much non-flashing refresh a panel takes before ghosting needs a flashing full refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GhostBudget {
    /// Non-flashing refreshes.
    pub partials: u32,
    /// Area of non-flashing refreshes, in whole screens.
    pub screens: u32,
}

/// What a backend can do, for its pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelCaps {
    pub kind: PanelKind,
    /// What a non-flashing refresh accepts; `None` if every refresh flashes (Spectra 6, or
    /// FastEPD at `Gray4`).
    pub partial: Option<Shape>,
    /// What a flashing refresh accepts.
    pub flash_area: Shape,
    pub refresh_ms: RefreshMs,
    /// When a flashing full refresh is due; `None`: only at navigation.
    pub ghost: Option<GhostBudget>,
    /// Frame memory the backend owns (driver buffers, bounce buffer), for the memory budget.
    pub buffer_bytes: usize,
}

impl PanelCaps {
    /// An LCD: every write is visible, nothing to refresh.
    pub const fn lcd(buffer_bytes: usize) -> Self {
        Self {
            kind: PanelKind::Lcd,
            partial: Some(Shape::Rects),
            flash_area: Shape::Rects,
            refresh_ms: RefreshMs {
                flash: 0,
                full: 0,
                partial: 0,
            },
            ghost: None,
            buffer_bytes,
        }
    }
}

/// What a render was, for the refresh policy: [`DamageRects::kind`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameKind {
    /// The first frame of a new document (a load, a link, a form, back).
    Navigation,
    /// The page scrolled: the whole screen was written.
    Flip,
    /// Only what changed was written (also a full redraw of the same page and scroll, such
    /// as after an image arrived).
    #[default]
    Damage,
}

/// A refresh to start: its area and whether it flashes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refresh {
    pub area: RefreshArea,
    pub flash: bool,
}

/// [`Refresh::area`], owned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefreshArea {
    Screen,
    Rects(Vec<Rect>),
}

impl Refresh {
    /// The area as [`Panel::start_refresh`] takes it.
    pub fn as_area(&self) -> Area<'_> {
        match &self.area {
            RefreshArea::Screen => Area::Screen,
            RefreshArea::Rects(r) => Area::Rects(r),
        }
    }
}

/// Decides each refresh from the panel's caps, the frame's kind and its damage, and counts
/// the non-flashing refreshes against the ghost budget. Pure: no clock, no panel access.
///
/// - LCD: no refresh.
/// - Navigation, or the ghost budget used up: a flashing refresh of the whole screen, which
///   resets the count.
/// - Flip: a non-flashing whole-screen refresh, or a flashing one if the panel has no
///   non-flashing refresh.
/// - Damage: a non-flashing refresh in the panel's partial shape (rects as they are, or one
///   span of full-width rows, or the whole screen); a flashing one over the smallest
///   [`PanelCaps::flash_area`] if the panel has no non-flashing refresh.
#[derive(Clone, Debug)]
pub struct RefreshPolicy {
    width: u16,
    height: u16,
    /// Non-flashing refreshes since the last flashing full refresh.
    partials: u32,
    /// Their area in pixels.
    area: u64,
}

impl RefreshPolicy {
    /// For a screen of `width` x `height` pixels.
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            partials: 0,
            area: 0,
        }
    }

    /// The refresh for a frame of `kind` that wrote `damage`, or `None` (an LCD, or nothing
    /// written). Count it with [`record`](Self::record) once it started.
    pub fn decide(&self, caps: &PanelCaps, kind: FrameKind, damage: &[Rect]) -> Option<Refresh> {
        if caps.kind == PanelKind::Lcd || damage.is_empty() {
            return None;
        }
        let screen = Refresh {
            area: RefreshArea::Screen,
            flash: true,
        };
        let due = caps.ghost.is_some_and(|g| {
            self.partials >= g.partials || self.area >= u64::from(g.screens) * self.screen_px()
        });
        if kind == FrameKind::Navigation || due {
            return Some(screen);
        }
        let flip = kind == FrameKind::Flip;
        Some(match caps.partial {
            Some(_) if flip => Refresh {
                area: RefreshArea::Screen,
                flash: false,
            },
            Some(shape) => Refresh {
                area: self.shaped(shape, damage),
                flash: false,
            },
            None if flip => screen,
            None => Refresh {
                area: self.shaped(caps.flash_area, damage),
                flash: true,
            },
        })
    }

    /// Count a refresh that started: a flashing whole-screen one clears the ghost count, a
    /// non-flashing one adds to it.
    pub fn record(&mut self, refresh: &Refresh) {
        match (refresh.flash, &refresh.area) {
            (true, RefreshArea::Screen) => {
                self.partials = 0;
                self.area = 0;
            }
            (true, RefreshArea::Rects(_)) => {}
            (false, area) => {
                self.partials += 1;
                self.area += match area {
                    RefreshArea::Screen => self.screen_px(),
                    RefreshArea::Rects(r) => r.iter().map(|r| u64::from(r.area())).sum(),
                };
            }
        }
    }

    /// Non-flashing refreshes since the last flashing full refresh, and their area in pixels.
    pub fn ghost_count(&self) -> (u32, u64) {
        (self.partials, self.area)
    }

    fn screen_px(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    fn shaped(&self, shape: Shape, damage: &[Rect]) -> RefreshArea {
        match shape {
            Shape::Screen => RefreshArea::Screen,
            Shape::Rects => RefreshArea::Rects(damage.to_vec()),
            Shape::Rows => {
                let y0 = damage.iter().map(|r| r.y).min().unwrap_or(0);
                let y1 = damage.iter().map(|r| r.y + r.height).max().unwrap_or(0);
                RefreshArea::Rects(vec![Rect {
                    x: 0,
                    y: y0,
                    width: self.width,
                    height: y1 - y0,
                }])
            }
        }
    }
}

/// How long an e-paper page must be idle and untouched before [`Browser::present`] draws it.
pub const SETTLE_MS: u32 = 200;

/// While a page loads, [`Browser::present`] on e-paper draws at most this often, to show
/// progress.
pub const PROGRESS_MS: u32 = 3000;

/// How often to poll a busy panel.
const BUSY_POLL_MS: u32 = 10;

/// What [`Browser::present`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Presented {
    /// Nothing written: the panel is busy, or an e-paper page is not at rest. Call again
    /// after about `retry_ms` (sooner on input).
    Deferred { retry_ms: u32 },
    /// The damage was written (possibly none) and, on e-paper, `refresh` started.
    Done {
        damage: DamageRects,
        refresh: Option<Refresh>,
    },
}

/// `Browser`'s side of `present`: the policy's count and the times render at rest needs.
pub(crate) struct PresentState {
    pub policy: RefreshPolicy,
    /// Engine clock at the last touch, key or text input.
    pub last_input: f64,
    /// Engine clock at the last present that wrote.
    pub last_present: f64,
    /// Engine clock when `present` first saw the page busy (loading), while it stays so.
    pub busy_since: Option<f64>,
}

impl PresentState {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            policy: RefreshPolicy::new(width, height),
            last_input: f64::NEG_INFINITY,
            last_present: f64::NEG_INFINITY,
            busy_since: None,
        }
    }
}

impl<N: Net, S: BlobStore, H: ScriptHost, P: PanelPixel> Browser<N, S, H, P> {
    /// One device-loop step: if the panel is free (and, on e-paper, the page at rest), render
    /// the damage into the panel with [`Panel::write`] and start the refresh the
    /// [`RefreshPolicy`] picks. Never blocks.
    ///
    /// At rest means [`is_idle`](Self::is_idle) with no input for [`SETTLE_MS`], or, while
    /// a page loads, [`PROGRESS_MS`] since the last frame. On an LCD every call renders, as
    /// [`render`](Self::render) does. On an error the next call redraws everything.
    pub fn present<D: Panel<Format = P>>(&mut self, panel: &mut D) -> Result<Presented, D::Error> {
        if panel.busy() {
            return Ok(Presented::Deferred {
                retry_ms: BUSY_POLL_MS,
            });
        }
        let epaper = panel.caps().kind == PanelKind::Epaper;
        let now = self.engine.now_ms();
        if epaper && let Some(retry_ms) = self.rest_wait(now) {
            return Ok(Presented::Deferred { retry_ms });
        }
        let damage = self.render_with(|r, px| panel.write(r, px))?;
        if damage.is_empty() {
            return Ok(Presented::Done {
                damage,
                refresh: None,
            });
        }
        self.present.last_present = now;
        let refresh = self
            .present
            .policy
            .decide(panel.caps(), damage.kind(), damage.as_slice());
        if let Some(r) = &refresh {
            if let Err(e) = panel.start_refresh(r.as_area(), r.flash) {
                self.invalidate();
                return Err(e);
            }
            self.present.policy.record(r);
        }
        Ok(Presented::Done { damage, refresh })
    }

    /// Milliseconds until an e-paper frame may be drawn, or `None` if it may now.
    fn rest_wait(&mut self, now: f64) -> Option<u32> {
        let state = &mut self.present;
        let since = |t: f64| (now - t).max(0.0);
        let wait = if self.engine.is_idle() {
            state.busy_since = None;
            f64::from(SETTLE_MS) - since(state.last_input)
        } else {
            let start = *state.busy_since.get_or_insert(now);
            f64::from(PROGRESS_MS) - since(start.max(state.last_present))
        };
        (wait > 0.0).then(|| wait.ceil() as u32)
    }

    /// The screen box of the link or control a finger is pressing, while it is down and
    /// still a tap (not a drag): for a backend's instant press highlight, drawn without a
    /// raster. `None` when the press is not on a link or control.
    pub fn pressed_rect(&self) -> Option<Rect> {
        self.engine.pressed_rect()
    }
}
