//! Touch, event sink, default actions and forms (slice 2). Form submits need `http:` URLs
//! (Blitz ignores `file:`), so they run against a recording mock `Net`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use embedded_graphics_core::prelude::Point;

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

fn settle<N: Net>(b: &mut Browser<N>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn open_file(name: &str) -> Browser<FileNet> {
    let mut b = Browser::new(Config::default(), FileNet::default());
    b.load(&page_url(name));
    settle(&mut b);
    b
}

/// Serves `http://t/form.html` and answers every other URL with a small page. Records
/// every request.
#[derive(Default)]
struct MockNet {
    log: Vec<Request>,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

const FORMS: &str = r#"<!doctype html><body style="margin:0;font:20px sans-serif">
<form id="f" action="/search" method="get">
<input id="q" name="q" type="text" value="a">
<label><input id="cb" name="c" type="checkbox" value="1"> check</label>
<input id="r1" name="r" type="radio" value="x" checked>
<input id="r2" name="r" type="radio" value="y">
<button id="b" type="submit">Go</button>
</form>
<form action="/post" method="post"><input id="p" name="p" value="v w"><button id="pb">Post</button></form>
</body>"#;

impl Net for MockNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        let id = ReqId(self.log.len() as u64 + 1);
        let body = if request.url == "http://t/form.html" || request.url == "file:///t/form.html" {
            FORMS
        } else {
            "<p>ok</p>"
        };
        let response = Response {
            url: request.url.clone(),
            status: 200,
            content_type: None,
            body: body.as_bytes().to_vec(),
        };
        self.log.push(request);
        self.done.push_back((id, Ok(response)));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }
}

fn open_forms() -> Browser<MockNet> {
    let mut b = Browser::new(Config::default(), MockNet::default());
    b.load("http://t/form.html");
    settle(&mut b);
    b
}

fn center<N: Net>(b: &mut Browser<N>, id: &str) -> Point {
    let doc = b.engine.doc_mut();
    let node = doc.get_node(doc.get_element_by_id(id).expect(id)).unwrap();
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    Point::new((p.x + s.width / 2.0) as i32, (p.y + s.height / 2.0) as i32)
}

fn tap<N: Net>(b: &mut Browser<N>, id: &str) {
    let p = center(b, id);
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    settle(b);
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
    let bad = (0..W * H).filter(|&i| fb[i] != fresh[i]).count();
    assert_eq!(
        bad, 0,
        "{bad} pixels differ from a full render; damage {damage:?}"
    );
    damage
}

fn share(d: &DamageRects) -> f64 {
    f64::from(d.area()) / (W * H) as f64
}

#[test]
fn tap_on_a_link_navigates_and_back_returns() {
    let mut b = open_file("nav.html");
    assert!(!b.can_go_back());
    tap(&mut b, "go");
    assert!(b.url().unwrap().ends_with("page2.html"), "{:?}", b.url());
    assert!(b.element_by_id("p2").is_some());
    assert!(b.can_go_back());
    assert!(b.back());
    settle(&mut b);
    assert!(b.url().unwrap().ends_with("nav.html"));
    assert!(!b.can_go_back());
    assert!(!b.back());
}

#[test]
fn the_sink_sees_events_with_a_root_first_path() {
    let mut b = open_file("nav.html");
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = seen.clone();
    b.on_event(move |e, path| {
        log.borrow_mut().push((e.kind, e.target, path.to_vec()));
        Outcome::default()
    });
    tap(&mut b, "go");
    let seen = seen.borrow();
    let kinds: Vec<_> = seen.iter().map(|s| s.0).collect();
    for k in [
        EventKind::PointerDown,
        EventKind::PointerUp,
        EventKind::Click,
    ] {
        assert!(kinds.contains(&k), "{kinds:?}");
    }
    let (_, target, path) = seen.iter().find(|s| s.0 == EventKind::Click).unwrap();
    assert_eq!(path.last(), Some(target));
    assert!(path.len() >= 3, "html, body, a: {path:?}");
}

#[test]
fn a_prevented_click_cancels_the_navigation() {
    let mut b = open_file("nav.html");
    b.on_event(|e, _| Outcome {
        default_prevented: e.kind == EventKind::Click,
    });
    tap(&mut b, "go");
    assert!(b.url().unwrap().ends_with("nav.html"));
    assert!(!b.can_go_back());
}

#[test]
fn a_drag_is_not_a_tap() {
    let mut b = open_file("nav.html");
    let kinds = Rc::new(RefCell::new(Vec::new()));
    let log = kinds.clone();
    b.on_event(move |e, _| {
        log.borrow_mut().push(e.kind);
        Outcome::default()
    });
    let p = center(&mut b, "go");
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Move(Point::new(p.x + 3, p.y + 3)));
    b.touch(TouchEvent::Move(Point::new(p.x, p.y + 60)));
    b.touch(TouchEvent::Up(Point::new(p.x, p.y + 60)));
    settle(&mut b);
    assert!(b.url().unwrap().ends_with("nav.html"));
    let kinds = kinds.borrow();
    assert!(kinds.contains(&EventKind::PointerCancel), "{kinds:?}");
    assert!(!kinds.contains(&EventKind::Click), "{kinds:?}");
}

#[test]
fn small_movement_is_still_a_tap() {
    let mut b = open_file("nav.html");
    let p = center(&mut b, "go");
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Move(Point::new(p.x + 4, p.y + 4)));
    b.touch(TouchEvent::Up(Point::new(p.x + 4, p.y + 4)));
    settle(&mut b);
    assert!(b.url().unwrap().ends_with("page2.html"));
}

