//! Window events into browser input: keys, the address bar, the clipboard, the mouse and its cursor.

use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::{Key, Modifiers, TouchEvent};
use winit::event::{ElementState, MouseButton};
use winit::keyboard::{Key as WKey, NamedKey};
use winit::window::CursorIcon;

use crate::chrome::{Command, Toolbar};
use crate::render::WindowPixel;
use crate::{App, Page, Region, chrome, clipboard};

impl<P: WindowPixel> App<P> {
    fn focused_key(&mut self, key: Key) {
        let mods = Modifiers {
            shift: self.mods.shift_key(),
            ctrl: self.mods.control_key(),
            alt: self.mods.alt_key(),
            meta: self.mods.super_key(),
        };
        match (self.toolbar.as_mut(), self.page.as_mut()) {
            (Some(t), _) if t.is_focused() => {
                t.key(key, mods);
                self.run_toolbar_commands();
            }
            (_, Some(p)) => p.key_with(key, mods),
            _ => {}
        }
    }

    fn focused_text(&mut self, text: &str) {
        match (self.toolbar.as_mut(), self.page.as_mut()) {
            (Some(t), _) if t.is_focused() => t.text_input(text),
            (_, Some(p)) => p.text_input(text),
            _ => {}
        }
    }

    /// A key press. Returns whether to quit.
    pub(crate) fn on_key(&mut self, key: &WKey, text: Option<&str>) -> bool {
        // AltGr (Ctrl+Alt on Windows) types characters such as `@` on a German layout.
        let altgr = self.mods.control_key() && self.mods.alt_key();
        let ctrl = self.mods.control_key() && !altgr;
        let alt = self.mods.alt_key() && !altgr;
        let in_bar = self.toolbar.as_ref().is_some_and(Toolbar::is_focused);
        let in_field = in_bar || self.page.as_ref().is_some_and(Page::has_text_focus);
        let char_is = |c: &str| matches!(key, WKey::Character(k) if k.eq_ignore_ascii_case(c));
        match key {
            _ if ctrl && (char_is("w") || char_is("q")) => return true,
            _ if (ctrl && char_is("l")) || (alt && char_is("d")) => self.focus_address(),
            WKey::Named(NamedKey::F6) => self.focus_address(),
            WKey::Named(NamedKey::F5) => self.reload(),
            _ if ctrl && char_is("r") => self.reload(),
            WKey::Named(NamedKey::ArrowLeft) if alt => self.run(Command::Back),
            WKey::Named(NamedKey::ArrowRight) if alt => self.run(Command::Forward),
            WKey::Named(NamedKey::BrowserBack) => self.run(Command::Back),
            WKey::Named(NamedKey::BrowserForward) => self.run(Command::Forward),
            WKey::Named(NamedKey::Escape) if in_bar => {
                if let Some(t) = self.toolbar.as_mut() {
                    t.blur();
                }
            }
            WKey::Named(NamedKey::Escape) if self.loading => self.run(Command::ReloadOrStop),
            _ if ctrl && char_is("v") => {
                if let Some(text) = clipboard::text() {
                    self.focused_text(&text);
                }
            }
            // Ctrl+A, Ctrl+arrows and the like: Blitz's editing commands.
            WKey::Character(c) if ctrl && in_field => {
                if let Some(ch) = c.chars().next() {
                    self.focused_key(Key::Char(ch.to_ascii_lowercase()));
                }
            }
            WKey::Named(named) if in_field && let Some(k) = editing_key(*named) => {
                self.focused_key(k);
            }
            WKey::Named(named) if !in_field => self.scroll_key(*named),
            _ if !ctrl && (!alt || in_field) => {
                if let Some(t) = text.filter(|t| !t.chars().any(char::is_control)) {
                    if !in_field && t == " " {
                        self.scroll_key(NamedKey::Space);
                    } else {
                        self.focused_text(t);
                    }
                }
            }
            _ => {}
        }
        false
    }

