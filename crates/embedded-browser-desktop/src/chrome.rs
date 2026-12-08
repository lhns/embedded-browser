//! The toolbar: a built-in page that a second `Browser` renders into the top strip of the
//! window (docs/desktop.md, ADR 0027). The engine draws its own chrome, so there is no UI
//! toolkit. The page is written for each state (address, which buttons work, reload or stop)
//! and loaded as a `data:` URL, which the core parses in the same call; clicks and Enter come
//! back through the browser's event sink.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use embedded_browser::embedded_graphics_core::pixelcolor::Rgb888;
use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::{
    Browser, Config, DamageRects, EventKind, Key, Limits, Modifiers, Net, NetError, NodeHandle,
    Outcome, ReqId, Request, Response, ScriptPolicy, TouchEvent,
};

/// The toolbar's height in pixels.
pub const HEIGHT: u16 = 40;
/// Where the address field starts, and a point inside it for a tap that focuses it.
const URL_LEFT: u16 = 116;
const URL_RIGHT_MARGIN: u16 = 10;
const URL_POINT: Point = Point::new(URL_LEFT as i32 + 24, HEIGHT as i32 / 2);

/// What the toolbar shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// The address bar's text.
    pub address: String,
    pub back: bool,
    pub forward: bool,
    /// The reload button is a stop button.
    pub loading: bool,
}

/// What the user asked the toolbar for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Back,
    Forward,
    /// Reload, or stop while the page loads: decided when it is run, from the page's state
    /// then (the button's look can lag by a frame).
    ReloadOrStop,
    /// Enter in the address bar, with its text.
    Go(String),
}

