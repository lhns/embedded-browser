//! The on-screen keyboard: show and hide, typing by taps, shift, layers, backspace repeat,
//! enter, the damage a keystroke causes, and touches never reaching the page. The page is
//! `testpages/form.html`, served by a mock `Net` so that the form can submit (Blitz ignores
//! `file:` submits).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use embedded_graphics_core::prelude::Point;

use crate::keyboard::{KeyKind, Shift};
use crate::*;

const W: usize = 1024;
const H: usize = 600;
const FORM: &str = include_str!("../../../testpages/form.html");
/// A form with one text field: Enter submits it.
const SEARCH: &str = r#"<!doctype html><body style="margin:0"><form action="/find"><input id="q" name="q" style="position:absolute;left:40px;top:100px;width:300px;height:40px"></form></body>"#;

/// Two text fields: Enter submits only through a submit button. The first button is the
/// default one; its name and value go with the request.
const TWO_BUTTONS: &str = r#"<!doctype html><body style="margin:0"><form action="/find"><input id="a" name="a" style="position:absolute;left:40px;top:100px;width:300px;height:40px"><input name="b" style="position:absolute;left:40px;top:160px;width:300px;height:40px"><button type="button" name="x" value="0">no</button><button name="go" value="1">Go</button><input type="submit" name="go2" value="2"></form></body>"#;
/// A password field and a text field, with the same style.
const PASSWORD: &str = r#"<!doctype html><body style="margin:0"><form action="/login"><input id="pw" name="pw" type="password" style="position:absolute;left:40px;top:100px;width:300px;height:40px;font-size:24px"><input id="tx" name="tx" style="position:absolute;left:40px;top:200px;width:300px;height:40px;font-size:24px"><button>go</button></form></body>"#;
const TWO_FIELDS: &str = r#"<!doctype html><body style="margin:0"><form action="/find"><input id="a" name="a" style="position:absolute;left:40px;top:100px;width:300px;height:40px"><input name="b" style="position:absolute;left:40px;top:160px;width:300px;height:40px"></form></body>"#;
/// The first field and the button are outside the form and tied to it with `form=`.
const OUTSIDE: &str = r#"<!doctype html><body style="margin:0"><input id="a" name="a" form="f" style="position:absolute;left:40px;top:100px;width:300px;height:40px"><form id="f" action="/find"><input name="b" style="position:absolute;left:40px;top:160px;width:300px;height:40px"></form><button form="f" name="go" value="1">Go</button></body>"#;
/// A field outside the form tied to it, and one inside tied to another form: two fields
/// own the form `f` (Enter submits only through a button) and one the form `g`.
const TIED_FIELDS: &str = r#"<!doctype html><body style="margin:0"><input id="a" name="a" form="f" style="position:absolute;left:40px;top:100px;width:300px;height:40px"><form id="f" action="/find"><input name="b" style="position:absolute;left:40px;top:160px;width:300px;height:40px"></form><form id="g" action="/other"><input id="c" name="c" form="f" style="position:absolute;left:40px;top:220px;width:300px;height:40px"><input id="d" name="d" style="position:absolute;left:40px;top:280px;width:300px;height:40px"></form></body>"#;

#[derive(Default)]
struct FormNet {
    log: Vec<Request>,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl Net for FormNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        let id = ReqId(self.log.len() as u64 + 1);
        let body = if request.url == "http://t/form.html" {
            FORM
        } else if request.url == "http://t/search.html" {
            SEARCH
        } else if request.url == "http://t/buttons.html" {
            TWO_BUTTONS
        } else if request.url == "http://t/outside.html" {
            OUTSIDE
        } else if request.url == "http://t/tied.html" {
            TIED_FIELDS
        } else if request.url == "http://t/password.html" {
            PASSWORD
        } else if request.url == "http://t/fields.html" {
            TWO_FIELDS
        } else {
            "<p>ok</p>"
        };
        let response = Response::new(request.url.clone(), 200, body.as_bytes().to_vec());
        self.log.push(request);
        self.done.push_back((id, Ok(response)));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }
}

