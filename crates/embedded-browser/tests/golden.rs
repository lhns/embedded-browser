//! Golden screenshots of the committed corpus through the public API.
//!
//! Each `testpages/<name>.html` renders at 1024x600 and is compared with
//! `testpages/golden/<name>.png` (RGB565 expanded to 8-bit RGB). vello_cpu picks its SIMD
//! level at runtime, so CI machines differ slightly: a pixel counts as different only past
//! one RGB565 step, and a small share of such pixels is allowed.
//!
//! `UPDATE_GOLDENS=1 cargo test -p embedded-browser --test golden` rewrites the goldens.
//! On a mismatch, the actual frame and a diff mask go to `target/golden-diff/`.

use std::path::{Path, PathBuf};

use embedded_browser::{Browser, Config, FileNet, TouchEvent};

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
    let path = std::path::absolute(root().join("testpages").join(name)).unwrap();
    let url = url::Url::from_file_path(path).unwrap().to_string();
    let mut b = Browser::new(config, FileNet::default());
    b.load(&url);
    settle(&mut b, name);
    b
}

fn settle(b: &mut Browser<FileNet>, name: &str) {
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
    let golden = root().join("testpages/golden").join(format!("{name}.png"));
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        image::save_buffer(
            &golden,
            &actual,
            W as u32,
            H as u32,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
        return;
    }
    let expected = image::open(&golden)
        .unwrap_or_else(|e| panic!("{}: {e} (run with UPDATE_GOLDENS=1)", golden.display()))
        .to_rgb8();
    assert_eq!(expected.dimensions(), (W as u32, H as u32));
    let mut mask = vec![0u8; W * H];
    let mut differing = 0;
    for (i, (a, e)) in actual
        .chunks_exact(3)
        .zip(expected.chunks_exact(3))
        .enumerate()
    {
        if a.iter()
            .zip(e)
            .any(|(x, y)| x.abs_diff(*y) > CHANNEL_TOLERANCE)
        {
            differing += 1;
            mask[i] = 255;
        }
    }
    let share = differing as f64 / (W * H) as f64;
    if share > PIXEL_BUDGET {
        let out = root().join("target/golden-diff");
        std::fs::create_dir_all(&out).unwrap();
        let (w, h) = (W as u32, H as u32);
        image::save_buffer(
            out.join(format!("{name}-actual.png")),
            &actual,
            w,
            h,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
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

#[test]
fn effects() {
    check("effects");
}

/// `PaintQuality::Simplified` (docs/adr/0014-paint-fidelity.md): its own goldens, for the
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
