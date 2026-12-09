//! Golden screenshots of the committed corpus through the public API.
//!
//! Each `testpages/<name>.html` renders at 1024x600 and is compared with
//! `testpages/golden/<name>.png` (RGB565 expanded to 8-bit RGB). vello_cpu picks its SIMD
//! level at runtime, so CI machines differ slightly: a pixel counts as different only past
//! one RGB565 step, and a small share of such pixels is allowed.
//!
//! E-paper goldens (ADR 0012, docs/plat/epaper.md section 8): the same pages at 960x540 in
//! `Gray4` and `Gray2`, as 8-bit grayscale with the levels scaled to 0-255, in
//! `testpages/golden/epaper/`. A pixel there counts as different past one gray level.
//!
//! `UPDATE_GOLDENS=1 cargo test -p embedded-browser --test golden` rewrites the goldens (pass a
//! test name to rewrite only those).
//! On a mismatch, the actual frame and a diff mask go to `target/golden-diff/`.

use std::path::{Path, PathBuf};

use embedded_browser::embedded_graphics_core::pixelcolor::{Gray2, Gray4};
use embedded_browser::{Browser, Config, FileNet, NoScripts, NoStore, PanelPixel, TouchEvent};

const W: usize = 1024;
const H: usize = 600;
/// Per-channel delta (8-bit) still counted as equal: one RGB565 step expands to 8 or 9.
const CHANNEL_TOLERANCE: u8 = 9;
/// Share of pixels allowed past the channel tolerance.
const PIXEL_BUDGET: f64 = 0.002;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn open(name: &str) -> Browser<FileNet> {
    open_with(name, Config::default())
}

fn open_with(name: &str, config: Config) -> Browser<FileNet> {
    open_as(name, config, |b| b)
}

/// `name` loaded in a browser made by `format` from an RGB565 one.
fn open_as<P: PanelPixel>(
    name: &str,
    config: Config,
    format: impl FnOnce(Browser<FileNet>) -> Browser<FileNet, NoStore, NoScripts, P>,
) -> Browser<FileNet, NoStore, NoScripts, P> {
    let path = std::path::absolute(root().join("testpages").join(name)).unwrap();
    let url = url::Url::from_file_path(path).unwrap().to_string();
    let mut b = format(Browser::new(config, FileNet::default()));
    b.load(&url);
    settle(&mut b, name);
    b
}

fn settle<P: PanelPixel>(b: &mut Browser<FileNet, NoStore, NoScripts, P>, name: &str) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    assert!(b.is_idle(), "{name} did not settle");
}

/// A framebuffer as 8-bit RGB.
fn rgb(fb: &[u16]) -> Vec<u8> {
    fb.iter()
        .flat_map(|&p| {
            let (r, g, b) = ((p >> 11) as u8, ((p >> 5) & 0x3f) as u8, (p & 0x1f) as u8);
            [
                (r << 3) | (r >> 2),
                (g << 2) | (g >> 4),
                (b << 3) | (b >> 2),
            ]
        })
        .collect()
}

fn render(name: &str) -> Vec<u8> {
    let mut b = open(name);
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    rgb(&fb)
}

fn check(name: &str) {
    compare(name, render(&format!("{name}.html")));
}

fn compare(name: &str, actual: Vec<u8>) {
    compare_image(name, actual, Image::RGB565);
}

/// A golden's size, colour type and per-channel tolerance.
struct Image {
    w: usize,
    h: usize,
    gray: bool,
    tolerance: u8,
}

impl Image {
    const RGB565: Image = Image {
        w: W,
        h: H,
        gray: false,
        tolerance: CHANNEL_TOLERANCE,
    };
}

fn compare_image(name: &str, actual: Vec<u8>, spec: Image) {
    let Image {
        w,
        h,
        gray,
        tolerance,
    } = spec;
    let (kind, channels) = if gray {
        (image::ExtendedColorType::L8, 1)
    } else {
        (image::ExtendedColorType::Rgb8, 3)
    };
    let golden = root().join("testpages/golden").join(format!("{name}.png"));
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        image::save_buffer(&golden, &actual, w as u32, h as u32, kind).unwrap();
        return;
    }
    let expected = image::open(&golden)
        .unwrap_or_else(|e| panic!("{}: {e} (run with UPDATE_GOLDENS=1)", golden.display()));
    let expected = if gray {
        expected.to_luma8().into_raw()
    } else {
        expected.to_rgb8().into_raw()
    };
    assert_eq!(expected.len(), w * h * channels);
    let mut mask = vec![0u8; w * h];
    let mut differing = 0;
    for (i, (a, e)) in actual
        .chunks_exact(channels)
        .zip(expected.chunks_exact(channels))
        .enumerate()
    {
        if a.iter().zip(e).any(|(x, y)| x.abs_diff(*y) > tolerance) {
            differing += 1;
            mask[i] = 255;
        }
    }
    let share = differing as f64 / (w * h) as f64;
    if share > PIXEL_BUDGET {
        let out = root().join("target/golden-diff");
        let actual_path = out.join(format!("{name}-actual.png"));
        std::fs::create_dir_all(actual_path.parent().unwrap()).unwrap();
        let (w, h) = (w as u32, h as u32);
        image::save_buffer(&actual_path, &actual, w, h, kind).unwrap();
        image::save_buffer(
            out.join(format!("{name}-diff.png")),
            &mask,
            w,
            h,
            image::ExtendedColorType::L8,
        )
        .unwrap();
        panic!(
            "{name}: {differing} pixels ({:.3} %) differ from the golden; see {}",
            share * 100.0,
            out.display()
        );
    }
}

