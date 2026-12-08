//! Speed suite (feature `bench`, docs/m1/p4-speed-estimate.md): each page goes through the
//! public API as on a device, and every step is timed with [`Instant`]. Under QEMU with
//! `-icount shift=0` a guest microsecond is a thousand instructions, so the P4 firmware
//! prints instruction counts; on a host it prints real time.
//!
//! Per page: load (parse, style, cut, layout, rest), the first full frame, the cache fill,
//! a press on a link or card (restyle, then the damage-limited re-raster, then the frames of a
//! transition if the pressed element has one), and a drag of
//! [`DRAG_STEPS`] steps of [`DRAG_STEP_PX`] (each a move, a tick and a render), then the
//! catch-up of the bands the drag brought into the cache. Nothing in a timed step prints,
//! sleeps or waits.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use embedded_graphics_core::prelude::Point;

use crate::instrument::{Phase, take_phases};
use crate::{Browser, Config, Net, NetError, ReqId, Request, Response, TouchEvent};

pub const DRAG_STEPS: usize = 10;
/// 16 px per frame is 320 px/s at 20 fps, a steady finger.
pub const DRAG_STEP_PX: i32 = 16;
/// Pressed element's highlight, added to the page's head (the corpus has no `:active` rules).
const HIGHLIGHT: &str = "background:#ffd54f";
const TAP_ID: &str = "eb-speed-tap";
/// Rows of strip cache beyond the screen: 8 bands, ahead of the drag's 180 px.
const STRIP_MARGIN: u16 = 256;

/// One corpus page.
pub struct Page<'a> {
    pub name: &'a str,
    pub html: &'a str,
    pub tap: Tap<'a>,
}

