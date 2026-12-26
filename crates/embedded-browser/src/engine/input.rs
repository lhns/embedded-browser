//! Input: touch, fling and scroll, focus and the keyboard, and the Blitz event adapter that
//! reports each event to the script host (docs/js/j2-design.md).

use blitz_dom::{BaseDocument, EventDriver, EventHandler, Node, NodeId};
use blitz_traits::events::{
    BlitzImeEvent, BlitzKeyEvent, BlitzPointerEvent, BlitzPointerId, DomEvent as BlitzDomEvent,
    DomEventData, EventState, KeyState, MouseEventButton, MouseEventButtons, PointerCoords,
    PointerDetails, UiEvent,
};
use blitz_traits::shell::{ColorScheme, Viewport};
use embedded_graphics_core::prelude::Point;
use keyboard_types::{Code, Key as KbKey, Location, Modifiers, NamedKey};

use super::host::HostEnv;
use super::render::{content_height, fixed_boxes, fixed_rects, in_fixed, scroll_row_of};
use super::{Engine, PageRect, lock};
use crate::ScrollMode;
use crate::dom;
use crate::events::{DomEvent, EventKind, EventSink, Key, NodeHandle, TouchEvent};
use crate::net::EngineNet;
use crate::script::ScriptHost;

/// A finger that is down: a tap until it moves more than `Config::tap_slop`, then a drag
/// that scrolls the page, or in page mode a swipe that flips it on release.
pub(super) struct Touch {
    start: Point,
    last: Point,
    pub(super) dragged: bool,
    /// Down while a fling was running: it stopped the fling, so it is not a tap.
    swallowed: bool,
    /// Recent `(ms, y)` positions, for the fling velocity.
    samples: Vec<(f64, i32)>,
}

/// Scrolling that goes on after the finger lifted.
pub(super) struct Fling {
    /// Pixels per millisecond, positive scrolls down.
    velocity: f64,
    last_ms: f64,
}

/// Fling velocity decays by e every this many milliseconds.
const FLING_DECAY_MS: f64 = 325.0;

/// A fling slower than this (px/ms) stops.
const FLING_MIN: f64 = 0.02;

/// A drag whose last sample is older than this (ms) does not fling.
const FLING_WINDOW_MS: f64 = 100.0;