fn settle<N: Net, P: PanelPixel>(b: &mut Browser<N, NoStore, NoScripts, P>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn open_with(config: Config) -> (Browser<FormNet>, Vec<u16>) {
    let mut b = Browser::new(config, FormNet::default());
    b.load("http://t/form.html");
    settle(&mut b);
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    (b, fb)
}

fn open() -> (Browser<FormNet>, Vec<u16>) {
    open_with(Config::default())
}

fn tap_at<N: Net, P: PanelPixel>(b: &mut Browser<N, NoStore, NoScripts, P>, p: Point) {
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    settle(b);
}

/// The page-space box of an element: x, y, width, height.
fn rect_of<N: Net, P: PanelPixel>(
    b: &mut Browser<N, NoStore, NoScripts, P>,
    id: &str,
) -> (f32, f32, f32, f32) {
    let doc = b.engine.doc_mut();
    let node = doc.get_node(doc.get_element_by_id(id).expect(id)).unwrap();
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    (p.x, p.y, s.width, s.height)
}

/// Tap a field by its id, at its centre on the current scroll.
fn tap_field<N: Net, P: PanelPixel>(b: &mut Browser<N, NoStore, NoScripts, P>, id: &str) {
    let (x, y, w, h) = rect_of(b, id);
    let scroll = b.scroll_y() as f32;
    tap_at(
        b,
        Point::new((x + w / 2.0) as i32, (y + h / 2.0 - scroll) as i32),
    );
}

fn key_point(b: &Browser<FormNet>, kind: KeyKind) -> Point {
    let (x, y) = b.keyboard.as_ref().expect("keyboard shown").center_of(kind);
    Point::new(x, y)
}

fn tap_key(b: &mut Browser<FormNet>, kind: KeyKind) {
    let p = key_point(b, kind);
    tap_at(b, p);
}

fn type_keys(b: &mut Browser<FormNet>, text: &str) {
    for c in text.chars() {
        tap_key(b, KeyKind::Char(c));
    }
}

fn value(b: &Browser<FormNet>, id: &str) -> String {
    b.value(b.element_by_id(id).expect(id)).unwrap_or_default()
}

fn full_frame<N: Net>(b: &mut Browser<N>) -> Vec<u16> {
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    fb
}

/// Render incrementally into `fb` and check it equals a full render. Returns the damage.
fn render_matches_full<N: Net>(b: &mut Browser<N>, fb: &mut [u16]) -> DamageRects {
    settle(b);
    let damage = b.render_raw(fb, W);
    let fresh = full_frame(b);
    let bad: Vec<_> = (0..W * H)
        .filter(|&i| fb[i] != fresh[i])
        .map(|i| (i % W, i / W))
        .collect();
    assert!(
        bad.is_empty(),
        "{} pixels differ from a full render, first at {:?}; damage {damage:?}",
        bad.len(),
        bad.first()
    );
    damage
}

fn rect_contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

#[test]
fn shows_on_focus_and_hides_on_blur_hide_key_and_outside_tap() {
    let (mut b, _) = open();
    assert_eq!(b.keyboard_rect(), None);
    tap_field(&mut b, "name");
    let rect = b.keyboard_rect().expect("shown on focus");
    assert_eq!(
        rect,
        Rect {
            x: 0,
            y: 360,
            width: 1024,
            height: 240
        }
    );
    assert_eq!(b.config_height_for_test(), 360);

    // A tap on the page outside the field.
    tap_at(&mut b, Point::new(900, 50));
    assert_eq!(b.keyboard_rect(), None, "outside tap hides");
    assert_eq!(b.config_height_for_test(), 600);

    // The hide key blurs the field, so a tap on the same field shows it again.
    tap_field(&mut b, "name");
    assert!(b.keyboard_rect().is_some());
    tap_key(&mut b, KeyKind::Hide);
    assert_eq!(b.keyboard_rect(), None, "hide key");
    tap_field(&mut b, "name");
    assert!(b.keyboard_rect().is_some(), "shows again on the same field");

    // Focus moving to a button, which takes no text, hides it too.
    tap_at(&mut b, Point::new(590, 322));
    assert_eq!(b.keyboard_rect(), None, "a button takes no text");
}

#[test]
fn keyboard_off_never_shows_and_text_input_still_works() {
    let (mut b, _) = open_with(Config {
        keyboard: false,
        ..Config::default()
    });
    tap_field(&mut b, "name");
    assert_eq!(b.keyboard_rect(), None);
    b.text_input("abc");
    assert_eq!(value(&b, "name"), "abc");
}

#[test]
fn typing_by_taps_edits_the_field() {
    let (mut b, _) = open();
    tap_field(&mut b, "name");
    type_keys(&mut b, "hello");
    tap_key(&mut b, KeyKind::Space);
    type_keys(&mut b, "ok");
    assert_eq!(value(&b, "name"), "hello ok");
    tap_key(&mut b, KeyKind::Backspace);
    assert_eq!(value(&b, "name"), "hello o");
}

#[test]
fn shift_is_one_shot_and_double_tap_is_caps_lock() {
    let (mut b, _) = open();
    tap_field(&mut b, "name");
    b.engine.set_clock(1000.0);
    tap_key(&mut b, KeyKind::Shift);
    assert_eq!(b.keyboard.as_ref().unwrap().shift(), Shift::Once);
    type_keys(&mut b, "ab");
    assert_eq!(value(&b, "name"), "Ab", "shift lasts one letter");
    assert_eq!(b.keyboard.as_ref().unwrap().shift(), Shift::Off);

    // Two taps within 400 ms.
    tap_key(&mut b, KeyKind::Shift);
    b.engine.set_clock(1200.0);
    tap_key(&mut b, KeyKind::Shift);
    assert_eq!(b.keyboard.as_ref().unwrap().shift(), Shift::Caps);
    type_keys(&mut b, "cd");
    assert_eq!(value(&b, "name"), "AbCD");
    tap_key(&mut b, KeyKind::Shift);
    assert_eq!(b.keyboard.as_ref().unwrap().shift(), Shift::Off);
    type_keys(&mut b, "e");
    assert_eq!(value(&b, "name"), "AbCDe");

    // A slow second tap turns a pending shift off.
    b.engine.set_clock(5000.0);
    tap_key(&mut b, KeyKind::Shift);
    b.engine.set_clock(6000.0);
    tap_key(&mut b, KeyKind::Shift);
    assert_eq!(b.keyboard.as_ref().unwrap().shift(), Shift::Off);
}

#[test]
fn layer_key_switches_to_numbers_and_back() {
    let (mut b, _) = open();
    tap_field(&mut b, "name");
    assert!(!b.keyboard.as_ref().unwrap().numbers());
    tap_key(&mut b, KeyKind::Layer);
    assert!(b.keyboard.as_ref().unwrap().numbers());
    type_keys(&mut b, "42");
    tap_key(&mut b, KeyKind::Layer);
    assert!(!b.keyboard.as_ref().unwrap().numbers());
    type_keys(&mut b, "x");
    assert_eq!(value(&b, "name"), "42x");
}

#[test]
fn number_fields_open_on_the_numbers_layer() {
    let (mut b, _) = open();
    tap_field(&mut b, "age");
    assert!(b.keyboard.as_ref().unwrap().numbers());
    type_keys(&mut b, "37");
    assert_eq!(value(&b, "age"), "37");
    // Another field resets the layer; the keyboard stays up.
    tap_field(&mut b, "name");
    assert!(b.keyboard.is_some());
    assert!(!b.keyboard.as_ref().unwrap().numbers());
}

#[test]
fn backspace_repeats_while_held() {
    let (mut b, _) = open();
    tap_field(&mut b, "name");
    type_keys(&mut b, "abcdefgh");
    let p = key_point(&b, KeyKind::Backspace);
    b.engine.set_clock(0.0);
    b.touch(TouchEvent::Down(p));
    assert_eq!(value(&b, "name"), "abcdefg", "the press deletes at once");
    b.engine.set_clock(399.0);
    b.tick();
    assert_eq!(value(&b, "name"), "abcdefg", "not before the delay");
    b.engine.set_clock(400.0);
    b.tick();
    assert_eq!(value(&b, "name"), "abcdef");
    b.engine.set_clock(450.0);
    b.tick();
    assert_eq!(value(&b, "name"), "abcde");
    b.engine.set_clock(460.0);
    b.tick();
    assert_eq!(value(&b, "name"), "abcde", "50 ms apart");
    b.engine.set_clock(500.0);
    b.tick();
    assert_eq!(value(&b, "name"), "abcd");
    b.touch(TouchEvent::Up(p));
    b.engine.set_clock(2000.0);
    b.tick();
    assert_eq!(value(&b, "name"), "abcd", "released");
}

#[test]
fn enter_submits_the_form_and_adds_a_newline_in_a_textarea() {
    let (mut b, _) = open();
    tap_field(&mut b, "note");
    type_keys(&mut b, "a");
    tap_key(&mut b, KeyKind::Enter);
    type_keys(&mut b, "b");
    assert_eq!(value(&b, "note"), "a\nb");
    assert_eq!(b.net().log.len(), 1, "no submit from a textarea");

    let mut b = Browser::new(Config::default(), FormNet::default());
    b.load("http://t/search.html");
    settle(&mut b);
    tap_field(&mut b, "q");
    type_keys(&mut b, "bo");
    tap_key(&mut b, KeyKind::Enter);
    assert_eq!(b.net().log.last().unwrap().url, "http://t/find?q=bo");
    // The new page has no focus.
    assert_eq!(b.keyboard_rect(), None);
}

#[test]
fn enter_in_a_multi_field_form_presses_the_default_submit_button() {
    let mut b = Browser::new(Config::default(), FormNet::default());
    b.load("http://t/buttons.html");
    settle(&mut b);
    tap_field(&mut b, "a");
    type_keys(&mut b, "x");
    tap_key(&mut b, KeyKind::Enter);
    assert_eq!(b.net().log.last().unwrap().url, "http://t/find?a=x&b=&go=1");
    assert_eq!(b.net().log.len(), 2, "one request for the page, one submit");
}

#[test]
fn enter_in_a_multi_field_form_without_a_button_does_nothing() {
    let mut b = Browser::new(Config::default(), FormNet::default());
    b.load("http://t/fields.html");
    settle(&mut b);
    tap_field(&mut b, "a");
    tap_key(&mut b, KeyKind::Enter);
    assert_eq!(b.net().log.len(), 1);
}

#[test]
fn enter_in_a_field_tied_by_form_presses_the_tied_button() {
    let mut b = Browser::new(Config::default(), FormNet::default());
    b.load("http://t/outside.html");
    settle(&mut b);
    tap_field(&mut b, "a");
    type_keys(&mut b, "x");
    tap_key(&mut b, KeyKind::Enter);
    assert_eq!(b.net().log.last().unwrap().url, "http://t/find?a=x&b=&go=1");
}

#[test]
fn a_tied_field_counts_for_the_forms_implicit_submission() {
    // `f` has two text fields, one of them outside it: Enter submits nothing without a
    // button. `g` has only `d` (`c` is tied to `f`): Enter in `d` submits it.
    let mut b = Browser::new(Config::default(), FormNet::default());
    b.load("http://t/tied.html");
    settle(&mut b);
    tap_field(&mut b, "a");
    tap_key(&mut b, KeyKind::Enter);
    assert_eq!(b.net().log.len(), 1, "two fields own f, no button");
    tap_field(&mut b, "d");
    tap_key(&mut b, KeyKind::Enter);
    assert_eq!(b.net().log.last().unwrap().url, "http://t/other?d=");
}

#[test]
fn enter_in_the_sign_up_form_requests_search_with_its_fields() {
    let (mut b, _) = open();
    tap_field(&mut b, "name");
    type_keys(&mut b, "bo");
    tap_key(&mut b, KeyKind::Enter);
    assert_eq!(
        b.net().log.last().unwrap().url,
        "http://t/search?name=bo&age=&note=&city="
    );
}

#[test]
fn a_keystroke_damages_only_the_field_and_the_key() {
    let (mut b, mut fb) = open();
    let (fx, fy, fw, fh) = rect_of(&mut b, "name");
    tap_field(&mut b, "name");
    render_matches_full(&mut b, &mut fb);

    let field = Rect {
        x: fx as u16 - 4,
        y: fy as u16 - 4,
        width: fw as u16 + 8,
        height: fh as u16 + 8,
    };
    let p = key_point(&b, KeyKind::Char('h'));
    let key = |b: &Browser<FormNet>| {
        let kb = b.keyboard_rect().unwrap();
        let k = b.keyboard.as_ref().unwrap();
        let (cx, cy) = k.center_of(KeyKind::Char('h'));
        assert!(kb.contains(cx as u16, cy as u16));
        (cx as u16, cy as u16)
    };
    let (kx, ky) = key(&b);

    // Down: the key shows pressed and the letter lands in the field.
    b.touch(TouchEvent::Down(p));
    let damage = render_matches_full(&mut b, &mut fb);
    assert_eq!(value(&b, "name"), "h");
    assert!(
        damage
            .iter()
            .all(|r| rect_contains(field, *r) || (r.contains(kx, ky) && r.area() < 110 * 62)),
        "{damage:?}"
    );
    assert!(damage.iter().any(|r| rect_contains(field, *r)));
    assert!(damage.iter().any(|r| r.contains(kx, ky)));

    // Up: only the key goes back to normal.
    b.touch(TouchEvent::Up(p));
    let damage = render_matches_full(&mut b, &mut fb);
    assert_eq!(damage.as_slice().len(), 1, "{damage:?}");
    assert!(damage.as_slice()[0].contains(kx, ky) && damage.area() < 110 * 62);
    assert!(damage.area() < (W * H) as u32 / 50);
}

#[test]
fn show_and_hide_damage_the_keyboard_and_what_the_page_changes() {
    let (mut b, mut fb) = open();
    tap_field(&mut b, "name");
    let damage = render_matches_full(&mut b, &mut fb);
    let kb = b.keyboard_rect().unwrap();
    // The field is above the keyboard already: only the keyboard and the field's focus ring.
    assert!(damage.iter().any(|r| *r == kb), "{damage:?}");
    assert!(
        damage.area() < kb.area() + (W * H) as u32 / 10,
        "{damage:?}"
    );

    tap_at(&mut b, Point::new(900, 50));
    let damage = render_matches_full(&mut b, &mut fb);
    // The page below the keyboard comes back; nothing above it is redrawn but the field.
    // The 40 % the keyboard covered comes back, and the field loses its focus ring.
    assert!(damage.area() < kb.area() + (W * H) as u32 / 5, "{damage:?}");
    assert!(damage.iter().all(|r| r.y + r.height > 100), "{damage:?}");
}

#[test]
fn the_page_scrolls_so_the_field_sits_above_the_keyboard() {
    let (mut b, mut fb) = open();
    b.scroll_by(300);
    render_matches_full(&mut b, &mut fb);
    assert_eq!(b.scroll_y(), 300);
    tap_field(&mut b, "city");
    let (_, y, _, h) = rect_of(&mut b, "city");
    let kb = b.keyboard_rect().unwrap();
    let bottom = y + h - b.scroll_y() as f32;
    assert!(
        bottom < f32::from(kb.y),
        "field bottom {bottom} under keyboard at {}",
        kb.y
    );
    render_matches_full(&mut b, &mut fb);
    type_keys(&mut b, "rome");
    assert_eq!(value(&b, "city"), "rome");
    render_matches_full(&mut b, &mut fb);

    // Hiding gives the page its height back; the scroll stays within the page.
    tap_key(&mut b, KeyKind::Hide);
    assert!(b.scroll_y() <= 300, "{}", b.scroll_y());
    render_matches_full(&mut b, &mut fb);
}

#[test]
fn touches_on_the_keyboard_never_reach_the_page() {
    let (mut b, _) = open();
    tap_field(&mut b, "name");
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    b.on_event(move |e, _| {
        s.borrow_mut().push(e.kind);
        Outcome::default()
    });
    let kb = b.keyboard_rect().unwrap();
    // The gap left of the second row's first key: nothing there, and a drag does not scroll.
    let gap = Point::new(10, i32::from(kb.y) + 90);
    b.touch(TouchEvent::Down(gap));
    b.touch(TouchEvent::Move(Point::new(gap.x, gap.y - 80)));
    b.touch(TouchEvent::Up(Point::new(gap.x, gap.y - 80)));
    settle(&mut b);
    assert!(seen.borrow().is_empty(), "{:?}", seen.borrow());
    assert_eq!(b.scroll_y(), 0);
    assert_eq!(value(&b, "name"), "");

    // A key reaches the field as input, never as a pointer event on the page.
    tap_key(&mut b, KeyKind::Char('q'));
    assert_eq!(*seen.borrow(), [EventKind::Input]);
    assert_eq!(value(&b, "name"), "q");
    assert!(b.keyboard_rect().is_some());
}

#[test]
fn a_page_drag_into_the_keyboard_stays_with_the_page() {
    let (mut b, _) = open();
    tap_field(&mut b, "name");
    b.touch(TouchEvent::Down(Point::new(700, 300)));
    b.touch(TouchEvent::Move(Point::new(700, 200)));
    b.touch(TouchEvent::Move(Point::new(700, 420)));
    b.touch(TouchEvent::Up(Point::new(700, 420)));
    assert_eq!(value(&b, "name"), "");
    assert!(b.keyboard_rect().is_some());
}

#[test]
fn the_overlay_costs_a_cache_and_one_row_of_scratch() {
    let (mut b, mut fb) = open();
    assert_eq!(b.keyboard_bytes(), 0);
    tap_field(&mut b, "name");
    render_matches_full(&mut b, &mut fb);
    // 1024 x 240 RGB565 cache, and 1024 x 60 RGBA scratch.
    assert_eq!(b.keyboard_bytes(), 1024 * 240 * 2 + 1024 * 60 * 4);
    tap_at(&mut b, Point::new(900, 50));
    assert_eq!(b.keyboard_bytes(), 0, "freed on hide");
}

/// The keyboard in a gray format (ADR 0012): one byte per pixel, a pressed key redrawn by
/// damage equals a full redraw.
#[test]
fn the_keyboard_draws_in_gray() {
    use embedded_graphics_core::pixelcolor::Gray2;
    let mut b = Browser::new(Config::default(), FormNet::default()).with_format::<Gray2>();
    b.load("http://t/form.html");
    settle(&mut b);
    let mut fb = vec![0u8; W * H];
    b.render_raw(&mut fb, W);
    tap_field(&mut b, "name");
    b.render_raw(&mut fb, W);
    let (x, y) = b
        .keyboard
        .as_ref()
        .expect("shown")
        .center_of(KeyKind::Char('a'));
    b.touch(TouchEvent::Down(Point::new(x, y)));
    settle(&mut b);
    let damage = b.render_raw(&mut fb, W);
    assert!(!damage.is_empty());
    b.invalidate();
    let mut full = vec![0u8; W * H];
    b.render_raw(&mut full, W);
    assert!(fb == full, "the pressed key differs from a full redraw");
    let kb = b.keyboard_rect().expect("shown");
    let rows = &fb[usize::from(kb.y) * W..];
    assert!(rows.contains(&0) && rows.contains(&3));
    // 1024 x 240 gray cache, and 1024 x 60 RGBA scratch.
    assert_eq!(b.keyboard_bytes(), 1024 * 240 + 1024 * 60 * 4);
}

fn open_password() -> Browser<FormNet> {
    let mut b = Browser::new(Config::default(), FormNet::default());
    b.load("http://t/password.html");
    settle(&mut b);
    b
}

/// The pixels of the field `id`, from a full redraw: a render into a fresh buffer only
/// holds what was damaged since the last one, which depends on what each tick repainted.
fn field_pixels(b: &mut Browser<FormNet>, id: &str) -> Vec<u16> {
    b.invalidate();
    let (x, y, w, h) = rect_of(b, id);
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    (y..y + h)
        .flat_map(|row| fb[row * W + x..row * W + x + w].to_vec())
        .collect()
}

fn type_into(b: &mut Browser<FormNet>, id: &str, text: &str) {
    tap_field(b, id);
    b.text_input(text);
    settle(b);
}

#[test]
fn a_password_shows_bullets_not_its_text() {
    // Two different passwords of one length (one of wide letters) look the same: only bullets
    // are drawn, so neither the glyphs nor the width of the text show.
    let mut a = open_password();
    let mut b = open_password();
    type_into(&mut a, "pw", "iiiiiiii");
    type_into(&mut b, "pw", "WWWWWWWW");
    let (pa, pb) = (field_pixels(&mut a, "pw"), field_pixels(&mut b, "pw"));
    assert_eq!(pa, pb, "the field shows the text");
    // Bullets are drawn at all, and not as a text field draws the same text.
    assert_ne!(pa, field_pixels(&mut open_password(), "pw"), "no bullets");
    type_into(&mut a, "tx", "iiiiiiii");
    assert_ne!(field_pixels(&mut a, "tx"), pa, "shown as text");
    // The width follows the character count. Typed into the focused field, not after a tap:
    // a second tap on the same spot within 500 ms (Blitz's wall clock) is a double tap,
    // which selects, so the "W" would replace a character instead of adding one.
    b.text_input("W");
    settle(&mut b);
    assert_eq!(value(&b, "pw"), "W".repeat(9));
    assert_ne!(field_pixels(&mut b, "pw"), pa, "the count does not show");
}

#[test]
fn a_password_form_submits_the_real_value() {
    let mut b = open_password();
    type_into(&mut b, "pw", "s3cr\u{e9}t&1");
    b.key(Key::Enter);
    settle(&mut b);
    assert_eq!(
        b.net().log.last().unwrap().url,
        "http://t/login?pw=s3cr%C3%A9t%261&tx="
    );
}

#[test]
fn the_mask_follows_the_type_attribute() {
    let mut b = open_password();
    type_into(&mut b, "pw", "iiiiiiii");
    let masked = field_pixels(&mut b, "pw");
    let set_type = |b: &mut Browser<FormNet>, t: &str| {
        let doc = b.engine.doc_mut();
        let id = doc.get_element_by_id("pw").unwrap();
        let name = blitz_dom::QualName::new(None, blitz_dom::Namespace::from(""), "type".into());
        doc.mutate().set_attribute(id, name, t);
        settle(b);
    };
    set_type(&mut b, "text");
    assert_ne!(
        field_pixels(&mut b, "pw"),
        masked,
        "a text field still masks"
    );
    set_type(&mut b, "password");
    assert_eq!(field_pixels(&mut b, "pw"), masked, "does not mask again");
}
