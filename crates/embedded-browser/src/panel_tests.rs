//! Panel backends and the refresh model (e-paper chunk E2, ADR 0013): the policy per caps
//! profile, and `present` end to end against a fake e-paper panel that checks the contracts.

use std::collections::VecDeque;

use embedded_graphics_core::pixelcolor::{Gray2, Rgb565};
use embedded_graphics_core::prelude::Point;

use crate::*;

const W: u16 = 400;
const H: u16 = 300;

fn rect(x: u16, y: u16, width: u16, height: u16) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn epaper(partial: Option<Shape>, flash_area: Shape, ghost: Option<GhostBudget>) -> PanelCaps {
    PanelCaps {
        kind: PanelKind::Epaper,
        partial,
        flash_area,
        refresh_ms: RefreshMs {
            flash: 1000,
            full: 450,
            partial: 260,
        },
        ghost,
        buffer_bytes: 0,
    }
}

/// FastEPD at `Gray2`: partial updates over one row span.
fn rows_caps() -> PanelCaps {
    let ghost = GhostBudget {
        partials: 3,
        screens: 2,
    };
    epaper(Some(Shape::Rows), Shape::Rects, Some(ghost))
}

/// What a refresh looks like, to compare.
fn screen(flash: bool) -> Option<Refresh> {
    Some(Refresh {
        area: RefreshArea::Screen,
        flash,
    })
}

fn rects(r: &[Rect], flash: bool) -> Option<Refresh> {
    Some(Refresh {
        area: RefreshArea::Rects(r.to_vec()),
        flash,
    })
}

// --- RefreshPolicy, per caps profile ---

#[test]
fn an_lcd_needs_no_refresh() {
    let p = RefreshPolicy::new(W, H);
    let damage = [rect(0, 0, 10, 10)];
    for kind in [FrameKind::Navigation, FrameKind::Flip, FrameKind::Damage] {
        assert_eq!(p.decide(&PanelCaps::lcd(0), kind, &damage), None);
    }
}

#[test]
fn nothing_written_needs_no_refresh() {
    let p = RefreshPolicy::new(W, H);
    assert_eq!(p.decide(&rows_caps(), FrameKind::Navigation, &[]), None);
}

#[test]
fn rects_panels_refresh_the_damage_as_it_is() {
    // epdiy's GL16 at Gray4.
    let caps = epaper(Some(Shape::Rects), Shape::Rects, None);
    let p = RefreshPolicy::new(W, H);
    let damage = [rect(10, 20, 30, 40), rect(100, 200, 5, 5)];
    assert_eq!(
        p.decide(&caps, FrameKind::Damage, &damage),
        rects(&damage, false)
    );
    assert_eq!(
        p.decide(&caps, FrameKind::Navigation, &damage),
        screen(true)
    );
    assert_eq!(p.decide(&caps, FrameKind::Flip, &damage), screen(false));
}

#[test]
fn rows_panels_refresh_one_full_width_span() {
    let p = RefreshPolicy::new(W, H);
    let damage = [rect(10, 20, 30, 40), rect(100, 200, 5, 5)];
    assert_eq!(
        p.decide(&rows_caps(), FrameKind::Damage, &damage),
        rects(&[rect(0, 20, W, 185)], false)
    );
}

#[test]
fn panels_without_partials_flash_the_smallest_area_they_take() {
    // Spectra 6 (screen only), and FastEPD at Gray4 (a flashing update takes a rect).
    let damage = [rect(10, 20, 30, 40)];
    let p = RefreshPolicy::new(W, H);
    let spectra = epaper(None, Shape::Screen, None);
    assert_eq!(p.decide(&spectra, FrameKind::Damage, &damage), screen(true));
    let gray4 = epaper(None, Shape::Rects, None);
    assert_eq!(
        p.decide(&gray4, FrameKind::Damage, &damage),
        rects(&damage, true)
    );
    assert_eq!(p.decide(&gray4, FrameKind::Flip, &damage), screen(true));
    let rows = epaper(None, Shape::Rows, None);
    assert_eq!(
        p.decide(&rows, FrameKind::Damage, &damage),
        rects(&[rect(0, 20, W, 40)], true)
    );
}

