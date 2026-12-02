//! The on-screen keyboard: a state machine for the layers, shift and the held key, and the
//! pixels it draws. Docked at the bottom of the screen and composited after the page in
//! screen coordinates, like a fixed overlay (see `engine/render.rs`); the page's viewport is
//! shortened by its height while it shows.
//!
//! - **Layout:** four rows of ten units. A key's cell is the whole grid slot, so every
//!   point of the keyboard hits a key or the gap beside one. A key is drawn inset in its cell.
//! - **Raster:** the same anyrender scene, vello_cpu and Parley as the page, with the
//!   bundled font. The keyboard is drawn row by row into a row-sized canvas and converted
//!   to the panel's pixel format into one cache buffer, `width * height` pixels. The cache always equals what
//!   is on screen: a press or release redraws that key's cell only (the pressed key is
//!   drawn highlighted), and a layer or shift change redraws all rows. Dithering is keyed
//!   on screen coordinates.
//! - **Memory:** the cache, the RGBA scratch of one row and the fonts exist while the
//!   keyboard shows and are dropped when it hides ([`Keyboard::bytes`]).

use anyrender::{AntiAliasing, ImageRenderer, PaintScene};
use kurbo::{Affine, BezPath, Rect as KRect, RoundedRect, Stroke, Vec2};
use parley::{
    FontFamily, FontWeight, GenericFamily, Layout, LayoutContext, PositionedLayoutItem,
    StyleProperty,
};
use peniko::{Color, Fill};

use crate::engine::{font_ctx, new_renderer};
use crate::events::{Key, NodeHandle};
use crate::pixel::PanelPixel;
use crate::{DamageRects, Rect};

/// Backspace repeats after this long held (ms), then at the interval.
const REPEAT_DELAY_MS: f64 = 400.0;
const REPEAT_INTERVAL_MS: f64 = 50.0;
/// A second tap on shift within this long (ms) is caps lock.
const CAPS_TAP_MS: f64 = 400.0;

const BG: Color = Color::from_rgb8(0xd4, 0xd8, 0xde);
const KEY: Color = Color::from_rgb8(0xff, 0xff, 0xff);
const KEY_SPECIAL: Color = Color::from_rgb8(0xaa, 0xb1, 0xbc);
const KEY_PRESSED: Color = Color::from_rgb8(0x25, 0x63, 0xeb);
const INK: Color = Color::from_rgb8(0x11, 0x18, 0x27);
const INK_PRESSED: Color = Color::from_rgb8(0xff, 0xff, 0xff);

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyKind {
    Char(char),
    Shift,
    Backspace,
    Space,
    Enter,
    /// Switches between the letters and the numbers and symbols.
    Layer,
    Hide,
}

/// What the browser does for a key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Text(char),
    Key(Key),
    Hide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    Letters,
    Symbols,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shift {
    Off,
    /// For the next letter only.
    Once,
    Caps,
}

struct KeyCell {
    kind: KeyKind,
    /// The grid slot, in screen pixels.
    cell: Rect,
}

pub(crate) struct Keyboard<P: PanelPixel> {
    rect: Rect,
    layer: Layer,
    shift: Shift,
    keys: Vec<KeyCell>,
    /// The field the keyboard types into; a different focused field resets the layer.
    pub field: NodeHandle,
    pressed: Option<usize>,
    /// A finger that went down on the keyboard is still down.
    pub touching: bool,
    repeat_at: Option<f64>,
    shift_at: f64,
    /// Redraw and rewrite everything.
    all: bool,
    /// Keys to redraw and rewrite.
    dirty: Vec<usize>,
    gfx: Option<Gfx<P>>,
}

