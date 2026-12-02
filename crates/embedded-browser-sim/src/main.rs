//! Host simulator for `embedded-browser`.
//!
//! ```text
//! embedded-browser-sim --headless <url-or-file> --out page.png [--size 1024x600]
//!     [--tap x,y | --scroll dy | --type text | --key name | --back]... [--print-url]
//!     [--no-keyboard] [--cache-dir dir [--cache-size MB]]
//! embedded-browser-sim <url-or-file> [--size 1024x600]     (window; build with --features window)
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
//! `--cache-dir` keeps HTTP responses in a folder (default cap 64 MB, `--cache-size`), so
//! a repeated run or a back step can skip the network. Off by default.

mod folder_store;
#[cfg(test)]
mod js_e2e;
mod net;
mod stream;

use std::time::{Duration, Instant};

use embedded_browser::{BlobStore, Browser, Config, Key, Net, NoStore, TouchEvent};

use crate::folder_store::FolderStore;
use crate::net::SimNet;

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
    let Some(dir) = opt("--cache-dir") else {
        return run_with(args, config, NoStore);
    };
    let mb: u64 = match opt("--cache-size") {
        Some(v) => v.parse().map_err(|_| format!("bad --cache-size {v}"))?,
        None => 64,
    };
    run_with(args, config, FolderStore::new(dir, mb << 20))
}

fn run_with<S: BlobStore>(args: &[String], config: Config, store: S) -> Result<(), String> {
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
        return headless(config, store, &to_url(target)?, out, &steps, print_url);
    }
    let target = args
        .iter()
        .enumerate()
        .find(|(i, a)| {
            !a.starts_with("--") && (*i == 0 || !FLAGS_WITH_VALUE.contains(&args[i - 1].as_str()))
        })
        .map(|(_, a)| a.as_str())
        .ok_or("no page given")?;
    window(config, store, &to_url(target)?)
}

const FLAGS_WITH_VALUE: [&str; 9] = [
    "--size",
    "--tap",
    "--scroll",
    "--type",
    "--key",
    "--out",
    "--headless",
    "--cache-dir",
    "--cache-size",
];

/// One scripted input of a headless run.
#[derive(Debug, PartialEq)]
enum Step {
    Tap(i32, i32),
    Scroll(i32),
    Type(String),
    Key(Key),
    Back,
}

fn parse_steps(args: &[String]) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if !["--tap", "--scroll", "--type", "--key", "--back"].contains(&arg.as_str()) {
            continue;
        }
        if arg == "--back" {
            steps.push(Step::Back);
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
fn settle<N: Net, S: BlobStore>(browser: &mut Browser<N, S>, timeout: Duration) {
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
        match step {
            Step::Tap(x, y) => {
                let p = embedded_browser::embedded_graphics_core::prelude::Point::new(*x, *y);
                browser.touch(TouchEvent::Down(p));
                browser.touch(TouchEvent::Up(p));
            }
            Step::Scroll(dy) => {
                browser.scroll_by(*dy);
            }
            Step::Type(text) => browser.text_input(text),
            Step::Key(key) => browser.key(*key),
            Step::Back => {
                browser.back();
            }
        }
        settle(&mut browser, Duration::from_secs(60));
        browser.render_raw(&mut fb, w);
    }
    if print_url {
        println!("{}", browser.url().unwrap_or_default());
    }
    save_png(out, &fb, w, h)
}

/// Write an RGB565 framebuffer as an 8-bit RGB PNG.
pub fn save_png(path: &str, fb: &[u16], w: usize, h: usize) -> Result<(), String> {
    let rgb: Vec<u8> = fb.iter().flat_map(|&p| rgb565_to_rgb888(p)).collect();
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    image::save_buffer(
        path,
        &rgb,
        w as u32,
        h as u32,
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
    use embedded_graphics_simulator::{
        OutputSettingsBuilder, SimulatorDisplay, SimulatorEvent, Window,
    };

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
            match event {
                SimulatorEvent::Quit => return Ok(()),
                SimulatorEvent::MouseButtonDown { point, .. } => {
                    pressed = true;
                    browser.touch(TouchEvent::Down(point));
                }
                SimulatorEvent::MouseMove { point } if pressed => {
                    browser.touch(TouchEvent::Move(point));
                }
                SimulatorEvent::MouseWheel { scroll_delta, .. } => {
                    browser.scroll_by(-scroll_delta.y * 40);
                }
                SimulatorEvent::MouseButtonUp { point, .. } => {
                    pressed = false;
                    browser.touch(TouchEvent::Up(point));
                }
                SimulatorEvent::KeyDown {
                    keycode, keymod, ..
                } => {
                    if keycode == Keycode::Backspace && keymod.intersects(Mod::LALTMOD) {
                        browser.back();
                    } else if let Some(key) = key_from(keycode) {
                        browser.key(key);
                    } else if let Some(c) = char_from(keycode, keymod) {
                        browser.text_input(&c.to_string());
                    }
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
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
    Err("window mode needs SDL2: build with `--features window`, or use --headless".into())
}
