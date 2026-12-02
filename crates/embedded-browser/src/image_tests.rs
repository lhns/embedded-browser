//! JPEGs decoded in the core and handed to Blitz as pixels (ADR 0014), and the fork's natural
//! size: pixels smaller than the image keep its layout and paint scaled up.

use std::cell::Cell;
use std::path::Path;

use blitz_dom::LocalName;

use crate::jpeg;
use crate::*;

const W: usize = 1024;
const H: usize = 600;

thread_local! {
    /// Hand decoded JPEGs to Blitz at half size, as a scaled decode (B1b) will.
    static HALVE: Cell<bool> = const { Cell::new(false) };
}

/// The deliver hook: the pixels Blitz gets for a JPEG of `natural` size.
pub(crate) fn scaled(natural: (u32, u32), rgba: Vec<u8>) -> ((u32, u32), Vec<u8>) {
    if !HALVE.get() {
        return (natural, rgba);
    }
    let (w, h) = (natural.0 as usize / 2, natural.1 as usize / 2);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let s = (2 * y * natural.0 as usize + 2 * x) * 4;
            out.extend_from_slice(&rgba[s..s + 4]);
        }
    }
    ((w as u32, h as u32), out)
}

fn file(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testpages")
        .join(name)
}

fn file_url(name: &str) -> String {
    url::Url::from_file_path(std::path::absolute(file(name)).unwrap())
        .unwrap()
        .to_string()
}

fn open_img(name: &str) -> Browser<FileNet> {
    let html = format!(
        "data:text/html,<body style='margin:0'><img style='display:block' src='{}'>",
        file_url(name)
    );
    let mut b = Browser::new(Config::default(), FileNet::default());
    b.load(&html);
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return b;
        }
    }
    panic!("page did not settle");
}

/// The `<img>`'s laid-out size and its pixels' size and natural size.
fn img(b: &mut Browser<FileNet>) -> ((f32, f32), (u32, u32), (u32, u32)) {
    let doc = b.engine.doc_mut();
    let (_, node) = (doc.tree().iter())
        .find(|(_, n)| n.data.is_element_with_tag_name(&LocalName::from("img")))
        .unwrap();
    let layout = node.final_layout().size;
    let image = node.element_data().unwrap().raster_image_data().unwrap();
    (
        (layout.width, layout.height),
        (image.width, image.height),
        (image.natural_width, image.natural_height),
    )
}

/// RGB565 to 8-bit channels.
fn rgb(px: u16) -> (u8, u8, u8) {
    let (r, g, b) = (px >> 11, (px >> 5) & 63, px & 31);
    ((r << 3) as u8, (g << 2) as u8, (b << 3) as u8)
}

fn frame(b: &mut Browser<FileNet>) -> Vec<u16> {
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    fb
}

fn is_red((r, g, b): (u8, u8, u8)) -> bool {
    r > 180 && g < 60 && b < 60
}

fn is_blue((r, g, b): (u8, u8, u8)) -> bool {
    b > 180 && r < 60 && g < 60
}

#[test]
fn jpegs_are_decoded_in_the_core() {
    // split*.jpg: 64 x 32, red left half, blue right half; baseline and progressive.
    for name in ["jpeg/split.jpg", "jpeg/split-progressive.jpg"] {
        let mut b = open_img(name);
        assert_eq!(img(&mut b), ((64.0, 32.0), (64, 32), (64, 32)), "{name}");
        let fb = frame(&mut b);
        assert!(is_red(rgb(fb[16 * W + 8])), "{name}");
        assert!(is_blue(rgb(fb[16 * W + 56])), "{name}");
        assert!(b.engine.image_bytes() >= 64 * 32 * 8, "{name}");
    }
}