#[test]
fn the_ghost_budget_counts_partials() {
    let caps = rows_caps(); // 3 partials or 2 screens
    let mut p = RefreshPolicy::new(W, H);
    let damage = [rect(0, 0, W, 10)];
    for _ in 0..3 {
        let r = p.decide(&caps, FrameKind::Damage, &damage).unwrap();
        assert!(!r.flash);
        p.record(&r);
    }
    assert_eq!(p.ghost_count(), (3, 3 * u64::from(W) * 10));
    let r = p.decide(&caps, FrameKind::Damage, &damage);
    assert_eq!(r, screen(true), "the 4th update clears the ghosting");
    p.record(&r.unwrap());
    assert_eq!(p.ghost_count(), (0, 0));
    // A flashing rect clears only its own area: the count stays.
    p.record(&rects(&damage, false).unwrap());
    p.record(&rects(&damage, true).unwrap());
    assert_eq!(p.ghost_count().0, 1);
}

#[test]
fn the_ghost_budget_counts_area_in_screens() {
    let caps = rows_caps(); // 3 partials or 2 screens
    let mut p = RefreshPolicy::new(W, H);
    let damage = [rect(0, 0, W, H)];
    for _ in 0..2 {
        let r = p.decide(&caps, FrameKind::Flip, &damage).unwrap();
        assert_eq!(Some(&r), screen(false).as_ref());
        p.record(&r);
    }
    assert_eq!(p.decide(&caps, FrameKind::Flip, &damage), screen(true));
}

#[test]
fn navigation_flashes_even_without_a_ghost_budget() {
    let caps = epaper(Some(Shape::Rects), Shape::Rects, None);
    let mut p = RefreshPolicy::new(W, H);
    let damage = [rect(0, 0, 10, 10)];
    for _ in 0..100 {
        let r = p.decide(&caps, FrameKind::Damage, &damage).unwrap();
        assert!(!r.flash);
        p.record(&r);
    }
    assert_eq!(
        p.decide(&caps, FrameKind::Navigation, &damage),
        screen(true)
    );
}

// --- A fake e-paper panel ---

/// A `Gray2` e-paper panel: a driver buffer, what the glass shows, and the contracts. A
/// refresh keeps it busy for `refresh_polls` calls of `busy`.
struct FakeEpaper {
    caps: PanelCaps,
    buffer: Vec<u8>,
    shown: Vec<u8>,
    /// Rects written and not yet covered by a refresh.
    uncovered: Vec<Rect>,
    refresh_polls: u32,
    busy_left: u32,
    refreshes: Vec<Refresh>,
    writes: usize,
    violations: Vec<String>,
}

impl FakeEpaper {
    fn new(caps: PanelCaps) -> Self {
        let n = usize::from(W) * usize::from(H);
        Self {
            caps,
            buffer: vec![0; n],
            shown: vec![0; n],
            uncovered: Vec::new(),
            refresh_polls: 3,
            busy_left: 0,
            refreshes: Vec::new(),
            writes: 0,
            violations: Vec::new(),
        }
    }

    fn copy(&mut self, r: Rect) {
        for y in r.y..r.y + r.height {
            let i = usize::from(y) * usize::from(W) + usize::from(r.x);
            let n = usize::from(r.width);
            self.shown[i..i + n].copy_from_slice(&self.buffer[i..i + n]);
        }
    }

    /// Poll until the refresh is over.
    fn wait(&mut self) {
        while self.busy() {}
    }

    fn assert_ok(&self) {
        assert!(self.violations.is_empty(), "{:?}", self.violations);
        assert!(
            self.uncovered.is_empty(),
            "never refreshed: {:?}",
            self.uncovered
        );
        assert!(
            self.shown == self.buffer,
            "the glass differs from the buffer"
        );
    }
}

impl Panel for FakeEpaper {
    type Format = Gray2;
    type Error = ();

    fn caps(&self) -> &PanelCaps {
        &self.caps
    }