impl<P: PanelPixel> Keyboard<P> {
    /// A keyboard for a `width` by `height` screen, on the numbers layer for a numeric field.
    pub fn new(width: u16, height: u16, field: NodeHandle, numeric: bool) -> Self {
        let kb_h = crate::Config::keyboard_height_for(height);
        let mut kb = Self {
            rect: Rect {
                x: 0,
                y: height - kb_h,
                width,
                height: kb_h,
            },
            layer: Layer::Letters,
            shift: Shift::Off,
            keys: Vec::new(),
            field,
            pressed: None,
            touching: false,
            repeat_at: None,
            shift_at: f64::NEG_INFINITY,
            all: true,
            dirty: Vec::new(),
            gfx: None,
        };
        kb.open(field, numeric);
        kb
    }

    /// Start typing into `field`.
    pub fn open(&mut self, field: NodeHandle, numeric: bool) {
        self.field = field;
        self.layer = if numeric {
            Layer::Symbols
        } else {
            Layer::Letters
        };
        self.shift = Shift::Off;
        self.relayout();
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    #[cfg(test)]
    pub fn shift(&self) -> Shift {
        self.shift
    }

    #[cfg(test)]
    pub fn numbers(&self) -> bool {
        self.layer == Layer::Symbols
    }

    /// Heap held while shown: the cache buffer and the RGBA scratch of one row. vello_cpu's
    /// own canvas for a row comes on top and is not counted.
    pub fn bytes(&self) -> usize {
        self.gfx.as_ref().map_or(0, |g| {
            g.px.capacity() * size_of::<P::Px>() + g.rgba.capacity()
        })
    }

    /// Redraw everything at the next render.
    pub fn invalidate(&mut self) {
        self.all = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.all || !self.dirty.is_empty()
    }

    fn relayout(&mut self) {
        self.keys = layout(self.layer, self.rect);
        self.pressed = None;
        self.all = true;
    }

    fn key_at(&self, x: i32, y: i32) -> Option<usize> {
        self.keys.iter().position(|k| {
            x >= i32::from(k.cell.x)
                && y >= i32::from(k.cell.y)
                && x < i32::from(k.cell.x) + i32::from(k.cell.width)
                && y < i32::from(k.cell.y) + i32::from(k.cell.height)
        })
    }

    /// The centre of the first key of `kind`, in screen pixels.
    #[cfg(test)]
    pub fn center_of(&self, kind: KeyKind) -> (i32, i32) {
        let k = self.keys.iter().find(|k| k.kind == kind).expect("key");
        (
            i32::from(k.cell.x) + i32::from(k.cell.width) / 2,
            i32::from(k.cell.y) + i32::from(k.cell.height) / 2,
        )
    }

    /// A finger went down at `(x, y)`, inside the keyboard.
    pub fn press(&mut self, x: i32, y: i32, now: f64) -> Option<Action> {
        self.touching = true;
        let i = self.key_at(x, y)?;
        let kind = self.keys[i].kind;
        self.set_pressed(Some(i));
        match kind {
            KeyKind::Char(c) => {
                let c = if self.shift != Shift::Off {
                    c.to_ascii_uppercase()
                } else {
                    c
                };
                if self.shift == Shift::Once {
                    self.shift = Shift::Off;
                    self.redraw_all();
                }
                Some(Action::Text(c))
            }
            KeyKind::Space => Some(Action::Text(' ')),
            KeyKind::Enter => Some(Action::Key(Key::Enter)),
            KeyKind::Backspace => {
                self.repeat_at = Some(now + REPEAT_DELAY_MS);
                Some(Action::Key(Key::Backspace))
            }
            KeyKind::Hide => Some(Action::Hide),
            KeyKind::Shift => {
                self.shift = match self.shift {
                    Shift::Off => Shift::Once,
                    Shift::Once if now - self.shift_at <= CAPS_TAP_MS => Shift::Caps,
                    Shift::Once | Shift::Caps => Shift::Off,
                };
                self.shift_at = now;
                self.redraw_all();
                None
            }
            KeyKind::Layer => {
                self.layer = match self.layer {
                    Layer::Letters => Layer::Symbols,
                    Layer::Symbols => Layer::Letters,
                };
                self.shift = Shift::Off;
                self.relayout();
                None
            }
        }
    }

    /// The finger lifted.
    pub fn release(&mut self) {
        self.touching = false;
        self.repeat_at = None;
        self.set_pressed(None);
    }

    /// Backspace repeats while held: at most one key per call.
    pub fn tick(&mut self, now: f64) -> Option<Action> {
        let at = self.repeat_at.as_mut()?;
        if now < *at {
            return None;
        }
        *at = (*at + REPEAT_INTERVAL_MS).max(now);
        Some(Action::Key(Key::Backspace))
    }

    fn set_pressed(&mut self, key: Option<usize>) {
        if let Some(old) = std::mem::replace(&mut self.pressed, key) {
            self.dirty.push(old);
        }
        if let Some(new) = key {
            self.dirty.push(new);
        }
    }

    fn redraw_all(&mut self) {
        self.all = true;
        self.pressed = None;
    }

    /// Draw what changed and write it to `sink`. The cache is the screen's copy of the
    /// keyboard, so a full redraw is one write and a key is one cell.
    pub fn render<E>(
        &mut self,
        sink: &mut impl FnMut(Rect, &[P::Px]) -> Result<(), E>,
        out: &mut DamageRects,
    ) -> Result<(), E> {
        if !self.is_dirty() {
            return Ok(());
        }
        let gfx = self
            .gfx
            .get_or_insert_with(|| Gfx::new(self.rect.width, self.rect.height / ROWS));
        let row_h = self.rect.height / ROWS;
        let view = View {
            rect: self.rect,
            keys: &self.keys,
            pressed: self.pressed,
            layer: self.layer,
            shift: self.shift,
        };
        if std::mem::take(&mut self.all) {
            self.dirty.clear();
            gfx.px.clear();
            gfx.px.resize(
                usize::from(self.rect.width) * usize::from(self.rect.height),
                P::WHITE,
            );
            for row in 0..ROWS {
                let top = self.rect.y + row * row_h;
                let region = Rect {
                    x: 0,
                    y: top,
                    width: self.rect.width,
                    height: row_h,
                };
                gfx.draw(&view, top, region, true);
            }
            sink(self.rect, &gfx.px)?;
            out.push(self.rect);
            return Ok(());
        }
        let mut dirty = std::mem::take(&mut self.dirty);
        dirty.sort_unstable();
        dirty.dedup();
        for i in dirty {
            let Some(key) = self.keys.get(i) else {
                continue;
            };
            let row = (key.cell.y - self.rect.y) / row_h;
            let top = self.rect.y + row * row_h;
            let region = key.cell;
            gfx.draw(&view, top, region, false);
            // The cell, read back from the cache.
            let w = usize::from(region.width);
            gfx.tmp.clear();
            for y in region.y..region.y + region.height {
                let at = usize::from(y - self.rect.y) * usize::from(self.rect.width)
                    + usize::from(region.x);
                gfx.tmp.extend_from_slice(&gfx.px[at..at + w]);
            }
            sink(region, &gfx.tmp)?;
            out.push(region);
        }
        Ok(())
    }
}

const ROWS: u16 = 4;

/// Row definitions: `Gap`s and keys with a width in units (a row is ten units).
enum Slot {
    Gap(f32),
    Key(KeyKind, f32),
}

fn chars(s: &str) -> impl Iterator<Item = Slot> + '_ {
    s.chars().map(|c| Slot::Key(KeyKind::Char(c), 1.0))
}