    /// Keys that move the page when no field has focus.
    fn scroll_key(&mut self, key: NamedKey) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let shift = self.mods.shift_key();
        match key {
            NamedKey::ArrowDown => {
                page.scroll_by(40);
            }
            NamedKey::ArrowUp => {
                page.scroll_by(-40);
            }
            NamedKey::PageDown => {
                page.page_down();
            }
            NamedKey::Space if !shift => {
                page.page_down();
            }
            NamedKey::PageUp | NamedKey::Space => {
                page.page_up();
            }
            NamedKey::Home => {
                page.scroll_by(i32::MIN / 2);
            }
            NamedKey::End => {
                page.scroll_by(i32::MAX / 2);
            }
            NamedKey::Tab => page.key(Key::Tab),
            NamedKey::Enter => page.key(Key::Enter),
            _ => {}
        }
    }

    /// Show the cursor the page or the toolbar asks for under the mouse, when it changed.
    pub(crate) fn update_cursor(&mut self) {
        let (x, y) = self.cursor;
        let top = i32::from(chrome::HEIGHT);
        let cursor = if y < top {
            self.toolbar.as_ref().map(|t| t.cursor_at(Point::new(x, y)))
        } else {
            self.page
                .as_ref()
                .map(|p| p.cursor_at(Point::new(x, y - top)))
        }
        .unwrap_or_default();
        if self.shown_cursor == Some(cursor) {
            return;
        }
        self.shown_cursor = Some(cursor);
        if let Some(s) = self.surface.as_ref() {
            match cursor_icon(cursor) {
                Some(icon) => {
                    s.window.set_cursor(icon);
                    s.window.set_cursor_visible(true);
                }
                None => s.window.set_cursor_visible(false),
            }
        }
    }

    fn focus_address(&mut self) {
        if let Some(t) = self.toolbar.as_mut() {
            t.focus_address();
        }
    }

    pub(crate) fn mouse(&mut self, state: ElementState, button: MouseButton) {
        match (button, state) {
            (MouseButton::Back, ElementState::Pressed) => self.run(Command::Back),
            (MouseButton::Forward, ElementState::Pressed) => self.run(Command::Forward),
            (MouseButton::Left, ElementState::Pressed) => {
                let region = if self.cursor.1 < i32::from(chrome::HEIGHT) {
                    Region::Toolbar
                } else {
                    Region::Page
                };
                self.pressed = Some(region);
                self.touch(region, TouchEvent::Down);
                if region == Region::Page
                    && let Some(t) = self.toolbar.as_mut()
                {
                    t.blur();
                }
            }
            (MouseButton::Left, ElementState::Released) => {
                if let Some(region) = self.pressed.take() {
                    self.touch(region, TouchEvent::Up);
                    if region == Region::Toolbar {
                        self.run_toolbar_commands();
                    }
                }
            }
            _ => {}
        }
    }

    /// Send a touch at the cursor to `region`, in its own coordinates.
    pub(crate) fn touch(&mut self, region: Region, event: impl Fn(Point) -> TouchEvent) {
        let (x, y) = self.cursor;
        match region {
            Region::Toolbar => {
                if let Some(t) = self.toolbar.as_mut() {
                    t.touch(event(Point::new(
                        x,
                        y.clamp(0, i32::from(chrome::HEIGHT) - 1),
                    )));
                }
            }
            Region::Page => {
                if let Some(p) = self.page.as_mut() {
                    p.touch(event(Point::new(x, y - i32::from(chrome::HEIGHT))));
                }
            }
        }
    }
}

/// The window's cursor for a page's; `None` hides it (CSS `cursor: none`).
fn cursor_icon(c: embedded_browser::Cursor) -> Option<CursorIcon> {
    use embedded_browser::Cursor as C;
    Some(match c {
        C::None => return None,
        C::Pointer => CursorIcon::Pointer,
        C::Text => CursorIcon::Text,
        C::VerticalText => CursorIcon::VerticalText,
        C::ContextMenu => CursorIcon::ContextMenu,
        C::Help => CursorIcon::Help,
        C::Progress => CursorIcon::Progress,
        C::Wait => CursorIcon::Wait,
        C::Cell => CursorIcon::Cell,
        C::Crosshair => CursorIcon::Crosshair,
        C::Alias => CursorIcon::Alias,
        C::Copy => CursorIcon::Copy,
        C::Move => CursorIcon::Move,
        C::NoDrop => CursorIcon::NoDrop,
        C::NotAllowed => CursorIcon::NotAllowed,
        C::Grab => CursorIcon::Grab,
        C::Grabbing => CursorIcon::Grabbing,
        C::EResize => CursorIcon::EResize,
        C::NResize => CursorIcon::NResize,
        C::NeResize => CursorIcon::NeResize,
        C::NwResize => CursorIcon::NwResize,
        C::SResize => CursorIcon::SResize,
        C::SeResize => CursorIcon::SeResize,
        C::SwResize => CursorIcon::SwResize,
        C::WResize => CursorIcon::WResize,
        C::EwResize => CursorIcon::EwResize,
        C::NsResize => CursorIcon::NsResize,
        C::NeswResize => CursorIcon::NeswResize,
        C::NwseResize => CursorIcon::NwseResize,
        C::ColResize => CursorIcon::ColResize,
        C::RowResize => CursorIcon::RowResize,
        C::AllScroll => CursorIcon::AllScroll,
        C::ZoomIn => CursorIcon::ZoomIn,
        C::ZoomOut => CursorIcon::ZoomOut,
        _ => CursorIcon::Default,
    })
}

/// A key that edits the focused field.
fn editing_key(key: NamedKey) -> Option<Key> {
    Some(match key {
        NamedKey::Enter => Key::Enter,
        NamedKey::Backspace => Key::Backspace,
        NamedKey::Delete => Key::Delete,
        NamedKey::ArrowLeft => Key::Left,
        NamedKey::ArrowRight => Key::Right,
        NamedKey::ArrowUp => Key::Up,
        NamedKey::ArrowDown => Key::Down,
        NamedKey::Home => Key::Home,
        NamedKey::End => Key::End,
        NamedKey::Tab => Key::Tab,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use embedded_browser::Cursor;
    use winit::window::CursorIcon;

    use super::cursor_icon;

    #[test]
    fn css_cursors_map_to_window_cursors() {
        for (css, icon) in [
            (Cursor::Default, Some(CursorIcon::Default)),
            (Cursor::Pointer, Some(CursorIcon::Pointer)),
            (Cursor::Text, Some(CursorIcon::Text)),
            (Cursor::Move, Some(CursorIcon::Move)),
            (Cursor::Grab, Some(CursorIcon::Grab)),
            (Cursor::Grabbing, Some(CursorIcon::Grabbing)),
            (Cursor::NotAllowed, Some(CursorIcon::NotAllowed)),
            (Cursor::Wait, Some(CursorIcon::Wait)),
            (Cursor::Progress, Some(CursorIcon::Progress)),
            (Cursor::Crosshair, Some(CursorIcon::Crosshair)),
            (Cursor::EwResize, Some(CursorIcon::EwResize)),
            (Cursor::NwseResize, Some(CursorIcon::NwseResize)),
            (Cursor::ColResize, Some(CursorIcon::ColResize)),
            (Cursor::None, None),
        ] {
            assert_eq!(cursor_icon(css), icon, "{css:?}");
        }
    }
}