    fn write(&mut self, r: Rect, px: &[u8]) -> Result<(), ()> {
        if self.busy_left > 0 {
            self.violations.push(format!("write {r:?} while busy"));
        }
        assert_eq!(px.len(), r.area() as usize);
        for (row, src) in px.chunks_exact(usize::from(r.width)).enumerate() {
            let i = (usize::from(r.y) + row) * usize::from(W) + usize::from(r.x);
            self.buffer[i..i + src.len()].copy_from_slice(src);
        }
        self.uncovered.push(r);
        self.writes += 1;
        Ok(())
    }

    fn start_refresh(&mut self, area: Area<'_>, flash: bool) -> Result<(), ()> {
        if self.busy_left > 0 {
            self.violations.push("refresh while busy".into());
        }
        let shape = if flash {
            Some(self.caps.flash_area)
        } else {
            self.caps.partial
        };
        let owned = match area {
            Area::Screen => {
                self.copy(rect(0, 0, W, H));
                self.uncovered.clear();
                RefreshArea::Screen
            }
            Area::Rects(rs) => {
                let rows = rs.len() == 1 && rs[0].x == 0 && rs[0].width == W;
                match shape {
                    Some(Shape::Rects) => {}
                    Some(Shape::Rows) if rows => {}
                    _ => self.violations.push(format!("{rs:?} for {shape:?}")),
                }
                for &r in rs {
                    self.copy(r);
                }
                let inside = |u: &Rect, r: &Rect| {
                    u.x >= r.x
                        && u.y >= r.y
                        && u.x + u.width <= r.x + r.width
                        && u.y + u.height <= r.y + r.height
                };
                self.uncovered.retain(|u| !rs.iter().any(|r| inside(u, r)));
                RefreshArea::Rects(rs.to_vec())
            }
        };
        self.refreshes.push(Refresh { area: owned, flash });
        self.busy_left = self.refresh_polls;
        Ok(())
    }

    fn busy(&mut self) -> bool {
        let busy = self.busy_left > 0;
        self.busy_left = self.busy_left.saturating_sub(1);
        busy
    }
}

/// Answers `http://t/page` with the page it was given, and every other URL with an error,
/// held until `release`.
struct HoldNet {
    page: String,
    next: u64,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
    held: Vec<ReqId>,
}

impl HoldNet {
    fn new(page: &str) -> Self {
        Self {
            page: page.into(),
            next: 0,
            done: VecDeque::new(),
            held: Vec::new(),
        }
    }

    fn release(&mut self) {
        for id in self.held.drain(..) {
            self.done
                .push_back((id, Err(NetError::Failed("released".into()))));
        }
    }
}

impl Net for HoldNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        if request.url == "http://t/page" {
            let mut r = Response::new(request.url, 200, self.page.as_bytes().to_vec());
            r.content_type = Some("text/html".into());
            self.done.push_back((id, Ok(r)));
        } else {
            self.held.push(id);
        }
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }
}

type Gray = Browser<HoldNet, NoStore, NoScripts, Gray2>;

const PAGE: &str = r##"<!doctype html><body style="margin:0;font:20px sans-serif">
<a id="link" href="#top" style="display:block;margin:10px;width:120px;height:40px">a link</a>
<p id="text">plain text</p>
<label id="lab" style="display:block;width:150px"><input id="cb" type="checkbox"> check</label>
<div style="height:2000px"></div>
<button id="fixed" style="position:fixed;left:200px;top:250px;width:80px;height:30px">fixed</button>
</body>"##;

fn config() -> Config {
    Config {
        width: W,
        height: H,
        strip_margin: 0,
        keyboard: false,
        ..Config::default()
    }
}

fn open(page: &str) -> Gray {
    let mut b = Browser::new(config(), HoldNet::new(page)).with_format::<Gray2>();
    b.engine.set_clock(0.0);
    b.load("http://t/page");
    for _ in 0..100 {
        b.tick();
    }
    b
}

fn at<N: Net, P: PanelPixel>(b: &mut Browser<N, NoStore, NoScripts, P>, ms: f64) {
    b.engine.set_clock(ms);
}

