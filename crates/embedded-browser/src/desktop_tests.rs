//! The additions for a desktop host (docs/desktop.md): forward, user navigation, reload, stop,
//! title, modifier keys, resize, redraw and the RGB888 format.

use std::collections::VecDeque;

use embedded_graphics_core::pixelcolor::Rgb888;
use embedded_graphics_core::prelude::Point;

use crate::*;

/// Answers `http://t/<name>` with a page titled `<name>` that links to `/next`, except
/// `http://t/hang`, which never answers.
#[derive(Default)]
struct PagesNet {
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
    next: u64,
    cancelled: Vec<ReqId>,
}

impl Net for PagesNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        let name = request
            .url
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        if name == "filelink" {
            let body = "<a id=go href='file:///C:/Windows/win.ini' style='display:block;height:40px'>f</a>";
            let response = Response::new(request.url, 200, body.as_bytes().to_vec());
            self.done.push_back((id, Ok(response)));
        } else if !name.starts_with("hang") {
            let body = format!(
                "<!doctype html><title>  Page \n {name} </title>\
                 <body style='margin:0;font:20px sans-serif'>\
                 <a id=go href=/next style='display:block;height:40px'>next</a>\
                 <input id=q value='hello world'><p>{name}</p>"
            );
            let response = Response::new(request.url, 200, body.into_bytes());
            self.done.push_back((id, Ok(response)));
        }
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        self.cancelled.push(id);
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

fn open(url: &str) -> Browser<PagesNet> {
    let mut b = Browser::new(Config::default(), PagesNet::default());
    b.load(url);
    settle(&mut b);
    b
}

fn tap<N: Net>(b: &mut Browser<N>, id: &str) {
    let doc = b.engine.doc_mut();
    let node = doc.get_node(doc.get_element_by_id(id).expect(id)).unwrap();
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    let p = Point::new((p.x + s.width / 2.0) as i32, (p.y + s.height / 2.0) as i32);
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    settle(b);
}

#[test]
fn forward_returns_to_the_page_back_left() {
    let mut b = open("http://t/a");
    b.navigate("http://t/b");
    settle(&mut b);
    assert!(b.can_go_back() && !b.can_go_forward());
    assert!(b.back());
    settle(&mut b);
    assert_eq!(b.url(), Some("http://t/a"));
    assert!(b.can_go_forward() && !b.can_go_back());
    assert!(b.forward());
    settle(&mut b);
    assert_eq!(b.url(), Some("http://t/b"));
    assert!(b.can_go_back() && !b.can_go_forward());
    assert!(!b.forward());
}

#[test]
fn a_new_navigation_drops_the_forward_pages() {
    let mut b = open("http://t/a");
    b.navigate("http://t/b");
    settle(&mut b);
    b.back();
    settle(&mut b);
    // A link, as a typed URL, is a new navigation.
    tap(&mut b, "go");
    assert_eq!(b.url(), Some("http://t/next"));
    assert!(!b.can_go_forward());
    b.back();
    settle(&mut b);
    assert_eq!(b.url(), Some("http://t/a"));
    b.navigate("http://t/c");
    settle(&mut b);
    assert!(!b.can_go_forward());
    // `load` starts a new history altogether.
    b.load("http://t/d");
    settle(&mut b);
    assert!(!b.can_go_back() && !b.can_go_forward());
}

#[test]
fn reload_keeps_the_history() {
    let mut b = open("http://t/a");
    b.navigate("http://t/b");
    settle(&mut b);
    assert!(b.reload());
    assert_eq!(*b.load_status(), LoadStatus::Loading);
    settle(&mut b);
    assert_eq!(b.url(), Some("http://t/b"));
    assert!(b.can_go_back());
    assert!(!Browser::new(Config::default(), PagesNet::default()).reload());
}