fn rows(layer: Layer) -> [Vec<Slot>; 4] {
    use KeyKind::{Backspace, Char, Enter, Hide, Layer as LayerKey, Shift, Space};
    let bottom = || {
        vec![
            Slot::Key(LayerKey, 1.5),
            Slot::Key(Char(','), 1.0),
            Slot::Key(Space, 4.0),
            Slot::Key(Char('.'), 1.0),
            Slot::Key(Enter, 1.5),
            Slot::Key(Hide, 1.0),
        ]
    };
    match layer {
        Layer::Letters => [
            chars("qwertyuiop").collect(),
            std::iter::once(Slot::Gap(0.5))
                .chain(chars("asdfghjkl"))
                .collect(),
            std::iter::once(Slot::Key(Shift, 1.5))
                .chain(chars("zxcvbnm"))
                .chain([Slot::Key(Backspace, 1.5)])
                .collect(),
            bottom(),
        ],
        Layer::Symbols => [
            chars("1234567890").collect(),
            chars("-/:;()$&@\"").collect(),
            std::iter::once(Slot::Gap(1.5))
                .chain(chars("#%+=_!?"))
                .chain([Slot::Key(Backspace, 1.5)])
                .collect(),
            bottom(),
        ],
    }
}

/// The keys of `layer` on a keyboard at `rect`.
fn layout(layer: Layer, rect: Rect) -> Vec<KeyCell> {
    let row_h = rect.height / ROWS;
    let unit = f32::from(rect.width) / 10.0;
    let mut keys = Vec::new();
    for (r, row) in rows(layer).into_iter().enumerate() {
        let mut at = 0.0f32;
        for slot in row {
            match slot {
                Slot::Gap(w) => at += w,
                Slot::Key(kind, w) => {
                    let x0 = (at * unit).round() as u16;
                    let x1 = ((at + w) * unit).round() as u16;
                    keys.push(KeyCell {
                        kind,
                        cell: Rect {
                            x: rect.x + x0,
                            y: rect.y + r as u16 * row_h,
                            width: x1 - x0,
                            height: row_h,
                        },
                    });
                    at += w;
                }
            }
        }
    }
    keys
}

