//! `eb-desktop`: embedded-browser as a desktop browser for Windows and Linux (docs/desktop.md,
//! ADR 0027). A winit window with the OS's title bar and frame; two `Browser`s draw into it
//! through softbuffer on the CPU: the toolbar (`chrome.rs`, a built-in page) and the page.

// No console window for the release build on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod address;
mod chrome;
mod clipboard;
mod data_dir;
mod heap;
mod input;
mod net;
mod options;
mod render;
#[cfg(test)]
mod store_bench;

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use embedded_browser::embedded_graphics_core::pixelcolor::{Rgb565, Rgb888};
use embedded_browser::{Browser, FolderStore, LoadStatus, ScriptPolicy, TieredStore, TouchEvent};
use embedded_browser_sim::net::SimNet;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Icon, Window, WindowId};

use crate::chrome::{Command, Toolbar};
use crate::net::{Census, DesktopNet};
use crate::options::Options;
use crate::render::{WindowPixel, screenshot_due};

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
    data_lock: Option<data_dir::DataDir>,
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
            data_lock: None,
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

    fn make_page(&mut self) -> Page<P> {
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
        let store = match data.as_deref().and_then(data_dir::DataDir::open) {
            Some(dir) => {
                config.store_secret = dir.secret();
                // One file per entry (ADR 0024's SD tier on a PC disk).
                let folder = FolderStore::new(dir.store(), self.opts.cache_mb << 20)
                    .with_max_entries(STORE_ENTRIES);
                self.data_lock = Some(dir);
                TieredStore::new(vec![Box::new(folder)])
            }
            None => TieredStore::new(vec![]),
        };
        if self.opts.no_js {
            config.scripts = ScriptPolicy::Off;
        }
        // The measured-bytes check of the page budget (ADR 0030), on the counted heap. The
        // toolbar's browser has none: its page is a few nodes.
        config.heap = Some(heap::hooks());
        let limits = config.limits.clone();
        let census = self.opts.image_report.then(|| Census::new(limits.clone()));
        let browser = Browser::with_store(config, DesktopNet::new(net, census), store);
        #[cfg(feature = "js")]
        let browser = {
            let mut host = embedded_browser_js::HostOptions::large_sites(&limits);
            // A desktop window must stay responsive: shorter than the panel preset. React 18
            // hydrates in one task (BBC News: about 1 s here, so 1 s passed or failed with the
            // machine's load); 3 s leaves room for slower PCs.
            host.script_ms = 10_000;
            host.callback_ms = 3_000;
            host.load_ms = 60_000;
            // React commits recurse with the fiber tree. A QuickJS frame built by MSVC takes
            // about 3.6 KB of native stack (145 calls fit in 512 KB, about 1 300 on the P4):
            // nextjs.org needs 1.1-1.5 MB here, BBC News up to 1 MB. 4 MB gives about the P4's
            // depth at 512 KB. The thread has 64 MB; only the stack a page touches is committed.
            host.stack = 4 << 20;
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
        self.mark_loading();
    }

    /// A load started: `--screenshot` waits for it.
    fn mark_loading(&mut self) {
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
                    self.mark_loading();
                }
            }
            Command::Forward => {
                if page.forward() {
                    self.mark_loading();
                }
            }
            Command::ReloadOrStop if self.loading => {
                page.stop();
                self.loading = false;
            }
            Command::ReloadOrStop => self.reload(),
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
            self.mark_loading();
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
}

/// How long after its document a load may still show as loading (subresources in flight).
const LOAD_TAIL: Duration = Duration::from_secs(10);

/// Files the disk store keeps at most. The store reads every file when it opens, which on
/// Windows with Defender took 1.5 s at 5000 files and 100 s at 20 000 (docs/desktop.md,
/// "Store"), so the bound is for start-up time, not RAM (16 bytes of index a file).
const STORE_ENTRIES: usize = 4096;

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
        let screenshot_due = screenshot_due(&self.opts, self.loaded_at);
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