impl Engine {
    /// Feed one touch event. A touch that stays within `Config::tap_slop` of where it went
    /// down is a tap: Blitz sees pointer down and up and the click follows. Once it
    /// leaves the slop it is a drag: Blitz gets a pointer cancel (ending :active and the
    /// click), and the engine owns the finger from then on (Blitz would pan on its own).
    pub fn touch<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        event: TouchEvent,
    ) {
        let Some(doc) = self.doc.as_ref() else { return };
        let (TouchEvent::Down(at) | TouchEvent::Move(at) | TouchEvent::Up(at)) = event;
        let scroll = self.hit_scroll(doc, at);
        let now = self.now_ms();
        match event {
            TouchEvent::Down(p) => {
                let swallowed = self.fling.take().is_some();
                self.touch = Some(Touch {
                    start: p,
                    last: p,
                    dragged: false,
                    swallowed,
                    samples: vec![(now, p.y)],
                });
                if !swallowed {
                    let ev = UiEvent::PointerDown(pointer(p, scroll, true));
                    self.send(net, sink, host, ev, None);
                }
            }
            TouchEvent::Move(p) => {
                let slop = i32::from(self.config.tap_slop);
                let page = self.page_mode();
                let Some(t) = self.touch.as_mut() else { return };
                let mut cancel = false;
                if !t.dragged {
                    let (dx, dy) = (p.x - t.start.x, p.y - t.start.y);
                    if dx * dx + dy * dy <= slop * slop {
                        return;
                    }
                    t.dragged = true;
                    cancel = !t.swallowed;
                }
                if page {
                    // A swipe: nothing moves until the finger lifts.
                    if cancel {
                        let ev = UiEvent::PointerCancel(pointer(p, scroll, false));
                        self.send(net, sink, host, ev, None);
                    }
                    return;
                }
                let dy = t.last.y - p.y;
                t.last = p;
                t.samples.push((now, p.y));
                if t.samples.len() > 8 {
                    t.samples.remove(0);
                }
                if cancel {
                    let ev = UiEvent::PointerCancel(pointer(p, scroll, false));
                    self.send(net, sink, host, ev, None);
                }
                self.scroll_by(f64::from(dy));
            }
            TouchEvent::Up(p) => {
                let Some(t) = self.touch.take() else { return };
                if t.dragged && self.page_mode() {
                    self.swipe(t.start, p);
                } else if t.dragged {
                    self.start_fling(&t.samples, now);
                } else if !t.swallowed {
                    let ev = UiEvent::PointerUp(pointer(p, scroll, false));
                    self.send(net, sink, host, ev, None);
                }
            }
        }
    }

    /// The finger that is down, while it is still a tap: not a drag, and not one that only
    /// stopped a fling.
    pub(super) fn tapping(&self) -> bool {
        self.touch
            .as_ref()
            .is_some_and(|t| !t.dragged && !t.swallowed)
    }

    /// The screen box of the link or control under a finger that is down and still a tap,
    /// clipped to the page's viewport. Fixed boxes are where they are on the screen.
    pub fn pressed_rect(&self) -> Option<crate::Rect> {
        if !self.tapping() {
            return None;
        }
        let doc = self.doc.as_ref()?;
        let mut at = doc.get_mousedown_node_id();
        let node = loop {
            let node = doc.get_node(at?)?;
            if node.element_data().is_some_and(is_pressable) {
                break node;
            }
            at = dom::composed_parent(doc, node.id);
        };
        // Viewport-relative, with the line fragments of an inline link united. A fixed box
        // is laid out where it shows, so the viewport scroll is not taken off it.
        let r = doc.get_client_bounding_rect(node.id)?;
        let dy = if in_fixed(doc, &fixed_boxes(doc), node.id) {
            doc.viewport_scroll().y
        } else {
            0.0
        };
        let x0 = r.x.max(0.0).floor();
        let y0 = (r.y + dy).max(0.0).floor();
        let x1 = (r.x + r.width).min(f64::from(self.config.width)).ceil();
        let y1 = (r.y + dy + r.height)
            .min(f64::from(self.config.height))
            .ceil();
        (x1 > x0 && y1 > y0).then_some(crate::Rect {
            x: x0 as u16,
            y: y0 as u16,
            width: (x1 - x0) as u16,
            height: (y1 - y0) as u16,
        })
    }

    /// Whether a finger is dragging the page or a fling is running. Never in page mode,
    /// where the page moves only by whole flips.
    pub(super) fn scrolling(&self) -> bool {
        self.fling.is_some() || self.touch.as_ref().is_some_and(|t| t.dragged) && !self.page_mode()
    }

    fn page_mode(&self) -> bool {
        matches!(self.config.scroll, ScrollMode::Page { .. })
    }

    /// A page-mode swipe from `start` to `end`: a vertical one over 1/8 of the screen flips
    /// one page against the finger's direction.
    fn swipe(&mut self, start: Point, end: Point) {
        let (dx, dy) = (end.x - start.x, start.y - end.y);
        if dy.abs() > dx.abs() && dy.abs() >= i32::from(self.config.height / 8).max(1) {
            self.flip(f64::from(dy.signum()));
        }
    }

    /// Scroll by one [`crate::Config::page_step`] down (`dir` 1) or up (-1), within the page.
    pub fn flip(&mut self, dir: f64) -> bool {
        self.fling = None;
        self.scroll_by(dir * f64::from(self.config.page_step()))
    }

    fn start_fling(&mut self, samples: &[(f64, i32)], now: f64) {
        let Some(&(t1, y1)) = samples.last() else {
            return;
        };
        // A finger that rested before lifting does not fling.
        if now - t1 > FLING_WINDOW_MS {
            return;
        }
        let Some(&(t0, y0)) = samples.iter().find(|s| t1 - s.0 <= FLING_WINDOW_MS) else {
            return;
        };
        if t1 <= t0 {
            return;
        }
        let velocity = (f64::from(y0 - y1) / (t1 - t0)).clamp(-5.0, 5.0);
        if velocity.abs() >= 0.05 {
            self.fling = Some(Fling {
                velocity,
                last_ms: now,
            });
        }
    }

    pub(super) fn step_fling(&mut self) {
        let now = self.now_ms();
        let Some(f) = self.fling.as_mut() else { return };
        let dt = (now - f.last_ms).clamp(0.0, 100.0);
        f.last_ms = now;
        let step = f.velocity * dt;
        f.velocity *= (-dt / FLING_DECAY_MS).exp();
        let slow = f.velocity.abs() < FLING_MIN;
        let moved = self.scroll_by(step);
        if slow || !moved && step != 0.0 {
            self.fling = None;
        }
    }

    /// The largest scroll offset: content height less the screen, never negative.
    fn max_scroll(&self, doc: &BaseDocument) -> f64 {
        f64::from((content_height(doc) - f32::from(self.config.height)).max(0.0))
    }

    /// The row of the page at the top of the screen.
    pub(super) fn scroll_row(&self, doc: &BaseDocument) -> i64 {
        scroll_row_of(&self.config, doc)
    }

    /// Scroll the page by `dy` pixels (positive moves the content up), within the page.
    /// Returns whether the position changed.
    pub fn scroll_by(&mut self, dy: f64) -> bool {
        let Some(doc) = self.doc.as_ref() else {
            return false;
        };
        let max = self.max_scroll(doc);
        let scroll = doc.viewport_scroll();
        let y = (scroll.y + dy).clamp(0.0, max);
        if y == scroll.y {
            return false;
        }
        if dy != 0.0 {
            self.scroll_dir = dy.signum();
        }
        if let Some(doc) = self.doc.as_mut() {
            doc.set_viewport_scroll(blitz_dom::Point { x: scroll.x, y });
        }
        true
    }

    /// Change the height of the page's viewport: the screen less whatever overlay the
    /// caller draws at the bottom. Scrolling, the strip window and the fixed boxes follow
    /// it; rows a taller viewport exposes are damaged so the next render paints them.
    pub fn set_view_height(&mut self, height: u16) {
        let old = self.config.height;
        if height == old {
            return;
        }
        self.config.height = height;
        let Some(doc) = self.doc.as_mut() else { return };
        doc.set_viewport(Viewport::new(
            self.config.width.into(),
            height.into(),
            1.0,
            ColorScheme::Light,
        ));
        self.dirty = true;
        // The scroll limit moved with the height.
        self.scroll_by(0.0);
        if height > old
            && let Some(doc) = self.doc.as_ref()
        {
            let top = self.scroll_row(doc) as f32;
            self.damage.push(PageRect {
                x0: 0.0,
                y0: top + f32::from(old),
                x1: f32::from(self.config.width),
                y1: top + f32::from(height),
            });
        }
    }

    /// See [`Browser::set_device_pixel_ratio`](crate::Browser::set_device_pixel_ratio).
    pub fn set_device_pixel_ratio(&mut self, ratio: f32) {
        if ratio == self.config.device_pixel_ratio {
            return;
        }
        self.config.device_pixel_ratio = ratio;
        if let Some(doc) = self.doc.as_mut() {
            doc.set_image_pixel_ratio(Some(ratio));
        }
        self.dirty = true;
    }

    /// Change the screen size: a new viewport, so the page lays out again at the next tick,
    /// and a full redraw. The scroll position is clamped to the new page.
    pub fn resize(&mut self, width: u16, height: u16) {
        if (width, height) == (self.config.width, self.config.height) {
            return;
        }
        (self.config.width, self.config.height) = (width, height);
        if let Some(doc) = self.doc.as_mut() {
            doc.set_viewport(Viewport::new(
                width.into(),
                height.into(),
                1.0,
                ColorScheme::Light,
            ));
        }
        self.dirty = true;
        self.full = true;
        self.ready.clear();
        self.fixed_prev.clear();
        self.scroll_by(0.0);
    }

    /// The scroll offset under which screen point `at` hit-tests: a fixed box does not
    /// scroll, but Blitz hit-tests it at its scrolled position, so a point on one is a point
    /// on the unscrolled page.
    fn hit_scroll(&self, doc: &BaseDocument, at: Point) -> blitz_dom::Point<f64> {
        let over_fixed = fixed_rects(
            doc,
            &fixed_boxes(doc),
            self.config.width,
            self.config.height,
        )
        .iter()
        .any(|r| {
            (r.x..r.x.saturating_add(r.width)).contains(&(at.x as u16))
                && (r.y..r.y.saturating_add(r.height)).contains(&(at.y as u16))
        });
        if over_fixed && at.x >= 0 && at.y >= 0 {
            blitz_dom::Point { x: 0.0, y: 0.0 }
        } else {
            doc.viewport_scroll()
        }
    }

    /// The cursor at screen point `p`: the hit element's CSS `cursor`, `auto` resolved as
    /// Blitz's `get_cursor` does, without setting hover.
    pub fn cursor_at(&self, p: Point) -> crate::Cursor {
        use blitz_dom::CopyStyleGetters as _;
        use style::values::computed::ui::CursorKind;
        let Some(doc) = self.doc.as_ref() else {
            return crate::Cursor::Default;
        };
        let scroll = self.hit_scroll(doc, p);
        let (x, y) = (p.x as f32 + scroll.x as f32, p.y as f32 + scroll.y as f32);
        let Some(hit) = doc.hit(x, y) else {
            return crate::Cursor::Default;
        };
        let Some(node) = doc.get_node(hit.node_id) else {
            return crate::Cursor::Default;
        };
        let Some(style) = node.primary_styles() else {
            return crate::Cursor::Default;
        };
        let keyword = style.get_inherited_ui().cursor.keyword;
        if keyword != CursorKind::Auto {
            return cursor_of(keyword);
        }
        let mut at = Some(node);
        while let Some(n) = at {
            if n.element_data()
                .is_some_and(|e| e.text_input_data().is_some())
            {
                return crate::Cursor::Text;
            }
            if n.data
                .is_element_with_tag_name(&blitz_dom::local_name!("a"))
            {
                return crate::Cursor::Pointer;
            }
            // The flat tree: slotted content goes up through its slot (a link around the
            // slot in the shadow tree is its link), a shadow root through its host.
            #[cfg(feature = "shadow-dom")]
            let up = doc
                .assigned_slot(n.id)
                .or_else(|| crate::dom::composed_parent(doc, n.id));
            #[cfg(not(feature = "shadow-dom"))]
            let up = n.parent;
            at = up.and_then(|id| doc.get_node(id));
        }
        let selectable = style.clone_user_select() != style::values::computed::ui::UserSelect::None;
        if hit.is_text && selectable {
            crate::Cursor::Text
        } else {
            crate::Cursor::Default
        }
    }

    /// Write the whole screen at the next render, from the strip cache where bands are cached
    /// (a blit, as after a scroll), for a target that lost what was written before.
    pub fn redraw(&mut self) {
        self.shown_scroll = i64::MIN;
    }

    /// The focused text field, if any, and whether it takes digits only (`number`, `tel`).
    pub fn focused_input(&self) -> Option<(NodeHandle, bool)> {
        let doc = self.doc.as_ref()?;
        let id = doc.get_focussed_node_id()?;
        let el = doc.get_node(id)?.element_data()?;
        el.text_input_data()?;
        let numeric = matches!(
            el.attr(blitz_dom::local_name!("type")),
            Some("number" | "tel")
        );
        Some((NodeHandle::from_raw(id.as_u64()), numeric))
    }

    /// Take focus off the focused element.
    pub fn blur(&mut self) {
        if let Some(doc) = self.doc.as_mut() {
            self.touched.extend(doc.get_focussed_node_id());
            doc.clear_focus();
            self.dirty = true;
        }
    }

    /// Scroll the focused field into the viewport at the next tick.
    pub fn reveal_focus(&mut self) {
        self.reveal = true;
    }

    pub(super) fn scroll_focus_into_view(&mut self) {
        const MARGIN: f64 = 12.0;
        let Some(doc) = self.doc.as_ref() else { return };
        let Some(node) = doc.get_focussed_node_id().and_then(|id| doc.get_node(id)) else {
            return;
        };
        let Some((_, top)) = super::damage::page_position(doc, node) else {
            return;
        };
        let top = f64::from(top);
        let bottom = top + f64::from(node.final_layout().size.height);
        let (scroll, view) = (doc.viewport_scroll().y, f64::from(self.config.height));
        if top - MARGIN < scroll || bottom - top + 2.0 * MARGIN > view {
            self.scroll_by(top - MARGIN - scroll);
        } else if bottom + MARGIN > scroll + view {
            self.scroll_by(bottom + MARGIN - scroll - view);
        }
    }

    pub fn scroll_y(&self) -> u32 {
        self.doc
            .as_ref()
            .map_or(0, |doc| self.scroll_row(doc).max(0) as u32)
    }

    pub fn text_input<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        text: &str,
    ) {
        if !self.room_for_typing(host, text) {
            self.log(
                crate::script::LogLevel::Warn,
                "typing refused, page heap exhausted",
            );
            return;
        }
        self.send(
            net,
            sink,
            host,
            UiEvent::Ime(BlitzImeEvent::Commit(text.to_owned())),
            None,
        );
    }

    /// A text field lays out what is typed into it at once, before the next check: a bound on
    /// its layout (`cost::WriteBound::field`) is charged until a check counts the field
    /// (`typed`). Typing that does not fit beside the page and the scripts is refused, after a
    /// recount and a collection as a script's write is.
    fn room_for_typing<H: ScriptHost>(&mut self, host: &mut H, text: &str) -> bool {
        if self.typing_fits(text) {
            return true;
        }
        let room = self.script_room();
        // Only when a field changed since the last count: a burst of refused keystrokes does
        // not walk the page at each.
        if std::mem::take(&mut self.typed_recount)
            && let Some(doc) = self.doc.as_mut()
        {
            self.js.dom.room = room;
            let mut dom = dom::DomFacade {
                doc,
                st: &mut self.js.dom,
                loads: &self.queue,
            };
            // The recount counts the fields as they are: what the bound held for keystrokes
            // since the last check is in it now.
            if dom.settle_typed(self.typed) {
                self.typed = 0;
            }
            self.after_host();
        }
        // One collection, then one each time the JS heap has grown half a slack since (as a
        // refused script write): a burst of refused keystrokes does not collect at each.
        if self.js.ran {
            let used = self.meter.used();
            let due = match self.typing_gc_at {
                None => true,
                Some(at) => {
                    let at = at.min(used);
                    self.typing_gc_at = Some(at);
                    used >= at + crate::js_slack(at) / 2
                }
            };
            if due {
                host.gc();
                self.typing_gc_at = Some(self.meter.used());
            }
        }
        self.typing_fits(text)
    }

    /// Whether `text` typed into the focused field fits; charges its bound if it does. True
    /// when no field has focus.
    fn typing_fits(&mut self, text: &str) -> bool {
        let room = self.script_room();
        let Some(doc) = self.doc.as_ref() else {
            return true;
        };
        let Some(id) = doc.get_focussed_node_id() else {
            return true;
        };
        let Some(node) = doc.get_node(id).filter(|n| crate::cost::is_editor(n)) else {
            return true;
        };
        let old = crate::cost::editor_texts(node).0.len();
        let st = &mut self.js.dom;
        let scripts = if self.js.ran {
            st.charge() + st.claim(self.meter.used())
        } else {
            0
        };
        // A refusal leaves the bound as it was, so that the next keystroke is charged as this
        // one would have been, not the whole field again.
        let fits = |bound: usize| scripts + bound <= room;
        let range = (old, old + text.len());
        let Some(bound) = st.bound.field_if(doc, id, text, range, fits) else {
            return false;
        };
        self.typed += bound;
        self.typed_check = true;
        self.typed_recount = true;
        true
    }

    /// A field's text that a key deletes is counted by the next check, as typed text is, so
    /// that typing after it is charged against what is left.
    fn deleting(&mut self, key: Key) {
        let Some(doc) = self.doc.as_ref() else { return };
        let field = (doc.get_focussed_node_id())
            .and_then(|id| doc.get_node(id))
            .is_some_and(crate::cost::is_editor);
        if field && matches!(key, Key::Backspace | Key::Delete) {
            self.typed_check = true;
            self.typed_recount = true;
        }
    }

    pub fn key<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        key: Key,
        mods: crate::Modifiers,
    ) {
        let (kb_key, code) = match key {
            Key::Enter => (KbKey::Named(NamedKey::Enter), Code::Enter),
            Key::Backspace => (KbKey::Named(NamedKey::Backspace), Code::Backspace),
            Key::Delete => (KbKey::Named(NamedKey::Delete), Code::Delete),
            Key::Left => (KbKey::Named(NamedKey::ArrowLeft), Code::ArrowLeft),
            Key::Right => (KbKey::Named(NamedKey::ArrowRight), Code::ArrowRight),
            Key::Up => (KbKey::Named(NamedKey::ArrowUp), Code::ArrowUp),
            Key::Down => (KbKey::Named(NamedKey::ArrowDown), Code::ArrowDown),
            Key::Home => (KbKey::Named(NamedKey::Home), Code::Home),
            Key::End => (KbKey::Named(NamedKey::End), Code::End),
            Key::Tab => (KbKey::Named(NamedKey::Tab), Code::Tab),
            Key::Char(c) => (KbKey::Character(c.to_string()), Code::Unidentified),
        };
        let mut modifiers = Modifiers::empty();
        for (held, m) in [
            (mods.shift, Modifiers::SHIFT),
            (mods.ctrl, Modifiers::CONTROL),
            (mods.alt, Modifiers::ALT),
            (mods.meta, Modifiers::META),
        ] {
            modifiers.set(m, held);
        }
        let event = BlitzKeyEvent {
            key: kb_key,
            code,
            modifiers,
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        };
        self.deleting(key);
        let implicit = (key == Key::Enter)
            .then(|| self.doc.as_ref().and_then(implicit_submission))
            .flatten();
        self.send(net, sink, host, UiEvent::KeyDown(event), implicit);
    }

    /// Dispatch a UI event through the sink, then Blitz's default actions, then perform
    /// the navigation they asked for.
    ///
    /// `implicit` is the form and button an Enter press submits through, see
    /// [`implicit_submission`].
    fn send<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        event: UiEvent,
        implicit: Option<(NodeId, Option<NodeId>)>,
    ) {
        let scripts = self.scripts_on && self.js.running();
        let (now, room) = (self.now_ms() as u64, self.script_room());
        let script_bytes = self.config.limits.script_bytes;
        let store_secret = self.config.store_secret;
        let Some(doc) = self.doc.as_mut() else { return };
        let mut key_prevented = false;
        // Nodes a handler releases are freed after the driver is done with the event.
        self.js.dom.defer_release = true;
        let handler = Adapter {
            sink,
            touched: &mut self.touched,
            key_prevented: &mut key_prevented,
            host: scripts.then_some(HostEnv {
                host: &mut *host,
                js: &mut self.js,
                net: &mut *net,
                logs: &mut self.logs,
                loads: &self.queue,
                nav: &self.nav,
                meter: &self.meter,
                now_ms: now,
                room,
                script_bytes,
                store_secret,
                user_agent: &self.config.user_agent,
                time_zone: &self.config.time_zone,
            }),
        };
        EventDriver::new(doc, handler).handle_ui_event(event);
        self.js.dom.defer_release = false;
        self.after_host();
        // Blitz's `request_redraw` goes nowhere here: restyle on the next tick. A scroll
        // (a fragment link) shows up as a changed scroll row at the next render.
        self.dirty = true;
        if scripts {
            self.toggled(net, host);
        }
        let Some(doc) = self.doc.as_mut() else { return };
        let peers: Vec<NodeId> = self
            .touched
            .iter()
            .flat_map(|&id| radio_peers(doc, id))
            .collect();
        self.touched.extend(peers);
        if let Some((form, submitter)) = implicit {
            // Blitz's own implicit submission skips forms with several text fields and never
            // names the button, so replace what it queued with the HTML rule. A prevented Enter
            // submits nothing.
            lock(&self.nav).clear_user();
            let button = submitter;
            let submitter = match submitter {
                Some(s) => Some(s),
                None => (blockers(doc, form) <= 1).then_some(form),
            };
            if let Some(submitter) = submitter.filter(|_| !key_prevented)
                && !(scripts && self.synth_submit(net, host, form, button))
                && let Some(doc) = self.doc.as_mut()
            {
                doc.submit_form(form, submitter);
            }
        }
        let queued = lock(&self.nav).take();
        if let Some((options, scripted)) = queued {
            let page = scripted.then(|| self.js.url.clone());
            self.navigate(net, host, options, page.as_deref());
        }
    }
}