fn centre<N: Net, P: PanelPixel>(b: &Browser<N, NoStore, NoScripts, P>, id: &str) -> Point {
    b.engine.center(b.element_by_id(id).expect(id))
}

fn done(p: Presented) -> (DamageRects, Option<Refresh>) {
    match p {
        Presented::Done { damage, refresh } => (damage, refresh),
        Presented::Deferred { retry_ms } => panic!("deferred for {retry_ms} ms"),
    }
}

// --- present end to end ---

#[test]
fn present_flashes_a_navigation_then_refreshes_damage_as_a_row_span() {
    let mut b = open(PAGE);
    assert!(b.is_idle());
    let mut panel = FakeEpaper::new(rows_caps());
    at(&mut b, 1000.0);
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Navigation);
    assert_eq!(refresh, screen(true));
    // While the refresh runs, nothing is written.
    let writes = panel.writes;
    assert!(matches!(
        b.present(&mut panel).unwrap(),
        Presented::Deferred { .. }
    ));
    assert_eq!(panel.writes, writes);
    panel.wait();

    // A tap on the checkbox: not at rest until the settle time has passed.
    at(&mut b, 2000.0);
    let p = centre(&b, "cb");
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    for _ in 0..10 {
        b.tick();
    }
    at(&mut b, 2050.0);
    assert_eq!(
        b.present(&mut panel).unwrap(),
        Presented::Deferred { retry_ms: 150 }
    );
    at(&mut b, 2200.0);
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Damage);
    let Some(Refresh {
        area: RefreshArea::Rects(span),
        flash: false,
    }) = refresh
    else {
        panic!("{refresh:?}");
    };
    assert_eq!((span.len(), span[0].x, span[0].width), (1, 0, W));
    // The checkbox's rows, down to the fixed button, which is repainted over any write.
    let cb = centre(&b, "cb").y as u16;
    assert!(
        span[0].y < cb && cb < span[0].y + span[0].height,
        "{span:?}"
    );
    assert!(span[0].height < H, "{span:?}");
    panel.wait();
    panel.assert_ok();
}

#[test]
fn a_scroll_is_a_flip_and_a_redraw_is_damage() {
    let mut b = open(PAGE);
    let mut panel = FakeEpaper::new(rows_caps());
    at(&mut b, 1000.0);
    done(b.present(&mut panel).unwrap());
    panel.wait();
    b.scroll_by(200);
    b.tick();
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Flip);
    assert_eq!(refresh, screen(false));
    panel.wait();
    // A full redraw of the same page at the same scroll (after an image, or `invalidate`).
    b.invalidate();
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Damage);
    assert_eq!(refresh.map(|r| r.flash), Some(false));
    panel.wait();
    panel.assert_ok();
}

#[test]
fn a_loading_page_shows_progress_and_a_late_image_is_damage() {
    let page = r#"<body style="margin:0"><p>text</p><img src="http://t/a.png" width="50" height="50"></body>"#;
    let mut b = open(page);
    assert!(!b.is_idle(), "the image is held");
    let mut panel = FakeEpaper::new(rows_caps());
    at(&mut b, 1000.0);
    assert_eq!(
        b.present(&mut panel).unwrap(),
        Presented::Deferred { retry_ms: 3000 }
    );
    at(&mut b, 4000.0);
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Navigation);
    assert_eq!(refresh, screen(true));
    panel.wait();
    b.net_mut().release();
    for _ in 0..10 {
        b.tick();
    }
    assert!(b.is_idle());
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Damage);
    assert_eq!(refresh.map(|r| r.flash), Some(false));
    panel.wait();
    panel.assert_ok();
}

#[test]
fn present_with_nothing_to_draw_starts_no_refresh() {
    let mut b = open(PAGE);
    let mut panel = FakeEpaper::new(rows_caps());
    at(&mut b, 1000.0);
    done(b.present(&mut panel).unwrap());
    panel.wait();
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert!(damage.is_empty());
    assert_eq!(refresh, None);
    assert_eq!(panel.refreshes.len(), 1);
}