/// What `Gfx::draw` needs of the keyboard.
#[derive(Clone, Copy)]
struct View<'a> {
    rect: Rect,
    keys: &'a [KeyCell],
    pressed: Option<usize>,
    layer: Layer,
    shift: Shift,
}

/// Drawing state, alive while the keyboard shows.
struct Gfx<P: PanelPixel> {
    renderer: (u16, u16, anyrender_vello_cpu::VelloCpuImageRenderer),
    rgba: Vec<u8>,
    /// What is on screen, `width * height` pixels.
    px: Vec<P::Px>,
    /// A cell read back from `px`, or a row being converted.
    tmp: Vec<P::Px>,
    fonts: parley::FontContext,
    text: LayoutContext<()>,
}

impl<P: PanelPixel> Gfx<P> {
    fn new(width: u16, row_h: u16) -> Self {
        Self {
            renderer: (width, row_h, new_renderer(width, row_h)),
            rgba: vec![0; usize::from(width) * usize::from(row_h) * 4],
            px: Vec::new(),
            tmp: Vec::new(),
            fonts: font_ctx(),
            text: LayoutContext::new(),
        }
    }

    /// Draw `region` (screen rect inside the row at screen `top`) into the cache: the row
    /// background when `bg_row`, else the cells of the keys in it, then convert it.
    fn draw(&mut self, view: &View, top: u16, region: Rect, full_row: bool) {
        let View {
            rect: kb,
            keys,
            pressed,
            layer,
            shift,
        } = *view;
        let (w, h) = (self.renderer.0, self.renderer.1);
        let origin = Vec2::new(0.0, -f64::from(top));
        let size = 0.42 * f32::from(h);
        // Layouts are built before the scene, which borrows the renderer.
        let mut scene_keys = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            let c = key.cell;
            let in_region = c.y >= region.y
                && c.y < region.y + region.height
                && c.x >= region.x
                && c.x < region.x + region.width;
            if !in_region {
                continue;
            }
            let label = match key.kind {
                KeyKind::Char(ch) if layer == Layer::Letters && shift != Shift::Off => {
                    Some(ch.to_ascii_uppercase().to_string())
                }
                KeyKind::Char(ch) => Some(ch.to_string()),
                KeyKind::Enter => Some("Enter".into()),
                KeyKind::Hide => Some("Hide".into()),
                KeyKind::Layer => Some(
                    if layer == Layer::Letters {
                        "?123"
                    } else {
                        "ABC"
                    }
                    .into(),
                ),
                KeyKind::Shift | KeyKind::Backspace | KeyKind::Space => None,
            };
            let small = !matches!(key.kind, KeyKind::Char(_));
            let text = label.map(|l| {
                let s = if small { size * 0.72 } else { size };
                shape(&mut self.fonts, &mut self.text, &l, s, small)
            });
            scene_keys.push((i, text));
        }
        let renderer = &mut self.renderer.2;
        ImageRenderer::reset(renderer);
        renderer.render(
            |scene| {
                let at = Affine::translate(origin);
                if full_row {
                    let r = region;
                    scene.fill(
                        Fill::NonZero,
                        at,
                        BG,
                        None,
                        &KRect::new(0.0, f64::from(r.y), f64::from(w), f64::from(r.y + r.height)),
                        AntiAliasing::Disabled,
                    );
                }
                for (i, text) in &scene_keys {
                    let key = &keys[*i];
                    let c = key.cell;
                    let is_pressed = pressed == Some(*i);
                    let (cx, cy, cw, ch) = (
                        f64::from(c.x),
                        f64::from(c.y),
                        f64::from(c.width),
                        f64::from(c.height),
                    );
                    if !full_row {
                        scene.fill(
                            Fill::NonZero,
                            at,
                            BG,
                            None,
                            &KRect::new(cx, cy, cx + cw, cy + ch),
                            AntiAliasing::Disabled,
                        );
                    }
                    let special = !matches!(key.kind, KeyKind::Char(_) | KeyKind::Space);
                    let fill = if is_pressed {
                        KEY_PRESSED
                    } else if special {
                        KEY_SPECIAL
                    } else {
                        KEY
                    };
                    let ink = if is_pressed { INK_PRESSED } else { INK };
                    let inset = 3.0;
                    let body = RoundedRect::new(
                        cx + inset,
                        cy + inset + 1.0,
                        cx + cw - inset,
                        cy + ch - inset,
                        8.0,
                    );
                    scene.fill(Fill::NonZero, at, fill, None, &body, AntiAliasing::Enabled);
                    if let Some(layout) = text {
                        let x = (cx + (cw - f64::from(layout.width())) / 2.0).round();
                        let y = (cy + (ch - f64::from(layout.height())) / 2.0).round();
                        draw_text(scene, layout, at * Affine::translate((x, y)), ink);
                    }
                    match key.kind {
                        KeyKind::Shift => draw_shift(scene, at, &body, ink, shift),
                        KeyKind::Backspace => draw_backspace(scene, at, &body, ink),
                        _ => {}
                    }
                }
            },
            &mut self.rgba,
        );
        // RGBA of the row canvas to the cache, over white as the page's rasters are.
        let stride = usize::from(kb.width);
        let rw = usize::from(region.width);
        for row in 0..usize::from(region.height) {
            let y = usize::from(region.y) + row;
            let at = ((y - usize::from(top)) * usize::from(w) + usize::from(region.x)) * 4;
            let dst = (y - usize::from(kb.y)) * stride + usize::from(region.x);
            self.tmp.clear();
            P::convert_row(
                &self.rgba[at..at + rw * 4],
                u32::from(region.x),
                y as u32,
                &mut self.tmp,
            );
            self.px[dst..dst + rw].copy_from_slice(&self.tmp);
        }
    }
}