/// The propagation path to `target`: the root first.
pub(super) fn path_of(doc: &BaseDocument, target: NodeId) -> Vec<NodeHandle> {
    let mut path = Vec::new();
    let mut at = Some(target);
    while let Some(id) = at {
        path.push(dom::handle(id));
        at = dom::composed_parent(doc, id);
    }
    path.reverse();
    path
}

pub(super) fn synthetic(kind: EventKind, target: NodeId, cancelable: bool) -> DomEvent {
    DomEvent {
        kind,
        target: dom::handle(target),
        point: None,
        cancelable,
        key: None,
        submitter: None,
    }
}

/// The text of a text field.
fn field_value(doc: &BaseDocument, id: NodeId) -> Option<String> {
    let el = doc.get_node(id)?.element_data()?;
    Some(el.text_input_data()?.editor.text().to_string())
}

/// An element a tap acts on: a link, a form control, a label or a summary, or one with a
/// click handler attribute.
fn is_pressable(el: &blitz_dom::node::ElementData) -> bool {
    use blitz_dom::local_name;
    let name = &el.name.local;
    if *name == local_name!("a") || *name == local_name!("area") {
        return el.attr(local_name!("href")).is_some();
    }
    if *name == local_name!("input") {
        return el.attr(local_name!("type")) != Some("hidden");
    }
    [
        local_name!("button"),
        local_name!("select"),
        local_name!("textarea"),
        local_name!("label"),
        local_name!("summary"),
    ]
    .contains(name)
        || el.attr(local_name!("onclick")).is_some()
}

