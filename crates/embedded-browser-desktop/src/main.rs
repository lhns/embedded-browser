//! `eb-desktop`: embedded-browser as a desktop browser for Windows and Linux (docs/desktop.md,
//! ADR 0027). A winit window with the OS's title bar and frame; two `Browser`s draw into it
//! through softbuffer on the CPU: the toolbar (`chrome.rs`, a built-in page) and the page.

// No console window for the release build on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod address;
mod chrome;
mod clipboard;
mod heap;
mod net;
mod options;
#[cfg(test)]
mod store_bench;

use std::num::NonZeroU32;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use embedded_browser::embedded_graphics_core::Pixel;
use embedded_browser::embedded_graphics_core::draw_target::DrawTarget;
use embedded_browser::embedded_graphics_core::geometry::{OriginDimensions, Size};
use embedded_browser::embedded_graphics_core::pixelcolor::{IntoStorage, Rgb565, Rgb888};
use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::embedded_graphics_core::primitives::Rectangle;
use embedded_browser::{
    Browser, DamageRects, FolderStore, Key, LoadStatus, Modifiers, PanelPixel, ScriptPolicy,
    TieredStore, TouchEvent,
};
use embedded_browser_sim::net::SimNet;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WKey, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Icon, Window, WindowId};

use crate::chrome::{Command, Toolbar};
use crate::net::{Census, DesktopNet};
use crate::options::Options;

#[cfg(feature = "js")]
type Host = embedded_browser_js::QuickJsHost;
#[cfg(not(feature = "js"))]
type Host = embedded_browser::NoScripts;

type Page<P> = Browser<DesktopNet, TieredStore, Host, P>;

/// The page's start when none is given.
const HOME: &str = "https://en.wikipedia.org/wiki/Special:Random";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match Options::parse(&args) {
        Ok(o) => o,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("error: {e}");
            }
            eprintln!("{}", options::USAGE);
            std::process::exit(2);
        }
    };
    if let Some(prefix) = &opts.search {
        address::set_search(prefix);
    }
    // The engine and QuickJS recurse with the page; the main thread's stack is 1 MB on
    // Windows, so the event loop runs on a thread with room (as the simulator's engine does).
    let run = std::thread::Builder::new()
        .name("eb-desktop".into())
        .stack_size(64 << 20)
        .spawn(move || run(opts))
        .expect("spawn the browser thread");
    let code = run.join().unwrap_or_else(|_| {
        eprintln!("error: the browser panicked");
        101
    });
    std::process::exit(code);
}

/// Wakes the event loop: a network thread queued something for the page.
#[derive(Debug)]
struct Wake;

fn run(opts: Options) -> i32 {
    let mut builder = EventLoop::<Wake>::with_user_event();
    any_thread(&mut builder);
    let event_loop = match builder.build() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: no window system: {e}");
            return 2;
        }
    };
    let proxy = event_loop.create_proxy();
    let result = if opts.rgb565 {
        let mut app = App::<Rgb565>::new(opts, proxy);
        event_loop.run_app(&mut app).map(|()| app.exit_code)
    } else {
        let mut app = App::<Rgb888>::new(opts, proxy);
        event_loop.run_app(&mut app).map(|()| app.exit_code)
    };
    result.unwrap_or_else(|e| {
        eprintln!("error: {e}");
        2
    })
}

#[cfg(windows)]
fn any_thread(b: &mut winit::event_loop::EventLoopBuilder<Wake>) {
    use winit::platform::windows::EventLoopBuilderExtWindows;
    b.with_any_thread(true);
}

#[cfg(all(unix, not(target_os = "macos")))]
fn any_thread(b: &mut winit::event_loop::EventLoopBuilder<Wake>) {
    // The X11 and Wayland flags are the same field.
    use winit::platform::x11::EventLoopBuilderExtX11;
    b.with_any_thread(true);
}

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
fn any_thread(_: &mut winit::event_loop::EventLoopBuilder<Wake>) {}