/// The toolbar's page for `state` at `width` pixels.
pub fn page(state: &State, width: u16) -> String {
    let url_width = width.saturating_sub(URL_LEFT + URL_RIGHT_MARGIN).max(40);
    let off = |on: bool| if on { "b" } else { "b off" };
    let reload = if state.loading {
        "<div id=reload class=b title=Stop style='font-size:24px'>\u{d7}</div>"
    } else {
        "<div id=reload class=b title=Reload><span class=ring></span></div>"
    };
    format!(
        "<!doctype html><html><head><meta charset=utf-8><style>\
html,body{{margin:0;height:{HEIGHT}px;overflow:hidden}}\
body{{background:#eef1f5;font:14px sans-serif;color:#3c4043;box-sizing:border-box;border-bottom:1px solid #c8cdd3}}\
.b{{position:absolute;cursor:pointer;top:4px;width:32px;height:32px;border-radius:16px;font-size:20px;line-height:30px;text-align:center}}\
.b:active{{background:#d5dae0}}\
.off{{color:#b9bec4;cursor:default}}\
#back{{left:4px}}#fwd{{left:40px}}#reload{{left:76px}}\
.ring{{display:inline-block;width:11px;height:11px;margin-top:9px;border:2px solid #3c4043;border-top-color:transparent;border-radius:50%}}\
form{{margin:0}}\
#url{{position:absolute;left:{URL_LEFT}px;top:5px;width:{url_width}px;height:30px;box-sizing:border-box;\
border:1px solid #d0d4d9;border-radius:15px;padding:0 14px;background:#fff;font:14px sans-serif;color:#202124}}\
#url:focus{{border:2px solid #1a73e8;padding:0 13px}}\
</style></head><body>\
<div id=back class='{}' title=Back>\u{2190}</div>\
<div id=fwd class='{}' title=Forward>\u{2192}</div>{reload}\
<form action=about:blank><input id=url type=text value=\"{}\"></form>\
</body></html>",
        off(state.back),
        off(state.forward),
        escape(&state.address),
    )
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// `html` as a `data:` URL.
pub fn data_url(html: &str) -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in html.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()=:;/,{}".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The toolbar's `Net`: its page is a `data:` URL, which the core loads itself; anything
/// else is refused.
#[derive(Default)]
pub struct NoNet {
    next: u64,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl Net for NoNet {
    fn fetch(&mut self, _request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        self.done
            .push_back((id, Err(NetError::Unsupported("toolbar".into()))));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }
}

/// The elements whose events mean something, of the page now shown.
#[derive(Default)]
struct Ids {
    back: Option<NodeHandle>,
    forward: Option<NodeHandle>,
    reload: Option<NodeHandle>,
    url: Option<NodeHandle>,
}

/// What the sink saw: commands, and an Enter in the address field (its value is read after
/// the key, when the sink is done).
#[derive(Default)]
struct Seen {
    commands: Vec<Command>,
    enter: bool,
}

pub struct Toolbar {
    browser: Browser<NoNet, embedded_browser::NoStore, embedded_browser::NoScripts, Rgb888>,
    width: u16,
    shown: Option<State>,
    ids: Rc<RefCell<Ids>>,
    seen: Rc<RefCell<Seen>>,
    /// Whether keys go to the address bar.
    focused: bool,
}

impl Toolbar {
    pub fn new(width: u16) -> Self {
        let config = Config {
            width,
            height: HEIGHT,
            band_height: HEIGHT,
            strip_margin: 0,
            keyboard: false,
            scripts: ScriptPolicy::Off,
            limits: Limits {
                page_heap: 1 << 20,
                ..Limits::default()
            },
            ..Config::default()
        };
        let mut browser = Browser::new(config, NoNet::default()).with_format::<Rgb888>();
        let ids: Rc<RefCell<Ids>> = Rc::default();
        let seen: Rc<RefCell<Seen>> = Rc::default();
        let (i, s) = (ids.clone(), seen.clone());
        browser.on_event(move |event, path| {
            let ids = i.borrow();
            let mut seen = s.borrow_mut();
            match event.kind {
                EventKind::Click => {
                    let hit = |id: Option<NodeHandle>| id.is_some_and(|h| path.contains(&h));
                    if hit(ids.back) {
                        seen.commands.push(Command::Back);
                    } else if hit(ids.forward) {
                        seen.commands.push(Command::Forward);
                    } else if hit(ids.reload) {
                        seen.commands.push(Command::ReloadOrStop);
                    }
                    Outcome::default()
                }
                EventKind::KeyDown
                    if event.key.as_deref() == Some("Enter") && Some(event.target) == ids.url =>
                {
                    seen.enter = true;
                    Outcome {
                        default_prevented: true,
                    }
                }
                _ => Outcome::default(),
            }
        });
        Self {
            browser,
            width,
            shown: None,
            ids,
            seen,
            focused: false,
        }
    }

    /// Show `state`, unless the address bar is being edited (the edit would be lost) or
    /// `hold` (a press on the toolbar is under way). Returns whether the page changed.
    pub fn show(&mut self, state: &State, hold: bool) -> bool {
        if self.focused || hold || self.shown.as_ref() == Some(state) {
            return false;
        }
        self.browser.load(&data_url(&page(state, self.width)));
        self.browser.tick();
        let b = &self.browser;
        *self.ids.borrow_mut() = Ids {
            back: b.element_by_id("back"),
            forward: b.element_by_id("fwd"),
            reload: b.element_by_id("reload"),
            url: b.element_by_id("url"),
        };
        self.shown = Some(state.clone());
        true
    }

    pub fn resize(&mut self, width: u16) {
        if width == self.width {
            return;
        }
        self.width = width;
        self.browser.resize(width, HEIGHT);
        // Written again for the new width, with what was typed into the field so far.
        if let Some(mut state) = self.shown.take() {
            let focused = std::mem::take(&mut self.focused);
            if focused && let Some(url) = self.ids.borrow().url {
                state.address = self.browser.value(url).unwrap_or_default();
            }
            self.show(&state, false);
            if focused {
                self.focus_address();
            }
        }
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// Give the address bar the keyboard, with its text selected (Ctrl+L).
    pub fn focus_address(&mut self) {
        if self.shown.is_none() {
            // Nothing shown yet (a start without a page): an empty toolbar to type into.
            self.show(&State::default(), false);
        }
        self.focused = true;
        if !self.browser.has_text_focus() {
            self.browser.touch(TouchEvent::Down(URL_POINT));
            self.browser.touch(TouchEvent::Up(URL_POINT));
        }
        self.select_all();
    }

    fn select_all(&mut self) {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        self.browser.key_with(Key::Char('a'), ctrl);
    }

    /// Take the keyboard away: the address goes back to the page's at the next `show`.
    pub fn blur(&mut self) {
        if std::mem::take(&mut self.focused) {
            self.shown = None;
        }
    }

    /// A touch on the toolbar (toolbar coordinates). A tap on the address field focuses it;
    /// the first one selects all of it, as browsers do.
    pub fn touch(&mut self, event: TouchEvent) {
        self.browser.touch(event);
        if let TouchEvent::Up(_) = event {
            let had = self.focused;
            self.focused = self.browser.has_text_focus();
            if self.focused && !had {
                self.select_all();
            }
            if had && !self.focused {
                self.shown = None;
            }
        }
    }

    pub fn text_input(&mut self, text: &str) {
        // One line: a pasted newline would otherwise be dropped or submit.
        let line: String = text.chars().filter(|c| !c.is_control()).collect();
        self.browser.text_input(&line);
    }

    pub fn key(&mut self, key: Key, mods: Modifiers) {
        self.browser.key_with(key, mods);
        let enter = std::mem::take(&mut self.seen.borrow_mut().enter);
        if enter && let Some(url) = self.ids.borrow().url {
            let text = self.browser.value(url).unwrap_or_default();
            self.seen.borrow_mut().commands.push(Command::Go(text));
        }
    }

    /// Commands since the last call.
    pub fn take_commands(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.seen.borrow_mut().commands)
    }

    /// The cursor over toolbar point `p`: the toolbar page's CSS (an I-beam in the address
    /// field, a hand over the buttons).
    pub fn cursor_at(&self, p: Point) -> embedded_browser::Cursor {
        self.browser.cursor_at(p)
    }

    pub fn tick(&mut self) -> bool {
        self.browser.tick()
    }

    pub fn redraw(&mut self) {
        self.browser.redraw();
    }

    /// Render into the top `HEIGHT` rows of a window buffer of `stride` pixels a row.
    pub fn render(&mut self, fb: &mut [u32], stride: usize) -> DamageRects {
        self.browser.render_raw(fb, stride)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            address: "https://example.com/?a=1&b=\"2\"".into(),
            back: true,
            forward: false,
            loading: false,
        }
    }

    #[test]
    fn the_page_escapes_the_address() {
        let html = page(&state(), 800);
        assert!(html.contains("value=\"https://example.com/?a=1&amp;b=&quot;2&quot;\""));
        assert!(html.contains("id=back class='b'"));
        assert!(html.contains("id=fwd class='b off'"));
        assert!(html.contains("title=Reload"));
        let loading = page(
            &State {
                loading: true,
                ..state()
            },
            800,
        );
        assert!(loading.contains("title=Stop"));
    }

    #[test]
    fn data_urls_encode_what_a_url_cannot_hold() {
        let url = data_url("<p a='1'>50% #x\n");
        assert_eq!(
            url,
            "data:text/html;charset=utf-8,%3Cp%20a='1'%3E50%25%20%23x%0A"
        );
    }

    fn settle(t: &mut Toolbar) {
        for _ in 0..100 {
            t.tick();
        }
    }

    #[test]
    fn clicks_and_enter_become_commands() {
        let mut t = Toolbar::new(800);
        t.show(&state(), false);
        settle(&mut t);
        let tap = |t: &mut Toolbar, x: i32| {
            t.touch(TouchEvent::Down(Point::new(x, 20)));
            t.touch(TouchEvent::Up(Point::new(x, 20)));
        };
        tap(&mut t, 20);
        tap(&mut t, 92);
        assert_eq!(t.take_commands(), [Command::Back, Command::ReloadOrStop]);
        // A tap on the field focuses it with all selected: typing replaces the address.
        tap(&mut t, 300);
        assert!(t.is_focused());
        t.text_input("example.org");
        t.key(Key::Enter, Modifiers::default());
        assert_eq!(t.take_commands(), [Command::Go("example.org".into())]);
        // While the field has focus a new state waits.
        assert!(!t.show(&State::default(), false));
        t.blur();
        assert!(t.show(&State::default(), false));
    }

    #[test]
    fn the_toolbar_has_its_cursors() {
        use embedded_browser::Cursor;
        let mut t = Toolbar::new(800);
        t.show(&state(), false);
        settle(&mut t);
        assert_eq!(t.cursor_at(Point::new(20, 20)), Cursor::Pointer, "back");
        assert_eq!(
            t.cursor_at(Point::new(56, 20)),
            Cursor::Default,
            "forward, off"
        );
        assert_eq!(t.cursor_at(Point::new(300, 20)), Cursor::Text, "address");
    }

    #[test]
    fn ctrl_l_selects_the_whole_address() {
        let mut t = Toolbar::new(800);
        t.show(&state(), false);
        settle(&mut t);
        t.focus_address();
        t.text_input("x");
        t.key(Key::Enter, Modifiers::default());
        assert_eq!(t.take_commands(), [Command::Go("x".into())]);
    }

    #[test]
    fn a_new_toolbar_can_be_focused_and_then_shows_states() {
        let mut t = Toolbar::new(800);
        t.focus_address();
        assert!(t.is_focused());
        t.text_input("example.org");
        t.key(Key::Enter, Modifiers::default());
        assert_eq!(t.take_commands(), [Command::Go("example.org".into())]);
        t.blur();
        assert!(t.show(&state(), false));
    }

    #[test]
    fn a_resize_keeps_a_half_typed_address() {
        let mut t = Toolbar::new(800);
        t.show(&state(), false);
        settle(&mut t);
        t.focus_address();
        t.text_input("half typ");
        t.resize(500);
        assert!(t.is_focused());
        t.key(Key::End, Modifiers::default());
        t.text_input("ed");
        t.key(Key::Enter, Modifiers::default());
        assert_eq!(t.take_commands(), [Command::Go("half typed".into())]);
    }

    #[test]
    fn a_press_holds_the_state() {
        let mut t = Toolbar::new(800);
        assert!(t.show(&state(), false));
        assert!(!t.show(&State::default(), true));
        assert!(!t.show(&state(), false), "unchanged");
    }
}