/// The checkbox or radio button a click on `target` toggles: the target or its ancestor, or
/// a label's control.
fn toggle_of(doc: &BaseDocument, target: NodeId) -> Option<NodeId> {
    use blitz_dom::local_name;
    let toggle = |id: NodeId| {
        let el = doc.get_node(id)?.element_data()?;
        (el.name.local == local_name!("input") && el.checkbox_input_checked().is_some())
            .then_some(id)
    };
    let mut at = Some(target);
    while let Some(id) = at {
        if let Some(t) = toggle(id) {
            return Some(t);
        }
        let node = doc.get_node(id)?;
        if let Some(el) = node.element_data()
            && el.name.local == local_name!("label")
        {
            if let Some(f) = el.attr(local_name!("for")) {
                return dom::element_in(doc, dom::scope_of(doc, id), f).and_then(toggle);
            }
            let mut ids = Vec::new();
            let mut stack = vec![id];
            while let Some(i) = stack.pop() {
                ids.push(i);
                stack.extend(
                    doc.get_node(i)
                        .into_iter()
                        .flat_map(|n| n.children.iter().rev()),
                );
            }
            return ids.into_iter().find_map(toggle);
        }
        at = dom::light_parent(node);
    }
    None
}

/// The form a click on `target` submits and the submit button it is through: the target's
/// (or its ancestor's) button and that button's form.
fn submitted_form(doc: &BaseDocument, target: NodeId) -> Option<(NodeId, NodeId)> {
    let mut at = Some(target);
    while let Some(id) = at {
        let node = doc.get_node(id)?;
        if node.element_data().is_some_and(is_submit_button) {
            return form_owner(doc, id).map(|form| (form, id));
        }
        at = dom::light_parent(node);
    }
    None
}

