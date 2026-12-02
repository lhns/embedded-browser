//! Host simulator for `embedded-browser`.
//!
//! ```text
//! embedded-browser-sim --headless <url-or-file> --out page.png [--size 1024x600]
//!     [--tap x,y | --scroll dy | --swipe dy | --page-down | --page-up | --type text
//!      | --key name | --back]... [--print-url]
//!     [--no-keyboard] [--cache-dir dir [--cache-size MB]] [--panel name [--format name]]
//! embedded-browser-sim <url-or-file> [--size 1024x600] [--panel name [--format name]]
//!     (window; build with --features window)
//! ```
//!
//! Headless steps run in the order given, each followed by a settle: `--tap` is a touch
//! down and up, `--scroll` a scroll by dy pixels, `--type` text input, `--key` one of enter, backspace, delete, left,
//! right, up, down, home, end, tab. The on-screen keyboard shows while a text field has
//! focus (`--no-keyboard` turns it off), so a `--tap` on a field puts it in the screenshot
//! and a later `--tap` on a key types. In the window, the mouse is the finger and drives
//! the on-screen keyboard; the PC keyboard types into the focused field as well
//! (Alt+Backspace goes back), and dragging or the wheel scrolls.
//!
//! `--swipe dy` is a finger moving dy pixels up the middle of the screen (down for a negative
//! dy), `--page-down` and `--page-up` the page buttons.
//!
//! `--cache-dir` keeps HTTP responses in a folder (default cap 64 MB, `--cache-size`), so
//! a repeated run or a back step can skip the network. Off by default.
//!
//! `--panel lcd|fastepd|epdiy|spectra` draws through `Browser::present` into a simulated panel
//! with that backend's caps ([`panel`]): refresh time, the flash of a full refresh, and ghosts
//! from partial ones. `--format rgb565|gray4|gray2|bw` overrides the profile's format. The
//! e-paper profiles default to their board's screen (960x540, Spectra 800x480), page mode and
//! simplified paint. Headless, each refresh is written to `<out>-NN.png` with a line of the
//! update log on stderr, and `--out` gets the glass at the end; the window shows the glass as
//! it refreshes (time is real there) and prints the log.

mod folder_store;
#[cfg(test)]
mod js_e2e;
mod net;
mod panel;
mod stream;

use std::time::{Duration, Instant};

use embedded_browser::embedded_graphics_core::pixelcolor::{
    BinaryColor, Gray2, Gray4, Rgb565, Rgb888,
};
use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::{
    BlobStore, Browser, Config, FrameKind, Key, Net, NoScripts, NoStore, PaintQuality, PanelCaps,
    PanelPixel, Presented, Refresh, ScrollMode, TouchEvent,
};

use crate::folder_store::FolderStore;
use crate::net::SimNet;
use crate::panel::{Format, Profile, SimPanel};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("error: {e}");
        eprintln!(
            "usage: embedded-browser-sim --headless <url-or-file> --out page.png [--size WxH]\n       \
             embedded-browser-sim <url-or-file> [--size WxH]   (needs --features window)"
        );
        std::process::exit(2);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let opt = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    };
    let mut config = Config::default();
    if let Some(size) = opt("--size") {
        let (w, h) = size
            .split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            .ok_or_else(|| format!("bad --size {size}"))?;
        config.width = w;
        config.height = h;
    }
    config.keyboard = !args.iter().any(|a| a == "--no-keyboard");
    let panel = match opt("--panel") {
        Some(name) => Some(panel_setup(
            name,
            opt("--format"),
            &mut config,
            opt("--size"),
        )?),
        None if opt("--format").is_some() => return Err("--format needs --panel".into()),
        None => None,
    };
    let Some(dir) = opt("--cache-dir") else {
        return run_with(args, config, NoStore, panel);
    };
    let mb: u64 = match opt("--cache-size") {
        Some(v) => v.parse().map_err(|_| format!("bad --cache-size {v}"))?,
        None => 64,
    };
    run_with(args, config, FolderStore::new(dir, mb << 20), panel)
}