#[test]
fn stop_cancels_a_document_and_shows_a_note() {
    let mut b = open("http://t/a");
    b.navigate("http://t/hang");
    b.tick();
    assert_eq!(*b.load_status(), LoadStatus::Loading);
    assert!(b.stop());
    assert_eq!(*b.load_status(), LoadStatus::Failed("stopped".into()));
    assert!(!b.net().cancelled.is_empty());
    settle(&mut b);
    // The note is the page now, and back returns to where the navigation started.
    assert!(b.can_go_back());
    assert!(!b.stop(), "nothing left to stop");
}

#[test]
fn title_is_the_collapsed_title_text() {
    let b = open("http://t/a");
    assert_eq!(b.title().as_deref(), Some("Page a"));
    let mut b = Browser::new(Config::default(), PagesNet::default());
    b.load("data:text/html,<p>untitled");
    settle(&mut b);
    assert_eq!(b.title(), None);
    // An SVG title is not the document's.
    b.load("data:text/html,<svg><title>icon</title></svg><title>Doc</title>");
    settle(&mut b);
    assert_eq!(b.title().as_deref(), Some("Doc"));
}

#[test]
fn ctrl_a_selects_all_of_a_field() {
    let mut b = open("http://t/a");
    tap(&mut b, "q");
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    b.key_with(Key::Char('a'), ctrl);
    b.text_input("x");
    let q = b.element_by_id("q").unwrap();
    assert_eq!(b.value(q).as_deref(), Some("x"));
    // Shift+Home selects back to the start.
    b.text_input("yz");
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    b.key_with(Key::Home, shift);
    b.text_input("w");
    assert_eq!(b.value(q).as_deref(), Some("w"));
}

/// A full frame of `b` at its size, in `P`.
fn frame<P: PanelPixel>(
    b: &mut Browser<PagesNet, NoStore, NoScripts, P>,
    w: usize,
    h: usize,
) -> Vec<P::Px> {
    b.invalidate();
    let mut fb = vec![P::Px::default(); w * h];
    b.render_raw(&mut fb, w);
    fb
}

#[test]
fn resize_lays_out_at_the_new_size() {
    let mut b = open("http://t/a");
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    b.resize(640, 900);
    settle(&mut b);
    let mut small = vec![0u16; 640 * 900];
    let damage = b.render_raw(&mut small, 640);
    assert_eq!(damage.area(), 640 * 900, "a resize redraws everything");
    assert_eq!(small, frame(&mut b, 640, 900));
    // The input stretched no wider than the new viewport.
    let q = b.engine.doc_mut();
    let id = q.get_element_by_id("q").unwrap();
    assert!(q.get_node(id).unwrap().final_layout().size.width < 640.0);
}

#[test]
fn redraw_rewrites_the_screen_without_rastering() {
    let mut b = open("http://t/a");
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    let full = fb.clone();
    fb.fill(0);
    b.redraw();
    let damage = b.render_raw(&mut fb, 1024);
    assert_eq!(damage.area(), 1024 * 600);
    assert_eq!(fb, full);
    assert!(b.render_raw(&mut fb, 1024).is_empty(), "once");
}

#[test]
fn rgb888_renders_the_page_exactly() {
    let mut b = Browser::new(Config::default(), PagesNet::default()).with_format::<Rgb888>();
    b.load("data:text/html,<body style='margin:0;background:%23123456'><p>x");
    settle(&mut b);
    let fb = frame(&mut b, 1024, 600);
    assert_eq!(fb[0], 0x0012_3456);
    assert!(fb.iter().any(|&p| p != 0x0012_3456), "text drawn");
    // Incremental equals full.
    let mut inc = vec![0u32; 1024 * 600];
    b.invalidate();
    b.render_raw(&mut inc, 1024);
    assert_eq!(inc, fb);
}

#[test]
fn text_focus_follows_the_field() {
    let mut b = open("http://t/a");
    assert!(!b.has_text_focus());
    tap(&mut b, "q");
    assert!(b.has_text_focus());
}