/// The form that owns the control `id`: the form its `form` attribute names, else the
/// nearest ancestor form. Blitz's own owner map is private, and its submission uses it.
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner>
fn form_owner(doc: &BaseDocument, id: NodeId) -> Option<NodeId> {
    use blitz_dom::local_name;
    let is_form = |id: NodeId| {
        doc.get_node(id)
            .and_then(Node::element_data)
            .is_some_and(|el| el.name.local == local_name!("form"))
    };
    let named = doc
        .get_node(id)?
        .element_data()?
        .attr(local_name!("form"))
        .and_then(|name| dom::element_in(doc, dom::scope_of(doc, id), name))
        .filter(|&form| is_form(form));
    named.or_else(|| {
        // A form does not own controls across a shadow boundary: stop at the root.
        let mut at = dom::light_parent(doc.get_node(id)?);
        while let Some(a) = at {
            if is_form(a) {
                return Some(a);
            }
            at = dom::light_parent(doc.get_node(a)?);
        }
        None
    })
}

/// Event targets are reported to the script host and the sink, and remembered for damage.
struct Adapter<'s, 't, H> {
    sink: Option<&'s mut (dyn EventSink + 's)>,
    touched: &'t mut Vec<NodeId>,
    /// Whether a key event was prevented (an Enter then submits nothing).
    key_prevented: &'t mut bool,
    /// The script host, while the page's scripts run.
    host: Option<HostEnv<'t, H>>,
}