#[test]
fn the_ghost_budget_flashes_during_a_session() {
    let mut b = open(PAGE);
    let mut panel = FakeEpaper::new(rows_caps()); // 3 partials or 2 screens
    let mut t = 1000.0;
    at(&mut b, t);
    done(b.present(&mut panel).unwrap());
    for _ in 0..4 {
        panel.wait();
        t += 1000.0;
        at(&mut b, t);
        let p = centre(&b, "cb");
        b.touch(TouchEvent::Down(p));
        b.touch(TouchEvent::Up(p));
        b.tick();
        at(&mut b, t + 500.0);
        done(b.present(&mut panel).unwrap());
    }
    panel.wait();
    let flashes: Vec<bool> = panel.refreshes.iter().map(|r| r.flash).collect();
    assert_eq!(flashes, [true, false, false, false, true]);
    panel.assert_ok();
}

/// An LCD that records into a framebuffer: `present` writes what `render_raw` does.
struct FakeLcd {
    caps: PanelCaps,
    fb: Vec<u16>,
}

impl Panel for FakeLcd {
    type Format = Rgb565;
    type Error = ();

    fn caps(&self) -> &PanelCaps {
        &self.caps
    }

    fn write(&mut self, r: Rect, px: &[u16]) -> Result<(), ()> {
        for (row, src) in px.chunks_exact(usize::from(r.width)).enumerate() {
            let i = (usize::from(r.y) + row) * usize::from(W) + usize::from(r.x);
            self.fb[i..i + src.len()].copy_from_slice(src);
        }
        Ok(())
    }

    fn start_refresh(&mut self, _: Area<'_>, _: bool) -> Result<(), ()> {
        panic!("an LCD is not refreshed");
    }

    fn busy(&mut self) -> bool {
        false
    }
}

#[test]
fn on_an_lcd_present_writes_what_render_raw_does_without_waiting() {
    let open_lcd = || {
        let mut b = Browser::new(config(), HoldNet::new(PAGE));
        b.engine.set_clock(0.0);
        b.load("http://t/page");
        for _ in 0..100 {
            b.tick();
        }
        b
    };
    let n = usize::from(W) * usize::from(H);
    let mut a = open_lcd();
    let mut fb = vec![0u16; n];
    a.render_raw(&mut fb, usize::from(W));
    let mut b = open_lcd();
    let mut panel = FakeLcd {
        caps: PanelCaps::lcd(0),
        fb: vec![0; n],
    };
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Navigation);
    assert_eq!(refresh, None);
    assert!(panel.fb == fb);
    // Right after input there is no wait for rest.
    let p = centre(&b, "cb");
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    b.tick();
    a.touch(TouchEvent::Down(p));
    a.touch(TouchEvent::Up(p));
    a.tick();
    a.render_raw(&mut fb, usize::from(W));
    let (damage, _) = done(b.present(&mut panel).unwrap());
    assert!(!damage.is_empty());
    assert!(panel.fb == fb);
}

// --- pressed_rect ---

#[test]
fn pressed_rect_is_the_link_or_control_under_a_tap() {
    let mut b = open(PAGE);
    let link = centre(&b, "link");
    b.touch(TouchEvent::Down(link));
    assert_eq!(b.pressed_rect(), Some(rect(10, 10, 120, 40)));
    b.touch(TouchEvent::Up(link));
    assert_eq!(b.pressed_rect(), None, "released");

    // A press on plain text has nothing to highlight; one on a label's text is the label.
    let text = centre(&b, "text");
    b.touch(TouchEvent::Down(text));
    assert_eq!(b.pressed_rect(), None);
    b.touch(TouchEvent::Up(text));
    let lab = centre(&b, "lab");
    b.touch(TouchEvent::Down(lab));
    let r = b.pressed_rect().expect("label");
    assert!(r.contains(lab.x as u16, lab.y as u16), "{r:?}");

    // A drag is not a press.
    b.touch(TouchEvent::Move(Point::new(lab.x, lab.y + 40)));
    assert_eq!(b.pressed_rect(), None, "dragged");
    b.touch(TouchEvent::Up(Point::new(lab.x, lab.y + 40)));
}