/// Lay out one line of label text in the bundled sans-serif.
fn shape(
    fonts: &mut parley::FontContext,
    cx: &mut LayoutContext<()>,
    text: &str,
    size: f32,
    bold: bool,
) -> Layout<()> {
    let mut b = cx.ranged_builder(fonts, text, 1.0, true);
    b.push_default(StyleProperty::FontFamily(FontFamily::from(
        GenericFamily::SansSerif,
    )));
    b.push_default(StyleProperty::FontSize(size));
    if bold {
        b.push_default(StyleProperty::FontWeight(FontWeight::BOLD));
    }
    let mut layout = b.build(text);
    layout.break_all_lines(None);
    layout
}

fn draw_text(scene: &mut impl PaintScene, layout: &Layout<()>, transform: Affine, ink: Color) {
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let r = run.run();
            scene.draw_glyphs(
                r.font(),
                r.font_size(),
                false,
                &[],
                Vec2::ZERO,
                Fill::NonZero,
                &anyrender::Paint::from(ink),
                1.0,
                transform,
                None,
                run.positioned_glyphs().map(|g| anyrender::Glyph {
                    id: g.id as _,
                    x: g.x,
                    y: g.y,
                }),
                AntiAliasing::Enabled,
            );
        }
    }
}

/// Centre and half-size of the icon area of a key body.
fn icon_box(body: &RoundedRect) -> (f64, f64, f64) {
    let r = body.rect();
    let s = r.height().min(r.width()) * 0.5;
    ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0, s)
}