impl<H: ScriptHost> EventHandler for Adapter<'_, '_, H> {
    fn handle_event(
        &mut self,
        chain: &[NodeId],
        event: &mut BlitzDomEvent,
        doc: &mut dyn blitz_dom::Document,
        state: &mut EventState,
    ) {
        // Enter and leave reach every ancestor; a state change there is restyle damage.
        if !matches!(
            event.data,
            DomEventData::PointerEnter(_)
                | DomEventData::PointerLeave(_)
                | DomEventData::MouseEnter(_)
                | DomEventData::MouseLeave(_)
        ) {
            self.touched.push(event.target);
        }
        if self.sink.is_none() && self.host.is_none() {
            return;
        }
        let (kind, point) = match &event.data {
            DomEventData::PointerDown(p) => (EventKind::PointerDown, Some(p)),
            DomEventData::PointerUp(p) => (EventKind::PointerUp, Some(p)),
            DomEventData::PointerCancel(p) => (EventKind::PointerCancel, Some(p)),
            DomEventData::Click(p) => (EventKind::Click, Some(p)),
            DomEventData::KeyDown(_) => (EventKind::KeyDown, None),
            DomEventData::Input(_) => (EventKind::Input, None),
            DomEventData::Focus(_) => (EventKind::Focus, None),
            DomEventData::Blur(_) => (EventKind::Blur, None),
            _ => return,
        };
        let key = match &event.data {
            DomEventData::KeyDown(k) => Some(k.key.to_string()),
            _ => None,
        };
        let ev = DomEvent {
            kind,
            target: NodeHandle::from_raw(event.target.as_u64()),
            point: point.map(|p| Point::new(p.page_x() as i32, p.page_y() as i32)),
            cancelable: event.cancelable,
            key,
            submitter: None,
        };
        // Blitz's chain is target first; the sink gets root first.
        let path: Vec<NodeHandle> = chain
            .iter()
            .rev()
            .map(|id| NodeHandle::from_raw(id.as_u64()))
            .collect();
        let mut prevented = false;
        let target = event.target;
        if let Some(env) = self.host.as_mut() {
            let mut guard = doc.inner_mut();
            let base: &mut BaseDocument = &mut guard;
            match kind {
                // `change` on a text field that lost focus with another value, before `blur`.
                EventKind::Blur => {
                    if let Some((id, before)) = env.js.focus_value.take()
                        && id == target
                        && field_value(base, id).is_some_and(|v| v != before)
                    {
                        let change = synthetic(EventKind::Change, id, false);
                        env.dispatch(base, &change, &path);
                    }
                }
                EventKind::Focus => {
                    env.js.focus_value = field_value(base, target).map(|v| (target, v));
                }
                // The control a click toggles, to fire `change` once Blitz toggled it.
                EventKind::Click => {
                    env.js.toggles.extend(toggle_of(base, target).and_then(|t| {
                        let c = base.get_node(t)?.element_data()?.checkbox_input_checked()?;
                        Some((t, c))
                    }));
                }
                _ => {}
            }
            prevented |= env.dispatch(base, &ev, &path);
        }
        if let Some(sink) = self.sink.as_mut() {
            prevented |= sink.dispatch(&ev, &path).default_prevented;
        }
        // `submit` at the form a submit button's click submits: preventing it prevents the
        // click's default action, Blitz's `submit_form`.
        if kind == EventKind::Click
            && !prevented
            && let Some(env) = self.host.as_mut()
        {
            let mut guard = doc.inner_mut();
            let base: &mut BaseDocument = &mut guard;
            if let Some((form, button)) = submitted_form(base, target) {
                let submit = DomEvent {
                    submitter: Some(dom::handle(button)),
                    ..synthetic(EventKind::Submit, form, true)
                };
                prevented = env.dispatch(base, &submit, &path_of(base, form));
            }
        }
        if kind == EventKind::KeyDown {
            *self.key_prevented |= prevented;
        }
        if prevented {
            state.prevent_default();
        }
    }
}