#[test]
fn pressed_rect_is_on_the_screen_when_scrolled_and_for_fixed_boxes() {
    let mut b = open(PAGE);
    b.scroll_by(30);
    b.tick();
    let link = centre(&b, "link");
    assert_eq!(link.y, 0, "the link's centre, page y 30, is at the top");
    b.touch(TouchEvent::Down(Point::new(link.x, 5)));
    assert_eq!(b.pressed_rect(), Some(rect(10, 0, 120, 20)), "clipped");
    b.touch(TouchEvent::Up(Point::new(link.x, 5)));

    b.touch(TouchEvent::Down(Point::new(240, 265)));
    let fixed = b.pressed_rect().expect("fixed");
    assert_eq!((fixed.x, fixed.y), (200, 250), "{fixed:?}");
    assert!(fixed.contains(240, 265), "{fixed:?}");
    b.touch(TouchEvent::Up(Point::new(240, 265)));
}

// --- Snap motion: PaintQuality::Simplified ---

/// Press `#tap` on the effects page and step a 16 ms clock until it settles: how many
/// renders wrote something.
fn press_frames(quality: PaintQuality) -> usize {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testpages/effects.html");
    let url = url::Url::from_file_path(std::path::absolute(path).unwrap()).unwrap();
    let config = Config {
        paint_quality: quality,
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.engine.set_clock(0.0);
    b.load(url.as_str());
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    let tap = b.engine.center(b.element_by_id("tap").unwrap());
    b.touch(TouchEvent::Down(tap));
    let mut frames = 0;
    for i in 1..100 {
        b.tick();
        let damage = b.render_raw(&mut fb, 1024);
        if !damage.is_empty() {
            frames += 1;
        }
        if b.is_idle() {
            break;
        }
        b.engine.set_clock(f64::from(i) * 16.0);
    }
    frames
}

#[test]
fn under_simplified_paint_a_transition_draws_its_end_state_once() {
    assert_eq!(press_frames(PaintQuality::Simplified), 1);
    assert!(press_frames(PaintQuality::Exact) > 5);
}

#[test]
fn pressed_rect_unites_an_inline_links_line_fragments() {
    let page = r##"<body style="margin:0;font:20px sans-serif"><p style="margin:0;width:100px">go <a id="il" href="#x">a link over two lines</a></p></body>"##;
    let mut b = open(page);
    b.touch(TouchEvent::Down(Point::new(60, 10)));
    let r = b.pressed_rect().expect("inline link");
    assert!(r.contains(60, 10) && r.height > 30, "{r:?}");
}

#[test]
fn a_page_mode_swipe_presents_one_flip_after_the_settle_time() {
    let config = Config {
        scroll: ScrollMode::page(H),
        ..config()
    };
    let mut b = Browser::new(config, HoldNet::new(PAGE)).with_format::<Gray2>();
    at(&mut b, 0.0);
    b.load("http://t/page");
    for _ in 0..100 {
        b.tick();
    }
    let mut panel = FakeEpaper::new(rows_caps());
    at(&mut b, 1000.0);
    done(b.present(&mut panel).unwrap());
    panel.wait();
    // A swipe up over a third of the screen.
    at(&mut b, 2000.0);
    b.touch(TouchEvent::Down(Point::new(200, 250)));
    for y in (150..250).rev().step_by(20) {
        b.touch(TouchEvent::Move(Point::new(200, y)));
        b.tick();
        assert_eq!(b.scroll_y(), 0);
        assert!(matches!(
            b.present(&mut panel).unwrap(),
            Presented::Deferred { .. }
        ));
    }
    b.touch(TouchEvent::Up(Point::new(200, 150)));
    b.tick();
    assert_eq!(b.scroll_y(), u32::from(H - H / 10));
    at(&mut b, 2200.0);
    let (damage, refresh) = done(b.present(&mut panel).unwrap());
    assert_eq!(damage.kind(), FrameKind::Flip);
    assert_eq!(refresh, screen(false));
    panel.wait();
    panel.assert_ok();
}