/// The page's pixel format as the window wants it: `0x00RRGGBB`.
trait WindowPixel: PanelPixel {
    fn render(page: &mut Page<Self>, fb: &mut [u32], width: usize, height: usize) -> DamageRects;
}

impl WindowPixel for Rgb888 {
    fn render(page: &mut Page<Self>, fb: &mut [u32], width: usize, _: usize) -> DamageRects {
        page.render_raw(fb, width)
    }
}

/// RGB565 (`--rgb565`) is widened as it is written: no buffer of its own.
impl WindowPixel for Rgb565 {
    fn render(page: &mut Page<Self>, fb: &mut [u32], width: usize, height: usize) -> DamageRects {
        let mut target = Widen { fb, width, height };
        match page.render(&mut target) {
            Ok(d) => d,
            Err(e) => match e {},
        }
    }
}

struct Widen<'a> {
    fb: &'a mut [u32],
    width: usize,
    height: usize,
}

fn widen(c: Rgb565) -> u32 {
    let p = c.into_storage();
    let (r, g, b) = (
        u32::from(p >> 11),
        u32::from((p >> 5) & 0x3f),
        u32::from(p & 0x1f),
    );
    (((r << 3) | (r >> 2)) << 16) | (((g << 2) | (g >> 4)) << 8) | ((b << 3) | (b >> 2))
}

impl OriginDimensions for Widen<'_> {
    fn size(&self) -> Size {
        Size::new(self.width as u32, self.height as u32)
    }
}

impl DrawTarget for Widen<'_> {
    type Color = Rgb565;
    type Error = std::convert::Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(
        &mut self,
        pixels: I,
    ) -> Result<(), Self::Error> {
        for Pixel(p, c) in pixels {
            if let (Ok(x), Ok(y)) = (usize::try_from(p.x), usize::try_from(p.y))
                && x < self.width
                && y < self.height
            {
                self.fb[y * self.width + x] = widen(c);
            }
        }
        Ok(())
    }

    fn fill_contiguous<I: IntoIterator<Item = Rgb565>>(
        &mut self,
        area: &Rectangle,
        colors: I,
    ) -> Result<(), Self::Error> {
        let (x0, y0) = (area.top_left.x as usize, area.top_left.y as usize);
        let w = area.size.width as usize;
        let mut it = colors.into_iter();
        for y in y0..y0 + area.size.height as usize {
            let row = &mut self.fb[y * self.width + x0..y * self.width + x0 + w];
            for (px, c) in row.iter_mut().zip(&mut it) {
                *px = widen(c);
            }
        }
        Ok(())
    }
}

/// Where a press went down: its moves and release go there too.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Region {
    Toolbar,
    Page,
}

struct Surface {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
}

struct App<P: WindowPixel> {
    opts: Options,
    proxy: EventLoopProxy<Wake>,
    surface: Option<Surface>,
    page: Option<Page<P>>,
    toolbar: Option<Toolbar>,
    /// Logical pixels: the window over `zoom`.
    size: (u16, u16),
    /// The window's buffer in pixels.
    physical: (usize, usize),
    /// The logical frame was made anew: the next frame writes everything.
    reset: bool,
    zoom: u32,
    /// The logical frame when `zoom` > 1, scaled up into the window's buffer.
    frame: Vec<u32>,
    resized: Option<PhysicalSize<u32>>,
    cursor: (i32, i32),
    /// The mouse cursor shown, set again only when it changes.
    shown_cursor: Option<embedded_browser::Cursor>,
    pressed: Option<Region>,
    mods: ModifiersState,
    /// The page is loading: from a navigation until its document is in and it is idle.
    loading: bool,
    /// Keep ticking until then (bands of the strip cache fill in the background).
    busy_until: Instant,
    title: String,
    /// The progress bar was drawn and must be cleared.
    bar_shown: bool,
    start: Instant,
    /// `--screenshot`: when the page was in.
    loaded_at: Option<Instant>,
    /// When the document of the load in progress arrived.
    document_at: Option<Instant>,
    /// The data folder, locked while this process uses its store.
    data_lock: std::cell::RefCell<Option<options::DataDir>>,
    /// `--screenshot` wrote its file: quit.
    screenshot_taken: bool,
    exit_code: i32,
}