/// An up arrow: outline when shift is off, filled when on, with a bar under it on caps lock.
fn draw_shift(
    scene: &mut impl PaintScene,
    at: Affine,
    body: &RoundedRect,
    ink: Color,
    shift: Shift,
) {
    let (cx, cy, s) = icon_box(body);
    let mut p = BezPath::new();
    p.move_to((cx, cy - 0.55 * s));
    p.line_to((cx + 0.6 * s, cy + 0.05 * s));
    p.line_to((cx + 0.25 * s, cy + 0.05 * s));
    p.line_to((cx + 0.25 * s, cy + 0.5 * s));
    p.line_to((cx - 0.25 * s, cy + 0.5 * s));
    p.line_to((cx - 0.25 * s, cy + 0.05 * s));
    p.line_to((cx - 0.6 * s, cy + 0.05 * s));
    p.close_path();
    if shift == Shift::Off {
        scene.stroke(&Stroke::new(2.0), at, ink, None, &p, AntiAliasing::Enabled);
    } else {
        scene.fill(Fill::NonZero, at, ink, None, &p, AntiAliasing::Enabled);
    }
    if shift == Shift::Caps {
        let bar = KRect::new(cx - 0.25 * s, cy + 0.65 * s, cx + 0.25 * s, cy + 0.8 * s);
        scene.fill(Fill::NonZero, at, ink, None, &bar, AntiAliasing::Enabled);
    }
}

/// A left-pointing tag with a cross.
fn draw_backspace(scene: &mut impl PaintScene, at: Affine, body: &RoundedRect, ink: Color) {
    let (cx, cy, s) = icon_box(body);
    let mut p = BezPath::new();
    p.move_to((cx - 0.9 * s, cy));
    p.line_to((cx - 0.4 * s, cy - 0.5 * s));
    p.line_to((cx + 0.8 * s, cy - 0.5 * s));
    p.line_to((cx + 0.8 * s, cy + 0.5 * s));
    p.line_to((cx - 0.4 * s, cy + 0.5 * s));
    p.close_path();
    scene.stroke(&Stroke::new(2.0), at, ink, None, &p, AntiAliasing::Enabled);
    let mut x = BezPath::new();
    x.move_to((cx - 0.1 * s, cy - 0.2 * s));
    x.line_to((cx + 0.5 * s, cy + 0.2 * s));
    x.move_to((cx + 0.5 * s, cy - 0.2 * s));
    x.line_to((cx - 0.1 * s, cy + 0.2 * s));
    scene.stroke(&Stroke::new(2.0), at, ink, None, &x, AntiAliasing::Enabled);
}
