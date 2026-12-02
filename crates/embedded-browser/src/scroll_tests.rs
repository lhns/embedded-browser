//! Scrolling with the strip cache (slice 3): offsets against a full render, cache hits and
//! misses, the memory bound, drag, fling and fixed boxes.

use embedded_graphics_core::prelude::Point;

use crate::engine::RASTERS;
use crate::*;

const W: usize = 1024;
const H: usize = 600;

fn page_url(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testpages")
        .join(name);
    url::Url::from_file_path(std::path::absolute(path).unwrap())
        .unwrap()
        .to_string()
}

fn settle(b: &mut Browser<FileNet>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

/// A page open and painted once, as a panel framebuffer.
fn open(name: &str) -> (Browser<FileNet>, Vec<u16>) {
    let mut b = Browser::new(Config::default(), FileNet::default());
    b.load(&page_url(name));
    settle(&mut b);
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    (b, fb)
}

fn rasters() -> usize {
    RASTERS.with(|c| c.get())
}

/// What a full-screen paint at the current scroll gives.
fn reference(b: &mut Browser<FileNet>) -> Vec<u16> {
    b.engine.reference_frame(&mut b.raster)
}

fn assert_same(fb: &[u16], expected: &[u16], what: &str) {
    let bad: Vec<_> = (0..W * H)
        .filter(|&i| fb[i] != expected[i])
        .map(|i| (i % W, i / W))
        .collect();
    assert!(
        bad.is_empty(),
        "{what}: {} pixels differ, first at {:?}",
        bad.len(),
        bad.first()
    );
}

/// Like [`assert_same`], but a few pixels may differ by one RGB565 step per channel: vello_cpu
/// rasterizes in 4-row tiles, so the same scene shifted by a row count that is not a multiple
/// of 4 can round a glyph edge differently (seen on one pixel of article.html's caption).
fn assert_close(fb: &[u16], expected: &[u16], what: &str) {
    let step = |a: u16, b: u16| {
        let d = |shift: u16, mask: u16| ((a >> shift) & mask).abs_diff((b >> shift) & mask);
        d(11, 0x1f).max(d(5, 0x3f)).max(d(0, 0x1f))
    };
    let bad: Vec<_> = (0..W * H).filter(|&i| fb[i] != expected[i]).collect();
    let far = bad.iter().find(|&&i| step(fb[i], expected[i]) > 1);
    assert!(
        bad.len() <= 16 && far.is_none(),
        "{what}: {} pixels differ, first beyond one step at {:?}",
        bad.len(),
        far.map(|&i| (i % W, i / W))
    );
}

fn at(ms: f64, b: &mut Browser<FileNet>) {
    b.engine.set_clock(ms);
}

#[test]
fn scrolled_frame_equals_a_full_render_at_that_offset() {
    for page in ["scroll.html", "links.html", "article.html"] {
        let (mut b, mut fb) = open(page);
        let mut checked = 0;
        for dy in [37, 563, 1001, 5000, -2000, 123] {
            if !b.scroll_by(dy) {
                continue;
            }
            settle(&mut b);
            let damage = b.render_raw(&mut fb, W);
            assert!(!damage.is_empty(), "{page}: scrolled without damage");
            let expected = reference(&mut b);
            assert_close(&fb, &expected, &format!("{page} at {}", b.scroll_y()));
            checked += 1;
        }
        assert!(checked >= 3, "{page} is too short to scroll");
    }
}

#[test]
fn scrolling_within_the_cache_rasters_nothing() {
    let (mut b, mut fb) = open("scroll.html");
    // Prefetch the window: one band per tick, nothing else to do.
    for _ in 0..80 {
        b.tick();
    }
    let before = rasters();
    for dy in [200, 300, -150, 100] {
        assert!(b.scroll_by(dy));
        b.tick();
        // `tick` may top up the window; the render itself must not raster.
        let r = rasters();
        b.render_raw(&mut fb, W);
        assert_eq!(rasters(), r, "render at {} rastered", b.scroll_y());
        let expected = reference(&mut b);
        assert_same(&fb, &expected, &format!("hit at {}", b.scroll_y()));
    }
    // The ticks in between only prefetched, one band each.
    assert!(rasters() - before <= 4);
}

#[test]
fn a_cache_miss_shows_the_background_then_fills_one_band_per_tick() {
    let (mut b, mut fb) = open("scroll.html");
    at(0.0, &mut b);
    let p = Point::new(500, 500);
    b.touch(TouchEvent::Down(p));
    // A long drag lands far outside the cache window.
    b.touch(TouchEvent::Move(Point::new(500, 500 - 3000)));
    assert_eq!(b.scroll_y(), 3000);
    let r0 = rasters();
    let damage = b.render_raw(&mut fb, W);
    assert_eq!(rasters(), r0, "a scrolling render does not raster");
    // The whole screen, plus the fixed boxes over it.
    assert!(damage.area() >= (W * H) as u32, "{damage:?}");
    assert!(
        fb[60 * W..540 * W].iter().all(|&p| p == 0xffff),
        "strips that are not ready show the background (the fixed boxes are on top)"
    );
    // One band per tick, and each ready band shows up in the next render.
    let mut ready = 0;
    for _ in 0..40 {
        let before = rasters();
        b.tick();
        assert!(rasters() - before <= 1, "more than one band in a tick");
        ready += rasters() - before;
        let before = rasters();
        b.render_raw(&mut fb, W);
        assert_eq!(rasters(), before);
    }
    assert!(ready >= 19, "the screen is 19 bands high; {ready} ready");
    let expected = reference(&mut b);
    // One pixel can still differ by a step: a band and the full canvas round a glyph edge
    // differently, which the dither can turn into a different level.
    assert_close(&fb, &expected, "after filling");
    // Letting go at rest changes nothing visible.
    let filled = fb.clone();
    b.touch(TouchEvent::Up(Point::new(500, 500 - 3000)));
    b.render_raw(&mut fb, W);
    assert_same(&fb, &filled, "after release");
}

/// A drag of `steps` frames of 16 px (a move, a tick and a render each): the rasters it made.
fn drag(b: &mut Browser<FileNet>, fb: &mut [u16], steps: i32) -> usize {
    let r0 = rasters();
    b.touch(TouchEvent::Down(Point::new(500, 560)));
    // Past the tap slop first.
    b.touch(TouchEvent::Move(Point::new(500, 540)));
    for i in 1..=steps {
        b.touch(TouchEvent::Move(Point::new(500, 540 - 16 * i)));
        b.tick();
        b.render_raw(fb, W);
    }
    rasters() - r0
}

#[test]
fn a_drag_frame_only_blits_and_the_cache_catches_up_once_the_finger_rests() {
    let (mut b, mut fb) = open("scroll.html");
    at(0.0, &mut b);
    for _ in 0..80 {
        b.tick();
    }
    // 512 px: within the cache window of one screen ahead, but bands enter the window.
    assert_eq!(
        drag(&mut b, &mut fb, 32),
        0,
        "a frame that scrolls rasterizes nothing"
    );
    // The finger rests: each tick without a move rasterizes at most one band.
    let mut caught_up = 0;
    for _ in 0..40 {
        let before = rasters();
        b.tick();
        assert!(rasters() - before <= 1, "more than one band in a tick");
        caught_up += rasters() - before;
        b.render_raw(&mut fb, W);
    }
    assert!(
        caught_up >= 10,
        "the bands the drag brought in: {caught_up}"
    );
    let expected = reference(&mut b);
    assert_close(&fb, &expected, "after the catch-up");
}

#[test]
fn a_fling_past_the_cache_keeps_filling_one_band_per_tick() {
    let (mut b, mut fb) = open("scroll.html");
    at(0.0, &mut b);
    for _ in 0..80 {
        b.tick();
    }
    b.touch(TouchEvent::Down(Point::new(300, 560)));
    for i in 1..=5 {
        at(f64::from(i) * 16.0, &mut b);
        b.touch(TouchEvent::Move(Point::new(300, 560 - i * 60)));
    }
    at(96.0, &mut b);
    b.touch(TouchEvent::Up(Point::new(300, 260)));
    let (mut t, mut during) = (96.0, 0);
    for _ in 0..600 {
        t += 16.0;
        at(t, &mut b);
        let before = rasters();
        b.tick();
        assert!(
            rasters() - before <= 1,
            "more than one band in a fling tick"
        );
        during += rasters() - before;
        b.render_raw(&mut fb, W);
        if b.is_idle() {
            break;
        }
    }
    assert!(b.scroll_y() > 900, "flung past the cache: {}", b.scroll_y());
    assert!(during > 0, "the fling filled bands as it went");
    // At rest the first render only completes what the fling did not reach.
    let before = rasters();
    b.render_raw(&mut fb, W);
    assert!(
        rasters() - before < 19,
        "the whole screen was left to the render"
    );
}

#[test]
fn a_scroll_raster_budget_lets_drag_frames_rasterize() {
    let config = Config {
        scroll_raster_budget_us: u32::MAX - 1,
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.load(&page_url("scroll.html"));
    settle(&mut b);
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    for _ in 0..80 {
        b.tick();
    }
    assert!(
        drag(&mut b, &mut fb, 32) > 0,
        "a band per frame within the budget"
    );
}

#[test]
fn a_page_at_rest_completes_missing_strips_in_render() {
    let (mut b, mut fb) = open("scroll.html");
    assert!(b.scroll_by(4000));
    // No tick in between: render itself rasters the visible bands.
    b.render_raw(&mut fb, W);
    let expected = reference(&mut b);
    assert_same(&fb, &expected, "jump");
}

#[test]
fn the_cache_stays_within_its_memory_bound() {
    let config = Config::default();
    let bound = config.strip_cache_bytes();
    assert!((3_600_000..=3_900_000).contains(&bound), "{bound}");
    let (mut b, mut fb) = open("scroll.html");
    let mut peak = 0;
    for step in 0..60 {
        let dy = if step % 7 == 6 { -900 } else { 260 };
        b.scroll_by(dy);
        for _ in 0..12 {
            b.tick();
        }
        b.render_raw(&mut fb, W);
        peak = peak.max(b.strip_cache_bytes());
        assert!(b.strip_cache_bytes() <= bound, "{}", b.strip_cache_bytes());
    }
    // It did fill up: three screens of bands.
    assert!(peak > bound * 9 / 10, "peak {peak} of {bound}");
    // A band is dropped once it leaves the window.
    assert!(b.raster.cached_bands() <= (3 * H).div_ceil(32) + 1);
}

#[test]
fn dragging_moves_the_page_with_the_finger() {
    let (mut b, mut fb) = open("scroll.html");
    at(0.0, &mut b);
    b.touch(TouchEvent::Down(Point::new(300, 400)));
    at(20.0, &mut b);
    b.touch(TouchEvent::Move(Point::new(300, 350)));
    assert_eq!(b.scroll_y(), 50);
    at(40.0, &mut b);
    b.touch(TouchEvent::Move(Point::new(300, 380)));
    assert_eq!(b.scroll_y(), 20, "moving back down scrolls back");
    // A pause before lifting: no fling.
    at(400.0, &mut b);
    b.touch(TouchEvent::Up(Point::new(300, 380)));
    settle(&mut b);
    b.render_raw(&mut fb, W);
    let expected = reference(&mut b);
    assert_same(&fb, &expected, "after drag");
    assert_eq!(b.scroll_y(), 20);
}

#[test]
fn small_movement_while_pressed_does_not_scroll() {
    let (mut b, _) = open("scroll.html");
    at(0.0, &mut b);
    b.touch(TouchEvent::Down(Point::new(300, 400)));
    b.touch(TouchEvent::Move(Point::new(303, 395)));
    assert_eq!(b.scroll_y(), 0, "a tap in progress ignores scrolling");
    b.touch(TouchEvent::Up(Point::new(303, 395)));
    assert_eq!(b.scroll_y(), 0);
}

#[test]
fn the_page_does_not_scroll_past_its_ends() {
    let (mut b, _) = open("scroll.html");
    assert!(!b.scroll_by(-100));
    assert!(b.scroll_by(1_000_000));
    let end = b.scroll_y() as usize;
    assert!(end > 1000);
    assert!(!b.scroll_by(1));
    let (mut c, _) = open("scroll.html");
    c.scroll_by(1_000_000);
    c.tick();
    let mut fb = vec![0u16; W * H];
    c.render_raw(&mut fb, W);
    // The last screen of the page is painted completely.
    let expected = reference(&mut c);
    assert_same(&fb, &expected, "at the end");
}

#[test]
fn a_flick_flings_and_decelerates_to_a_stop() {
    let (mut b, mut fb) = open("scroll.html");
    at(0.0, &mut b);
    b.touch(TouchEvent::Down(Point::new(300, 500)));
    for i in 1..=5 {
        at(f64::from(i) * 16.0, &mut b);
        b.touch(TouchEvent::Move(Point::new(300, 500 - i * 40)));
    }
    let lifted = b.scroll_y();
    assert_eq!(lifted, 200);
    at(96.0, &mut b);
    b.touch(TouchEvent::Up(Point::new(300, 300)));
    assert!(!b.is_idle(), "a fling is running");
    let mut last = lifted;
    let mut speeds = Vec::new();
    let mut t = 96.0;
    for _ in 0..600 {
        t += 16.0;
        at(t, &mut b);
        b.tick();
        b.render_raw(&mut fb, W);
        let now = b.scroll_y();
        assert!(now >= last, "never scrolls back");
        speeds.push(now - last);
        last = now;
        if b.is_idle() {
            break;
        }
    }
    assert!(b.is_idle(), "the fling stopped");
    assert!(last > lifted + 300, "flung from {lifted} to {last}");
    assert!(speeds[0] > *speeds.iter().rev().find(|&&s| s > 0).unwrap_or(&0));
    settle(&mut b);
    b.render_raw(&mut fb, W);
    let expected = reference(&mut b);
    assert_same(&fb, &expected, "after the fling");
}

#[test]
fn touching_during_a_fling_stops_it_without_clicking() {
    let (mut b, _) = open("scroll.html");
    let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = clicks.clone();
    b.on_event(move |e, _| {
        if e.kind == EventKind::Click {
            seen.set(seen.get() + 1);
        }
        Outcome::default()
    });
    at(0.0, &mut b);
    b.touch(TouchEvent::Down(Point::new(300, 500)));
    for i in 1..=5 {
        at(f64::from(i) * 16.0, &mut b);
        b.touch(TouchEvent::Move(Point::new(300, 500 - i * 40)));
    }
    at(96.0, &mut b);
    b.touch(TouchEvent::Up(Point::new(300, 300)));
    at(200.0, &mut b);
    b.tick();
    let y = b.scroll_y();
    assert!(!b.is_idle());
    b.touch(TouchEvent::Down(Point::new(300, 300)));
    b.touch(TouchEvent::Up(Point::new(300, 300)));
    assert!(b.is_idle(), "the touch stopped the fling");
    at(400.0, &mut b);
    b.tick();
    assert_eq!(b.scroll_y(), y);
    assert_eq!(clicks.get(), 0);
}

#[test]
fn fixed_boxes_stay_on_screen_and_are_not_repeated_in_strips() {
    let (mut b, mut fb) = open("scroll.html");
    // First screen: the fixed header and footer are where Blitz puts them.
    let expected = reference(&mut b);
    assert_same(&fb, &expected, "at the top");
    let header = fb[10 * W + 600];
    let footer = fb[(H - 10) * W + 600];
    assert_ne!(header, footer);
    for dy in [333, 1000, 40, 3000] {
        b.scroll_by(dy);
        settle(&mut b);
        b.render_raw(&mut fb, W);
        let expected = reference(&mut b);
        assert_same(&fb, &expected, &format!("at {}", b.scroll_y()));
        assert_eq!(fb[10 * W + 600], header, "header at {}", b.scroll_y());
        assert_eq!(fb[(H - 10) * W + 600], footer, "footer");
        // Not in the middle of the screen, which every band would have shown.
        assert_ne!(fb[(H / 2) * W + 600], header);
    }
}

#[test]
fn a_tap_on_a_fixed_box_hits_it_while_scrolled() {
    let (mut b, _) = open("scroll.html");
    b.scroll_by(2000);
    settle(&mut b);
    let hdr = b.element_by_id("hdr").unwrap();
    let hit = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = hit.clone();
    b.on_event(move |e, path| {
        if e.kind == EventKind::Click {
            log.borrow_mut().push(path.to_vec());
        }
        Outcome::default()
    });
    b.touch(TouchEvent::Down(Point::new(100, 20)));
    b.touch(TouchEvent::Up(Point::new(100, 20)));
    let hit = hit.borrow();
    assert!(
        hit.iter().any(|p| p.contains(&hdr)),
        "the click went to {hit:?}, not through the header"
    );
}

fn qual(name: &str) -> blitz_dom::QualName {
    blitz_dom::QualName::new(
        None,
        blitz_dom::Namespace::from(""),
        blitz_dom::LocalName::from(name),
    )
}

fn set_style(b: &mut Browser<FileNet>, id: &str, style: &str) {
    let doc = b.engine.doc_mut();
    let node = doc.get_element_by_id(id).expect(id);
    doc.mutate().set_attribute(node, qual("style"), style);
}

/// Incremental render after a mutation equals a full render, and returns the damage.
fn incremental_equals_reference(b: &mut Browser<FileNet>, fb: &mut [u16]) -> DamageRects {
    settle(b);
    let damage = b.render_raw(fb, W);
    let expected = reference(b);
    assert_same(fb, &expected, &format!("damage {damage:?}"));
    damage
}

#[test]
fn damage_while_scrolled_is_clipped_to_the_screen_rows() {
    let (mut b, mut fb) = open("scroll.html");
    b.scroll_by(1001);
    settle(&mut b);
    b.render_raw(&mut fb, W);
    // Row r20 spans page rows 969..1020: cut by the top edge. Row r21 starts under the
    // fixed header.
    set_style(&mut b, "r20", "background:#f00");
    set_style(&mut b, "r21", "background:#0f0");
    let damage = incremental_equals_reference(&mut b, &mut fb);
    assert!(!damage.is_empty());
    // Rows far off screen change nothing on it, and cost no screen writes.
    set_style(&mut b, "r120", "background:#00f");
    let damage = incremental_equals_reference(&mut b, &mut fb);
    assert!(damage.is_empty(), "{damage:?}");
    // A row in the prefetched window above the screen is dropped from the cache and
    // comes back correct when scrolled to.
    for _ in 0..60 {
        b.tick();
    }
    set_style(&mut b, "r5", "background:#00f");
    settle(&mut b);
    b.render_raw(&mut fb, W);
    b.scroll_by(-900);
    settle(&mut b);
    b.render_raw(&mut fb, W);
    let expected = reference(&mut b);
    assert_same(&fb, &expected, "after scrolling back to the edited row");
}

#[test]
fn a_fixed_box_that_shrinks_or_disappears_gives_back_the_page() {
    let (mut b, mut fb) = open("scroll.html");
    b.scroll_by(700);
    settle(&mut b);
    b.render_raw(&mut fb, W);
    set_style(&mut b, "hdr", "height:10px;overflow:hidden");
    incremental_equals_reference(&mut b, &mut fb);
    let doc = b.engine.doc_mut();
    let footer = doc.query_selector("footer").unwrap().unwrap();
    doc.mutate()
        .set_attribute(footer, qual("style"), "display:none");
    incremental_equals_reference(&mut b, &mut fb);
}

#[test]
fn dithering_depends_on_the_page_point_not_on_the_scroll_or_the_path() {
    // A horizontal gradient is the same on every row, so only the dither pattern can tell
    // the page rows apart.
    let mut b = Browser::new(Config::default(), FileNet::default());
    b.load(
        "data:text/html,<style>body{margin:0}div{height:4000px;         background:linear-gradient(90deg,%23fff,%23346)}</style><div></div>",
    );
    settle(&mut b);
    let mut top = vec![0u16; W * H];
    b.render_raw(&mut top, W);
    let row = |fb: &[u16], y: usize| fb[y * W..(y + 1) * W].to_vec();
    assert_ne!(row(&top, 0), row(&top, 1), "no dither pattern");
    assert_eq!(row(&top, 0), row(&top, 4), "pattern is not a 4 row period");
    let mut at = 0;
    for dy in [1, 2, 3, 37, 1001] {
        // Page row `at + dy + r` is screen row `r` after scrolling, row `dy + r` before.
        assert!(b.scroll_by(dy));
        at += dy;
        settle(&mut b);
        let mut fb = vec![0u16; W * H];
        b.render_raw(&mut fb, W);
        assert_same(&fb, &reference(&mut b), &format!("blit at {at}"));
        // Rows scrolled in from the strips equal the same page rows of a full frame: the
        // gradient is the same on every row, so rows `4k + i` match whatever the offset.
        for r in 0..H - 4 {
            let y = at as usize + r;
            assert_eq!(
                row(&fb, r),
                row(&top, y % 4),
                "scroll {at}, screen row {r}, page row {y}"
            );
        }
        b.scroll_by(-at);
        at = 0;
        settle(&mut b);
    }
}

/// Where element `id`'s box centre is on screen (the page at the top).
fn centre(b: &Browser<FileNet>, id: &str) -> Point {
    let doc = b.engine.doc().expect("document");
    let node = doc.get_node(doc.get_element_by_id(id).expect(id)).unwrap();
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    Point::new((p.x + s.width / 2.0) as i32, (p.y + s.height / 2.0) as i32)
}

/// The largest RGB565 step between two frames, per channel, and how many pixels differ.
fn steps(a: &[u16], b: &[u16]) -> (u16, usize) {
    let step = |a: u16, b: u16| {
        let d = |shift: u16, mask: u16| ((a >> shift) & mask).abs_diff((b >> shift) & mask);
        d(11, 0x1f).max(d(5, 0x3f)).max(d(0, 0x1f))
    };
    a.iter()
        .zip(b)
        .filter(|(x, y)| x != y)
        .fold((0, 0), |(m, n), (&x, &y)| (m.max(step(x, y)), n + 1))
}

/// Press `id` and step a 16 ms clock until the page settles, comparing every frame's
/// damage-limited render with a full redraw of the strips: (frames, largest step, pixels
/// that differ summed over the frames).
fn press_frames_against_a_full_redraw(page: &str, id: &str) -> (usize, u16, usize) {
    let (mut b, mut fb) = open(page);
    at(0.0, &mut b);
    b.touch(TouchEvent::Down(centre(&b, id)));
    let (mut t, mut frames, mut worst, mut differ) = (0.0, 0, 0, 0);
    let mut full = vec![0u16; W * H];
    for _ in 0..200 {
        b.tick();
        let damage = b.render_raw(&mut fb, W);
        b.invalidate();
        b.render_raw(&mut full, W);
        let (m, n) = steps(&fb, &full);
        (worst, differ) = (worst.max(m), differ + n);
        if !damage.is_empty() {
            frames += 1;
        }
        if b.is_idle() {
            break;
        }
        t += 16.0;
        at(t, &mut b);
    }
    (frames, worst, differ)
}

#[test]
fn a_transition_repaints_the_border_box_within_one_step() {
    // The tile keeps its 32 px shadow, so each frame re-rasters its border box only. A
    // canvas that cuts through the shadow rounds it a step differently in a few pixels
    // (the invisible tier, docs/adr/0015-paint-fidelity.md).
    let (frames, worst, differ) = press_frames_against_a_full_redraw("effects.html", "tap");
    println!("effects press: {frames} frames, largest step {worst}, {differ} pixels differ");
    assert!(frames > 5, "{frames} frames");
    assert!(worst <= 1, "a step of {worst}");
}

// --- Page mode (ScrollMode::Page, e-paper chunk E3) ---

const OVERLAP: u16 = 60;
const STEP: u32 = H as u32 - OVERLAP as u32;

/// `name` open in page mode and painted once.
fn open_paged(name: &str) -> (Browser<FileNet>, Vec<u16>) {
    let config = Config {
        scroll: ScrollMode::Page { overlap: OVERLAP },
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.engine.set_clock(0.0);
    b.load(&page_url(name));
    settle(&mut b);
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    (b, fb)
}

/// A swipe from `from` to `to` in 16 ms moves of about 20 px, then release.
fn swipe(b: &mut Browser<FileNet>, from: (i32, i32), to: (i32, i32)) {
    let mut t = 1000.0;
    at(t, b);
    b.touch(TouchEvent::Down(Point::new(from.0, from.1)));
    let n = ((to.1 - from.1).abs().max((to.0 - from.0).abs()) / 20).max(1);
    for i in 1..=n {
        t += 16.0;
        at(t, b);
        let p = Point::new(
            from.0 + (to.0 - from.0) * i / n,
            from.1 + (to.1 - from.1) * i / n,
        );
        b.touch(TouchEvent::Move(p));
    }
    b.touch(TouchEvent::Up(Point::new(to.0, to.1)));
}

#[test]
fn a_swipe_flips_one_page_on_release_and_nothing_moves_before() {
    let (mut b, mut fb) = open_paged("scroll.html");
    at(0.0, &mut b);
    b.touch(TouchEvent::Down(Point::new(500, 500)));
    for y in (100..500).rev().step_by(40) {
        b.touch(TouchEvent::Move(Point::new(500, y)));
        assert_eq!(b.scroll_y(), 0, "the page does not follow the finger");
    }
    // A quick release: Drag would fling here.
    b.touch(TouchEvent::Up(Point::new(500, 100)));
    assert_eq!(b.scroll_y(), STEP, "one flip: the screen less the overlap");
    for i in 1..20 {
        at(f64::from(i) * 16.0, &mut b);
        b.tick();
    }
    assert_eq!(b.scroll_y(), STEP, "nothing moves after the release");
    let damage = b.render_raw(&mut fb, W);
    assert_eq!(damage.kind(), FrameKind::Flip);
    assert_same(&fb, &reference(&mut b), "after the flip");
    // A swipe down flips back.
    swipe(&mut b, (500, 100), (500, 400));
    assert_eq!(b.scroll_y(), 0);
}

#[test]
fn short_or_sideways_swipes_do_not_flip() {
    let (mut b, _) = open_paged("scroll.html");
    // Under 1/8 of the screen (75 px), though past the tap slop.
    swipe(&mut b, (500, 400), (500, 330));
    assert_eq!(b.scroll_y(), 0);
    swipe(&mut b, (800, 400), (200, 200));
    assert_eq!(b.scroll_y(), 0, "more sideways than vertical");
    swipe(&mut b, (500, 400), (500, 320));
    assert_eq!(b.scroll_y(), STEP, "80 px is a swipe");
}

#[test]
fn page_buttons_flip_by_a_step_and_clamp_at_the_ends() {
    let (mut b, _) = open_paged("scroll.html");
    assert!(!b.page_up(), "already at the top");
    assert!(b.page_down());
    assert_eq!(b.scroll_y(), STEP);
    let mut last = b.scroll_y();
    while b.page_down() {
        assert!(b.scroll_y() - last <= STEP);
        last = b.scroll_y();
    }
    assert!(last > STEP, "the page is several screens long");
    assert!(!b.page_down(), "clamped at the end");
    // The last flip stops at the end of the page, so the one back is a whole step from it.
    assert!(b.page_up());
    assert_eq!(b.scroll_y(), last - STEP);
    // In drag mode the buttons step by the screen less a tenth.
    let (mut d, _) = open("scroll.html");
    assert!(d.page_down());
    assert_eq!(d.scroll_y(), (H - H / 10) as u32);
}

#[test]
fn a_flip_after_idle_is_a_blit_from_the_cache() {
    let (mut b, mut fb) = open_paged("scroll.html");
    // Prefetch until the window (the previous, this and the next page) is full.
    let mut idle = 0;
    while idle < 3 {
        let r = rasters();
        b.tick();
        idle = if rasters() == r { idle + 1 } else { 0 };
    }
    assert!(b.strip_cache_bytes() <= b.engine.config().strip_cache_bytes());
    for flip in [1, 1, -1] {
        let before = rasters();
        assert!(if flip > 0 { b.page_down() } else { b.page_up() });
        let damage = b.render_raw(&mut fb, W);
        assert_eq!(rasters(), before, "the flip to {} rastered", b.scroll_y());
        assert_eq!(damage.kind(), FrameKind::Flip);
        assert_same(&fb, &reference(&mut b), &format!("at {}", b.scroll_y()));
        // Idle again: the window around the new page fills up.
        let mut idle = 0;
        while idle < 3 {
            let r = rasters();
            b.tick();
            idle = if rasters() == r { idle + 1 } else { 0 };
        }
    }
}

#[test]
fn page_mode_caches_a_flip_above_and_below() {
    let page = Config {
        scroll: ScrollMode::Page { overlap: OVERLAP },
        ..Config::default()
    };
    assert_eq!(page.cache_margin(), STEP as u16, "strip_margin is not used");
    let drag = Config::default();
    assert_eq!(drag.cache_margin(), drag.strip_margin);
    assert!(page.strip_cache_bytes() < drag.strip_cache_bytes());
}

#[test]
fn a_tap_still_taps_in_page_mode() {
    let (mut b, _) = open_paged("nav.html");
    b.touch(TouchEvent::Down(Point::new(50, 30)));
    b.touch(TouchEvent::Move(Point::new(53, 33)));
    b.touch(TouchEvent::Up(Point::new(53, 33)));
    settle(&mut b);
    assert!(b.url().unwrap().ends_with("/page2.html"), "{:?}", b.url());
    // A swipe that starts on a link does not follow it.
    let (mut b, _) = open_paged("nav.html");
    swipe(&mut b, (50, 30), (50, 300));
    settle(&mut b);
    assert!(b.url().unwrap().ends_with("/nav.html"), "{:?}", b.url());
}