#[test]
fn the_cursor_follows_css_and_auto_rules() {
    let mut b = Browser::new(Config::default(), PagesNet::default());
    b.load(
        "data:text/html,<body style='margin:0;font:20px sans-serif'>\
         <div style='height:40px;cursor:move'>m</div>\
         <div style='height:40px;cursor:not-allowed'></div>\
         <div style='height:40px;cursor:ns-resize'></div>\
         <div style='height:40px;cursor:none'></div>\
         <a href='/x' style='display:block;height:40px'>link</a>\
         <input style='display:block;height:40px;width:300px'>\
         <p style='margin:0;height:40px'>text here</p>\
         <p style='margin:0;height:40px;user-select:none'>no select</p>\
         <div style='height:40px'></div>",
    );
    settle(&mut b);
    let at = |y: i32| b.cursor_at(Point::new(10, y));
    assert_eq!(at(20), Cursor::Move);
    assert_eq!(at(60), Cursor::NotAllowed);
    assert_eq!(at(100), Cursor::NsResize);
    assert_eq!(at(140), Cursor::None);
    assert_eq!(at(180), Cursor::Pointer);
    assert_eq!(at(220), Cursor::Text);
    assert_eq!(at(260), Cursor::Text);
    assert_eq!(at(300), Cursor::Default);
    assert_eq!(at(340), Cursor::Default);
    // Scrolled: the point is on the screen, the hit on the page.
    b.resize(1024, 100);
    settle(&mut b);
    b.scroll_by(160);
    assert_eq!(b.cursor_at(Point::new(10, 20)), Cursor::Pointer);
}

#[test]
fn a_web_page_cannot_open_a_file_url() {
    let mut b = open("http://t/filelink");
    tap(&mut b, "go");
    assert_eq!(b.url(), Some("http://t/filelink"), "the page stays");
    assert!(b.element_by_id("go").is_some());
    // The user's own navigation still may.
    b.navigate("file:///nonexistent-eb-test.html");
    assert_eq!(b.url(), Some("file:///nonexistent-eb-test.html"));
}

#[test]
fn remote_file_urls_are_never_opened() {
    for url in ["file://server/share/x.html", "file://10.0.0.1/c$/x"] {
        let got = FileNet::read(url, 1 << 20);
        assert!(
            matches!(got, Err(NetError::Unsupported(_))),
            "{url}: {got:?}"
        );
    }
    // Four slashes parse as a local path (`/server/...`), not a host: no share either.
    assert!(FileNet::read("file:////server/share/x.html", 1 << 20).is_err());
}

#[test]
fn reload_and_back_during_a_navigation_use_the_pages_in_flight() {
    let mut b = open("http://t/a");
    b.navigate("http://t/b");
    settle(&mut b);
    b.navigate("http://t/hang1");
    b.tick();
    // Reload reloads what is loading, not the page it left.
    assert!(b.reload());
    assert_eq!(b.url(), Some("http://t/hang1"));
    // Back goes to the page the navigation left (b), not past it.
    assert!(b.back());
    settle(&mut b);
    assert_eq!(b.url(), Some("http://t/b"));
    assert!(b.can_go_back(), "a is still behind b");
    b.back();
    settle(&mut b);
    assert_eq!(b.url(), Some("http://t/a"));
    // A step back in flight: the next step forward lands on b, then the page it was on.
    assert!(b.forward());
    settle(&mut b);
    assert_eq!(b.url(), Some("http://t/b"));
}

#[test]
fn the_strip_cache_bound_follows_the_format() {
    use embedded_graphics_core::pixelcolor::{Gray4, Rgb565};
    let c = Config::default();
    assert_eq!(c.strip_cache_bytes_in::<Rgb565>(), c.strip_cache_bytes());
    assert_eq!(
        c.strip_cache_bytes_in::<Rgb888>(),
        2 * c.strip_cache_bytes()
    );
    assert_eq!(2 * c.strip_cache_bytes_in::<Gray4>(), c.strip_cache_bytes());
}