/// A simulated panel's profile, format and caps.
struct PanelSetup {
    profile: Profile,
    format: Format,
    caps: PanelCaps,
}

/// The `--panel` profile with its `--format`, and the config a board with it would use: its
/// screen unless `--size` was given, and on e-paper page mode and simplified paint.
fn panel_setup(
    name: &str,
    format: Option<&str>,
    config: &mut Config,
    size: Option<&str>,
) -> Result<PanelSetup, String> {
    let profile = Profile::parse(name).ok_or_else(|| format!("unknown --panel {name}"))?;
    let format = match format {
        Some(f) => Format::parse(f).ok_or_else(|| format!("unknown --format {f}"))?,
        None => profile.default_format(),
    };
    if let (None, Some((w, h))) = (size, profile.default_size()) {
        (config.width, config.height) = (w, h);
    }
    if profile.is_epaper() {
        config.scroll = ScrollMode::page(config.height);
        config.paint_quality = PaintQuality::Simplified;
    }
    let caps = profile.caps(format, config.width, config.height)?;
    Ok(PanelSetup {
        profile,
        format,
        caps,
    })
}

fn run_with<S: BlobStore>(
    args: &[String],
    config: Config,
    store: S,
    panel: Option<PanelSetup>,
) -> Result<(), String> {
    let opt = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    };
    if let Some(target) = opt("--headless") {
        let out = opt("--out").ok_or("--headless needs --out")?;
        let steps = parse_steps(args)?;
        let print_url = args.iter().any(|a| a == "--print-url");
        let url = to_url(target)?;
        let Some(panel) = panel else {
            return headless(config, store, &url, out, &steps, print_url);
        };
        let run = PanelRun {
            config,
            url,
            headless: Some((out, &steps, print_url)),
            panel,
        };
        return run.dispatch(store);
    }
    let target = args
        .iter()
        .enumerate()
        .find(|(i, a)| {
            !a.starts_with("--") && (*i == 0 || !FLAGS_WITH_VALUE.contains(&args[i - 1].as_str()))
        })
        .map(|(_, a)| a.as_str())
        .ok_or("no page given")?;
    let url = to_url(target)?;
    match panel {
        None => window(config, store, &url),
        Some(panel) => PanelRun {
            config,
            url,
            headless: None,
            panel,
        }
        .dispatch(store),
    }
}

const FLAGS_WITH_VALUE: [&str; 12] = [
    "--size",
    "--tap",
    "--scroll",
    "--swipe",
    "--type",
    "--key",
    "--out",
    "--headless",
    "--cache-dir",
    "--cache-size",
    "--panel",
    "--format",
];

/// A run through a simulated panel: headless (`--out`, steps, `--print-url`) or windowed.
struct PanelRun<'a> {
    config: Config,
    url: String,
    headless: Option<(&'a str, &'a [Step], bool)>,
    panel: PanelSetup,
}

impl PanelRun<'_> {
    /// Run with the browser in the panel's pixel format.
    fn dispatch<S: BlobStore>(self, store: S) -> Result<(), String> {
        match self.panel.format {
            Format::Rgb565 => self.run::<Rgb565, S>(store),
            Format::Gray4 => self.run::<Gray4, S>(store),
            Format::Gray2 => self.run::<Gray2, S>(store),
            Format::Binary => self.run::<BinaryColor, S>(store),
        }
    }

    fn run<P: PanelPixel, S: BlobStore>(self, store: S) -> Result<(), String>
    where
        Rgb888: From<P>,
    {
        let (w, h) = (self.config.width, self.config.height);
        let panel = SimPanel::<P>::new(self.panel.caps, w, h);
        let browser = Browser::with_store(self.config, SimNet::default(), store).with_format::<P>();
        match self.headless {
            Some((out, steps, print_url)) => {
                headless_panel(browser, panel, (w, h), &self.url, out, steps, print_url)
            }
            None => window_panel(browser, panel, (w, h), &self.url, self.panel.profile),
        }
    }
}