impl<P: WindowPixel> App<P> {
    fn new(opts: Options, proxy: EventLoopProxy<Wake>) -> Self {
        Self {
            opts,
            proxy,
            surface: None,
            page: None,
            toolbar: None,
            size: (0, 0),
            physical: (0, 0),
            reset: true,
            zoom: 1,
            frame: Vec::new(),
            resized: None,
            cursor: (0, 0),
            shown_cursor: None,
            pressed: None,
            mods: ModifiersState::empty(),
            loading: false,
            busy_until: Instant::now(),
            title: String::new(),
            bar_shown: false,
            start: Instant::now(),
            loaded_at: None,
            document_at: None,
            screenshot_taken: false,
            data_lock: std::cell::RefCell::new(None),
            exit_code: 0,
        }
    }

    fn page_height(&self) -> u16 {
        self.size.1.saturating_sub(chrome::HEIGHT).max(1)
    }

    /// The window's logical size and zoom for its physical size.
    fn layout(&mut self, physical: PhysicalSize<u32>, scale: f64) {
        self.physical = (physical.width as usize, physical.height as usize);
        self.zoom = self
            .opts
            .scale
            .unwrap_or_else(|| (scale.floor() as u32).max(1));
        let logical = |v: u32| u16::try_from(v / self.zoom).unwrap_or(u16::MAX).max(1);
        self.size = (
            logical(physical.width),
            logical(physical.height).max(chrome::HEIGHT + 1),
        );
        self.reset = true;
        self.frame = if self.zoom > 1 {
            vec![0x00ff_ffff; usize::from(self.size.0) * usize::from(self.size.1)]
        } else {
            Vec::new()
        };
    }

    fn make_page(&self) -> Page<P> {
        let mut config = self.opts.config(self.size.0, self.page_height());
        // Responsive images at ratio 1 (`Config::default`): the page is rasterized at scale 1
        // and each pixel drawn zoom x zoom, so a 2x candidate would cost more and look the
        // same. Pass the zoom with rendering at it (roadmap `plat-sharp-text-hidpi`, docs/desktop.md).
        let mut net = SimNet::default();
        let proxy = self.proxy.clone();
        net.set_waker(Arc::new(move || {
            let _ = proxy.send_event(Wake);
        }));
        let data = if self.opts.no_cache {
            None
        } else {
            self.opts.data_dir()
        };
        let store = match data.as_deref().and_then(options::DataDir::open) {
            Some(dir) => {
                config.store_secret = dir.secret();
                // One file per entry (ADR 0024's SD tier on a PC disk).
                let folder = FolderStore::new(dir.store(), self.opts.cache_mb << 20)
                    .with_max_entries(STORE_ENTRIES);
                *self.data_lock.borrow_mut() = Some(dir);
                TieredStore::new(vec![Box::new(folder)])
            }
            None => TieredStore::new(vec![]),
        };
        if self.opts.no_js {
            config.scripts = ScriptPolicy::Off;
        }
        // The measured-bytes check of the page budget (ADR 0026), on the counted heap. The
        // toolbar's browser has none: its page is a few nodes.
        config.heap_used = Some(heap::used);
        let census = self
            .opts
            .image_report
            .then(|| Census::new(config.limits.clone()));
        let browser = Browser::with_store(config, DesktopNet::new(net, census), store);
        #[cfg(feature = "js")]
        let browser = {
            let limits = &browser_limits(&self.opts, self.size.0, self.page_height());
            let mut host = embedded_browser_js::HostOptions::large_sites(limits);
            // A desktop window must stay responsive: shorter than the panel preset.
            host.script_ms = 10_000;
            host.callback_ms = 1_000;
            host.load_ms = 60_000;
            browser.with_scripts(embedded_browser_js::QuickJsHost::new(host))
        };
        let mut browser = browser.with_format::<P>();
        browser.set_logger(|line| eprintln!("{:?}: {}", line.level, line.message));
        browser
    }