fn pointer(p: Point, scroll: blitz_dom::Point<f64>, down: bool) -> BlitzPointerEvent {
    let (x, y) = (p.x as f32, p.y as f32);
    BlitzPointerEvent {
        id: BlitzPointerId::finger(0),
        is_primary: true,
        coords: PointerCoords {
            page_x: x + scroll.x as f32,
            page_y: y + scroll.y as f32,
            screen_x: x,
            screen_y: y,
            client_x: x,
            client_y: y,
        },
        button: MouseEventButton::Main,
        buttons: if down {
            MouseEventButtons::Primary
        } else {
            MouseEventButtons::None
        },
        mods: Modifiers::empty(),
        details: PointerDetails {
            pressure: if down { 0.5 } else { 0.0 },
            ..Default::default()
        },
        element: Default::default(),
        active_pointers: Default::default(),
    }
}

/// Form controls, whose state is painted by the engine rather than by styles.
pub(super) fn is_control(doc: &BaseDocument, id: NodeId) -> bool {
    use blitz_dom::local_name;
    doc.get_node(id)
        .and_then(Node::element_data)
        .is_some_and(|el| {
            [
                local_name!("input"),
                local_name!("textarea"),
                local_name!("select"),
                local_name!("button"),
            ]
            .contains(&el.name.local)
        })
}