#[test]
fn fewer_pixels_keep_the_natural_size() {
    // The fork patch (ADR 0009): layout uses the natural size, paint scales the pixels up.
    HALVE.set(true);
    let mut b = open_img("jpeg/split.jpg");
    HALVE.set(false);
    assert_eq!(img(&mut b), ((64.0, 32.0), (32, 16), (64, 32)));
    let fb = frame(&mut b);
    // Covered as at full size: red to x 31, blue from x 32 to 63, white after.
    for (x, y) in [(2, 2), (28, 29)] {
        assert!(is_red(rgb(fb[y * W + x])), "{x},{y}");
    }
    for (x, y) in [(36, 2), (61, 29)] {
        assert!(is_blue(rgb(fb[y * W + x])), "{x},{y}");
    }
    assert_eq!(fb[2 * W + 66], 0xffff);
    assert_eq!(fb[34 * W + 2], 0xffff);
}

#[test]
fn grey_and_cmyk_jpegs_convert_to_rgba() {
    let grey = std::fs::read(file("jpeg/grey.jpg")).unwrap();
    let h = jpeg::header(&grey).unwrap();
    let rgba = jpeg::decode(&grey, &h).unwrap();
    assert_eq!(rgba.len(), 16 * 16 * 4);
    // Blitz holds the buffer for the page's life: no spare capacity.
    assert_eq!(rgba.capacity(), rgba.len());
    assert!(
        rgba.chunks(4)
            .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255)
    );
    assert!(rgba[0].abs_diff(100) <= 2, "{}", rgba[0]);
    // Pillow's CMYK (0, 255, 255, 0) is red.
    let cmyk = std::fs::read(file("jpeg/cmyk.jpg")).unwrap();
    let h = jpeg::header(&cmyk).unwrap();
    assert_eq!(h.out_bytes, 4);
    let rgba = jpeg::decode(&cmyk, &h).unwrap();
    assert!(is_red((rgba[0], rgba[1], rgba[2])), "{:?}", &rgba[..4]);
}

#[test]
fn jpeg_charge_follows_the_decode_peak() {
    let read = |name: &str| std::fs::read(file(name)).unwrap();
    // 4:2:0, 64 x 32: 4 x 2 MCUs of 4 luma and 2 chroma blocks.
    let h = jpeg::header(&read("jpeg/split.jpg")).unwrap();
    assert_eq!(
        (h.width, h.height, h.progressive, h.blocks),
        (64, 32, false, 48)
    );
    // Below the raster's 8 B per pixel: RGB and its RGBA expansion.
    assert_eq!(h.decode_peak(), 7 * 64 * 32);
    let h = jpeg::header(&read("jpeg/split-progressive.jpg")).unwrap();
    assert!(h.progressive);
    assert_eq!(h.decode_peak(), 48 * 192 + 3 * 64 * 32);
    // No chroma subsampling: every coefficient of three full planes, over 8 B per pixel.
    let h = jpeg::header(&read("jpeg/split-444-progressive.jpg")).unwrap();
    assert_eq!(h.blocks, 96);
    assert_eq!(h.decode_peak(), 96 * 192 + 3 * 64 * 32);
    assert!(h.decode_peak() > 8 * 64 * 32);
    // Not a JPEG frame: no header.
    assert_eq!(jpeg::header(b"\xff\xd8\xff\xd9"), None);
}

#[cfg(target_os = "linux")]
#[test]
fn jpegs_decode_on_the_calling_thread() {
    // Upstream jpeg-decoder starts a thread per component ("worker thread for component N")
    // above 128 x 128 pixels; our fork (ADR 0009) keeps the core thread-free. A watcher looks
    // for those threads by name while the decode runs.
    use std::sync::atomic::{AtomicBool, Ordering};
    let names = || -> Vec<String> {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("comm")).ok())
            .collect()
    };
    let wide = std::fs::read(file("jpeg/wide.jpg")).unwrap();
    let h = jpeg::header(&wide).unwrap();
    assert!(h.width > 128 && h.height > 128);
    let done = AtomicBool::new(false);
    let seen = std::thread::scope(|s| {
        let watcher = s.spawn(|| {
            let mut seen = false;
            while !done.load(Ordering::Relaxed) {
                seen |= names().iter().any(|n| n.starts_with("worker thread"));
            }
            seen
        });
        for _ in 0..20 {
            jpeg::decode(&wide, &h).unwrap();
        }
        done.store(true, Ordering::Relaxed);
        watcher.join().unwrap()
    });
    assert!(!seen, "jpeg-decoder started worker threads");
}