/// One scripted input of a headless run.
#[derive(Debug, PartialEq)]
enum Step {
    Tap(i32, i32),
    Scroll(i32),
    Swipe(i32),
    PageDown,
    PageUp,
    Type(String),
    Key(Key),
    Back,
}

fn parse_steps(args: &[String]) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let flag = [
            ("--back", Step::Back),
            ("--page-down", Step::PageDown),
            ("--page-up", Step::PageUp),
        ]
        .into_iter()
        .find(|(name, _)| arg == name);
        if let Some((_, step)) = flag {
            steps.push(step);
            continue;
        }
        if !["--tap", "--scroll", "--swipe", "--type", "--key"].contains(&arg.as_str()) {
            continue;
        }
        let v = it.next().ok_or_else(|| format!("{arg} needs a value"))?;
        steps.push(match arg.as_str() {
            "--tap" => {
                let (x, y) = v
                    .split_once(',')
                    .and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)))
                    .ok_or_else(|| format!("bad --tap {v}, expected x,y"))?;
                Step::Tap(x, y)
            }
            "--scroll" => Step::Scroll(
                v.parse()
                    .map_err(|_| format!("bad --scroll {v}, expected pixels"))?,
            ),
            "--swipe" => Step::Swipe(
                v.parse()
                    .map_err(|_| format!("bad --swipe {v}, expected pixels"))?,
            ),
            "--type" => Step::Type(v.clone()),
            _ => Step::Key(parse_key(v).ok_or_else(|| format!("unknown --key {v}"))?),
        });
    }
    Ok(steps)
}

fn parse_key(name: &str) -> Option<Key> {
    Some(match name.to_ascii_lowercase().as_str() {
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "home" => Key::Home,
        "end" => Key::End,
        "tab" => Key::Tab,
        _ => return None,
    })
}

/// URLs pass through; anything else is a local path.
fn to_url(target: &str) -> Result<String, String> {
    if target.contains("://") || target.starts_with("data:") {
        return Ok(target.to_owned());
    }
    let abs = std::path::absolute(target).map_err(|e| e.to_string())?;
    url::Url::from_file_path(&abs)
        .map(String::from)
        .map_err(|()| format!("not a file path: {target}"))
}