/// The other radio buttons of `id`'s group when `id` is a named radio button: toggling one
/// repaints them all.
fn radio_peers(doc: &BaseDocument, id: NodeId) -> Vec<NodeId> {
    let radio = |node: &Node| {
        let el = node.element_data()?;
        let is_radio = el.name.local == blitz_dom::local_name!("input")
            && el.attr(blitz_dom::local_name!("type")) == Some("radio");
        let name = el.attr(blitz_dom::local_name!("name"))?;
        is_radio.then(|| name.to_owned())
    };
    let Some(group) = doc.get_node(id).and_then(radio) else {
        return Vec::new();
    };
    // A group lives in one tree.
    let scope = dom::scope_of(doc, id);
    doc.tree()
        .iter()
        .filter(|(_, n)| radio(n).is_some_and(|g| g == group))
        .map(|(i, _)| i)
        .filter(|&i| dom::scope_of(doc, i) == scope)
        .collect()
}

/// The form and the button Enter in the focused text field submits through (the form's
/// first submit button), if the focus is a single-line field of a form. The rule is
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission>.
fn implicit_submission(doc: &BaseDocument) -> Option<(NodeId, Option<NodeId>)> {
    let focus = doc.get_focussed_node_id()?;
    let field = doc.get_node(focus)?;
    if !field.element_data().is_some_and(blocks_implicit_submission) {
        return None;
    }
    let form = form_owner(doc, focus)?;
    let button = form_controls(doc, form).into_iter().find(|&id| {
        doc.get_node(id)
            .and_then(Node::element_data)
            .is_some_and(is_submit_button)
    });
    Some((form, button))
}

/// The form's controls in tree order: those it owns, inside it or tied to it by `form`.
fn form_controls(doc: &BaseDocument, form: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    // The form's own tree: the document's, or the shadow root's it is in.
    let mut stack = vec![dom::scope_of(doc, form).unwrap_or(doc.root_node().id)];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if is_control(doc, id) && form_owner(doc, id) == Some(form) {
            out.push(id);
        }
        stack.extend(node.children.iter().rev());
    }
    out
}

/// Fields of the form that stop Enter from submitting it when there are several.
fn blockers(doc: &BaseDocument, form: NodeId) -> usize {
    form_controls(doc, form)
        .into_iter()
        .filter(|&id| {
            doc.get_node(id)
                .and_then(Node::element_data)
                .is_some_and(blocks_implicit_submission)
        })
        .count()
}

fn blocks_implicit_submission(el: &blitz_dom::node::ElementData) -> bool {
    use blitz_dom::local_name;
    el.name.local == local_name!("input")
        && matches!(
            el.attr(local_name!("type")).unwrap_or("text"),
            "text"
                | "search"
                | "email"
                | "url"
                | "tel"
                | "password"
                | "date"
                | "month"
                | "week"
                | "time"
                | "datetime-local"
                | "number"
        )
}

pub(crate) fn is_submit_button(el: &blitz_dom::node::ElementData) -> bool {
    use blitz_dom::local_name;
    if el.attr(local_name!("disabled")).is_some() {
        return false;
    }
    let kind = el.attr(local_name!("type"));
    if el.name.local == local_name!("button") {
        matches!(kind, None | Some("submit"))
    } else {
        el.name.local == local_name!("input") && matches!(kind, Some("submit" | "image"))
    }
}

/// A CSS `cursor` keyword other than `auto` as a [`Cursor`](crate::Cursor).
pub(super) fn cursor_of(k: style::values::computed::ui::CursorKind) -> crate::Cursor {
    use crate::Cursor as C;
    use style::values::computed::ui::CursorKind as K;
    match k {
        K::Auto | K::Default => C::Default,
        K::None => C::None,
        K::Pointer => C::Pointer,
        K::ContextMenu => C::ContextMenu,
        K::Help => C::Help,
        K::Progress => C::Progress,
        K::Wait => C::Wait,
        K::Cell => C::Cell,
        K::Crosshair => C::Crosshair,
        K::Text => C::Text,
        K::VerticalText => C::VerticalText,
        K::Alias => C::Alias,
        K::Copy => C::Copy,
        K::Move => C::Move,
        K::NoDrop => C::NoDrop,
        K::NotAllowed => C::NotAllowed,
        K::Grab => C::Grab,
        K::Grabbing => C::Grabbing,
        K::EResize => C::EResize,
        K::NResize => C::NResize,
        K::NeResize => C::NeResize,
        K::NwResize => C::NwResize,
        K::SResize => C::SResize,
        K::SeResize => C::SeResize,
        K::SwResize => C::SwResize,
        K::WResize => C::WResize,
        K::EwResize => C::EwResize,
        K::NsResize => C::NsResize,
        K::NeswResize => C::NeswResize,
        K::NwseResize => C::NwseResize,
        K::ColResize => C::ColResize,
        K::RowResize => C::RowResize,
        K::AllScroll => C::AllScroll,
        K::ZoomIn => C::ZoomIn,
        K::ZoomOut => C::ZoomOut,
    }
}