#[test]
fn dashboard() {
    check("dashboard");
}

/// 50 inline MDI-style `<svg><path>` icons sized by CSS, filled with currentColor. Needs Blitz's
/// SVG support (docs/m1/svg-icons.md); without it the icons stay blank.
#[cfg(feature = "svg")]
#[test]
fn icons() {
    check("icons");
}

/// The same page through the Blitz fork's path-only painter (`svg-path`, without usvg). Icons
/// without a `fill` take the CSS colour (a deliberate deviation), so unlike `icons.png` every
/// icon is coloured; the `fill="currentColor"` icons match it.
#[cfg(all(feature = "svg-path", not(feature = "svg")))]
#[test]
fn icons_path() {
    compare("icons-path", render("icons.html"));
}

#[test]
fn effects() {
    check("effects");
}

/// `srcset`, `sizes` and `<picture>` (the Blitz fork's `responsive.rs`): every box is green
/// when the intended candidate is chosen, at its density-corrected size.
#[test]
fn responsive() {
    check("responsive");
}

/// `PaintQuality::Simplified` (docs/adr/0015-paint-fidelity.md): its own goldens, for the
/// owner to look at; the exact pages above stay the default.
#[test]
fn simplified() {
    use embedded_browser::PaintQuality;
    for name in ["dashboard", "effects"] {
        let config = Config {
            paint_quality: PaintQuality::Simplified,
            ..Config::default()
        };
        let mut b = open_with(&format!("{name}.html"), config);
        let mut fb = vec![0u16; W * H];
        b.render_raw(&mut fb, W);
        compare(&format!("{name}-simplified"), rgb(&fb));
    }
}

#[test]
fn article() {
    check("article");
}

#[test]
fn links() {
    check("links");
}

/// SVG files as `<img>` and a CSS background through usvg (feature `svg`, the desktop's):
/// icons, a logo with gradients, a map of 300 paths (testpages/svg, generated).
#[cfg(feature = "svg")]
#[test]
fn svg_files() {
    check("svg-files");
}

/// WebP decoded in the core: lossy, lossless, alpha over a pattern, an animation's first frame
/// and a CSS background (testpages/webp/, made with Pillow).
#[test]
fn webp() {
    check("webp");
}

#[test]
fn bigpage() {
    check("bigpage");
}

/// The form page after a tap on its name field and three taps on keys, with the last key
/// still down: the on-screen keyboard shown, the field edited and one key highlighted. Each
/// step renders incrementally into one framebuffer, as on a device.
#[test]
fn form_keyboard() {
    use embedded_browser::embedded_graphics_core::prelude::Point;

    let mut b = open("form.html");
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    let mut tap = |b: &mut Browser<FileNet>, x: i32, y: i32| {
        b.touch(TouchEvent::Down(Point::new(x, y)));
        b.touch(TouchEvent::Up(Point::new(x, y)));
        settle(b, "form.html");
        b.render_raw(&mut fb, W);
    };
    tap(&mut b, 250, 122);
    assert!(b.keyboard_rect().is_some(), "the field opens the keyboard");
    // Keys of the letters layer: rows of 60 px from y = 360, ten 102.4 px units across.
    tap(&mut b, 614, 450); // h
    tap(&mut b, 768, 390); // i
    b.touch(TouchEvent::Down(Point::new(205, 450))); // s, held
    settle(&mut b, "form.html");
    b.render_raw(&mut fb, W);
    assert_eq!(b.value(b.element_by_id("name").unwrap()).unwrap(), "his");
    compare("form-keyboard", rgb(&fb));
}

/// The e-paper screen of docs/plat/epaper.md (PaperS3, ED047TC1).
const EW: usize = 960;
const EH: usize = 540;

/// The corpus in gray format `P` with `max + 1` levels, at the e-paper screen size.
fn gray<P: PanelPixel<Px = u8>>(suffix: &str) {
    let max = u32::from(P::WHITE);
    let config = Config {
        width: EW as u16,
        height: EH as u16,
        ..Config::default()
    };
    for name in ["dashboard", "effects", "article", "links", "bigpage"] {
        let mut b = open_as(&format!("{name}.html"), config.clone(), |b| {
            b.with_format::<P>()
        });
        let mut fb = vec![0u8; EW * EH];
        b.render_raw(&mut fb, EW);
        compare_image(
            &format!("epaper/{name}-{suffix}"),
            scale(&fb, max),
            Image {
                w: EW,
                h: EH,
                gray: true,
                tolerance: (255 / max) as u8,
            },
        );
    }
}

/// Gray levels `0..=max` scaled to 0-255.
fn scale(fb: &[u8], max: u32) -> Vec<u8> {
    fb.iter()
        .map(|&v| (u32::from(v) * 255 / max) as u8)
        .collect()
}

#[test]
fn epaper_gray4() {
    gray::<Gray4>("gray4");
}

#[test]
fn epaper_gray2() {
    gray::<Gray2>("gray2");
}