/// The corpus heap-cap uses (testpages/), in order, with what the press lands on: a card on
/// the dashboard (M0's highlight case), the first link, or on bigpage and textpage the first
/// heading (their first links are inline in long paragraphs, where a box centre misses them).
/// A name ending in [`SIMPLIFIED`] is the page without it, measured with
/// `PaintQuality::Simplified`.
pub const CORPUS: [(&str, Tap<'static>); 7] = [
    ("dashboard", Tap::Id("card-0")),
    ("article", Tap::FirstLink),
    ("links", Tap::FirstLink),
    ("bigpage", Tap::Id("s0")),
    ("textpage", Tap::Id("t0")),
    ("effects", Tap::Id("tap")),
    ("effects-simplified", Tap::Id("tap")),
];

/// The suffix of a corpus name measured with `PaintQuality::Simplified`.
pub const SIMPLIFIED: &str = "-simplified";

/// What the press lands on.
#[derive(Clone, Copy, Debug)]
pub enum Tap<'a> {
    /// The element with this id.
    Id(&'a str),
    /// The page's first link.
    FirstLink,
}

/// Run every page and report one `speed:` line each, then `speed: done`. Values are
/// microseconds (`_us`), pixels (`_px`) or counts; a step that does not apply (a page that
/// does not scroll) is left out.
/// `heap_used` is the board's heap reading ([`Config::heap_used`]), so the suite times the
/// measured-bytes check as the device runs it.
pub fn run(pages: &[Page], heap_used: Option<fn() -> usize>, out: &mut dyn FnMut(&str)) {
    for page in pages {
        let line = match measure(page, heap_used) {
            Ok(fields) => fields
                .iter()
                .map(|(k, v)| format!(" {k}={v}"))
                .collect::<String>(),
            Err(e) => format!(" FAIL {e}"),
        };
        out(&format!("speed: page={}{line}", page.name));
    }
    out("speed: done");
}

fn us(d: Duration) -> u64 {
    d.as_micros() as u64
}

fn measure(
    page: &Page,
    heap_used: Option<fn() -> usize>,
) -> Result<Vec<(&'static str, u64)>, String> {
    // The P4 defaults, but a cache window of 8 bands below the screen instead of 19: enough
    // for the drag, and the emulator's run stays short. The fill is reported, not judged.
    let config = Config {
        strip_margin: STRIP_MARGIN,
        heap_used,
        paint_quality: if page.name.ends_with(SIMPLIFIED) {
            crate::PaintQuality::Simplified
        } else {
            crate::PaintQuality::Exact
        },
        ..Config::default()
    };
    let slop = i32::from(config.tap_slop);
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let mut fields = Vec::new();
    let mut fb = vec![0u16; w * h];

    let (id, html) = match page.tap {
        Tap::Id(id) => (id, page.html.to_owned()),
        Tap::FirstLink => (
            TAP_ID,
            page.html
                .replacen("<a ", &format!("<a id=\"{TAP_ID}\" "), 1),
        ),
    };
    // In the head: a rule at the end of the document would be lost when the page is cut.
    let style = format!("<style>#{id}:active{{{HIGHLIGHT}}}</style>");
    let html = match html.find("</head>") {
        Some(i) => format!("{}{style}{}", &html[..i], &html[i..]),
        None => format!("{style}{html}"),
    };
    let url = format!("mem:///{}.html", page.name);
    let mut browser = Browser::new(config, MemNet::new(&url, html.into_bytes()));

    // Load: everything until idle. The phases are summed over every resolve of the load.
    take_phases();
    let t = Instant::now();
    browser.load(&url);
    let mut ticks = 0;
    while !browser.is_idle() {
        browser.tick();
        ticks += 1;
        if ticks > 10_000 {
            return Err("page did not settle".into());
        }
    }
    let load = t.elapsed();
    let phases = take_phases();
    let named = ["parse_us", "style_us", "cut_us", "layout_us"];
    for (name, d) in named.iter().zip(phases) {
        fields.push((*name, us(d)));
    }
    let rest = load.saturating_sub(phases.iter().sum());
    fields.push(("rest_us", us(rest)));
    fields.push(("load_us", us(load)));
    fields.push(("ticks", ticks));

    // The first frame: every visible band rasterized.
    take_phases();
    let t = Instant::now();
    let damage = browser.render_raw(&mut fb, w);
    fields.push(("frame_us", us(t.elapsed())));
    raster_split(
        &mut fields,
        ["frame_scene_us", "frame_fine_us", "frame_convert_us"],
    );
    if damage.area() as usize != w * h {
        return Err(format!("first frame wrote {} px", damage.area()));
    }

    // The idle loop fills the strip cache, one band per tick.
    let bands = fill(&mut browser);
    fields.push(("fill_us", us(bands.0)));
    fields.push(("fill_bands", bands.1 as u64));

    // Press: the restyle and relayout tick, then the damaged rects only.
    let p = center(&browser, id).ok_or_else(|| format!("no #{id}"))?;
    if !(0..w as i32).contains(&p.x) || !(0..h as i32).contains(&p.y) {
        return Err(format!("#{id} at {p:?} is off screen"));
    }
    let t = Instant::now();
    browser.touch(TouchEvent::Down(p));
    browser.tick();
    fields.push(("tap_restyle_us", us(t.elapsed())));
    take_phases();
    let t = Instant::now();
    let damage = browser.render_raw(&mut fb, w);
    fields.push(("tap_raster_us", us(t.elapsed())));
    raster_split(
        &mut fields,
        ["tap_scene_us", "tap_fine_us", "tap_convert_us"],
    );
    fields.push(("tap_px", u64::from(damage.area())));
    // A transition on the pressed element: every frame until it settles (a tick and a render
    // each, as a device loop runs them).
    let (mut frames, mut painted, mut px) = (0u64, Duration::ZERO, 0u64);
    let span = Instant::now();
    for _ in 0..10_000 {
        if browser.is_idle() {
            break;
        }
        let t = Instant::now();
        browser.tick();
        let damage = browser.render_raw(&mut fb, w);
        if !damage.is_empty() {
            frames += 1;
            painted += t.elapsed();
            px += u64::from(damage.area());
        }
    }
    // The transition lasts its duration whatever a frame costs: the gated figure is a frame.
    fields.push(("tap_anim_span", us(span.elapsed())));
    fields.push(("tap_anim_frames", frames));
    if let (Some(frame), Some(px)) = (us(painted).checked_div(frames), px.checked_div(frames)) {
        fields.push(("tap_anim_frame_us", frame));
        fields.push(("tap_anim_px", px));
    }
    // A transition's first frame still shows the old value.
    if damage.is_empty() && frames == 0 {
        return Err("the press damaged nothing".into());
    }

    // Drag: the same finger leaves the slop (cancelling the press), the cache refills, then
    // the timed steps. A step is what a device loop does per frame: the move, a tick (which
    // may rasterize one band the window gained) and the render (the blit).
    let mut y = p.y - 2 * slop;
    browser.touch(TouchEvent::Move(Point::new(p.x, y)));
    browser.tick();
    browser.render_raw(&mut fb, w);
    fill(&mut browser);
    browser.render_raw(&mut fb, w);
    let start = browser.scroll_y();
    let (mut min, mut max) = (Duration::MAX, Duration::ZERO);
    let (mut total, mut blit) = (Duration::ZERO, Duration::ZERO);
    for _ in 0..DRAG_STEPS {
        y -= DRAG_STEP_PX;
        let t = Instant::now();
        browser.touch(TouchEvent::Move(Point::new(p.x, y)));
        browser.tick();
        let r = Instant::now();
        browser.render_raw(&mut fb, w);
        blit += r.elapsed();
        let step = t.elapsed();
        (min, max) = (min.min(step), max.max(step));
        total += step;
    }
    // The finger rests: the ticks after the drag rasterize the bands it brought into the
    // cache window, one per tick (the drag frames only blitted).
    let catchup = fill(&mut browser);
    browser.touch(TouchEvent::Up(Point::new(p.x, y)));
    let scrolled = browser.scroll_y() - start;
    if scrolled == (DRAG_STEPS as i32 * DRAG_STEP_PX) as u32 {
        fields.push(("drag_min_us", us(min)));
        fields.push(("drag_max_us", us(max)));
        fields.push(("drag_mean_us", us(total) / DRAG_STEPS as u64));
        fields.push(("drag_blit_us", us(blit) / DRAG_STEPS as u64));
        fields.push(("drag_catchup_us", us(catchup.0)));
        fields.push(("drag_catchup_bands", catchup.1 as u64));
    } else {
        // Too short to scroll the whole drag: no figure rather than a partial one.
        fields.push(("drag_px", u64::from(scrolled)));
    }
    Ok(fields)
}

/// Where a render's raster time went since the last [`take_phases`]: Blitz's scene walk
/// (with vello_cpu's flattening and binning), vello_cpu's fine raster, the RGB565 conversion.
fn raster_split(fields: &mut Vec<(&'static str, u64)>, keys: [&'static str; 3]) {
    let p = take_phases();
    let (scene, render, convert) = (
        p[Phase::Scene as usize],
        p[Phase::Fine as usize],
        p[Phase::Convert as usize],
    );
    fields.push((keys[0], us(scene)));
    fields.push((keys[1], us(render.saturating_sub(scene))));
    fields.push((keys[2], us(convert)));
}

/// Tick until the strip cache window is complete: the time and the bands rasterized.
fn fill<N: Net>(browser: &mut Browser<N>) -> (Duration, usize) {
    let t = Instant::now();
    let mut bands = 0;
    loop {
        let before = browser.raster.cached_bands();
        browser.tick();
        if browser.raster.cached_bands() <= before {
            return (t.elapsed(), bands);
        }
        bands += 1;
    }
}

/// The centre of element `id`'s box, in page pixels (the page is at the top).
fn center<N: Net>(browser: &Browser<N>, id: &str) -> Option<Point> {
    let doc = browser.engine.doc()?;
    let node = doc.get_node(doc.get_element_by_id(id)?)?;
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    Some(Point::new(
        (p.x + s.width / 2.0) as i32,
        (p.y + s.height / 2.0) as i32,
    ))
}

/// Serves one page from memory; everything else fails at once.
struct MemNet {
    url: String,
    body: Vec<u8>,
    next: u64,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl MemNet {
    fn new(url: &str, body: Vec<u8>) -> Self {
        Self {
            url: url.to_owned(),
            body,
            next: 0,
            done: VecDeque::new(),
        }
    }
}

impl Net for MemNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        let result = if request.url == self.url {
            let mut r = Response::new(request.url, 200, self.body.clone());
            r.content_type = Some("text/html".into());
            Ok(r)
        } else {
            Err(NetError::Failed(format!("not in memory: {}", request.url)))
        };
        self.done.push_back((id, result));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_reports_every_step() {
        let page = Page {
            name: "links",
            html: include_str!("../../../testpages/links.html"),
            tap: Tap::FirstLink,
        };
        let mut lines = Vec::new();
        run(&[page], None, &mut |l| lines.push(l.to_owned()));
        assert_eq!(lines.last().map(String::as_str), Some("speed: done"));
        for key in [
            "parse_us=",
            "layout_us=",
            "frame_us=",
            "tap_raster_us=",
            "drag_max_us=",
        ] {
            assert!(lines[0].contains(key), "{key} missing: {}", lines[0]);
        }
    }
}