#[test]
fn tap_highlight_damages_only_the_link() {
    let mut b = open_file("nav.html");
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    let before = fb.clone();
    let p = center(&mut b, "hl");

    b.touch(TouchEvent::Down(p));
    let down = render_matches_full(&mut b, &mut fb);
    assert!(fb != before, "pressing changed no pixels");
    assert!(
        share(&down) < 0.1,
        "press damage {:.3}: {down:?}",
        share(&down)
    );

    b.touch(TouchEvent::Up(p));
    let up = render_matches_full(&mut b, &mut fb);
    assert_eq!(fb, before, "releasing restores the page");
    assert!(share(&up) < 0.1, "release damage {:.3}: {up:?}", share(&up));
}

#[test]
fn a_tap_on_blank_page_damages_almost_nothing() {
    let mut b = open_file("nav.html");
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    // Below the links: the target is the page itself, whose box is the whole body.
    b.touch(TouchEvent::Down(Point::new(500, 500)));
    let down = render_matches_full(&mut b, &mut fb);
    b.touch(TouchEvent::Up(Point::new(500, 500)));
    let up = render_matches_full(&mut b, &mut fb);
    assert!(share(&down) < 0.02, "press {:.3}: {down:?}", share(&down));
    assert!(share(&up) < 0.02, "release {:.3}: {up:?}", share(&up));
}

fn input_value(b: &Browser<MockNet>, id: &str) -> String {
    b.value(b.element_by_id(id).unwrap()).unwrap()
}

#[test]
fn text_input_edits_the_focused_field() {
    let mut b = open_forms();
    let q = b.element_by_id("q").unwrap();
    assert_eq!(b.value(q).as_deref(), Some("a"));
    tap(&mut b, "q");
    b.key(Key::End);
    b.text_input("bc");
    assert_eq!(input_value(&b, "q"), "abc");
    b.key(Key::Backspace);
    assert_eq!(input_value(&b, "q"), "ab");
    b.key(Key::Home);
    b.text_input("_");
    assert_eq!(input_value(&b, "q"), "_ab");
}

#[test]
fn text_edit_damage_is_small_and_complete() {
    let mut b = open_forms();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    tap(&mut b, "q");
    render_matches_full(&mut b, &mut fb);
    b.key(Key::End);
    b.text_input("zzz");
    let damage = render_matches_full(&mut b, &mut fb);
    assert!(!damage.is_empty());
    assert!(share(&damage) < 0.05, "{:.3}: {damage:?}", share(&damage));
}

#[test]
fn checkboxes_and_radios_toggle() {
    let mut b = open_forms();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    let (cb, r1, r2) = (
        b.element_by_id("cb").unwrap(),
        b.element_by_id("r1").unwrap(),
        b.element_by_id("r2").unwrap(),
    );
    assert_eq!(b.checked(cb), Some(false));
    tap(&mut b, "cb");
    assert_eq!(b.checked(cb), Some(true));
    let damage = render_matches_full(&mut b, &mut fb);
    assert!(share(&damage) < 0.05, "{:.3}: {damage:?}", share(&damage));
    tap(&mut b, "cb");
    assert_eq!(b.checked(cb), Some(false));
    render_matches_full(&mut b, &mut fb);

    assert_eq!(b.checked(r1), Some(true));
    tap(&mut b, "r2");
    assert_eq!((b.checked(r1), b.checked(r2)), (Some(false), Some(true)));
    render_matches_full(&mut b, &mut fb);
}

#[test]
fn form_get_reaches_net_with_the_query() {
    let mut b = open_forms();
    tap(&mut b, "q");
    b.key(Key::End);
    b.text_input("b c");
    tap(&mut b, "cb");
    tap(&mut b, "r2");
    tap(&mut b, "b");
    let req = b.net().log.last().unwrap();
    assert_eq!(req.method, Method::Get);
    assert_eq!(req.url, "http://t/search?q=ab+c&c=1&r=y");
    assert!(b.can_go_back());
    assert_eq!(b.url(), Some("http://t/search?q=ab+c&c=1&r=y"));
}

#[test]
fn form_post_reaches_net_with_a_urlencoded_body() {
    let mut b = open_forms();
    tap(&mut b, "pb");
    let req = b.net().log.last().unwrap();
    assert_eq!(req.method, Method::Post);
    assert_eq!(req.url, "http://t/post");
    assert_eq!(req.body, b"p=v+w");
    assert!(
        req.headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("content-type")
                && v == "application/x-www-form-urlencoded")
    );
}

#[test]
fn enter_in_a_text_input_submits_its_form() {
    let mut b = open_forms();
    tap(&mut b, "q");
    b.key(Key::Enter);
    settle(&mut b);
    assert_eq!(b.net().log.last().unwrap().url, "http://t/search?q=a&r=x");
}

#[test]
fn a_prevented_submit_click_sends_nothing() {
    let mut b = open_forms();
    b.on_event(|e, _| Outcome {
        default_prevented: e.kind == EventKind::Click,
    });
    tap(&mut b, "b");
    assert_eq!(b.net().log.len(), 1, "only the page itself");
}

#[test]
fn a_stale_handle_does_not_resolve() {
    let mut b = open_forms();
    let q = b.element_by_id("q").unwrap();
    b.load("data:text/html,<p>x</p>");
    settle(&mut b);
    assert_eq!(b.tag(q), None);
}

#[test]
fn form_get_on_a_file_page_navigates() {
    // Our Blitz fork submits forms with file: actions (stock Blitz drops them).
    let mut b = Browser::new(Config::default(), MockNet::default());
    b.load("file:///t/form.html");
    settle(&mut b);
    tap(&mut b, "b");
    assert_eq!(b.url(), Some("file:///search?q=a&r=x"));
}
