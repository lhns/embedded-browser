//! Input and DOM event types (ADR 0003): touch in, DOM events out through an [`EventSink`].

use embedded_graphics_core::prelude::Point;

/// A touch on the screen, in screen pixels. One finger at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchEvent {
    Down(Point),
    Move(Point),
    Up(Point),
}

/// An editing or navigation key for the focused text input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Key {
    /// Inserts a newline in a `<textarea>`; in a single-line input it submits the form.
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Tab,
    /// A character key, for shortcuts with [`Modifiers`] through
    /// [`Browser::key_with`](crate::Browser::key_with) (Ctrl+A selects all of a field). Text
    /// goes through [`Browser::text_input`](crate::Browser::text_input).
    Char(char),
}

/// The mouse cursor a page asks for at a point ([`Browser::cursor_at`](crate::Browser::cursor_at)):
/// the CSS `cursor` keyword, with `auto` resolved as browsers do (a text field or selectable
/// text: [`Text`](Self::Text); a link: [`Pointer`](Self::Pointer); else
/// [`Default`](Self::Default)). [`None`](Self::None) hides the cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cursor {
    #[default]
    Default,
    None,
    Pointer,
    Text,
    VerticalText,
    ContextMenu,
    Help,
    Progress,
    Wait,
    Cell,
    Crosshair,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    EResize,
    NResize,
    NeResize,
    NwResize,
    SResize,
    SeResize,
    SwResize,
    WResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ColResize,
    RowResize,
    AllScroll,
    ZoomIn,
    ZoomOut,
}

/// Modifier keys held with a [`Key`] ([`Browser::key_with`](crate::Browser::key_with)): with
/// Shift the arrows, Home and End select, with Ctrl the arrows move by word, and Ctrl with
/// `Char('a')` selects all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// The Windows or Command key.
    pub meta: bool,
}

/// A reference to a DOM node that stays safe after the node is removed: a handle to a
/// removed node no longer resolves, even when its slot is reused (hence the generation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeHandle {
    pub idx: u32,
    pub generation: u32,
}

impl NodeHandle {
    pub(crate) fn from_raw(raw: u64) -> Self {
        Self {
            idx: raw as u32,
            generation: (raw >> 32) as u32,
        }
    }

    pub(crate) fn raw(self) -> u64 {
        u64::from(self.idx) | (u64::from(self.generation) << 32)
    }
}

/// A constructed stylesheet (`new CSSStyleSheet()`), from [`Dom::sheet_new`](crate::Dom::sheet_new).
/// Stays valid until [`sheet_release`](crate::Dom::sheet_release); a stale one fails the calls
/// that take it.
#[cfg(feature = "shadow-dom")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SheetHandle(u64);

#[cfg(feature = "shadow-dom")]
impl SheetHandle {
    pub(crate) fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub(crate) fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventKind {
    PointerDown,
    PointerUp,
    PointerCancel,
    Click,
    KeyDown,
    /// A form control's value changed.
    Input,
    Focus,
    Blur,
    /// A form is submitted (cancelable). Synthesised for script hosts only: on a click of a
    /// submit button, an Enter that submits, or `form.requestSubmit()` (no submitter), at the
    /// form.
    Submit,
    /// A checkbox or radio button was toggled, or a text field lost focus with a changed
    /// value. Synthesised for script hosts only.
    Change,
    /// The page and its subresources are in, after the scripts ran. Script hosts only, at
    /// the document.
    Load,
}

/// A DOM event offered to the [`EventSink`] before its default action runs.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct DomEvent {
    pub kind: EventKind,
    pub target: NodeHandle,
    /// Pointer position in page coordinates, for pointer and click events.
    pub point: Option<Point>,
    /// Whether [`Outcome::default_prevented`] has an effect.
    pub cancelable: bool,
    /// For `KeyDown`: the key, as the DOM's `KeyboardEvent.key` names it (`"Enter"`, `"a"`).
    pub key: Option<String>,
    /// For `Submit`: the button that submitted the form (the clicked one, or the default
    /// button of an Enter); `None` when the form submits itself (`requestSubmit()`).
    pub submitter: Option<NodeHandle>,
}

/// What the sink decided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Cancel the event's default action: following a link, submitting a form, toggling a
    /// checkbox. A prevented `PointerDown` or `PointerUp` also suppresses the click.
    pub default_prevented: bool,
}

/// Receives every DOM event before the core runs its default action (ADR 0003).
///
/// `path` is the propagation path built by the core: the root element first, the target
/// last. The sink does its own capture (forwards) and bubble (backwards) walk over it.
pub trait EventSink {
    fn dispatch(&mut self, event: &DomEvent, path: &[NodeHandle]) -> Outcome;
}

/// Rust closures are the default sink: see [`Browser::on_event`](crate::Browser::on_event).
impl<F: FnMut(&DomEvent, &[NodeHandle]) -> Outcome> EventSink for F {
    fn dispatch(&mut self, event: &DomEvent, path: &[NodeHandle]) -> Outcome {
        self(event, path)
    }
}