    fn navigate(&mut self, url: &str, first: bool) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        if first {
            page.load(url);
        } else {
            page.navigate(url);
        }
        self.loading = true;
        self.loaded_at = None;
    }

    fn run(&mut self, command: Command) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        match command {
            Command::Back => {
                if page.back() {
                    self.loading = true;
                }
            }
            Command::Forward => {
                if page.forward() {
                    self.loading = true;
                }
            }
            Command::ReloadOrStop if self.loading => {
                page.stop();
                self.loading = false;
            }
            Command::ReloadOrStop => {
                if page.reload() {
                    self.loading = true;
                }
            }
            Command::Go(text) => {
                if let Some(toolbar) = self.toolbar.as_mut() {
                    toolbar.blur();
                }
                if let Some(url) = address::resolve(&text) {
                    self.navigate(&url, false);
                }
            }
        }
    }

    /// F5 and Ctrl+R: reload, also while loading (Escape and the button stop).
    fn reload(&mut self) {
        if self.page.as_mut().is_some_and(Page::reload) {
            self.loading = true;
            self.loaded_at = None;
        }
    }

    fn run_toolbar_commands(&mut self) {
        let commands = self
            .toolbar
            .as_mut()
            .map(Toolbar::take_commands)
            .unwrap_or_default();
        for c in commands {
            self.run(c);
        }
    }

    fn apply_resize(&mut self) {
        let (Some(size), Some(s)) = (self.resized.take(), self.surface.as_mut()) else {
            return;
        };
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        let _ = s.surface.resize(w, h);
        let scale = s.window.scale_factor();
        self.layout(size, scale);
        let (width, height) = (self.size.0, self.page_height());
        if let Some(t) = self.toolbar.as_mut() {
            t.resize(width);
        }
        if let Some(p) = self.page.as_mut() {
            p.resize(width, height);
        }
    }

    /// The toolbar's state from the page's.
    fn sync_chrome(&mut self) {
        let (Some(page), Some(toolbar)) = (self.page.as_ref(), self.toolbar.as_mut()) else {
            return;
        };
        let status = page.load_status();
        if *status == LoadStatus::Loading {
            self.loading = true;
            self.document_at = None;
        } else if self.loading {
            // The document is in; its subresources may take a while. A request that never
            // ends (a long poll, a stream) must not keep the stop button and the bar.
            let since = *self.document_at.get_or_insert_with(Instant::now);
            if page.is_idle() || since.elapsed() > LOAD_TAIL {
                self.loading = false;
                self.loaded_at.get_or_insert_with(Instant::now);
            }
        }
        let url = page.url().unwrap_or_default();
        let state = chrome::State {
            address: address::display(url),
            back: page.can_go_back(),
            forward: page.can_go_forward(),
            loading: self.loading,
        };
        let held = self.pressed == Some(Region::Toolbar);
        toolbar.show(&state, held);
        let title = match page.title() {
            Some(t) => format!("{t} - eb-desktop"),
            None if url.is_empty() => "eb-desktop".into(),
            None => format!("{url} - eb-desktop"),
        };
        if title != self.title
            && let Some(s) = self.surface.as_ref()
        {
            s.window.set_title(&title);
            self.title = title;
        }
    }

    /// Render what changed into the window and present it.
    fn draw(&mut self) {
        // A resize may arrive between `about_to_wait` and the redraw: the buffer and the
        // layout must agree before anything is written.
        self.apply_resize();
        let (Some(s), Some(page), Some(toolbar)) = (
            self.surface.as_mut(),
            self.page.as_mut(),
            self.toolbar.as_mut(),
        ) else {
            return;
        };
        let Ok(mut buf) = s.surface.buffer_mut() else {
            return;
        };
        let (w, h) = (usize::from(self.size.0), usize::from(self.size.1));
        let zoom = self.zoom as usize;
        if buf.len() != self.physical.0 * self.physical.1
            || self.physical.0 < w * zoom
            || self.physical.1 < h * zoom
        {
            // The window system has not resized the buffer yet (the next frame will), or the
            // window is shorter than the toolbar and a row of page: nothing to draw.
            return;
        }
        // softbuffer keeps the last frame only when the age is 1 (Wayland swaps two buffers;
        // a resize starts empty): then write everything, from the strip caches. A new
        // logical frame (`layout`) starts empty too.
        let reset = std::mem::take(&mut self.reset);
        let fresh = buf.age() != 1 || reset;
        let mut rects: Vec<(usize, usize, usize, usize)> = Vec::new();
        {
            let target: &mut [u32] = if zoom == 1 { &mut buf } else { &mut self.frame };
            if (fresh && zoom == 1) || reset {
                target.fill(0x00ff_ffff);
                toolbar.redraw();
                page.redraw();
            }
            if self.bar_shown && !self.loading {
                toolbar.redraw();
                self.bar_shown = false;
            }
            let top = usize::from(chrome::HEIGHT);
            let (bar, rest) = target.split_at_mut(top * w);
            for r in toolbar.render(bar, w).iter() {
                rects.push((r.x.into(), r.y.into(), r.width.into(), r.height.into()));
            }
            let ph = h - top;
            for r in P::render(page, &mut rest[..ph * w], w, ph).iter() {
                rects.push((
                    r.x.into(),
                    usize::from(r.y) + top,
                    r.width.into(),
                    r.height.into(),
                ));
            }
            if self.loading {
                progress(bar, w, top, self.start.elapsed());
                rects.push((0, top - 2, w, 2));
                self.bar_shown = true;
            }
        }
        if zoom > 1 {
            if fresh {
                rects = vec![(0, 0, w, h)];
            }
            // The buffer is the window's physical size, which need not be a multiple of the
            // zoom: its stride is the physical width, and the right and bottom edges keep
            // what fits.
            let (pw, ph) = self.physical;
            for &(x, y, rw, rh) in &rects {
                for ly in y..y + rh {
                    let src = &self.frame[ly * w + x..ly * w + x + rw];
                    for dy in 0..zoom {
                        let py = ly * zoom + dy;
                        if py >= ph {
                            break;
                        }
                        let (x0, x1) = ((x * zoom).min(pw), ((x + rw) * zoom).min(pw));
                        let dst = &mut buf[py * pw + x0..py * pw + x1];
                        for (d, &p) in dst.chunks_mut(zoom).zip(src) {
                            d.fill(p);
                        }
                    }
                }
            }
        }
        if self
            .loaded_at
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(self.opts.wait_ms))
            && let Some(out) = self.opts.screenshot.clone()
        {
            let logical: &[u32] = if zoom == 1 { &buf } else { &self.frame };
            if let Err(e) = save_png(&out, logical, w, h) {
                eprintln!("error: {}: {e}", out.display());
                self.exit_code = 1;
            }
            self.opts.screenshot = None;
            self.screenshot_taken = true;
            // For the smoke test: what loaded, and the title (scripts may set it).
            println!(
                "loaded {} title {:?}",
                page.url().unwrap_or_default(),
                page.title().unwrap_or_default()
            );
            if let Some(c) = page.net().census() {
                println!("{}", c.line());
                #[cfg(feature = "report")]
                {
                    let (shown, placeholders) = page.image_counts();
                    println!("core: images shown {shown}, placeholders {placeholders}");
                }
                println!("heap peak {} bytes", heap::peak());
            }
            self.exit_code = match page.load_status() {
                LoadStatus::Loaded if self.exit_code == 0 => 0,
                other => {
                    eprintln!("error: the page did not load: {other:?}");
                    1
                }
            };
        }
        if rects.is_empty() && !fresh {
            return;
        }
        let damage: Vec<softbuffer::Rect> = rects
            .iter()
            .filter_map(|&(x, y, rw, rh)| {
                Some(softbuffer::Rect {
                    x: (x * zoom) as u32,
                    y: (y * zoom) as u32,
                    width: NonZeroU32::new((rw * zoom) as u32)?,
                    height: NonZeroU32::new((rh * zoom) as u32)?,
                })
            })
            .collect();
        let _ = if fresh {
            buf.present()
        } else {
            buf.present_with_damage(&damage)
        };
    }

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
    fn on_key(&mut self, key: &WKey, text: Option<&str>) -> bool {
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
            WKey::Named(named) if in_field && editing_key(*named).is_some() => {
                if let Some(k) = editing_key(*named) {
                    self.focused_key(k);
                }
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
    fn update_cursor(&mut self) {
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

    fn mouse(&mut self, state: ElementState, button: MouseButton) {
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
    fn touch(&mut self, region: Region, event: impl Fn(Point) -> TouchEvent) {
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

/// How long after its document a load may still show as loading (subresources in flight).
const LOAD_TAIL: Duration = Duration::from_secs(10);

/// Files the disk store keeps at most. The store reads every file when it opens, which on
/// Windows with Defender took 1.5 s at 5000 files and 100 s at 20 000 (docs/desktop.md,
/// "Store"), so the bound is for start-up time, not RAM (16 bytes of index a file).
const STORE_ENTRIES: usize = 4096;

#[cfg(feature = "js")]
fn browser_limits(opts: &Options, w: u16, h: u16) -> embedded_browser::Limits {
    opts.config(w, h).limits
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

/// The indeterminate progress bar: a segment moving along the toolbar's bottom 2 rows.
fn progress(bar: &mut [u32], w: usize, top: usize, t: Duration) {
    const TRACK: u32 = 0x00c6_dafc;
    const FILL: u32 = 0x001a_73e8;
    let seg = (w / 4).max(1);
    let pos = ((t.as_millis() as usize / 4) % (w + seg)) as isize - seg as isize;
    for y in top - 2..top {
        let row = &mut bar[y * w..(y + 1) * w];
        for (x, px) in row.iter_mut().enumerate() {
            let x = x as isize;
            *px = if x >= pos && x < pos + seg as isize {
                FILL
            } else {
                TRACK
            };
        }
    }
}

fn save_png(path: &Path, px: &[u32], w: usize, h: usize) -> Result<(), String> {
    let rgb: Vec<u8> = px[..w * h]
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    image::save_buffer(
        path,
        &rgb,
        w as u32,
        h as u32,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())
}

fn window_icon() -> Option<Icon> {
    let img = image::load_from_memory_with_format(
        include_bytes!("../assets/icon-64.png"),
        image::ImageFormat::Png,
    )
    .ok()?
    .into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

impl<P: WindowPixel> ApplicationHandler<Wake> for App<P> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.surface.is_some() {
            return;
        }
        let (w, h) = self.opts.size;
        let attrs = Window::default_attributes()
            .with_title("eb-desktop")
            .with_inner_size(LogicalSize::new(w, h))
            .with_min_inner_size(LogicalSize::new(320, 200))
            .with_window_icon(window_icon());
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                eprintln!("error: no window: {e}");
                self.exit_code = 2;
                event_loop.exit();
                return;
            }
        };
        let surface = softbuffer::Context::new(window.clone())
            .and_then(|c| softbuffer::Surface::new(&c, window.clone()));
        let surface = match surface {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: no window surface: {e}");
                self.exit_code = 2;
                event_loop.exit();
                return;
            }
        };
        let physical = window.inner_size();
        self.layout(physical, window.scale_factor());
        self.surface = Some(Surface { window, surface });
        self.resized = Some(physical);
        self.toolbar = Some(Toolbar::new(self.size.0));
        self.page = Some(self.make_page());
        let start = self.opts.url.clone().unwrap_or_else(|| HOME.into());
        let url = address::resolve(&start).unwrap_or_else(|| HOME.into());
        self.navigate(&url, true);
        if self.opts.url.is_none()
            && let Some(t) = self.toolbar.as_mut()
        {
            t.focus_address();
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: Wake) {
        // The tick in `about_to_wait` takes what the network queued.
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        // Input and resizes: tick a while (flings, bands of the strip cache) and draw.
        let active = !matches!(
            event,
            WindowEvent::RedrawRequested
                | WindowEvent::Occluded(_)
                | WindowEvent::Focused(_)
                | WindowEvent::Moved(_)
                | WindowEvent::CursorEntered { .. }
                | WindowEvent::CursorLeft { .. }
                | WindowEvent::ThemeChanged(_)
        );
        if active {
            self.busy_until = Instant::now() + Duration::from_millis(500);
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => self.resized = Some(size),
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(s) = self.surface.as_ref() {
                    self.resized = Some(s.window.inner_size());
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved {
                position: PhysicalPosition { x, y },
                ..
            } => {
                let z = f64::from(self.zoom);
                self.cursor = ((x / z) as i32, (y / z) as i32);
                if let Some(region) = self.pressed {
                    self.touch(region, TouchEvent::Move);
                }
                self.update_cursor();
            }
            WindowEvent::MouseInput { state, button, .. } => self.mouse(state, button),
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -(y * 100.0) as i32,
                    MouseScrollDelta::PixelDelta(p) => -(p.y / f64::from(self.zoom)) as i32,
                };
                if self.cursor.1 >= i32::from(chrome::HEIGHT)
                    && let Some(p) = self.page.as_mut()
                {
                    p.scroll_by(dy);
                }
                self.update_cursor();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && self.on_key(&event.logical_key, event.text.as_deref()) =>
            {
                event_loop.exit();
            }
            _ => {}
        }
        if active && let Some(s) = self.surface.as_ref() {
            s.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.apply_resize();
        let mut draw = false;
        if let Some(p) = self.page.as_mut() {
            draw |= p.tick();
        }
        if let Some(t) = self.toolbar.as_mut() {
            draw |= t.tick();
        }
        self.sync_chrome();
        if let Some(t) = self.toolbar.as_mut() {
            draw |= t.tick();
        }
        let screenshot_due = self.opts.screenshot.is_some()
            && self
                .loaded_at
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(self.opts.wait_ms));
        if (draw || self.loading || self.bar_shown || screenshot_due)
            && let Some(s) = self.surface.as_ref()
        {
            s.window.request_redraw();
        }
        // A window that is not shown (a CI session, a covered window) may never get a redraw
        // request answered: draw the screenshot's frame here.
        if screenshot_due {
            self.draw();
        }
        if self.screenshot_taken {
            event_loop.exit();
            return;
        }
        if self.opts.screenshot.is_some()
            && self.start.elapsed() > Duration::from_secs(self.opts.timeout_s)
        {
            eprintln!(
                "error: the page did not load within {} s",
                self.opts.timeout_s
            );
            self.exit_code = 1;
            event_loop.exit();
            return;
        }
        let now = Instant::now();
        let idle = self.page.as_ref().is_none_or(Page::is_idle);
        // Fast only while the engine has work of its own (the last tick changed something,
        // input, a fling) or `--screenshot` waits on the clock. The network wakes the loop
        // itself (`SimNet`'s waker), so requests in flight need no polling: the bar animates
        // at 30 Hz while loading, and a slow backstop covers anything else.
        let timed = self.opts.screenshot.is_some();
        let ms = if draw || now < self.busy_until || timed {
            Some(8)
        } else if self.loading {
            Some(33)
        } else if !idle {
            Some(250)
        } else {
            self.page
                .as_ref()
                .and_then(Page::next_wake)
                .map(|ms| ms.clamp(1, 1000))
        };
        let flow = match ms {
            Some(ms) => ControlFlow::WaitUntil(now + Duration::from_millis(ms)),
            None => ControlFlow::Wait,
        };
        event_loop.set_control_flow(flow);
    }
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