/// Tick until the page has loaded (or `timeout`), sleeping while requests are in flight.
fn settle<N: Net, S: BlobStore, P: PanelPixel>(
    browser: &mut Browser<N, S, NoScripts, P>,
    timeout: Duration,
) {
    let start = Instant::now();
    while !browser.is_idle() && start.elapsed() < timeout {
        browser.tick();
        if !browser.is_idle() {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn headless<S: BlobStore>(
    config: Config,
    store: S,
    url: &str,
    out: &str,
    steps: &[Step],
    print_url: bool,
) -> Result<(), String> {
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let mut browser = Browser::with_store(config, SimNet::default(), store);
    browser.load(url);
    settle(&mut browser, Duration::from_secs(60));
    if !browser.is_idle() {
        eprintln!("warning: page still loading after 60 s; rendering what is there");
    }
    let mut fb = vec![0u16; w * h];
    // Paint the page first so that every step's damage is incremental, as on a device.
    browser.render_raw(&mut fb, w);
    for step in steps {
        run_step(&mut browser, step, (w as u16, h as u16));
        settle(&mut browser, Duration::from_secs(60));
        browser.render_raw(&mut fb, w);
    }
    if print_url {
        println!("{}", browser.url().unwrap_or_default());
    }
    save_png(out, &fb, w, h)
}

fn run_step<N: Net, S: BlobStore, P: PanelPixel>(
    browser: &mut Browser<N, S, NoScripts, P>,
    step: &Step,
    (w, h): (u16, u16),
) {
    match step {
        Step::Tap(x, y) => {
            let p = Point::new(*x, *y);
            browser.touch(TouchEvent::Down(p));
            browser.touch(TouchEvent::Up(p));
        }
        Step::Scroll(dy) => {
            browser.scroll_by(*dy);
        }
        Step::Swipe(dy) => {
            let (x, mid) = (i32::from(w) / 2, i32::from(h) / 2);
            let y = |d: i32| (mid + d).clamp(0, i32::from(h) - 1);
            let (from, to) = (y(dy / 2), y(-dy / 2));
            browser.touch(TouchEvent::Down(Point::new(x, from)));
            let n = ((to - from).abs() / 20).max(1);
            for i in 1..=n {
                browser.touch(TouchEvent::Move(Point::new(x, from + (to - from) * i / n)));
            }
            browser.touch(TouchEvent::Up(Point::new(x, to)));
        }
        Step::PageDown => {
            browser.page_down();
        }
        Step::PageUp => {
            browser.page_up();
        }
        Step::Type(text) => browser.text_input(text),
        Step::Key(key) => browser.key(*key),
        Step::Back => {
            browser.back();
        }
    }
}

/// The headless run through a simulated panel: `present` after the load and after each
/// step, one PNG and one log line per refresh, the glass at the end in `out`.
fn headless_panel<S: BlobStore, P: PanelPixel>(
    mut browser: Browser<SimNet, S, NoScripts, P>,
    mut panel: SimPanel<P>,
    (w, h): (u16, u16),
    url: &str,
    out: &str,
    steps: &[Step],
    print_url: bool,
) -> Result<(), String>
where
    Rgb888: From<P>,
{
    let mut frames = 0;
    browser.load(url);
    for step in std::iter::once(None).chain(steps.iter().map(Some)) {
        if let Some(step) = step {
            run_step(&mut browser, step, (w, h));
        }
        settle(&mut browser, Duration::from_secs(60));
        // Present until nothing is left to draw; the panel skips each refresh's time.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            match browser.present(&mut panel)? {
                Presented::Deferred { retry_ms } => {
                    std::thread::sleep(Duration::from_millis(retry_ms.into()));
                }
                Presented::Done { damage, .. } if damage.is_empty() => break,
                Presented::Done { damage, refresh } => {
                    panel.finish();
                    frames += 1;
                    eprintln!(
                        "{}",
                        log_line(frames, damage.kind(), refresh.as_ref(), &panel)
                    );
                    save_rgb(&numbered(out, frames), &panel.view(), w, h)?;
                }
            }
        }
    }
    if print_url {
        println!("{}", browser.url().unwrap_or_default());
    }
    save_rgb(out, &panel.view(), w, h)
}

/// One line of the update log: `refresh 02: flip, screen, partial, 450 ms`, or for an LCD
/// `frame 01: navigation, lcd`.
fn log_line<P: PanelPixel>(
    n: usize,
    kind: FrameKind,
    refresh: Option<&Refresh>,
    panel: &SimPanel<P>,
) -> String
where
    Rgb888: From<P>,
{
    let kind = format!("{kind:?}").to_lowercase();
    let (Some(r), Some(update)) = (refresh, panel.log().last()) else {
        return format!("frame {n:02}: {kind}, lcd");
    };
    let area = match &update.rects {
        None => "screen".to_owned(),
        Some(rects) => format!("{} rect(s), {} px", rects.len(), update.area(0, 0)),
    };
    let flash = if r.flash { "flash" } else { "partial" };
    format!("refresh {n:02}: {kind}, {area}, {flash}, {} ms", update.ms)
}

/// `dir/page.png` as `dir/page-03.png`.
fn numbered(out: &str, n: usize) -> String {
    let path = std::path::Path::new(out);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    path.with_file_name(format!("{stem}-{n:02}{ext}"))
        .to_string_lossy()
        .into_owned()
}

/// Write an RGB565 framebuffer as an 8-bit RGB PNG.
pub fn save_png(path: &str, fb: &[u16], w: usize, h: usize) -> Result<(), String> {
    let rgb: Vec<[u8; 3]> = fb.iter().map(|&p| rgb565_to_rgb888(p)).collect();
    save_rgb(path, &rgb, w as u16, h as u16)
}

/// Write row-major RGB pixels as an 8-bit RGB PNG.
fn save_rgb(path: &str, px: &[[u8; 3]], w: u16, h: u16) -> Result<(), String> {
    let rgb = px.as_flattened();
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    image::save_buffer(
        path,
        rgb,
        w.into(),
        h.into(),
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())
}

pub fn rgb565_to_rgb888(p: u16) -> [u8; 3] {
    let (r, g, b) = ((p >> 11) as u8, ((p >> 5) & 0x3f) as u8, (p & 0x1f) as u8);
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

#[cfg(feature = "window")]
fn window<S: BlobStore>(config: Config, store: S, url: &str) -> Result<(), String> {
    use embedded_graphics::pixelcolor::Rgb565;
    use embedded_graphics::prelude::Size;
    use embedded_graphics_simulator::{OutputSettingsBuilder, SimulatorDisplay, Window};

    let size = Size::new(config.width.into(), config.height.into());
    let mut display = SimulatorDisplay::<Rgb565>::new(size);
    let mut window = Window::new("embedded-browser", &OutputSettingsBuilder::new().build());
    let mut browser = Browser::with_store(config, SimNet::default(), store);
    browser.load(url);
    let mut pressed = false;
    loop {
        browser.tick();
        browser.render(&mut display).map_err(|e| format!("{e:?}"))?;
        // The SDL window is created by the first update, before events can be read.
        window.update(&display);
        for event in window.events().collect::<Vec<_>>() {
            if handle_event(&mut browser, event, &mut pressed, false) {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

/// The window through a simulated panel: `present` every frame on the wall clock, the glass
/// redrawn when it changes, the update log on stdout.
#[cfg(feature = "window")]
fn window_panel<S: BlobStore, P: PanelPixel>(
    mut browser: Browser<SimNet, S, NoScripts, P>,
    mut panel: SimPanel<P>,
    (w, h): (u16, u16),
    url: &str,
    profile: Profile,
) -> Result<(), String>
where
    Rgb888: From<P>,
{
    use embedded_graphics::prelude::{DrawTarget, Size};
    use embedded_graphics::primitives::Rectangle;
    use embedded_graphics_simulator::{OutputSettingsBuilder, SimulatorDisplay, Window};

    let size = Size::new(w.into(), h.into());
    let mut display = SimulatorDisplay::<Rgb888>::new(size);
    let title = format!("embedded-browser ({profile:?})");
    let mut window = Window::new(&title, &OutputSettingsBuilder::new().build());
    let paged = profile.is_epaper();
    let start = Instant::now();
    browser.load(url);
    let (mut pressed, mut frames, mut shown) = (false, 0, None);
    loop {
        browser.tick();
        panel.advance_to(start.elapsed().as_secs_f64() * 1000.0);
        let mut redraw = shown != Some(panel.phase());
        if let Presented::Done { damage, refresh } = browser.present(&mut panel)?
            && !damage.is_empty()
        {
            frames += 1;
            println!(
                "{}",
                log_line(frames, damage.kind(), refresh.as_ref(), &panel)
            );
            redraw = true;
        }
        if redraw {
            let view = panel.view();
            let px = view.iter().map(|c| Rgb888::new(c[0], c[1], c[2]));
            let all = Rectangle::new(Point::zero(), size);
            let Ok(()) = display.fill_contiguous(&all, px);
            shown = Some(panel.phase());
        }
        window.update(&display);
        for event in window.events().collect::<Vec<_>>() {
            if handle_event(&mut browser, event, &mut pressed, paged) {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

/// Feed one window event to the browser: the mouse is the finger, the wheel scrolls (flips
/// in page mode), Page Up and Page Down are the page buttons. Returns whether to quit.
#[cfg(feature = "window")]
fn handle_event<S: BlobStore, P: PanelPixel>(
    browser: &mut Browser<SimNet, S, NoScripts, P>,
    event: embedded_graphics_simulator::SimulatorEvent,
    pressed: &mut bool,
    paged: bool,
) -> bool {
    use embedded_graphics_simulator::SimulatorEvent;
    match event {
        SimulatorEvent::Quit => return true,
        SimulatorEvent::MouseButtonDown { point, .. } => {
            *pressed = true;
            browser.touch(TouchEvent::Down(point));
        }
        SimulatorEvent::MouseMove { point } if *pressed => {
            browser.touch(TouchEvent::Move(point));
        }
        SimulatorEvent::MouseWheel { scroll_delta, .. } if paged => {
            if scroll_delta.y < 0 {
                browser.page_down();
            } else if scroll_delta.y > 0 {
                browser.page_up();
            }
        }
        SimulatorEvent::MouseWheel { scroll_delta, .. } => {
            browser.scroll_by(-scroll_delta.y * 40);
        }
        SimulatorEvent::MouseButtonUp { point, .. } => {
            *pressed = false;
            browser.touch(TouchEvent::Up(point));
        }
        SimulatorEvent::KeyDown {
            keycode, keymod, ..
        } => {
            if keycode == Keycode::Backspace && keymod.intersects(Mod::LALTMOD) {
                browser.back();
            } else if keycode == Keycode::PageDown {
                browser.page_down();
            } else if keycode == Keycode::PageUp {
                browser.page_up();
            } else if let Some(key) = key_from(keycode) {
                browser.key(key);
            } else if let Some(c) = char_from(keycode, keymod) {
                browser.text_input(&c.to_string());
            }
        }
        _ => {}
    }
    false
}

#[cfg(feature = "window")]
use embedded_graphics_simulator::sdl2::{Keycode, Mod};

#[cfg(feature = "window")]
fn key_from(k: Keycode) -> Option<Key> {
    Some(match k {
        Keycode::Return | Keycode::KpEnter => Key::Enter,
        Keycode::Backspace => Key::Backspace,
        Keycode::Delete => Key::Delete,
        Keycode::Left => Key::Left,
        Keycode::Right => Key::Right,
        Keycode::Up => Key::Up,
        Keycode::Down => Key::Down,
        Keycode::Home => Key::Home,
        Keycode::End => Key::End,
        Keycode::Tab => Key::Tab,
        _ => return None,
    })
}

/// The printable character of a key press on a US layout. The simulator crate forwards
/// key codes only, not SDL text-input events, so this stands in for a keyboard layout;
/// it works with the on-screen keyboard shown or not.
#[cfg(feature = "window")]
fn char_from(k: Keycode, m: Mod) -> Option<char> {
    let c = u32::try_from(k.into_i32())
        .ok()
        .and_then(char::from_u32)
        .filter(|c| (' '..='~').contains(c))?;
    if !m.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD) {
        return Some(c);
    }
    Some(match c {
        'a'..='z' => c.to_ascii_uppercase(),
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        other => other,
    })
}

#[cfg(not(feature = "window"))]
fn window<S: BlobStore>(_config: Config, _store: S, _url: &str) -> Result<(), String> {
    Err(NO_WINDOW.into())
}

#[cfg(not(feature = "window"))]
fn window_panel<S: BlobStore, P: PanelPixel>(
    _: Browser<SimNet, S, NoScripts, P>,
    _: SimPanel<P>,
    _: (u16, u16),
    _: &str,
    _: Profile,
) -> Result<(), String> {
    Err(NO_WINDOW.into())
}

#[cfg(not(feature = "window"))]
const NO_WINDOW: &str = "window mode needs SDL2: build with `--features window`, or use --headless";
