//! Images decoded in the core and handed to Blitz as pixels: JPEG (ADR 0014), WebP, and PNG and
//! GIF that must shrink; and the fork's natural size: pixels smaller than the image keep its
//! layout and paint scaled up. The SVG tests (`svg` feature) are further down.

use std::path::Path;

use blitz_dom::LocalName;

use crate::*;
use crate::{jpeg, webp};

const W: usize = 1024;
const H: usize = 600;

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
    open_img_with(name, Config::default())
}

fn open_img_with(name: &str, config: Config) -> Browser<FileNet> {
    // A `file:` page: only those may load `file:` images (network safety, `wire.rs`).
    let html = format!(
        "<body style='margin:0'><img style='display:block' src='{}'>",
        file_url(name)
    );
    // One file per call: tests run in parallel.
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let page = std::env::temp_dir().join(format!("eb-image-{}-{n}.html", std::process::id()));
    std::fs::write(&page, html).unwrap();
    let mut b = Browser::new(config, FileNet::default());
    // FileNet reads the page in `fetch`.
    b.load(url::Url::from_file_path(&page).unwrap().as_str());
    let _ = std::fs::remove_file(&page);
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

/// split.jpg over a pixel cap: decoded at 1/2, 1/4 or 1/8, laid out at its natural size.
fn capped(pixels: u64) -> Browser<FileNet> {
    let mut config = Config::default();
    config.limits.image_pixels = pixels;
    open_img_with("jpeg/split.jpg", config)
}

#[test]
fn fewer_pixels_keep_the_natural_size() {
    // The fork patch (ADR 0009): layout uses the natural size, paint scales the pixels up.
    // 64 x 32 is 2048 pixels; a half is 512, a quarter 128, an eighth 32.
    let mut b = capped(600);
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
    assert_eq!(img(&mut capped(200)).1, (16, 8));
    assert_eq!(img(&mut capped(32)).1, (8, 4));
    // Under 1/8: the placeholder.
    assert_eq!(img(&mut capped(31)).1, (1, 1));
    // At the cap exactly: full size, as today.
    assert_eq!(img(&mut capped(2048)).1, (64, 32));
}

#[test]
fn scale_follows_the_ledger_and_the_panel() {
    use crate::engine::load::image_plan;
    let jpg = std::fs::read(file("jpeg/split.jpg")).unwrap();
    let limits = Limits::default();
    let h = jpeg::header(&jpg).unwrap();
    let cost = |div| jpg.len() + h.decode_peak(div);
    let raster = |div| 8 * h.scaled(div).0 as usize * h.scaled(div).1 as usize;
    let at = |div| cost(div).max(raster(div));
    // Full size where it fits, whatever the panel.
    assert_eq!(image_plan(&jpg, &limits, at(1), 8), Some((1, at(1))));
    // One byte short: the next scale down.
    assert_eq!(image_plan(&jpg, &limits, at(1) - 1, 1024), Some((2, at(2))));
    assert_eq!(image_plan(&jpg, &limits, at(2) - 1, 1024), Some((4, at(4))));
    assert_eq!(image_plan(&jpg, &limits, at(4) - 1, 1024), Some((8, at(8))));
    assert_eq!(image_plan(&jpg, &limits, at(8) - 1, 1024), None);
    // Not more detail than the panel shows: over the room, a 20 px panel needs 1/2 (32 px),
    // an 8 px panel 1/8.
    assert_eq!(image_plan(&jpg, &limits, at(1) - 1, 20).unwrap().0, 2);
    assert_eq!(image_plan(&jpg, &limits, at(1) - 1, 8).unwrap().0, 8);
    // The encoded size cap is still a placeholder.
    let tight = Limits {
        image_bytes: jpg.len() - 1,
        ..limits
    };
    assert_eq!(image_plan(&jpg, &tight, usize::MAX, 8), None);
}

#[test]
fn progressive_jpegs_charge_their_coefficients_at_any_scale() {
    let jpg = std::fs::read(file("jpeg/split-progressive.jpg")).unwrap();
    let h = jpeg::header(&jpg).unwrap();
    assert!(h.decode_peak(8) >= 128 * h.blocks);
    // Fewer planes and output bytes than at full size, but the coefficients stay.
    assert!(h.decode_peak(8) < h.decode_peak(1));
    assert_eq!(h.scaled(8), (8, 4));
    let (size, rgba) = jpeg::decode_scaled(&jpg, &h, 8).unwrap();
    assert_eq!(size, (8, 4));
    assert_eq!(rgba.len(), 8 * 4 * 4);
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
    // RGB and its RGBA expansion, and the decoder's own parts.
    let fixed = jpeg::DECODER_FIXED;
    assert_eq!(h.decode_peak(1), 7 * 64 * 32 + fixed);
    let h = jpeg::header(&read("jpeg/split-progressive.jpg")).unwrap();
    assert!(h.progressive);
    assert_eq!(h.decode_peak(1), 48 * 192 + 3 * 64 * 32 + fixed);
    // No chroma subsampling: every coefficient of three full planes, over 8 B per pixel.
    let h = jpeg::header(&read("jpeg/split-444-progressive.jpg")).unwrap();
    assert_eq!(h.blocks, 96);
    assert_eq!(h.decode_peak(1), 96 * 192 + 3 * 64 * 32 + fixed);
    assert!(h.decode_peak(1) > 8 * 64 * 32);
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

// WebP (roadmap `eng-webp-images`). testpages/webp/split*.webp: 64 x 32, red left half, blue
// right half, as split.jpg; the alpha ones are transparent in their bottom half. Made with
// Pillow (libwebp), like the PNG beside them.

/// `webp::decode_scaled`'s pixels.
fn webp_rgba(bytes: &[u8], header: &webp::Header, div: u32) -> Result<Vec<u8>, String> {
    webp::decode_scaled(bytes, header, div).map(|(_, rgba)| rgba)
}

fn webp_file(name: &str) -> Vec<u8> {
    std::fs::read(file(&format!("webp/{name}"))).unwrap()
}

const WEBP_FIXTURES: [&str; 9] = [
    "split-lossy.webp",
    "split-lossless.webp",
    "split-alpha-lossy.webp",
    "split-alpha-lossless.webp",
    "animated.webp",
    "animated-green.webp",
    "photo-lossy.webp",
    "photo-lossless.webp",
    "badge-alpha.webp",
];

#[test]
fn webp_kinds_decode_to_rgba() {
    for (name, lossy, alpha) in [
        ("split-lossy.webp", true, false),
        ("split-lossless.webp", false, false),
        ("split-alpha-lossy.webp", true, true),
        ("split-alpha-lossless.webp", false, true),
    ] {
        let bytes = webp_file(name);
        let h = webp::header(&bytes).unwrap();
        assert_eq!((h.width, h.height, h.animated), (64, 32, false), "{name}");
        assert_eq!((h.frame.lossy, h.alpha), (lossy, alpha), "{name}");
        let rgba = webp_rgba(&bytes, &h, 1).unwrap();
        assert_eq!(rgba.len(), 64 * 32 * 4, "{name}");
        // Blitz holds the buffer for the page's life: no spare capacity.
        assert_eq!(rgba.capacity(), rgba.len(), "{name}");
        let at = |x: usize, y: usize| &rgba[4 * (y * 64 + x)..4 * (y * 64 + x) + 4];
        assert!(is_red((at(8, 8)[0], at(8, 8)[1], at(8, 8)[2])), "{name}");
        assert!(
            is_blue((at(56, 8)[0], at(56, 8)[1], at(56, 8)[2])),
            "{name}"
        );
        assert_eq!(at(8, 8)[3], 255, "{name}");
        assert_eq!(at(8, 28)[3], if alpha { 0 } else { 255 }, "{name}");
    }
}

#[test]
fn lossless_webp_matches_the_png() {
    let bytes = webp_file("split-alpha-lossless.webp");
    let rgba = webp_rgba(&bytes, &webp::header(&bytes).unwrap(), 1).unwrap();
    let png = image::load_from_memory(&webp_file("split-alpha.png"))
        .unwrap()
        .into_rgba8()
        .into_raw();
    // libwebp may drop the colour of fully transparent pixels; alpha and every visible pixel
    // are exact.
    for (w, p) in rgba.chunks(4).zip(png.chunks(4)) {
        assert_eq!(w[3], p[3]);
        if p[3] > 0 {
            assert_eq!(w, p);
        }
    }
}

#[test]
fn animated_webp_shows_its_first_frame() {
    // animated.webp: a red frame, then a blue one.
    let bytes = webp_file("animated.webp");
    let h = webp::header(&bytes).unwrap();
    assert!(h.animated);
    let rgba = webp_rgba(&bytes, &h, 1).unwrap();
    assert!(rgba.chunks(4).all(|p| is_red((p[0], p[1], p[2]))));
    let mut b = open_img("webp/animated.webp");
    assert_eq!(img(&mut b), ((64.0, 32.0), (64, 32), (64, 32)));
    let fb = frame(&mut b);
    assert!(is_red(rgb(fb[16 * W + 56])));
}

#[test]
fn webps_are_shown() {
    for name in [
        "split-lossy.webp",
        "split-lossless.webp",
        "split-alpha-lossy.webp",
    ] {
        let mut b = open_img(&format!("webp/{name}"));
        assert_eq!(img(&mut b), ((64.0, 32.0), (64, 32), (64, 32)), "{name}");
        let fb = frame(&mut b);
        assert!(is_red(rgb(fb[8 * W + 8])), "{name}");
        assert!(is_blue(rgb(fb[8 * W + 56])), "{name}");
        // The transparent half shows the white page.
        if name.contains("alpha") {
            assert_eq!(fb[28 * W + 8], 0xffff, "{name}");
        }
        assert!(b.engine.image_bytes() >= 64 * 32 * 8, "{name}");
    }
}

#[test]
fn webps_scale_like_jpegs() {
    use crate::engine::load::image_plan;
    let bytes = webp_file("photo-lossy.webp");
    let h = webp::header(&bytes).unwrap();
    let limits = Limits::default();
    let at = |div| {
        (8 * h.scaled(div).0 as usize * h.scaled(div).1 as usize)
            .max(bytes.len() + h.decode_peak(div))
    };
    // Full size where it fits, whatever the panel; else the next scale down that fits.
    assert_eq!(image_plan(&bytes, &limits, at(1), 8), Some((1, at(1))));
    assert_eq!(
        image_plan(&bytes, &limits, at(1) - 1, 1024),
        Some((2, at(2)))
    );
    assert_eq!(
        image_plan(&bytes, &limits, at(4) - 1, 1024),
        Some((8, at(8)))
    );
    assert_eq!(image_plan(&bytes, &limits, at(8) - 1, 1024), None);
    // Over the pixel cap: scaled, but no more detail than the panel shows (480 / 8 >= 8 px).
    let capped = Limits {
        image_pixels: h.pixels() - 1,
        ..limits.clone()
    };
    assert_eq!(image_plan(&bytes, &capped, usize::MAX, 8), Some((8, at(8))));
    assert_eq!(
        image_plan(&bytes, &capped, usize::MAX, 1024),
        Some((2, at(2)))
    );
    // A lossless one decodes whole: its full size must be within the cap, and its charge is
    // the full-size decode's at any scale.
    let lossless = webp_file("photo-lossless.webp");
    let l = webp::header(&lossless).unwrap();
    let capped = Limits {
        image_pixels: l.pixels() - 1,
        ..limits.clone()
    };
    assert_eq!(image_plan(&lossless, &capped, usize::MAX, 8), None);
    assert!(l.decode_peak(8) >= l.decode_peak(1));
    // On a page: a lossy WebP over the pixel cap shows at half size.
    let mut config = Config::default();
    config.limits.image_pixels = 64 * 32 - 1;
    let mut b = open_img_with("webp/split-lossy.webp", config);
    assert_eq!(img(&mut b), ((64.0, 32.0), (32, 16), (64, 32)));
    let fb = frame(&mut b);
    assert!(is_red(rgb(fb[8 * W + 8])) && is_blue(rgb(fb[8 * W + 56])));
}

#[test]
fn a_large_lossy_webp_decodes_within_its_output_and_a_strip() {
    // 4000 x 3000 (12 MP): whole, the decoder's planes (18 MB) and the RGBA output (48 MB).
    // Row by row at 1/8 (500 x 375), the output (750 KB) and a strip of the width.
    let bytes = webp_file("large-lossy.webp");
    let h = webp::header(&bytes).unwrap();
    assert_eq!((h.width, h.height, h.streams()), (4000, 3000, true));
    let (rgba, peak) = crate::testalloc::peak(|| webp_rgba(&bytes, &h, 8).unwrap());
    let out = 500 * 375 * 4;
    assert_eq!((rgba.len(), rgba.capacity()), (out, out));
    // Two macroblock rows of YUV (48 rows of the width), a strip of 16 RGB rows (48 rows),
    // the partitions (up to three copies of the last one while it is read), the filter's sums,
    // the decoder's fixed parts.
    let strip = 96 * 4000 + 3 * bytes.len() + (64 << 10);
    eprintln!(
        "large lossy at 1/8: peak {peak} B, output {out} B, charge {}",
        h.decode_peak(8)
    );
    assert!(peak <= out + strip, "peak {peak}");
    assert!(peak <= h.decode_peak(8) && h.decode_peak(8) <= out + strip);
    // On the P4's cap (1 MP) it is planned at 1/4 (1000 x 750) or below, not a placeholder.
    let limits = Limits {
        image_pixels: 1 << 20,
        ..Limits::default()
    };
    let (div, cost) = crate::engine::load::image_plan(&bytes, &limits, 16 << 20, 800).unwrap();
    assert_eq!(div, 4);
    assert!(cost < 8 << 20, "{cost}");
}

#[test]
fn a_dense_lossy_webp_is_within_its_charge_at_every_scale() {
    // Noise at quality 95: the partitions are most of the file, and at 1/8 the raster no
    // longer hides them in the charge.
    let (w, h) = (640u32, 480u32);
    let mut seed = 7u32;
    let rgb: Vec<u8> = (0..w * h * 3)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    let mut bytes = Vec::new();
    let mut encoder = image_webp::WebPEncoder::new(&mut bytes);
    let mut params = image_webp::EncoderParams::default();
    params.use_lossy = true;
    params.lossy_quality = 95;
    encoder.set_params(params);
    encoder
        .encode(&rgb, w, h, image_webp::ColorType::Rgb8)
        .unwrap();
    let header = webp::header(&bytes).unwrap();
    assert!(
        header.streams() && bytes.len() > 200 << 10,
        "{}",
        bytes.len()
    );
    for div in [1, 2, 4, 8] {
        let (_, peak) = crate::testalloc::peak(|| webp_rgba(&bytes, &header, div).unwrap());
        let charge = header.decode_peak(div);
        eprintln!(
            "dense {} B at 1/{div}: peak {peak}, charge {charge}",
            bytes.len()
        );
        assert!(peak <= charge, "1/{div}: peak {peak} over charge {charge}");
    }
}

/// Full size, then the same box filter: what a row-wise decode at 1/`div` must give.
fn shrunk_whole(bytes: &[u8], div: usize) -> Vec<u8> {
    let h = webp::header(bytes).unwrap();
    let rgba = webp_rgba(bytes, &h, 1).unwrap();
    let (w, ht) = (h.width as usize, h.height as usize);
    let (ow, oh) = (w.div_ceil(div), ht.div_ceil(div));
    let mut out = Vec::new();
    for oy in 0..oh {
        for ox in 0..ow {
            let (mut sum, mut n) = ([0u32; 4], 0);
            for y in oy * div..((oy + 1) * div).min(ht) {
                for x in ox * div..((ox + 1) * div).min(w) {
                    let p = &rgba[4 * (y * w + x)..][..4];
                    let a = u32::from(p[3]);
                    (0..3).for_each(|c| sum[c] += u32::from(p[c]) * a);
                    sum[3] += a;
                    n += 1;
                }
            }
            let a = sum[3];
            let c = |v: u32| (v + a / 2).checked_div(a).map_or(0, |v| v as u8);
            out.extend([c(sum[0]), c(sum[1]), c(sum[2]), ((a + n / 2) / n) as u8]);
        }
    }
    out
}

#[test]
fn scaled_webps_are_the_whole_picture_shrunk() {
    for name in WEBP_FIXTURES {
        let bytes = webp_file(name);
        let h = webp::header(&bytes).unwrap();
        for div in [2, 4, 8] {
            let rgba = webp_rgba(&bytes, &h, div).unwrap();
            let (w, ht) = h.scaled(div);
            assert_eq!(rgba.len(), 4 * w as usize * ht as usize, "{name} 1/{div}");
            assert!(rgba == shrunk_whole(&bytes, div as usize), "{name} 1/{div}");
        }
    }
    // The split halves stay red and blue, and the transparent half transparent.
    let bytes = webp_file("split-alpha-lossy.webp");
    let rgba = webp_rgba(&bytes, &webp::header(&bytes).unwrap(), 4).unwrap();
    let at = |x: usize, y: usize| &rgba[4 * (y * 16 + x)..][..4];
    assert!(is_red((at(2, 2)[0], at(2, 2)[1], at(2, 2)[2])));
    assert!(is_blue((at(13, 2)[0], at(13, 2)[1], at(13, 2)[2])));
    assert_eq!((at(2, 2)[3], at(2, 7)[3]), (255, 0));
}

/// A lossy WebP from image-webp's encoder: a gradient with noise, and with `alpha` a ring of
/// transparency and soft edges.
fn lossy_webp(w: u32, h: u32, alpha: bool) -> Vec<u8> {
    let mut seed = w * 31 + h;
    let pixels: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let a = ((x * 7 + y * 3) % 256) as u8;
            let px = [
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                seed as u8 & 0x3f,
                a,
            ];
            px.into_iter().take(if alpha { 4 } else { 3 })
        })
        .collect();
    let mut out = Vec::new();
    let mut encoder = image_webp::WebPEncoder::new(&mut out);
    let mut params = image_webp::EncoderParams::default();
    params.use_lossy = true;
    params.lossy_quality = 80;
    encoder.set_params(params);
    let color = if alpha {
        image_webp::ColorType::Rgba8
    } else {
        image_webp::ColorType::Rgb8
    };
    encoder.encode(&pixels, w, h, color).unwrap();
    out
}

/// image-webp's own whole decode (`read_image`), as RGBA.
fn read_image_rgba(bytes: &[u8]) -> Vec<u8> {
    let mut d = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).unwrap();
    let mut buf = vec![0; d.output_buffer_size().unwrap()];
    d.read_image(&mut buf).unwrap();
    if d.has_alpha() {
        buf
    } else {
        buf.chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect()
    }
}

#[test]
fn scaled_webps_match_an_independent_reference() {
    for (w, h) in [(37, 53), (1, 1), (129, 40), (16, 16), (300, 17)] {
        for alpha in [false, true] {
            let bytes = lossy_webp(w, h, alpha);
            let header = webp::header(&bytes).unwrap();
            assert!(header.streams(), "{w}x{h}");
            let whole = read_image_rgba(&bytes);
            // Full size: the row-wise decode gives read_image's pixels.
            let rgba = webp_rgba(&bytes, &header, 1).unwrap();
            assert!(rgba == whole, "{w}x{h} alpha {alpha} at 1/1");
            for div in [2u32, 4, 8] {
                let rgba = webp_rgba(&bytes, &header, div).unwrap();
                let (ow, oh) = (w.div_ceil(div) as usize, h.div_ceil(div) as usize);
                assert_eq!(rgba.len(), 4 * ow * oh);
                let (w, d) = (w as usize, div as usize);
                // Per block in floating point: the alpha-weighted mean colour, the mean alpha.
                for (i, got) in rgba.chunks(4).enumerate() {
                    let (bx, by) = (i % ow, i / ow);
                    let block: Vec<&[u8]> = (by * d..(by * d + d).min(h as usize))
                        .flat_map(|y| (bx * d..(bx * d + d).min(w)).map(move |x| (x, y)))
                        .map(|(x, y)| &whole[4 * (y * w + x)..][..4])
                        .collect();
                    let a: f64 = block.iter().map(|p| f64::from(p[3])).sum();
                    let mut want = [0.0; 4];
                    for c in 0..3 {
                        let sum: f64 = block
                            .iter()
                            .map(|p| f64::from(p[c]) * f64::from(p[3]))
                            .sum();
                        want[c] = if a == 0.0 { 0.0 } else { sum / a };
                    }
                    want[3] = a / block.len() as f64;
                    for c in 0..4 {
                        let diff = (f64::from(got[c]) - want[c]).abs();
                        assert!(
                            diff <= 1.0,
                            "{w}x{h} alpha {alpha} 1/{div} px {i} ch {c}: {} vs {:.2}",
                            got[c],
                            want[c]
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_large_lossy_alpha_webp_is_charged_its_alpha_and_rows() {
    // 1024 x 768 with alpha: the alpha plane (5 B per pixel charged) and the rows dwarf the
    // fixed 16 KB, so the charge is tested on what it is made of.
    let bytes = lossy_webp(1024, 768, true);
    let h = webp::header(&bytes).unwrap();
    assert!(h.frame.alph && h.streams());
    for div in [1, 2, 4, 8] {
        let (_, peak) = crate::testalloc::peak(|| webp_rgba(&bytes, &h, div).unwrap());
        let charge = h.decode_peak(div);
        eprintln!("alpha 1024x768 at 1/{div}: peak {peak}, charge {charge}");
        assert!(peak <= charge, "1/{div}: peak {peak} over {charge}");
        assert!(
            charge <= peak + peak / 2,
            "1/{div}: charge {charge} far over peak {peak}"
        );
    }
}

#[test]
fn scaled_decodes_have_a_source_pixel_cap() {
    use crate::engine::load::{SCALED_SOURCE_PIXELS, image_plan};
    let limits = Limits::default();
    // 4096 x 4096 is the cap exactly; one row more is a placeholder, at any room.
    assert_eq!(4096 * 4096, SCALED_SOURCE_PIXELS);
    assert!(
        image_plan(
            &riff(&[(b"VP8 ", vp8(4096, 4096))]),
            &limits,
            usize::MAX,
            800
        )
        .is_some()
    );
    assert_eq!(
        image_plan(
            &riff(&[(b"VP8 ", vp8(4096, 4097))]),
            &limits,
            usize::MAX,
            800
        ),
        None
    );
    // JPEG the same: a grey baseline frame header of `w` x `h`.
    let jpeg = |w: u16, h: u16| {
        let mut j = vec![0xff, 0xd8, 0xff, 0xc0, 0, 11, 8];
        j.extend(h.to_be_bytes());
        j.extend(w.to_be_bytes());
        j.extend([1, 1, 0x11, 0]);
        j
    };
    assert!(image_plan(&jpeg(4096, 4096), &limits, usize::MAX, 800).is_some());
    assert_eq!(
        image_plan(&jpeg(4097, 4096), &limits, usize::MAX, 800),
        None
    );
}

#[test]
fn webp_alpha_planes_scale_and_are_charged_at_full_size() {
    // The badge's compressed alpha plane, and the same plane raw: both decoded at full size
    // (1 B per pixel, the compressed one through a 4 B per pixel image) before the rows.
    let badge = webp_file("badge-alpha.webp");
    let c = webp_chunks(&badge);
    let get = |f: &[u8; 4]| c.iter().find(|(x, _)| x == f).unwrap().1.clone();
    let h = webp::header(&badge).unwrap();
    let whole = webp_rgba(&badge, &h, 1).unwrap();
    let alpha: Vec<u8> = whole.chunks(4).map(|p| p[3]).collect();
    let raw = riff(&[
        (b"VP8X", get(b"VP8X")),
        (b"ALPH", [vec![0], alpha].concat()),
        (b"VP8 ", get(b"VP8 ")),
    ]);
    for (name, file) in [("compressed", badge), ("raw", raw)] {
        let h = webp::header(&file).unwrap();
        assert!(h.frame.alph && h.streams(), "{name}");
        // Alpha keeps the full size against the pixel cap.
        assert_eq!(h.held_pixels(4), h.pixels(), "{name}");
        let (rgba, peak) = crate::testalloc::peak(|| webp_rgba(&file, &h, 4).unwrap());
        assert!(
            peak <= h.decode_peak(4),
            "{name}: peak {peak}, charge {}",
            h.decode_peak(4)
        );
        assert!(h.decode_peak(4) >= 5 * h.pixels() as usize, "{name}");
        assert!(rgba == shrunk_whole(&file, 4), "{name}");
        // Transparent corners, an opaque middle.
        assert_eq!((rgba[3], rgba[4 * (30 * 60 + 30) + 3]), (0, 255), "{name}");
    }
}

#[test]
fn lossless_webps_charge_the_whole_decode_and_free_it() {
    let bytes = webp_file("photo-lossless.webp");
    let h = webp::header(&bytes).unwrap();
    assert!(!h.streams());
    let (rgba, peak) = crate::testalloc::peak(|| webp_rgba(&bytes, &h, 4).unwrap());
    // The full-size RGBA image was live (240 x 160 x 4), and charged.
    assert!(peak >= 4 * h.pixels() as usize, "peak {peak}");
    assert!(
        peak <= h.decode_peak(4),
        "peak {peak}, charge {}",
        h.decode_peak(4)
    );
    // What stays is the 60 x 40 output, at its size.
    assert_eq!((rgba.len(), rgba.capacity()), (60 * 40 * 4, 60 * 40 * 4));
    let (kept, _) = crate::testalloc::live(|| webp_rgba(&bytes, &h, 4).unwrap());
    assert_eq!(kept, 60 * 40 * 4);
}

#[test]
fn webp_charge_covers_the_decode() {
    // What the decode allocates beside the encoded bytes, against the charge from the header.
    // The fixtures are small, so the fixed costs (32 KB charged for Huffman tables and the
    // decoder) weigh more here than on a photo; the charge must hold all the same.
    let mut bad = Vec::new();
    for name in WEBP_FIXTURES {
        let bytes = webp_file(name);
        let h = webp::header(&bytes).unwrap();
        for div in [2, 4, 8] {
            let (_, peak) = crate::testalloc::peak(|| webp_rgba(&bytes, &h, div));
            if peak > h.decode_peak(div) {
                bad.push(format!(
                    "{name} at 1/{div}: peak {peak}, charge {}",
                    h.decode_peak(div)
                ));
            }
        }
        let (rgba, peak) = crate::testalloc::peak(|| webp_rgba(&bytes, &h, 1).unwrap());
        drop(rgba);
        let charge = h.decode_peak(1);
        let px = h.pixels() as usize;
        eprintln!(
            "{name}: {} x {}, peak {peak} B ({:.2} B/px), charge {charge} B ({:.2} B/px)",
            h.width,
            h.height,
            peak as f64 / px as f64,
            charge as f64 / px as f64,
        );
        if peak > charge || charge > 2 * peak + 40_000 {
            bad.push(format!("{name}: peak {peak}, charge {charge}"));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn cut_webps_fail_without_panicking() {
    // Every prefix of every fixture (every 7th of the larger ones): a header, if any, and a
    // decode that may fail.
    for name in WEBP_FIXTURES {
        let bytes = webp_file(name);
        let step = if bytes.len() > 1000 { 7 } else { 1 };
        for n in (0..bytes.len()).step_by(step) {
            let cut = &bytes[..n];
            if let Some(h) = webp::header(cut) {
                assert!(h.pixels() <= 480 * 320, "{name} at {n}");
                let _ = webp_rgba(cut, &h, 1);
                let _ = webp_rgba(cut, &h, 2);
            }
        }
    }
    // A cut image on a page: not shown, the page goes on.
    let bytes = webp_file("photo-lossy.webp");
    let path = std::env::temp_dir().join(format!("eb-cut-{}.webp", std::process::id()));
    std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    let html = format!(
        "<body style='margin:0'><img style='display:block' src='{}'>",
        url::Url::from_file_path(&path).unwrap()
    );
    let page = std::env::temp_dir().join(format!("eb-cut-{}.html", std::process::id()));
    std::fs::write(&page, html).unwrap();
    let mut b = Browser::new(Config::default(), FileNet::default());
    b.load(url::Url::from_file_path(&page).unwrap().as_str());
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    assert!(b.is_idle());
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&page);
}

/// A RIFF WebP of `chunks` (FourCC and payload each).
fn riff(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (fourcc, data) in chunks {
        body.extend_from_slice(*fourcc);
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        if data.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

/// A VP8X payload: flags, then the canvas size.
fn vp8x(flags: u8, w: u32, h: u32) -> Vec<u8> {
    let mut x = vec![flags, 0, 0, 0];
    x.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
    x.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
    x
}

/// The start of a VP8 key frame of `w` x `h`.
fn vp8(w: u16, h: u16) -> Vec<u8> {
    let mut v = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
    v.extend_from_slice(&w.to_le_bytes());
    v.extend_from_slice(&h.to_le_bytes());
    v.extend_from_slice(&[0; 16]);
    v
}

#[test]
fn webp_headers_that_lie_are_refused() {
    use crate::engine::load::image_plan;
    let limits = Limits::default();
    // A small canvas over a large VP8 frame: the decoder would size its planes from the frame.
    let lie = riff(&[(b"VP8X", vp8x(0, 16, 16)), (b"VP8 ", vp8(16_000, 16_000))]);
    assert_eq!(webp::header(&lie), None);
    assert_eq!(image_plan(&lie, &limits, usize::MAX, 1024), None);
    // The same frame alone is what it says, and over the pixel cap.
    let big = riff(&[(b"VP8 ", vp8(16_000, 16_000))]);
    assert_eq!(webp::header(&big).unwrap().pixels(), 256_000_000);
    assert_eq!(image_plan(&big, &limits, usize::MAX, 1024), None);
    // A still canvas larger than its frame.
    let canvas = riff(&[(b"VP8X", vp8x(0, 1 << 24, 1 << 24)), (b"VP8 ", vp8(16, 16))]);
    assert_eq!(webp::header(&canvas), None);
    // An animation's canvas can be the largest VP8X declares (2^48 pixels): the charge
    // saturates instead of overflowing, and it is over the cap.
    let anmf = |x: u8| {
        let mut a = vec![x, 0, 0, 0, 0, 0, 15, 0, 0, 15, 0, 0, 0, 0, 0, 0];
        a.extend_from_slice(b"VP8 ");
        a.extend_from_slice(&26u32.to_le_bytes());
        a.extend_from_slice(&vp8(16, 16));
        a
    };
    let anim = |w, h, x| {
        riff(&[
            (b"VP8X", vp8x(0x02, w, h)),
            (b"ANIM", vec![0; 6]),
            (b"ANMF", anmf(x)),
        ])
    };
    let huge = anim(1 << 24, 1 << 24, 0);
    let h = webp::header(&huge).unwrap();
    assert_eq!(h.pixels(), 1 << 48);
    assert!(h.decode_peak(1) as u64 >= 1 << 40);
    assert_eq!(image_plan(&huge, &limits, usize::MAX, 1024), None);
    assert!(webp::header(&anim(16, 16, 0)).is_some());
    // An animation frame's ALPH is followed by the bitstream the decoder takes, whatever its
    // FourCC: a large VP8 frame hidden in another chunk, before the right-sized one.
    let mut hidden = Vec::new();
    for (fourcc, data) in [
        (b"ALPH", [vec![0], vec![0; 16 * 16]].concat()),
        (b"JUNK", vp8(16_000, 16_000)),
        (b"VP8 ", vp8(16, 16)),
    ] {
        hidden.extend_from_slice(fourcc);
        hidden.extend_from_slice(&(data.len() as u32).to_le_bytes());
        hidden.extend_from_slice(&data);
    }
    let frame_head = [0, 0, 0, 0, 0, 0, 15, 0, 0, 15, 0, 0, 0, 0, 0, 0];
    let hidden = riff(&[
        (b"VP8X", vp8x(0x12, 16, 16)),
        (b"ANIM", vec![0; 6]),
        (b"ANMF", [frame_head.to_vec(), hidden].concat()),
    ]);
    assert_eq!(webp::header(&hidden), None);
    // Animated, but no frame.
    let empty = riff(&[(b"VP8X", vp8x(0x02, 16, 16)), (b"ANIM", vec![0; 6])]);
    assert_eq!(webp::header(&empty), None);
    // A frame off the canvas (x offset 16).
    assert_eq!(webp::header(&anim(16, 16, 8)), None);
    // Not WebP at all: another RIFF, or a WebP of an unknown kind.
    let wav = [b"RIFF".as_slice(), &[4, 0, 0, 0], b"WAVE"].concat();
    assert_eq!(webp::header(&wav), None);
    assert_eq!(webp::header(&riff(&[(b"JUNK", vec![0; 10])])), None);
}

// Review findings on PR 159: inputs whose decode outgrew their charge, or hung the walk.

/// Peak heap of a decode against its charge (the encoded bytes are the caller's).
fn decode_over_charge(bytes: &[u8]) -> Option<(usize, usize)> {
    let h = webp::header(bytes)?;
    let charge = h.decode_peak(1).max(8 * h.pixels() as usize);
    let (_, peak) = crate::testalloc::peak(|| webp_rgba(bytes, &h, 1));
    Some((peak, charge))
}

/// Bits for a VP8L stream, least significant first.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    n: usize,
}

impl BitWriter {
    fn put(&mut self, v: u32, bits: u32) {
        for i in 0..bits {
            if self.n.is_multiple_of(8) {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= (((v >> i) & 1) as u8) << (self.n % 8);
            self.n += 1;
        }
    }

    /// A simple code of one symbol.
    fn single(&mut self, sym: u32) {
        self.put(1, 1);
        self.put(0, 1);
        if sym < 2 {
            self.put(0, 1);
            self.put(sym, 1);
        } else {
            self.put(1, 1);
            self.put(sym, 8);
        }
    }

    /// A normal code whose eleven lengths (1 to 10, 10) give a 1024-entry table.
    fn big_tree(&mut self) {
        // Code-length code: lengths 1-6 have 3-bit codes 0-5, 7-10 have 4-bit codes 12-15.
        let cl = |l: u32| -> (u32, u32) { if l <= 6 { (l - 1, 3) } else { (l + 5, 4) } };
        const ORDER: [u32; 14] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10];
        self.put(0, 1);
        self.put(10, 4);
        for s in ORDER {
            self.put(if (1..=10).contains(&s) { cl(s).1 } else { 0 }, 3);
        }
        self.put(1, 1);
        self.put(1, 3);
        self.put(9, 4);
        for l in (1..=10).chain([10]) {
            let (code, n) = cl(l);
            for i in (0..n).rev() {
                self.put((code >> i) & 1, 1);
            }
        }
    }
}

/// A 1 x 1 VP8L whose entropy image names group `groups - 1`, so the decoder reads `groups`
/// groups of five codes: single symbols, or 1024-entry tables (`big`).
fn huffman_bomb(groups: u32, big: bool) -> Vec<u8> {
    let mut b = BitWriter::default();
    b.put(0x2f, 8);
    b.put(0, 14);
    b.put(0, 14);
    b.put(0, 4);
    b.put(0, 1); // no transform
    b.put(0, 1); // no colour cache
    b.put(1, 1); // an entropy image
    b.put(7, 3);
    b.put(0, 1);
    for s in [(groups - 1) & 0xff, (groups - 1) >> 8, 0, 0, 0] {
        b.single(s);
    }
    for _ in 0..groups * 5 {
        if big {
            b.big_tree();
        } else {
            b.single(0);
        }
    }
    riff(&[(b"VP8L", b.bytes)])
}

#[test]
fn lossless_huffman_groups_are_charged() {
    // 65 536 groups of single symbols (164 KB), 4 400 groups of 1024-entry tables (256 KB):
    // 27 and 47 MB in the decoder for one pixel.
    for (groups, big) in [(65_536, false), (4_400, true)] {
        let bomb = huffman_bomb(groups, big);
        let (peak, charge) = decode_over_charge(&bomb).unwrap();
        assert!(peak > 20 << 20, "{groups}: peak {peak}");
        assert!(peak <= charge, "{groups}: peak {peak} over charge {charge}");
    }
}

#[test]
fn vp8_partitions_past_the_chunk_are_refused() {
    // A 108-byte lossy file that declares a 16 MB DCT partition (review, fuzz).
    let bytes = webp_file("crafted/partition-16mb.webp");
    assert_eq!(webp::header(&bytes), None);
    // A first partition past the chunk.
    let mut v = vp8(16, 16);
    v[0..3].copy_from_slice(&[0x10 | (0xff << 5) as u8, 0xff, 0x0f]);
    assert_eq!(webp::header(&riff(&[(b"VP8 ", v)])), None);
    // The well-formed fixtures still have headers.
    for name in WEBP_FIXTURES {
        assert!(webp::header(&webp_file(name)).is_some(), "{name}");
    }
}

#[test]
fn chunk_walk_ends_on_sizes_near_4_gb() {
    // A chunk of 0xfffffff8 bytes: 8 + size wrapped a 32-bit usize to 0, and the walk never
    // moved (it hung on wasm32 and the S3). The walk is in u64 now; heap-cap runs this file
    // on wasm32 (`heap-cap-webp`).
    let bytes = webp_file("crafted/hang32.webp");
    assert_eq!(webp::header(&bytes), None);
    let mut chunk = b"JUNK".to_vec();
    chunk.extend_from_slice(&0xffff_fff8u32.to_le_bytes());
    let file = [b"RIFF\0\0\0\0WEBP".as_slice(), &vp8x_chunk(), &chunk].concat();
    assert_eq!(webp::header(&file), None);
}

fn vp8x_chunk() -> Vec<u8> {
    [
        b"VP8X".as_slice(),
        &10u32.to_le_bytes(),
        &vp8x(0x10, 16, 16),
    ]
    .concat()
}

/// `bytes`' chunks after the RIFF header.
fn webp_chunks(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 12;
    while i + 8 <= bytes.len() {
        let n = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize;
        out.push((
            bytes[i..i + 4].try_into().unwrap(),
            bytes[i + 8..i + 8 + n].to_vec(),
        ));
        i += 8 + n + (n & 1);
    }
    out
}

#[test]
fn an_alph_anywhere_is_charged() {
    // The decoder reads the first ALPH of a still image wherever it lies; one after VP8, or a
    // raw one behind a compressed one, escaped the charge.
    let badge = webp_file("badge-alpha.webp");
    let c = webp_chunks(&badge);
    let get = |f: &[u8; 4]| c.iter().find(|(x, _)| x == f).unwrap().1.clone();
    let (x, alph, vp8) = (get(b"VP8X"), get(b"ALPH"), get(b"VP8 "));
    assert_eq!(alph[0] & 3, 1, "a compressed alpha plane");
    let after = riff(&[
        (b"VP8X", x.clone()),
        (b"VP8 ", vp8.clone()),
        (b"ALPH", alph.clone()),
    ]);
    let dup = riff(&[
        (b"VP8X", x),
        (b"ALPH", alph),
        (b"ALPH", vec![0]),
        (b"VP8 ", vp8),
    ]);
    for (name, file) in [("after", after), ("duplicate", dup)] {
        let (peak, charge) = decode_over_charge(&file).unwrap();
        assert!(peak <= charge, "{name}: peak {peak} over charge {charge}");
    }
}

/// Mutation fuzz of the fixtures (as the review's): no panic, and no decode over its charge.
/// `EB_WEBP_FUZZ=<iterations> cargo test --release -p embedded-browser --lib webp_fuzz --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn webp_fuzz() {
    let iters: u64 = std::env::var("EB_WEBP_FUZZ").map_or(10_000, |v| v.parse().unwrap());
    let mut files: Vec<Vec<u8>> = WEBP_FIXTURES.iter().map(|n| webp_file(n)).collect();
    files.push(huffman_bomb(300, false));
    files.push(huffman_bomb(40, true));
    let mut seed: u64 = 0x1234_5678;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let (mut headers, mut over, mut panics) = (0, 0, 0);
    for n in 0..iters {
        let mut b = files[(rnd() as usize) % files.len()].clone();
        for _ in 0..1 + rnd() % 8 {
            let i = (rnd() as usize) % b.len();
            match rnd() % 4 {
                0 => b[i] = rnd() as u8,
                1 => b[i] ^= 1 << (rnd() % 8),
                2 => b[i] = [0, 0xff, 0x7f, 0x80][(rnd() % 4) as usize],
                _ => b.truncate(((rnd() as usize) % b.len()).max(12)),
            }
        }
        let Some(h) = webp::header(&b) else { continue };
        headers += 1;
        if h.pixels() > 4 << 20 {
            continue;
        }
        let div = [1, 2, 4, 8][(rnd() % 4) as usize];
        let (w, ht) = h.scaled(div);
        let charge = h.decode_peak(div).max(8 * w as usize * ht as usize);
        let (r, peak) = crate::testalloc::peak(|| {
            std::panic::catch_unwind(|| webp_rgba(&b, &h, div).map(|v| v.len()))
        });
        if r.is_err() {
            panics += 1;
            std::fs::write(format!("webp-fuzz-panic-{n}.webp"), &b).unwrap();
        }
        if peak > charge {
            over += 1;
            std::fs::write(format!("webp-fuzz-over-{n}.webp"), &b).unwrap();
        }
    }
    eprintln!("webp fuzz: {iters} inputs, {headers} with a header, {panics} panics, {over} over");
    assert_eq!((panics, over), (0, 0));
}

#[test]
fn reading_a_header_allocates_little() {
    // A 40-byte lossless file of 16 384 x 16 384 whose entropy image is 4096 x 4096: the walk
    // kept every entropy pixel (4 MB, uncharged, before the pixel cap was checked). It keeps
    // only the largest group index now, and past the cap it does not walk at all.
    let bytes = webp_file("crafted/entropy-4096.webp");
    let (h, peak) = crate::testalloc::peak(|| webp::header(&bytes));
    assert!(peak < 64 << 10, "peak {peak}");
    let (capped, peak) = crate::testalloc::peak(|| webp::header_within(&bytes, 1 << 20));
    assert!(peak < 16 << 10, "peak {peak}");
    if let (Some(h), Some(capped)) = (h, capped) {
        assert_eq!(h.pixels(), capped.pixels());
        assert_eq!(capped.decode_peak(1), usize::MAX);
    }
}

/// SVG files through Blitz's usvg (feature `svg`): shown, charged from their size, and a
/// placeholder over `image_bytes`.
#[cfg(feature = "svg")]
#[test]
fn svg_files_are_shown_and_charged() {
    // The menu icon: three #36c bars across its 20 x 20 box, the first at y 3-4.
    let bar = |(r, g, b): (u8, u8, u8)| r < 90 && (80..130).contains(&g) && b > 180;
    let mut b = open_img("svg/icon-menu.svg");
    let fb = frame(&mut b);
    assert!(bar(rgb(fb[4 * W + 10])), "{:?}", rgb(fb[4 * W + 10]));
    assert_eq!(fb[7 * W + 10], 0xffff);
    let len = std::fs::metadata(file("svg/icon-menu.svg")).unwrap().len() as usize;
    // What usvg built: two nodes and their path data.
    assert!(
        (400..16 << 10).contains(&b.engine.image_bytes()),
        "{}",
        b.engine.image_bytes()
    );
    let mut config = Config::default();
    config.limits.image_bytes = len - 1;
    let mut b = open_img_with("svg/icon-menu.svg", config);
    let fb = frame(&mut b);
    assert!(!bar(rgb(fb[4 * W + 10])));
    assert_eq!(b.engine.image_bytes(), 0);
}

// Review findings on PR 162: SVG that escaped its charge, or built far more than charged.

/// A page with one `<img src=a.svg>` over a `FixtureNet`: the reply's headers and body.
#[cfg(feature = "svg")]
fn svg_page(
    headers: &[(&str, &str)],
    body: &[u8],
    config: Config,
) -> Browser<crate::fixture::FixtureNet> {
    let mut net = crate::fixture::FixtureNet::new();
    net.page(
        "http://t/",
        200,
        &[("content-type", "text/html")],
        b"<body style='margin:0'><img style='display:block' src='/a.svg'>",
    );
    net.page("http://t/a.svg", 200, headers, body);
    let mut b = Browser::new(config, net);
    b.load("http://t/");
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return b;
        }
    }
    panic!("page did not settle");
}

#[cfg(feature = "svg")]
fn icon() -> Vec<u8> {
    std::fs::read(file("svg/icon-menu.svg")).unwrap()
}

#[cfg(feature = "svg")]
#[test]
fn svg_found_past_a_comment_or_compressed_is_charged() {
    // 4 KB of comment before `<svg>`, no type: it was taken for a stylesheet, uncharged.
    let icon = icon();
    let decl = icon.windows(2).position(|w| w == b"?>").unwrap() + 2;
    let padded = [&icon[..decl], b"<!--", &[b'x'; 4096], b"-->", &icon[decl..]].concat();
    let b = svg_page(&[], &padded, Config::default());
    let icon_bytes = b.engine.image_bytes();
    assert!(icon_bytes > 0);
    assert_eq!(b.engine.image_counts(), (1, 0));
    // SVGZ: handed to Blitz decompressed, and charged what usvg built from it.
    let gz = gzip(&padded);
    let b = svg_page(&[], &gz, Config::default());
    assert_eq!(b.engine.image_counts(), (1, 0));
    assert_eq!(b.engine.image_bytes(), icon_bytes);
    // Its XML tree must fit in the room while it is parsed.
    let mut config = Config::default();
    config.limits.page_heap = crate::svg_check::xml_bytes(std::str::from_utf8(&padded).unwrap());
    let b = svg_page(&[], &gz, config);
    assert_eq!(b.engine.image_counts(), (0, 1));

    // Decompressing past `image_bytes`: refused, not inflated.
    let mut config = Config::default();
    config.limits.image_bytes = 64 << 10;
    let bomb = gzip(&[icon.as_slice(), &vec![b' '; 4 << 20]].concat());
    assert!(bomb.len() < 64 << 10);
    let b = svg_page(&[], &bomb, config);
    assert_eq!(b.engine.image_counts(), (0, 1));
}

#[cfg(feature = "svg")]
fn gzip(data: &[u8]) -> Vec<u8> {
    let deflated = miniz_oxide::deflate::compress_to_vec(data, 6);
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    out.extend(deflated);
    let crc = crc32(data);
    out.extend(crc.to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

#[cfg(feature = "svg")]
#[test]
fn svg_patterns_and_data_images_are_bounded() {
    let svg = |inner: &str| {
        format!("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='20' height='20'>{inner}</svg>")
            .into_bytes()
    };
    // A pattern (its tile is rendered at its size), also inside SVG data: refused.
    let pattern = "<pattern id='p' width='4000' height='4000' patternUnits='userSpaceOnUse'><rect width='9' height='9'/></pattern><rect width='9' height='9' fill='url(#p)'/>";
    let nested = format!("data:image/svg+xml;base64,{}", base64(&svg(pattern)));
    for inner in [
        pattern.to_owned(),
        format!("<image width='9' height='9' href='{nested}'/>"),
    ] {
        let b = svg_page(&[], &svg(&inner), Config::default());
        assert_eq!(b.engine.image_counts(), (0, 1), "{inner}");
    }
    // A `<use>` cycle: usvg follows it to its depth limit and fails, so the placeholder.
    let cycle = "<g id='a'><use href='#b'/></g><g id='b'><use xlink:href='#a'/></g>";
    let b = svg_page(&[], &svg(cycle), Config::default());
    assert_eq!(b.engine.image_counts(), (0, 1));
    // A data raster: charged its pixels, as it is decoded at every paint.
    let png = std::fs::read(file("jpeg/split.jpg")).unwrap();
    let href = format!("data:image/jpeg;base64,{}", base64(&png));
    let body = svg(&format!("<image width='9' height='9' href='{href}'/>"));
    let b = svg_page(&[], &body, Config::default());
    assert_eq!(b.engine.image_counts(), (1, 0));
    assert!(b.engine.image_bytes() >= 8 * 64 * 32);
    // Over the pixel cap: refused.
    let mut config = Config::default();
    config.limits.image_pixels = 64;
    let b = svg_page(&[], &body, config);
    assert_eq!(b.engine.image_counts(), (0, 1));
}

#[cfg(feature = "svg")]
fn base64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_type_on_a_raster_keeps_the_raster_caps() {
    // A JPEG served as image/svg+xml went down the SVG path, past the pixel cap.
    let jpg = std::fs::read(file("jpeg/split.jpg")).unwrap();
    let mut config = Config::default();
    config.limits.image_pixels = 16;
    let b = svg_page(&[("content-type", "image/svg+xml")], &jpg, config);
    assert_eq!(b.engine.image_counts(), (0, 1));
}

#[cfg(feature = "svg")]
#[test]
fn an_inline_icon_is_charged_its_budget_and_drawn() {
    // Inline `<svg>` goes to usvg too, within the budget the cut's walk charges for it.
    let mut net = crate::fixture::FixtureNet::new();
    let html = format!("<body>{}", String::from_utf8(icon()).unwrap());
    net.page(
        "http://t/",
        200,
        &[("content-type", "text/html")],
        html.as_bytes(),
    );
    let mut b = Browser::new(Config::default(), net);
    b.load("http://t/");
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    let doc = &*b.engine.doc_mut();
    let (_, svg) = (doc.tree().iter())
        .find(|(_, n)| n.data.is_element_with_tag_name(&LocalName::from("svg")))
        .unwrap();
    assert!(svg.element_data().unwrap().svg_data().is_some());
    let (held, xml) = crate::svg_check::inline_charge(doc, svg);
    assert!((2 << 10..16 << 10).contains(&held), "{held}");
    assert!(xml < 8 << 10, "{xml}");
}

// Second review of PR 162: a count beside usvg diverged from what usvg builds (an id used
// twice, two hrefs, markers at each vertex: 106-488 MB from 2 KB). usvg now builds within a
// budget instead (docs/m1/svg-icons.md, "SVG files").

/// Crafted SVGs that make usvg build far more than their size.
#[cfg(feature = "svg")]
const BOMBS: [&str; 8] = [
    "use-1e5",
    "use-1e6",
    "use-big",
    "nested",
    "rr-dup-id",
    "rr-two-href",
    "rr-nested-two-href",
    "rr-marker",
];

#[cfg(feature = "svg")]
#[test]
fn svg_file_bombs_stay_within_the_budget() {
    for name in BOMBS {
        let body = std::fs::read(file(&format!("svg/crafted/{name}.svg"))).unwrap();
        let (mut b, peak) = crate::testalloc::peak(|| svg_page(&[], &body, Config::default()));
        assert_eq!(b.engine.image_counts(), (0, 1), "{name}");
        assert_eq!(b.engine.image_bytes(), 0, "{name}");
        assert!(peak < 16 << 20, "{name}: {peak}");
        // The grey placeholder, as for other refused images: 1 x 1 at the top left.
        b.invalidate();
        let mut fb = vec![0u16; W * H];
        b.render_raw(&mut fb, W);
        let (r, g, bl) = rgb(fb[0]);
        assert!(
            (190..225).contains(&r) && (190..225).contains(&g) && (190..225).contains(&bl),
            "{name}: {:?}",
            (r, g, bl)
        );
        assert_eq!(fb[1], 0xffff, "{name}");
    }
}

#[cfg(feature = "svg")]
#[test]
fn inline_svg_bombs_stay_within_the_budget() {
    for name in BOMBS {
        let bomb = std::fs::read_to_string(file(&format!("svg/crafted/{name}.svg"))).unwrap();
        let mut net = crate::fixture::FixtureNet::new();
        let html = format!("<body><p>before</p>{bomb}<p>after</p>");
        net.page(
            "http://t/",
            200,
            &[("content-type", "text/html")],
            html.as_bytes(),
        );
        let mut b = Browser::new(Config::default(), net);
        let (_, peak) = crate::testalloc::peak(|| {
            b.load("http://t/");
            for _ in 0..1000 {
                b.tick();
                if b.is_idle() {
                    break;
                }
            }
        });
        // Not drawn: cut before it, or usvg stopped at its budget.
        let doc = b.engine.doc_mut();
        let drawn = (doc.tree().iter())
            .filter_map(|(_, n)| n.element_data())
            .any(|e| e.svg_data().is_some());
        assert!(!drawn, "{name}");
        assert!(peak < 16 << 20, "{name}: {peak}");
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_over_image_bytes_is_refused_before_it_is_parsed() {
    use crate::svg_check::{File, file};
    let limits = Config::default().limits;
    let body = format!("<svg>{}</svg>", "<g/>".repeat(limits.image_bytes / 4 + 1)).into_bytes();
    assert!(body.len() > limits.image_bytes);
    let (f, peak) = crate::testalloc::peak(|| file(body, &limits, usize::MAX));
    assert!(matches!(f, File::Refused));
    // Parsing it would build a tree of nodes up to the XML node limit.
    assert!(peak < 1 << 20, "{peak}");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_xml_tree_is_charged_before_it_is_parsed() {
    // roxmltree reserves a node per `<` and an attribute per `=`, even in a comment: 72 MB
    // for 1 MB, before usvg sees it. As a file, inline, and served as a stylesheet would be.
    for c in ["=", "<"] {
        let bomb = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><!--{}--></svg>",
            c.repeat(1 << 20)
        );
        let (b, peak) =
            crate::testalloc::peak(|| svg_page(&[], bomb.as_bytes(), Config::default()));
        assert_eq!(b.engine.image_counts(), (0, 1), "{c}");
        assert!(peak < 16 << 20, "{c}: {peak}");
        let not_svg = format!("<html><!--{}-->", c.repeat(1 << 20));
        let (_, peak) =
            crate::testalloc::peak(|| svg_page(&[], not_svg.as_bytes(), Config::default()));
        assert!(peak < 16 << 20, "{c}: {peak}");
    }
    let value = "=".repeat(1 << 20);
    let mut net = crate::fixture::FixtureNet::new();
    let html = format!(
        "<body><svg width='9' height='9' data-x='{value}'><rect width='9' height='9'/></svg>"
    );
    net.page(
        "http://t/",
        200,
        &[("content-type", "text/html")],
        html.as_bytes(),
    );
    let mut b = Browser::new(Config::default(), net);
    let (_, peak) = crate::testalloc::peak(|| {
        b.load("http://t/");
        for _ in 0..1000 {
            b.tick();
            if b.is_idle() {
                break;
            }
        }
    });
    assert!(peak < 24 << 20, "inline: {peak}");
}

#[cfg(feature = "svg")]
#[test]
fn inline_svg_takes_the_configured_pixel_cap() {
    // A 64 x 32 JPEG in an inline `<svg>`: drawn under the default cap, left out (and the
    // `<svg>` with it) under a cap of 1024 pixels.
    let jpg = std::fs::read(file("jpeg/split.jpg")).unwrap();
    let html = format!(
        "<body><svg xmlns='http://www.w3.org/2000/svg' width='64' height='32'><image width='64' height='32' href='data:image/jpeg;base64,{}'/></svg>",
        base64(&jpg)
    );
    let drawn = |config: Config| {
        let mut net = crate::fixture::FixtureNet::new();
        net.page(
            "http://t/",
            200,
            &[("content-type", "text/html")],
            html.as_bytes(),
        );
        let mut b = Browser::new(config, net);
        b.load("http://t/");
        for _ in 0..1000 {
            b.tick();
            if b.is_idle() {
                break;
            }
        }
        let doc = b.engine.doc_mut();
        (doc.tree().iter())
            .filter_map(|(_, n)| n.element_data())
            .any(|e| e.svg_data().is_some())
    };
    assert!(drawn(Config::default()));
    let mut config = Config::default();
    config.limits.image_pixels = 1024;
    assert!(!drawn(config));
}

// Re-review of PR 162: DTD entities expanded before any budget applied (11 KB to 200 MB),
// and 900 nested opacity groups painted 17-21 MB against a 231 KB charge.

#[cfg(feature = "svg")]
#[test]
fn svg_entity_bombs_are_refused_before_they_expand() {
    for name in ["e2-text", "e2-attr", "e2-nodes", "e2-nodes-190k"] {
        let body = std::fs::read(file(&format!("svg/crafted/{name}.svg"))).unwrap();
        let (b, peak) = crate::testalloc::peak(|| svg_page(&[], &body, Config::default()));
        assert_eq!(b.engine.image_counts(), (0, 1), "{name}");
        assert!(peak < 8 << 20, "{name}: {peak}");
    }
    // Illustrator's namespace entities are small: shown.
    let body = b"<?xml version='1.0'?><!DOCTYPE svg [<!ENTITY ns_svg 'http://www.w3.org/2000/svg'><!ENTITY ns_flows 'http://ns.adobe.com/Flows/1.0/'>]><svg xmlns='&ns_svg;' width='20' height='20'><rect width='9' height='9'/></svg>";
    let b = svg_page(&[], body, Config::default());
    assert_eq!(b.engine.image_counts(), (1, 0));
}

#[cfg(feature = "svg")]
#[test]
fn deeply_nested_svg_layers_are_refused() {
    // usvg recurses per level of nesting, with large frames in debug builds: run as the
    // desktop runs the engine, on a thread with a large stack (a default 2 MB one overflowed).
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(deeply_nested_svg_layers_are_refused_on_a_large_stack)
        .unwrap()
        .join()
        .unwrap();
}

#[cfg(feature = "svg")]
fn deeply_nested_svg_layers_are_refused_on_a_large_stack() {
    let body = std::fs::read(file("svg/crafted/p-opacity.svg")).unwrap();
    let mut b = svg_page(&[], &body, Config::default());
    assert_eq!(b.engine.image_counts(), (0, 1));
    let (_, peak) = crate::testalloc::peak(|| {
        b.invalidate();
        let mut fb = vec![0u16; W * H];
        b.render_raw(&mut fb, W);
    });
    assert!(peak < 8 << 20, "{peak}");
}

// Re-review of PR 162: each placement of an SVG image records its whole tree in the band's
// scene. 100 placements of a 1.5 KB file charged 1.2 MB painted at 47.5 MB on one row.

/// `n` placements of `many-12.svg` (12 levels of `<use>`, 1.2 MB charged), as `<img>` or as a
/// CSS background, all on one row of 10 px boxes or one per row: the frame, and the paint peak.
#[cfg(feature = "svg")]
fn svg_placements(background: bool, one_per_row: bool, n: usize) -> (Vec<u16>, usize) {
    let body = std::fs::read(file("svg/crafted/many-12.svg")).unwrap();
    let display = if one_per_row { "block" } else { "inline-block" };
    let one = if background {
        format!(
            "<div style='display:{display};width:10px;height:10px;background:url(/a.svg)'></div>"
        )
    } else {
        format!("<img src='/a.svg' style='display:{display};width:10px;height:10px'>")
    };
    let html = format!("<body style='margin:0;line-height:0'>{}", one.repeat(n));
    let mut net = crate::fixture::FixtureNet::new();
    net.page(
        "http://t/",
        200,
        &[("content-type", "text/html")],
        html.as_bytes(),
    );
    net.page("http://t/a.svg", 200, &[], &body);
    let mut b = Browser::new(Config::default(), net);
    b.load("http://t/");
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    assert_eq!(b.engine.image_counts(), (1, 0));
    let mut fb = vec![0u16; W * H];
    let (_, peak) = crate::testalloc::peak(|| {
        b.invalidate();
        b.render_raw(&mut fb, W);
    });
    (fb, peak)
}

/// The grey placeholder's pixels in `fb`.
#[cfg(feature = "svg")]
fn grey_pixels(fb: &[u16]) -> usize {
    fb.iter()
        .filter(|&&p| {
            let (r, g, b) = rgb(p);
            (195..220).contains(&r) && (195..220).contains(&g) && (195..220).contains(&b)
        })
        .count()
}

#[cfg(feature = "svg")]
#[test]
fn svg_placements_in_a_band_stay_within_the_paint_allowance() {
    for background in [false, true] {
        for n in [100, 400] {
            let (fb, peak) = svg_placements(background, false, n);
            // Within the allowance, the rest grey.
            assert!(peak < 16 << 20, "{background} {n}: {peak}");
            assert!(grey_pixels(&fb) > 0, "{background} {n}");
        }
        // One per row: a few per band, all drawn (20 of them, well within the frame's time
        // budget even in a debug build on a busy runner; a frame of 100 such heavy images can
        // reach it, docs/m1/svg-icons.md).
        let (fb, peak) = svg_placements(background, true, 20);
        assert!(peak < 16 << 20, "{background}: {peak}");
        assert_eq!(grey_pixels(&fb), 0, "{background}");
    }
}

// Third review of PR 162: a decoy DOCTYPE in the prolog hid an entity bomb (11 KB, 200 MB),
// and paint work multiplied outside the tree's charge: a clip path or mask drawn again for each
// of its users (158-160 MB), text in a clip path (114 MB), dashes of a tiny period (354 MB, and
// a CPU hang of minutes).

#[cfg(feature = "svg")]
const SVG_HEAD: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='1000' height='600'>";

/// The re-review's repros, generated (the shared ones are 150-220 KB as files).
#[cfg(feature = "svg")]
fn paint_bombs() -> Vec<(&'static str, String)> {
    let zigzag: String = (0..3000)
        .map(|i| {
            format!(
                " L{:.2} {:.2}",
                900.0 - i as f64 * 0.03,
                300.0 + 250.0 * (i as f64 * 0.7).sin()
            )
        })
        .collect();
    let users =
        |attr: &str| format!("<rect width='1000' height='600' fill='red' {attr}/>").repeat(3000);
    let bombs = vec![
        (
            "clip-share",
            format!(
                "{SVG_HEAD}<clipPath id='c'><path d='M0 0{zigzag}'/></clipPath>{}</svg>",
                users("clip-path='url(#c)'")
            ),
        ),
        (
            "mask-share",
            format!(
                "{SVG_HEAD}<mask id='m' maskUnits='userSpaceOnUse' x='0' y='0' width='1000' height='600'><path d='M0 0{zigzag}' fill='white'/></mask>{}</svg>",
                users("mask='url(#m)'")
            ),
        ),
        (
            "clip-text",
            format!(
                "{SVG_HEAD}<clipPath id='t'><text y='300' font-size='40'>{}</text></clipPath>{}</svg>",
                "MW".repeat(100),
                users("clip-path='url(#t)'")
            ),
        ),
        (
            "filter-many",
            format!(
                "{SVG_HEAD}<filter id='f' x='-1' y='-1' width='3' height='3'><feGaussianBlur stdDeviation='50'/></filter>{}</svg>",
                "<rect width='1000' height='600' fill='red' filter='url(#f)'/>".repeat(2000)
            ),
        ),
        (
            "dash",
            format!(
                "{SVG_HEAD}<path d='M0 300H1000' stroke='black' stroke-width='2' stroke-dasharray='0.0001'/></svg>"
            ),
        ),
        (
            "dash-many",
            format!(
                "{SVG_HEAD}{}</svg>",
                (0..100)
                    .map(|i| format!(
                        "<path d='M0 {}H1000' stroke='black' stroke-dasharray='0.001'/>",
                        6 * i
                    ))
                    .collect::<String>()
            ),
        ),
    ];
    bombs
}

#[cfg(feature = "svg")]
#[test]
fn svg_paint_work_is_bounded() {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| {
            for (name, body) in paint_bombs() {
                let mut b = svg_page(&[], body.as_bytes(), Config::default());
                let t = std::time::Instant::now();
                let mut fb = vec![0u16; W * H];
                let (_, peak) = crate::testalloc::peak(|| {
                    b.invalidate();
                    b.render_raw(&mut fb, W);
                });
                let time = t.elapsed();
                assert!(peak < 24 << 20, "{name}: {peak}");
                assert!(
                    time < std::time::Duration::from_secs(20),
                    "{name}: {time:?}"
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[cfg(feature = "svg")]
#[test]
fn a_decoy_doctype_does_not_hide_entities() {
    let a0 = "A".repeat(10_000);
    let a1 = "&a0;".repeat(100);
    let dtd = format!("<!DOCTYPE svg [<!ENTITY a0 \"{a0}\"><!ENTITY a1 \"{a1}\">]>");
    let body = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><desc>{}</desc></svg>",
        "&a1;".repeat(100)
    );
    for prolog in ["<!-- <!DOCTYPE x> -->", "<?foo <!DOCTYPE x>?>"] {
        let file = format!("{prolog}{dtd}{body}");
        let (b, peak) =
            crate::testalloc::peak(|| svg_page(&[], file.as_bytes(), Config::default()));
        assert_eq!(b.engine.image_counts(), (0, 1), "{prolog}");
        assert!(peak < 8 << 20, "{prolog}: {peak}");
    }
}

// Fourth review of PR 162: gradient copies per node at load (203 MB), and frame time: a draw
// walked whole past its limit, fills and blends counted by their segments, not their area.

/// The fourth review's paint repros, generated.
#[cfg(feature = "svg")]
fn time_bombs() -> Vec<(&'static str, String)> {
    let head = "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='1024' height='600'>";
    let uses = |n: usize, item: &str| {
        format!(
            "<g id='g1'>{}</g></defs>{}",
            format!("<use xlink:href='#{item}'/>").repeat(n),
            "<use xlink:href='#g1'/>".repeat(n)
        )
    };
    let stops: String = (0..1000)
        .map(|i| {
            format!(
                "<stop offset='{}' stop-color='#{:06x}'/>",
                i as f64 / 1000.0,
                i * 9781 % 0xffffff
            )
        })
        .collect();
    // The final review's v-bigpath, v-bigfill (70,000 segments, 786 KB) and v-text.
    let long: String = (0..70_000)
        .map(|i| format!(" L{} {}", (i * 7) % 1024, (i * 13) % 600))
        .collect();
    let zigzag: String = (0..2000)
        .map(|i| format!(" L{} {}", (i * 37) % 1000, (i * 53) % 600))
        .collect();
    vec![
        (
            "bigpath",
            format!("{head}<path d='M0 0{long}' fill='none' stroke='#000' stroke-width='0.5'/></svg>"),
        ),
        (
            "bigfill",
            format!("{head}<path d='M0 0{long}Z' fill='#f00' fill-opacity='0.5'/></svg>"),
        ),
        (
            "text",
            format!(
                "{head}<text y='500' font-size='900' fill-opacity='0.2'>{}</text></svg>",
                "W".repeat(1500)
            ),
        ),
        (
            "area-4k",
            format!("{head}<defs><rect id='r' width='1024' height='600' fill='#f00' fill-opacity='0.01'/>{}</svg>", uses(64, "r")),
        ),
        (
            "blend",
            format!("{head}{}</svg>", "<g style='mix-blend-mode:multiply'><rect width='1024' height='600' fill='#888'/></g>".repeat(90)),
        ),
        (
            "blur",
            format!(
                "{head}<filter id='f' x='-1' y='-1' width='3' height='3'><feGaussianBlur stdDeviation='300'/></filter>{}</svg>",
                "<rect width='1024' height='600' filter='url(#f)'/>".repeat(11)
            ),
        ),
        (
            "deco",
            format!(
                "{head}{}</svg>",
                "<text y='300' font-size='600' text-decoration='underline overline line-through' fill-opacity='0.3'>W</text>".repeat(300)
            ),
        ),
        (
            "grad-1k",
            format!(
                "{head}<defs><radialGradient id='rg'>{stops}</radialGradient><rect id='r' width='1024' height='600' fill='url(#rg)' fill-opacity='0.5'/>{}</svg>",
                uses(32, "r")
            ),
        ),
        (
            "wide-stroke",
            format!(
                "{head}<path d='M0 0{zigzag}' fill='none' stroke='#f00' stroke-opacity='0.5' stroke-width='400' stroke-linejoin='round' stroke-linecap='round'/></svg>"
            ),
        ),
    ]
}

/// Paints `b` and returns the time and the peak.
#[cfg(feature = "svg")]
fn timed_paint<N: crate::net::Net>(b: &mut Browser<N>) -> (std::time::Duration, usize) {
    let mut fb = vec![0u16; W * H];
    let t = std::time::Instant::now();
    let (_, peak) = crate::testalloc::peak(|| {
        b.invalidate();
        b.render_raw(&mut fb, W);
    });
    (t.elapsed(), peak)
}

#[cfg(feature = "svg")]
#[test]
fn svg_frame_time_is_bounded() {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| {
            // Generous for a debug build on a CI runner: each band's SVG draws stop at 1 s
            // there (50 ms in release), so a frame of 19 bands stays well under a minute.
            let frame = std::time::Duration::from_secs(40);
            for (name, body) in time_bombs() {
                let mut b = svg_page(&[], body.as_bytes(), Config::default());
                let (time, peak) = timed_paint(&mut b);
                assert!(peak < 24 << 20, "{name}: {peak}");
                // Stroked segments weigh what their outlines hold: 62 MB before.
                if name == "bigpath" {
                    assert!(peak < 10 << 20, "{name}: {peak}");
                }
                assert!(time < frame, "{name}: {time:?}");
                // A second frame: what was over its limit is not walked again.
                let (again, _) = timed_paint(&mut b);
                assert!(again < frame, "{name}: {again:?}");
            }
            // 20 placements of a clip path of text: drawn once per band at most.
            let clip_text = format!(
                "{SVG_HEAD}<clipPath id='t'><text y='300' font-size='40'>{}</text></clipPath>{}</svg>",
                "MW".repeat(100),
                "<rect width='1000' height='600' clip-path='url(#t)'/>".repeat(3000)
            );
            let mut net = crate::fixture::FixtureNet::new();
            let html = format!("<body style='margin:0;line-height:0'>{}", "<img src='/a.svg' style='width:50px;height:30px'>".repeat(20));
            net.page("http://t/", 200, &[("content-type", "text/html")], html.as_bytes());
            net.page("http://t/a.svg", 200, &[], clip_text.as_bytes());
            let mut b = Browser::new(Config::default(), net);
            b.load("http://t/");
            for _ in 0..1000 {
                b.tick();
                if b.is_idle() {
                    break;
                }
            }
            for _ in 0..2 {
                let (time, peak) = timed_paint(&mut b);
                assert!(peak < 24 << 20, "clip text x20: {peak}");
                assert!(time < frame, "clip text x20: {time:?}");
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[cfg(feature = "svg")]
#[test]
fn gradient_copies_and_escaped_entities_stay_within_the_budget() {
    // 4,000 stops on 4,096 nodes: a copy each, 203 MB at load.
    let stops: String = (0..4000)
        .map(|i| {
            format!(
                "<stop offset='{}' stop-color='#{:06x}'/>",
                i as f64 / 4000.0,
                i * 9781 % 0xffffff
            )
        })
        .collect();
    let grad = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='1024' height='600'><defs><radialGradient id='rg'>{stops}</radialGradient><rect id='r' width='10' height='10' fill='url(#rg)'/><g id='g1'>{}</g></defs>{}</svg>",
        "<use xlink:href='#r'/>".repeat(64),
        "<use xlink:href='#g1'/>".repeat(64)
    );
    let (b, peak) = crate::testalloc::peak(|| svg_page(&[], grad.as_bytes(), Config::default()));
    assert_eq!(b.engine.image_counts(), (0, 1));
    assert!(peak < 24 << 20, "{peak}");
    // Entity bombs the strict DOCTYPE read must see through.
    let a0 = "AA".repeat(5000);
    let refs = |r: &str| r.repeat(100);
    let body = |inner: &str| {
        format!("<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'>{inner}</svg>")
    };
    let desc = body(&format!("<desc>{}</desc>", refs("&a1;")));
    for (name, file) in [
        (
            "amp38",
            format!(
                "<!DOCTYPE svg [<!ENTITY a0 \"{a0}\"><!ENTITY a1 \"{}\">]>{desc}",
                refs("&#38;a0;")
            ),
        ),
        (
            "amp26",
            format!(
                "<!DOCTYPE svg [<!ENTITY a0 \"{a0}\"><!ENTITY a1 \"{}\">]>{desc}",
                refs("&#x26;a0;")
            ),
        ),
        (
            "attr-amp",
            format!(
                "<!DOCTYPE svg [<!ENTITY a0 \"{a0}\"><!ENTITY a1 \"{}\">]>{}",
                refs("&#38;a0;"),
                body(&format!(
                    "<rect width='9' height='9' class='{}'/>",
                    refs("&a1;")
                ))
            ),
        ),
        (
            "bom",
            format!(
                "\u{feff}<!-- c --><?x y?><!DOCTYPE svg [<!ENTITY a0 \"{a0}\"><!ENTITY a1 \"{}\">]>{desc}",
                refs("&a0;")
            ),
        ),
        (
            "bracket",
            format!(
                "<!DOCTYPE svg [<!ENTITY a0 \"]>{a0}\"><!ENTITY a1 \"{}\">]>{desc}",
                refs("&a0;")
            ),
        ),
        (
            "cr",
            format!(
                "\r\n\r\n<!--x-->\r\n<!DOCTYPE svg [<!ENTITY a0 \"{a0}\"><!ENTITY a1 \"{}\">]>{desc}",
                refs("&a0;")
            ),
        ),
        (
            "quote",
            format!(
                "<!DOCTYPE svg [<!ENTITY a0 'A\"{a0}'><!ENTITY a1 \"{}\">]>{desc}",
                refs("&a0;")
            ),
        ),
        (
            "tab",
            format!(
                "<!DOCTYPE svg [<!ENTITY\ta0\t\"{a0}\"><!ENTITY\ta1\t\"{}\">]>{desc}",
                refs("&a0;")
            ),
        ),
    ] {
        let (b, peak) =
            crate::testalloc::peak(|| svg_page(&[], file.as_bytes(), Config::default()));
        assert_ne!(b.engine.image_counts().0, 1, "{name}");
        assert!(peak < 8 << 20, "{name}: {peak}");
    }
}

/// `<feImage>` renders into a scene of its own, outside the paint bound: refused, as a file,
/// inline, and inside SVG data.
#[cfg(feature = "svg")]
#[test]
fn svg_fe_image_is_refused() {
    let fe = "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><filter id='f'><feImage href='#r'/></filter><rect id='r' width='9' height='9'/><rect width='20' height='20' filter='url(#f)'/></svg>";
    let b = svg_page(&[], fe.as_bytes(), Config::default());
    assert_eq!(b.engine.image_counts(), (0, 1));
    let nested = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><image width='20' height='20' href='data:image/svg+xml;base64,{}'/></svg>",
        base64(fe.as_bytes())
    );
    let b = svg_page(&[], nested.as_bytes(), Config::default());
    assert_eq!(b.engine.image_counts(), (0, 1));
    let mut net = crate::fixture::FixtureNet::new();
    let html = format!("<body>{fe}");
    net.page(
        "http://t/",
        200,
        &[("content-type", "text/html")],
        html.as_bytes(),
    );
    let mut b = Browser::new(Config::default(), net);
    b.load("http://t/");
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    let doc = b.engine.doc_mut();
    let drawn = (doc.tree().iter())
        .filter_map(|(_, n)| n.element_data())
        .any(|e| e.svg_data().is_some());
    assert!(!drawn);
}

// PNG and GIF over the pixel cap or the ledger, shrunk while or after decoding (roadmap
// `eng-image-png-gif-scaled`).

use crate::{gif_scaled, png_scaled};

/// Opens a page showing `bytes`, written to a temporary file, as its only image.
fn open_bytes(bytes: &[u8], ext: &str, config: Config) -> Browser<FileNet> {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("eb-scaled-{}-{n}.{ext}", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let b = open_img_with(path.to_str().unwrap(), config);
    let _ = std::fs::remove_file(&path);
    b
}

/// A PNG of `pixels` (`channels` per pixel, 8 or 16 bits) through `png`'s encoder.
fn encode_png(w: u32, h: u32, color: png::ColorType, depth: png::BitDepth, data: &[u8]) -> Vec<u8> {
    encode_png_with(w, h, color, depth, data, |_| {})
}

fn encode_png_with(
    w: u32,
    h: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    data: &[u8],
    set: impl FnOnce(&mut png::Encoder<&mut Vec<u8>>),
) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(color);
        e.set_depth(depth);
        set(&mut e);
        let mut wr = e.write_header().unwrap();
        wr.write_image_data(data).unwrap();
    }
    out
}

/// Deterministic noise.
fn noise(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 24) as u8
        })
        .collect()
}

/// An RGB8 picture that compresses well: smooth bands, red left, blue right.
fn big_rgb(w: u32, h: u32) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let left = x < w / 2;
            let v = ((y / 16) % 32) as u8;
            rgb.extend(if left { [220, v, v] } else { [v, v, 220] });
        }
    }
    rgb
}

/// The alpha-weighted box filter, written plainly, of a full RGBA8 decode.
fn box_filter(rgba: &[u8], w: usize, h: usize, div: usize) -> Vec<u8> {
    let (ow, oh) = (w.div_ceil(div), h.div_ceil(div));
    let mut out = Vec::new();
    for oy in 0..oh {
        for ox in 0..ow {
            let (mut s, mut n) = ([0u64; 4], 0u64);
            for y in oy * div..((oy + 1) * div).min(h) {
                for x in ox * div..((ox + 1) * div).min(w) {
                    let p = &rgba[4 * (y * w + x)..4 * (y * w + x) + 4];
                    let a = u64::from(p[3]);
                    for c in 0..3 {
                        s[c] += u64::from(p[c]) * a;
                    }
                    s[3] += a;
                    n += 1;
                }
            }
            if s[3] == 0 {
                out.extend([0; 4]);
            } else {
                let c = |v: u64| ((v + s[3] / 2) / s[3]) as u8;
                out.extend([c(s[0]), c(s[1]), c(s[2]), ((s[3] + n / 2) / n) as u8]);
            }
        }
    }
    out
}

/// `image`'s full decode, as Blitz shows a PNG or GIF that fits.
fn image_rgba(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let i = image::load_from_memory(bytes).unwrap().into_rgba8();
    (i.width(), i.height(), i.into_raw())
}

#[test]
fn shrink_averages_cells_by_alpha() {
    use crate::shrink::Shrink;
    // 3 x 3 at 1/2: one full cell, two edge cells of two pixels, a corner of one.
    let px = |x: usize, y: usize| -> [u8; 4] {
        match (x, y) {
            // Top left cell: red, blue, a transparent green, and half-transparent white.
            (0, 0) => [200, 0, 10, 255],
            (1, 0) => [0, 0, 250, 255],
            (0, 1) => [0, 255, 0, 0],
            (1, 1) => [255, 255, 255, 127],
            (2, _) => [10, 20, 30, 255],
            (_, 2) => [90, 80, 70, 51],
            _ => unreachable!(),
        }
    };
    let mut s = Shrink::new(3, 3, 2).unwrap();
    for y in 0..3 {
        s.push(|x| px(x, y));
    }
    let (size, out) = s.finish().unwrap();
    assert_eq!(size, (2, 2));
    // Weights 255, 255, 0, 127 (sum 637): red (200*255 + 255*127) / 637, and so on; alpha
    // 637 / 4. The transparent green adds nothing.
    let r = (200 * 255 + 255 * 127 + 318) / 637;
    let g = (255 * 127 + 318) / 637;
    let b = (10 * 255 + 250 * 255 + 255 * 127 + 318) / 637;
    assert_eq!(out[..4], [r as u8, g as u8, b as u8, 159]);
    // The right edge: two opaque pixels; the bottom edge: two of alpha 51.
    assert_eq!(out[4..8], [10, 20, 30, 255]);
    assert_eq!(out[8..12], [90, 80, 70, 51]);
    // The corner is the right column's colour.
    assert_eq!(out[12..16], [10, 20, 30, 255]);
    // Too few rows is an error, not a short image.
    let mut s = Shrink::new(3, 3, 2).unwrap();
    s.push(|_| [0; 4]);
    assert!(s.finish().is_err());
}

#[test]
fn big_pngs_are_shown_scaled() {
    // 4000 x 3000 over the 1 MP cap: 1/4 (1000 x 750), the largest under the cap; 1/2 would
    // be wider than the 1024 px panel needs anyway. Before, a grey placeholder.
    let bytes = encode_png(
        4000,
        3000,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        &big_rgb(4000, 3000),
    );
    assert!(bytes.len() < 1 << 20);
    let mut b = open_bytes(&bytes, "png", Config::default());
    assert_eq!(img(&mut b).1, (1000, 750));
    assert_eq!(img(&mut b).2, (4000, 3000));
    assert_eq!(b.engine.image_counts(), (1, 0));
    // Laid out at its natural size and painted from the smaller pixels: red at the left,
    // blue past the middle (2000 px, off the 1024 px screen) is not on screen.
    let fb = frame(&mut b);
    assert!(is_red(rgb(fb[8 * W + 8])));
    assert!(is_red(rgb(fb[300 * W + 1000])));
}

#[test]
fn big_png_decode_holds_its_output_and_a_row_window() {
    let (w, h) = (4000, 3000);
    let bytes = encode_png(
        w,
        h,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        &big_rgb(w, h),
    );
    let header = png_scaled::header(&bytes).unwrap();
    let (rgba, peak) = crate::testalloc::peak(|| png_scaled::decode_scaled(&bytes, &header, 4));
    let ((ow, oh), rgba) = rgba.unwrap();
    assert_eq!((ow, oh), (1000, 750));
    let output = rgba.len();
    assert_eq!(output, 4 * 1000 * 750);
    // The output plus a window of rows: about 32 KB of rows and sums and the inflate buffer
    // (up to 384 KB at this width), against 48 MB for the whole image as RGBA.
    assert!(peak <= output + (512 << 10), "peak {peak}, output {output}");
    assert!(
        peak <= header.decode_peak(4),
        "{peak} over {}",
        header.decode_peak(4)
    );
    // `image`'s full decode, as Blitz would have needed: 7 B per source pixel.
    let (_, full) =
        crate::testalloc::peak(|| image::load_from_memory(&bytes).unwrap().into_rgba8());
    eprintln!(
        "4000 x 3000 PNG: scaled decode peak {peak} B (output {output}), full decode {full} B"
    );
    assert!(full >= 7 * (w * h) as usize);
    // The picture: red left, blue right, the bands averaged as a box filter does.
    let (_, _, full_rgba) = image_rgba(&bytes);
    assert_eq!(rgba, box_filter(&full_rgba, w as usize, h as usize, 4));
    assert!(is_red((rgba[0], rgba[1], rgba[2])));
    let right = 4 * 999;
    assert!(is_blue((rgba[right], rgba[right + 1], rgba[right + 2])));
}

/// Every PNG colour type and depth, with and without tRNS: (name, bytes).
fn png_kinds(w: u32, h: u32) -> Vec<(String, Vec<u8>)> {
    use png::{BitDepth as D, ColorType as C};
    let n = (w * h) as usize;
    let mut kinds = Vec::new();
    let row_bits = |bits: u32| (w * bits).div_ceil(8) as usize * h as usize;
    for (color, depths, samples) in [
        (
            C::Grayscale,
            &[D::One, D::Two, D::Four, D::Eight, D::Sixteen][..],
            1,
        ),
        (C::Rgb, &[D::Eight, D::Sixteen][..], 3),
        (C::Indexed, &[D::One, D::Two, D::Four, D::Eight][..], 1),
        (C::GrayscaleAlpha, &[D::Eight, D::Sixteen][..], 2),
        (C::Rgba, &[D::Eight, D::Sixteen][..], 4),
    ] {
        for &depth in depths {
            let bits = depth as u32 * samples;
            let data = noise(row_bits(bits), bits + color as u32);
            for trns in [false, true] {
                if trns && matches!(color, C::GrayscaleAlpha | C::Rgba) {
                    continue;
                }
                let name = format!("{color:?} {depth:?} trns {trns}");
                let bytes = encode_png_with(w, h, color, depth, &data, |e| {
                    if color == C::Indexed {
                        e.set_palette(noise(3 * 256, 7));
                    }
                    if trns {
                        // Palette: the first entries' alphas; grey and RGB: a key colour
                        // (the first pixel's, so it occurs).
                        let key = match (color, depth) {
                            (C::Indexed, _) => noise(5, 9),
                            (C::Grayscale, D::Sixteen) => data[..2].to_vec(),
                            (C::Grayscale, D::Eight) => vec![0, data[0]],
                            (C::Grayscale, _) => vec![0, 0],
                            (_, D::Sixteen) => data[..6].to_vec(),
                            _ => data[..3].iter().flat_map(|&v| [0, v]).collect(),
                        };
                        e.set_trns(key);
                    }
                });
                let _ = n;
                kinds.push((name, bytes));
            }
        }
    }
    kinds
}

#[test]
fn png_rows_convert_as_image_does() {
    // Against `image`'s decode (what Blitz shows at full size), pixel for pixel: grey, grey
    // and alpha, palette, tRNS, low depths and 16 bits; R and B never swapped. At 1/1 the
    // filter copies each pixel.
    for (name, bytes) in png_kinds(13, 7) {
        let h = png_scaled::header(&bytes).unwrap_or_else(|| panic!("{name}"));
        let ((w, ht), ours) = png_scaled::decode_scaled(&bytes, &h, 1).unwrap();
        let (iw, ih, theirs) = image_rgba(&bytes);
        assert_eq!((w, ht), (iw, ih), "{name}");
        for (i, (a, b)) in ours.chunks(4).zip(theirs.chunks(4)).enumerate() {
            assert!(a == b, "{name}: pixel {i}: {a:?}, image {b:?}");
        }
        // And shrunk: the box filter of image's pixels.
        let ((_, _), small) = png_scaled::decode_scaled(&bytes, &h, 4).unwrap();
        assert_eq!(small, box_filter(&theirs, 13, 7, 4), "{name}");
    }
}

#[test]
fn png_charges_cover_the_decode() {
    // At 1/1 against the production charge (the ledger's: the raster or the encoded bytes and
    // `image`'s decode), which leaves out only the decoder's transient window; smaller against
    // ours, window included. Every kind, at three sizes: rows of up to 72 KB at 9000 px.
    let kinds = (png_kinds(640, 480).into_iter())
        .chain(png_kinds(37, 23))
        .chain(png_kinds(9000, 24));
    for (name, bytes) in kinds {
        let h = png_scaled::header(&bytes).unwrap();
        let (_, full) = crate::testalloc::peak(|| image_rgba(&bytes));
        let charge = (8 * h.pixels() as usize).max(bytes.len() + h.decode_peak(1));
        let window = h.window() as usize;
        assert!(
            full <= charge + window,
            "{name}: {full} over the charge {charge} and the window {window}"
        );
        for div in [2, 4, 8] {
            let (r, peak) = crate::testalloc::peak(|| png_scaled::decode_scaled(&bytes, &h, div));
            r.unwrap();
            assert!(
                peak <= h.decode_peak(div),
                "{name} 1/{div}: {peak} over {}",
                h.decode_peak(div)
            );
        }
    }
}

#[test]
fn sixteen_bit_pngs_cost_more_than_8_bytes_a_pixel_at_full_size() {
    // `image` decodes a 16-bit RGBA PNG to 8 B per pixel and copies it to RGBA8 (4 more):
    // the flat 8 B per pixel under-charged it. Charged by depth from the header now.
    let (w, h) = (640u32, 480u32);
    // Bands, so it compresses under `image_bytes`; every 16-bit sample is its 8-bit one twice.
    let samples: Vec<u8> = (big_rgb(w, h).chunks(3))
        .flat_map(|p| [p[0], p[0], p[1], p[1], p[2], p[2], 200, 77])
        .collect();
    let bytes = encode_png(w, h, png::ColorType::Rgba, png::BitDepth::Sixteen, &samples);
    let px = (w * h) as usize;
    let (_, full) = crate::testalloc::peak(|| image_rgba(&bytes));
    assert!(full >= 12 * px, "{full}");
    let header = png_scaled::header(&bytes).unwrap();
    assert!(header.decode_peak(1) >= full);
    // The plan: in a room of 8 B per pixel and the encoded bytes, a full-size decode no longer
    // fits, so it is decoded at 1/2 by rows instead.
    use crate::engine::load::image_plan;
    let room = 8 * px + bytes.len() + (64 << 10);
    let (div, cost) = image_plan(&bytes, &Limits::default(), room, 1024).unwrap();
    assert_eq!(div, 2);
    assert!(cost <= room);
    // 8-bit RGBA stays at the raster's 8 B per pixel.
    let rgba8 = encode_png(
        w,
        h,
        png::ColorType::Rgba,
        png::BitDepth::Eight,
        &big_rgb(w, h * 4 / 3)[..px * 4],
    );
    assert_eq!(
        image_plan(&rgba8, &Limits::default(), 8 * px, 1024),
        Some((1, 8 * px))
    );
}

/// An Adam7 RGBA8 PNG of `rgba`, written by hand (`png`'s encoder does not interlace).
fn adam7_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    const PASSES: [(u32, u32, u32, u32); 7] = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    let mut raw = Vec::new();
    for (x0, y0, dx, dy) in PASSES {
        if x0 >= w || y0 >= h {
            continue;
        }
        for y in (y0..h).step_by(dy as usize) {
            raw.push(0);
            for x in (x0..w).step_by(dx as usize) {
                let i = 4 * (y * w + x) as usize;
                raw.extend_from_slice(&rgba[i..i + 4]);
            }
        }
    }
    let chunk = |out: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend(crc32(&body).to_be_bytes());
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 1]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(
        &mut out,
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6),
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

#[test]
fn interlaced_pngs_shrink_from_the_whole_frame() {
    // 1200 x 1000 RGBA (1.2 MP, over the cap), interlaced: shown at 1/2; the decode holds the
    // whole frame (4 B per pixel) and the charge covers it.
    let (w, h) = (1200u32, 1000u32);
    let mut rgba = Vec::new();
    for px in big_rgb(w, h).chunks(3) {
        rgba.extend([px[0], px[1], px[2], 255]);
    }
    let bytes = adam7_png(w, h, &rgba);
    let header = png_scaled::header(&bytes).unwrap();
    assert!(header.interlaced);
    let (r, peak) = crate::testalloc::peak(|| png_scaled::decode_scaled(&bytes, &header, 2));
    let (size, small) = r.unwrap();
    assert_eq!(size, (600, 500));
    assert!(peak >= 4 * (w * h) as usize, "{peak}");
    assert!(
        peak <= header.decode_peak(2),
        "{peak} over {}",
        header.decode_peak(2)
    );
    let (_, _, full) = image_rgba(&bytes);
    assert_eq!(full, rgba);
    assert_eq!(small, box_filter(&full, w as usize, h as usize, 2));
    let mut b = open_bytes(&bytes, "png", Config::default());
    assert_eq!(img(&mut b).1, (600, 500));
    let fb = frame(&mut b);
    assert!(is_red(rgb(fb[8 * W + 8])));
}

/// A GIF: a `sw` x `sh` screen, its first frame `frame` (left, top, width, height) of palette
/// indices from noise, transparent index 3, and a second frame that is never shown.
fn encode_gif(sw: u16, sh: u16, frame: [u16; 4], interlaced: bool) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let palette = noise(3 * 16, 5);
        let mut e = gif::Encoder::new(&mut out, sw, sh, &palette).unwrap();
        let n = usize::from(frame[2]) * usize::from(frame[3]);
        // Indices 0-15 in bands, so the picture compresses and shrinks visibly; 16 and up are
        // past the 16-entry palette.
        let mut indices: Vec<u8> = (0..n)
            .map(|i| ((i / usize::from(frame[2]) / 8 + i % usize::from(frame[2]) / 64) % 18) as u8)
            .collect();
        if interlaced {
            // Rows in the encoder's order: passes from 0 by 8, 4 by 8, 2 by 4, 1 by 2.
            let w = usize::from(frame[2]);
            let rows: Vec<usize> = [(0, 8), (4, 8), (2, 4), (1, 2)]
                .iter()
                .flat_map(|&(s, d)| (s..usize::from(frame[3])).step_by(d))
                .collect();
            indices = rows
                .iter()
                .flat_map(|&r| indices[r * w..(r + 1) * w].to_vec())
                .collect();
        }
        let first = gif::Frame {
            left: frame[0],
            top: frame[1],
            width: frame[2],
            height: frame[3],
            transparent: Some(3),
            interlaced,
            buffer: indices.into(),
            ..Default::default()
        };
        e.write_frame(&first).unwrap();
        let second = gif::Frame {
            width: sw,
            height: sh,
            buffer: vec![1; usize::from(sw) * usize::from(sh)].into(),
            ..Default::default()
        };
        e.write_frame(&second).unwrap();
    }
    out
}

#[test]
fn big_gifs_show_their_first_frame_scaled() {
    // A 1100 x 1000 screen (over the cap) with a smaller first frame at an offset: shown at 1/2,
    // the frame where `image` puts it, transparent around it and at index 3.
    for interlaced in [false, true] {
        let bytes = encode_gif(1100, 1000, [30, 17, 900, 800], interlaced);
        let header = gif_scaled::header(&bytes).unwrap();
        assert_eq!(header.frame, [30, 17, 900, 800]);
        let (r, peak) = crate::testalloc::peak(|| gif_scaled::decode_scaled(&bytes, &header, 2));
        let (size, small) = r.unwrap();
        assert_eq!(size, (550, 500));
        assert!(
            peak <= header.decode_peak(2),
            "{peak} over {}",
            header.decode_peak(2)
        );
        let (w, h, full) = image_rgba(&bytes);
        assert_eq!((w, h), (1100, 1000));
        assert_eq!(
            small,
            box_filter(&full, 1100, 1000, 2),
            "interlaced {interlaced}"
        );
        let (_, full_peak) = crate::testalloc::peak(|| image_rgba(&bytes));
        // `image` and the decoder's fixed parts (about 37 KB) are transient and not charged.
        let at_1 = header.decode_peak(1) + (64 << 10);
        assert!(full_peak <= at_1, "{full_peak} over {at_1}");
        let mut b = open_bytes(&bytes, "gif", Config::default());
        assert_eq!(img(&mut b).1, (550, 500), "interlaced {interlaced}");
        assert_eq!(img(&mut b).2, (1100, 1000));
    }
}

#[test]
fn gif_frames_larger_than_their_screen_are_charged() {
    // A 10 x 10 screen whose first frame is 3000 x 3000: `image` allocates the frame (36 MB as
    // RGBA) to place it, and main charged the screen's 100 pixels. The frame is charged now: at
    // full size its RGBA copy, smaller its 9 M indices, which decide the fit.
    use crate::engine::load::image_plan;
    let bytes = encode_gif(10, 10, [0, 0, 3000, 3000], false);
    let limits = Limits {
        image_bytes: 4 << 20,
        ..Limits::default()
    };
    let (div, cost) = image_plan(&bytes, &limits, usize::MAX, 1024).unwrap();
    assert_eq!(div, 1);
    assert!(cost >= 5 * 9_000_000, "{cost}");
    let (div, cost) = image_plan(&bytes, &limits, 9_500_000, 1024).unwrap();
    assert_eq!(div, 2);
    assert!((9_000_000..=9_500_000).contains(&cost), "{cost}");
    let (plan, peak) = crate::testalloc::peak(|| image_plan(&bytes, &limits, 9_000_000, 1024));
    assert_eq!(plan, None);
    assert!(peak < 1024, "{peak}");
    // At 1/2 the frame overhangs its screen: only the screen's part is shown, as `image` does.
    let header = gif_scaled::header(&bytes).unwrap();
    let (r, peak) = crate::testalloc::peak(|| gif_scaled::decode_scaled(&bytes, &header, 2));
    let (size, small) = r.unwrap();
    assert_eq!(size, (5, 5));
    assert!(
        peak <= header.decode_peak(2),
        "{peak} over {}",
        header.decode_peak(2)
    );
    let (w, h, full) = image_rgba(&bytes);
    assert_eq!((w, h), (10, 10));
    assert_eq!(small, box_filter(&full, 10, 10, 2));
}

#[test]
fn a_gif_with_an_empty_screen_takes_its_frame_s_extent() {
    // A logical screen of 0 x 0 (seen in the wild): browsers show the first frame, so the
    // screen becomes the frame's extent; `image` would give an empty picture, so it is decoded
    // in the core even at full size.
    let mut bytes = encode_gif(45, 37, [5, 7, 40, 30], false);
    let header = gif_scaled::header(&bytes).unwrap();
    bytes[6..10].fill(0);
    let empty = gif_scaled::header(&bytes).unwrap();
    assert!(empty.screen_from_frame);
    assert_eq!((empty.width, empty.height), (45, 37));
    let (_, rgba) = gif_scaled::decode_scaled(&bytes, &empty, 1).unwrap();
    let mut whole = bytes.clone();
    whole[6..10].copy_from_slice(&[45, 0, 37, 0]);
    let (_, _, theirs) = image_rgba(&whole);
    assert_eq!(rgba, theirs);
    assert!(!header.screen_from_frame);
    let mut b = open_bytes(&bytes, "gif", Config::default());
    assert_eq!(img(&mut b).1, (45, 37));
    assert_eq!(b.engine.image_counts(), (1, 0));
}

#[test]
fn an_empty_screen_gif_is_planned_as_the_core_decode_at_full_size() {
    // Decoded here at 1, so planned as ours (sums, per-column state, FIXED), not as Blitz's.
    let mut bytes = encode_gif(45, 37, [5, 7, 40, 30], false);
    bytes[6..10].fill(0);
    let header = gif_scaled::header(&bytes).unwrap();
    assert!(header.decoded_here(1));
    let (r, peak) = crate::testalloc::peak(|| gif_scaled::decode_scaled(&bytes, &header, 1));
    r.unwrap();
    assert!(
        peak <= header.decode_peak(1),
        "{peak} over {}",
        header.decode_peak(1)
    );
}

#[test]
fn truncated_images_are_errors_and_charge_nothing() {
    // A PNG cut short (plain and interlaced) and a GIF cut short, each over the pixel cap: the
    // decode fails, Blitz gets an error (no picture, not a partial one), and nothing stays on
    // the ledger.
    let mut rgba = Vec::new();
    for px in big_rgb(1200, 1000).chunks(3) {
        rgba.extend([px[0], px[1], px[2], 255]);
    }
    let plain = encode_png(
        1200,
        1000,
        png::ColorType::Rgba,
        png::BitDepth::Eight,
        &rgba,
    );
    let interlaced = adam7_png(1200, 1000, &rgba);
    let gif = encode_gif(1100, 1000, [30, 17, 900, 800], false);
    for (name, mut bytes, ext) in [
        ("png", plain, "png"),
        ("interlaced png", interlaced, "png"),
        ("gif", gif, "gif"),
    ] {
        bytes.truncate(bytes.len() / 2);
        let mut b = open_bytes(&bytes, ext, Config::default());
        let doc = b.engine.doc_mut();
        let (_, node) = (doc.tree().iter())
            .find(|(_, n)| n.data.is_element_with_tag_name(&LocalName::from("img")))
            .unwrap();
        let raster = node.element_data().unwrap().raster_image_data();
        assert!(raster.is_none(), "{name}: a picture from a cut file");
        assert_eq!(b.engine.image_bytes(), 0, "{name}");
        assert_eq!(b.engine.image_counts(), (0, 0), "{name}");
    }
    let h = |bytes: &[u8]| png_scaled::header(bytes).unwrap();
    let mut cut = adam7_png(1200, 1000, &rgba);
    cut.truncate(cut.len() / 2);
    assert!(png_scaled::decode_scaled(&cut, &h(&cut), 2).is_err());
}

#[test]
fn odd_sizes_shrink_at_one_eighth() {
    // Sizes no divisor splits, at 1/8: the partial cells at the right and bottom average their
    // real pixels, for an interlaced PNG and an offset GIF frame.
    let (w, h) = (1203u32, 1001u32);
    let rgba: Vec<u8> = noise((w * h * 4) as usize, 11);
    let bytes = adam7_png(w, h, &rgba);
    let header = png_scaled::header(&bytes).unwrap();
    let (size, small) = png_scaled::decode_scaled(&bytes, &header, 8).unwrap();
    assert_eq!(size, (151, 126));
    assert_eq!(small, box_filter(&rgba, w as usize, h as usize, 8));
    let gif = encode_gif(1103, 1001, [13, 9, 1000, 900], true);
    let header = gif_scaled::header(&gif).unwrap();
    let (size, small) = gif_scaled::decode_scaled(&gif, &header, 8).unwrap();
    assert_eq!(size, (138, 126));
    let (_, _, full) = image_rgba(&gif);
    assert_eq!(small, box_filter(&full, 1103, 1001, 8));
}

/// A PNG with `chunks` (type, payload) before its image data.
fn png_with_chunks(w: u32, h: u32, chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        let mut wr = e.write_header().unwrap();
        for (kind, data) in chunks {
            wr.write_chunk(png::chunk::ChunkType(**kind), data).unwrap();
        }
        wr.write_image_data(&big_rgb(w, h)).unwrap();
    }
    out
}

#[test]
fn png_exif_is_charged() {
    // `png` buffers and clones an eXIf before the image data (it cannot skip one): three times
    // its size is charged, at every scale, and the decode stays within the charge. Too little
    // room for that: the placeholder, as for any cost.
    use crate::engine::load::image_plan;
    let exif = noise(300 << 10, 5);
    let bytes = png_with_chunks(1200, 1000, &[(b"eXIf", exif)]);
    let header = png_scaled::header(&bytes).unwrap();
    assert_eq!(header.exif, 300 << 10);
    for div in [2, 4] {
        let (r, peak) = crate::testalloc::peak(|| png_scaled::decode_scaled(&bytes, &header, div));
        r.unwrap();
        let charge = header.decode_peak(div);
        assert!(peak <= charge, "1/{div}: {peak} over {charge}");
        assert!(charge >= 900 << 10);
    }
    let (div, cost) = image_plan(&bytes, &Limits::default(), 9 << 20, 1024).unwrap();
    assert_eq!(div, 2);
    assert_eq!(
        image_plan(&bytes, &Limits::default(), cost - 1, 1024)
            .unwrap()
            .0,
        4
    );
}

#[test]
fn pngs_with_large_icc_profiles_or_text_are_shown() {
    // A 300 KB ICC profile (compressed) and a text chunk: `image` would keep both, inflating the
    // profile to an unknown size, so the core decodes such a PNG even at full size, skipping
    // them. Shown whole when it fits, shrunk when it does not; the pixels are `image`'s.
    let icc = |n: usize| {
        let mut data = b"profile\0\0".to_vec();
        data.extend(miniz_oxide::deflate::compress_to_vec_zlib(&noise(n, 3), 6));
        data
    };
    let chunks = [
        (b"iCCP", icc(300 << 10)),
        (b"tEXt", b"Comment\0a picture".to_vec()),
    ];
    let small = png_with_chunks(64, 48, &chunks);
    assert!(png_scaled::header(&small).unwrap().side_chunks);
    let mut b = open_bytes(&small, "png", Config::default());
    assert_eq!(img(&mut b).1, (64, 48));
    assert_eq!(b.engine.image_counts(), (1, 0));
    let h = png_scaled::header(&small).unwrap();
    let (_, ours) = png_scaled::decode_scaled(&small, &h, 1).unwrap();
    assert_eq!(ours, image_rgba(&small).2);
    let big = png_with_chunks(1200, 1000, &chunks);
    let mut b = open_bytes(&big, "png", Config::default());
    assert_eq!(img(&mut b).1, (600, 500));
    assert_eq!(b.engine.image_counts(), (1, 0));
}

#[test]
fn png_header_bombs_are_refused_before_allocation() {
    use crate::engine::load::image_plan;
    let ihdr = |w: u32, h: u32, depth: u8, color: u8| {
        let mut data = Vec::new();
        data.extend(w.to_be_bytes());
        data.extend(h.to_be_bytes());
        data.extend([depth, color, 0, 0, 0]);
        let mut body = b"IHDR".to_vec();
        body.extend(&data);
        let mut out = b"\x89PNG\r\n\x1a\n\0\0\0\x0d".to_vec();
        out.extend(&body);
        out.extend(crc32(&body).to_be_bytes());
        // A tiny IDAT.
        out.extend([0, 0, 0, 2]);
        out.extend(b"IDAT\x78\x9c");
        out.extend(crc32(b"IDAT\x78\x9c").to_be_bytes());
        out
    };
    let limits = Limits::default();
    // 100 000 x 100 000 RGBA16: 80 GB decoded. Too big even at 1/8.
    let bomb = ihdr(100_000, 100_000, 16, 6);
    let (plan, peak) = crate::testalloc::peak(|| image_plan(&bomb, &limits, usize::MAX, 1024));
    assert_eq!(plan, None);
    assert!(peak < 1024, "{peak}");
    // The largest the spec allows, every kind: the charge saturates, never overflows (a debug
    // build panics on overflow), and the cut's reserve takes it too.
    let max = (1 << 31) - 1;
    for (depth, color) in [(16, 6), (8, 2), (1, 0), (8, 3)] {
        let bomb = ihdr(max, max, depth, color);
        assert_eq!(image_plan(&bomb, &limits, usize::MAX, 1024), None);
        assert!(crate::engine::load::image_cost(&bomb, &limits).is_some());
    }
    // 8 000 000 x 1 RGBA16: at 1/8 the output fits the pixel cap, but its 64 MB rows do not
    // fit the room.
    let wide = ihdr(8_000_000, 1, 16, 6);
    assert_eq!(image_plan(&wide, &limits, 9 << 20, 1024), None);
    // Impossible fields: depth 16 palette, colour type 5, width 0.
    for bad in [ihdr(8, 8, 16, 3), ihdr(8, 8, 8, 5), ihdr(0, 8, 8, 2)] {
        assert_eq!(png_scaled::header(&bad), None);
        assert_eq!(image_plan(&bad, &limits, usize::MAX, 1024), None);
    }
    // The 16 Mi source pixel cap (ADR 0031) holds for PNG as for JPEG and WebP: it bounds the
    // decode's time whatever the scale.
    assert!(image_plan(&ihdr(4096, 4096, 1, 0), &limits, usize::MAX, 1024).is_some());
    assert_eq!(
        image_plan(&ihdr(4097, 4096, 1, 0), &limits, usize::MAX, 1024),
        None
    );
    // In range but truncated: shown as a placeholder or an error, never a panic.
    let lie = ihdr(3000, 3000, 8, 2);
    let (div, _) = image_plan(&lie, &limits, 9 << 20, 1024).unwrap();
    assert_eq!(div, 4);
    let h = png_scaled::header(&lie).unwrap();
    assert!(png_scaled::decode_scaled(&lie, &h, div).is_err());
    let b = open_bytes(&lie, "png", Config::default());
    assert!(b.is_idle());
    assert_eq!(b.engine.image_bytes(), 0);
    assert_eq!(b.engine.image_counts(), (0, 0));
}

// Decode peaks only while decoding (docs/m1/streaming-and-images.md): the ledger keeps the
// held raster, 8 B per output pixel, once the decode returns.

/// A page of `<img>`s, one per file, with `heap` for the page.
fn open_imgs(files: &[&[u8]], ext: &str, heap: usize) -> Browser<FileNet> {
    let mut config = Config::default();
    config.limits.page_heap = heap;
    open_imgs_on(files, ext, config, FileNet::default())
}

/// As `open_imgs`, with a config and a net of the test's.
fn open_imgs_on<N: crate::net::Net>(
    files: &[&[u8]],
    ext: &str,
    config: Config,
    net: N,
) -> Browser<N> {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir();
    let mut html = String::from("<body style='margin:0'>");
    let mut paths = Vec::new();
    for (i, bytes) in files.iter().enumerate() {
        let path = dir.join(format!("eb-peak-{}-{n}-{i}.{ext}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let url = url::Url::from_file_path(&path).unwrap();
        html += &format!("<img style='display:block' src='{url}'>");
        paths.push(path);
    }
    let page = dir.join(format!("eb-peak-{}-{n}.html", std::process::id()));
    std::fs::write(&page, html).unwrap();
    let mut b = Browser::new(config, net);
    b.load(url::Url::from_file_path(&page).unwrap().as_str());
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    let _ = std::fs::remove_file(&page);
    paths.iter().for_each(|p| _ = std::fs::remove_file(p));
    assert!(b.is_idle(), "page did not settle");
    b
}

/// Each `<img>`'s picture size, in document order.
fn img_sizes<N: crate::net::Net>(b: &mut Browser<N>) -> Vec<(u32, u32)> {
    let doc = b.engine.doc_mut();
    (doc.tree().iter())
        .filter(|(_, n)| n.data.is_element_with_tag_name(&LocalName::from("img")))
        .map(|(_, n)| {
            let image = n.element_data().unwrap().raster_image_data().unwrap();
            (image.width, image.height)
        })
        .collect()
}

/// An 8-bit grey noise PNG: its encoded bytes (1 B per pixel) are under its raster at 1/2.
pub(crate) fn grey_noise_png(w: u32, h: u32) -> Vec<u8> {
    encode_png(
        w,
        h,
        png::ColorType::Grayscale,
        png::BitDepth::Eight,
        &noise((w * h) as usize, 5),
    )
}

/// The ledger of a page of `files` less its images: what the room is measured from.
fn page_base(files: &[&[u8]], ext: &str) -> usize {
    let b = open_imgs(files, ext, 64 << 20);
    b.engine.ledger() - b.engine.image_bytes()
}

#[test]
fn a_scaled_png_keeps_only_its_raster_on_the_ledger() {
    use crate::engine::load::image_figures;
    let bytes = grey_noise_png(800, 600);
    let limits = Limits::default();
    let (peak, held) = image_figures(&bytes, &limits, 2).unwrap();
    assert_eq!(held, 8 * 400 * 300);
    assert!(peak > held, "{peak}");
    // Room for the decode at 1/2 and not whole.
    let base = page_base(&[&bytes], "png");
    let mut b = open_imgs(&[&bytes], "png", base + peak);
    assert_eq!(img_sizes(&mut b), [(400, 300)]);
    assert_eq!(b.engine.image_bytes(), held);
    assert_eq!(b.engine.ledger(), base + held);
}

#[test]
fn a_jpeg_over_8_bytes_a_pixel_keeps_8_bytes_a_pixel() {
    // No chroma subsampling, progressive: the coefficients peak over the raster.
    let mut b = open_img("jpeg/split-444-progressive.jpg");
    assert_eq!(img(&mut b).1, (64, 32));
    assert_eq!(b.engine.image_bytes(), 8 * 64 * 32);
}

#[test]
fn a_later_decode_fits_its_peak_against_the_room_then() {
    use crate::engine::load::image_figures;
    let bytes = grey_noise_png(800, 600);
    let (peak, held) = image_figures(&bytes, &Limits::default(), 2).unwrap();
    let files: [&[u8]; 2] = [&bytes, &bytes];
    let base = page_base(&files, "png");
    assert!(held >= bytes.len(), "the other body must not matter here");
    // A's raster plus B's peak fit: both at 1/2. Before, A kept its peak and B shrank.
    let mut b = open_imgs(&files, "png", base + held + peak);
    assert_eq!(img_sizes(&mut b), [(400, 300), (400, 300)]);
    assert_eq!(b.engine.image_bytes(), 2 * held);
    assert_eq!(b.engine.image_counts(), (2, 0));
    // One byte less: B's peak does not fit beside A, and B shrinks.
    let mut b = open_imgs(&files, "png", base + held + peak - 1);
    assert_eq!(img_sizes(&mut b), [(400, 300), (200, 150)]);
}

#[test]
fn the_reserve_for_held_images_is_their_rasters_and_the_largest_excess() {
    use crate::engine::load::held_reserve;
    assert_eq!(held_reserve([]), 0);
    // Sequential decodes: 4 + 5 + 7 kept, and the worst peak over its raster is 20 - 5.
    assert_eq!(held_reserve([(10, 4), (20, 5), (7, 7)]), 16 + 15);
    // A cost of usize::MAX saturates.
    assert_eq!(held_reserve([(usize::MAX, 0), (9, 9)]), usize::MAX);
}

// Held images share the room (`plan_batch`, docs/m1/streaming-and-images.md, "Fair share").

/// Rooms that straddle every cost of `bytes`, for sweeps.
fn edge_rooms(bytes: &[u8], limits: &Limits) -> Vec<usize> {
    use crate::engine::load::image_figures;
    let mut rooms = vec![0, usize::MAX];
    for div in [1, 2, 4, 8] {
        if let Some((peak, _)) = image_figures(bytes, limits, div) {
            rooms.extend([peak.saturating_sub(1), peak, peak + 1]);
        }
    }
    rooms
}

#[test]
fn a_single_held_image_is_planned_as_alone() {
    use crate::engine::load::{image_plan, plan_batch};
    let limits = Limits::default();
    let png = |w, h| {
        encode_png(
            w,
            h,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            &big_rgb(w, h),
        )
    };
    let fixtures = [
        std::fs::read(file("jpeg/split.jpg")).unwrap(),
        png(2000, 1000),
        grey_noise_png(40, 30),
        grey_noise_png(800, 600),
        webp_file("photo-lossy.webp"),
        webp_file("split-lossless.webp"),
    ];
    for bytes in &fixtures {
        for width in [8, 800, 1024] {
            for room in edge_rooms(bytes, &limits) {
                assert_eq!(
                    divs(plan_batch(&[bytes], &limits, room, width)),
                    [image_plan(bytes, &limits, room, width).map(|p| p.0)],
                    "room {room}, panel {width}"
                );
            }
        }
    }
}

/// The divisors of a batch plan.
pub(crate) fn divs(plan: Vec<(Option<u32>, usize)>) -> Vec<Option<u32>> {
    plan.into_iter().map(|p| p.0).collect()
}

/// Whether `divs` fit `room` for `bodies`, written plainly: each shown image's peak, with the
/// rasters before it and every later body, within the room.
fn batch_fits(bodies: &[&[u8]], divs: &[Option<u32>], room: usize) -> bool {
    use crate::engine::load::image_figures;
    let limits = Limits::default();
    let mut held = 0;
    for (k, div) in divs.iter().enumerate() {
        let Some(div) = div else { continue };
        let (peak, raster) = image_figures(bodies[k], &limits, *div).unwrap();
        let later: usize = bodies[k + 1..].iter().map(|b| b.len()).sum();
        if held + peak + later > room {
            return false;
        }
        held += raster;
    }
    true
}

#[test]
fn a_batch_plan_always_fits_the_room_with_the_waiting_bodies() {
    use crate::engine::load::plan_batch;
    let limits = Limits::default();
    let a = grey_noise_png(800, 600);
    let b = grey_noise_png(300, 200);
    let c = std::fs::read(file("jpeg/split.jpg")).unwrap();
    let bodies: [&[u8]; 3] = [&a, &b, &c];
    let mut shown = std::collections::BTreeSet::new();
    for body in bodies {
        for room in edge_rooms(body, &limits) {
            // The other bodies shift each edge by their sizes.
            for extra in [0, b.len(), a.len() + b.len() + c.len()] {
                let room = room.saturating_add(extra);
                let divs = divs(plan_batch(&bodies, &limits, room, 1024));
                assert!(batch_fits(&bodies, &divs, room), "room {room}: {divs:?}");
                shown.insert(divs.iter().flatten().count());
            }
        }
    }
    // The sweep covers rooms for none, some and all of them.
    assert!(shown.contains(&0) && shown.contains(&3), "{shown:?}");
}

#[test]
fn equal_held_images_share_the_room_level_by_level() {
    use crate::engine::load::plan_batch;
    let limits = Limits::default();
    // Small bodies (they compress): the bodies still waiting barely bear on the plan.
    let a = encode_png(
        800,
        600,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        &big_rgb(800, 600),
    );
    let bodies: [&[u8]; 3] = [&a, &a, &a];
    let mut uneven = false;
    for room in (0..60).map(|i| i * 150_000) {
        let divs = divs(plan_batch(&bodies, &limits, room, 1024));
        assert_eq!(
            divs,
            crate::image_tests::divs(plan_batch(&bodies, &limits, room, 1024)),
            "deterministic"
        );
        // Shared level by level: shown, equal images are at most one scale apart (a later one
        // may be the sharper: fewer bodies wait behind its decode).
        let sharp: Vec<u32> = divs.iter().flatten().copied().collect();
        let (lo, hi) = (sharp.iter().min(), sharp.iter().max());
        assert!(
            sharp.len() < 3 || hi.unwrap() / lo.unwrap() <= 2,
            "{room}: {divs:?}"
        );
        uneven |= sharp.len() == 3 && lo != hi;
    }
    assert!(uneven, "no room split the images");
}

#[test]
fn a_hero_and_small_images_all_show() {
    use crate::engine::load::image_figures;
    let limits = Limits::default();
    let hero = encode_png(
        1000,
        1000,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        &big_rgb(1000, 1000),
    );
    let small = grey_noise_png(200, 150);
    let mut files: Vec<&[u8]> = vec![&hero];
    files.extend([&small[..]; 5]);
    let base = page_base(&files, "png");
    // Room for the hero whole and the small bodies, not for their rasters beside it.
    let (peak, _) = image_figures(&hero, &limits, 1).unwrap();
    let mut b = open_imgs(&files, "png", base + peak + 5 * small.len());
    assert_eq!(b.engine.image_counts(), (6, 0));
    let sizes = img_sizes(&mut b);
    assert!(sizes[0].0 < 1000, "{sizes:?}");
    assert_eq!(sizes[1..], [(200, 150); 5]);
}

/// A `FileNet` that reports `held` bytes of bodies it holds (`Net::held_bytes`).
struct HoldingNet(FileNet, usize);

impl crate::net::Net for HoldingNet {
    fn fetch(&mut self, request: crate::net::Request) -> crate::net::ReqId {
        self.0.fetch(request)
    }

    fn poll(&mut self) -> Option<(crate::net::ReqId, Result<crate::net::Response, NetError>)> {
        self.0.poll()
    }

    fn held_bytes(&self) -> usize {
        self.1
    }
}

#[test]
fn a_decode_room_leaves_out_the_bodies_the_net_holds() {
    use crate::engine::load::image_figures;
    let png = grey_noise_png(800, 600);
    let (peak, _) = image_figures(&png, &Limits::default(), 2).unwrap();
    let held = 300_000;
    let open = |heap: usize| {
        let mut config = Config::default();
        config.limits.page_heap = heap;
        // The net's figure is sampled with the board's reading on.
        config.heap = Some(crate::scenario_tests::model::hooks());
        let mut b = open_imgs_on(&[&png], "png", config, HoldingNet(FileNet::default(), held));
        img_sizes(&mut b)
    };
    let base = page_base(&[&png], "png");
    // Room for the peak at 1/2 only if the net's bodies are left out of it: 1/4.
    assert_eq!(open(base + peak + held - 1), [(200, 150)]);
    assert_eq!(open(base + peak + held), [(400, 300)]);
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_room_leaves_out_the_bodies_the_net_holds() {
    let svg = icon();
    let counts = |heap: usize, held: usize| {
        let mut config = Config::default();
        config.limits.page_heap = heap;
        // The net's figure is sampled with the board's reading on.
        config.heap = Some(crate::scenario_tests::model::hooks());
        let b = open_imgs_on(&[&svg], "svg", config, HoldingNet(FileNet::default(), held));
        b.engine.image_counts()
    };
    // The least heap that takes the SVG with nothing held.
    let (mut lo, mut hi) = (0, 64 << 20);
    assert_eq!(counts(hi, 0), (1, 0));
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if counts(mid, 0) == (1, 0) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let held = 300_000;
    assert_eq!(counts(hi + held - 1, held), (0, 1));
    assert_eq!(counts(hi + held, held), (1, 0));
}

#[test]
fn real_decode_peaks_stay_within_their_planned_peak_and_room() {
    use crate::engine::load::DECODES;
    let read = |name: &str| std::fs::read(file(name)).unwrap();
    let files: Vec<Vec<u8>> = vec![
        read("jpeg/split.jpg"),
        read("jpeg/split-progressive.jpg"),
        read("jpeg/split-444-progressive.jpg"),
        read("jpeg/grey.jpg"),
        read("jpeg/photo-progressive.jpg"),
        webp_file("split-lossy.webp"),
        webp_file("split-lossless.webp"),
        webp_file("split-alpha-lossy.webp"),
        webp_file("animated.webp"),
        webp_file("large-lossy.webp"),
        grey_noise_png(800, 600),
        encode_png(
            2000,
            1500,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            &big_rgb(2000, 1500),
        ),
        encode_png(
            64,
            32,
            png::ColorType::Rgba,
            png::BitDepth::Eight,
            &noise(64 * 32 * 4, 3),
        ),
        encode_gif(300, 200, [0, 0, 300, 200], false),
        encode_gif(300, 200, [20, 10, 100, 80], true),
        // 16-bit RGBA at full size: the 16-bit buffer and the RGBA8 copy at once.
        encode_png(
            200,
            150,
            png::ColorType::Rgba,
            png::BitDepth::Sixteen,
            &noise(200 * 150 * 8, 11),
        ),
        // Adam7 interlaced: Blitz's whole decode at full size, the whole frame when shrunk.
        adam7_png(400, 300, &noise(400 * 300 * 4, 12)),
        // With iCCP: decoded by us even at full size.
        png_with_chunks(
            320,
            200,
            &[(
                b"iCCP",
                [
                    b"icc\0\0".to_vec(),
                    miniz_oxide::deflate::compress_to_vec_zlib(&noise(8 << 10, 13), 6),
                ]
                .concat(),
            )],
        ),
        // Wide GIFs: the decoder's 8 B per frame column.
        encode_gif(3000, 40, [0, 0, 3000, 40], false),
        encode_gif(2400, 60, [100, 0, 2000, 60], true),
        // A 300 x 250 RGB PNG as `bigpage` has: Blitz's whole decode.
        encode_png(
            300,
            250,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            &noise(300 * 250 * 3, 7),
        ),
    ];
    let refs: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let base = page_base(&refs, "img");
    // Room enough for most at full size, then tight enough that most shrink.
    // The last forces the GIFs to shrink (their decoder's fixed part was 16 KB, short by 4 KB).
    for heap in [
        64 << 20,
        base + (6 << 20),
        base + (2 << 20),
        base + (200 << 10),
    ] {
        DECODES.with(|d| d.borrow_mut().clear());
        let b = open_imgs(&refs, "img", heap);
        let decodes = DECODES.with(|d| d.borrow().clone());
        assert!(!decodes.is_empty(), "{heap}");
        let over: Vec<_> = (decodes.iter())
            .filter(|d| d.actual > d.peak || d.peak > d.room)
            .collect();
        assert!(
            over.is_empty(),
            "{heap}: real peaks over the planned: {over:#?}"
        );
        drop(b);
    }
}

#[test]
fn jpeg_and_webp_outputs_that_cannot_be_allocated_are_errors() {
    let jpg = std::fs::read(file("jpeg/split.jpg")).unwrap();
    let h = jpeg::header(&jpg).unwrap();
    let rgba = 4 * h.width as usize * h.height as usize;
    // The expansion's exact reserve fails: an error, no abort.
    crate::testalloc::fail_sizes(rgba, 0, 1);
    let r = jpeg::decode_scaled(&jpg, &h, 1);
    crate::testalloc::fail_sizes(0, 0, 0);
    assert!(r.is_err(), "{:?}", r.map(|r| r.0));
    let bytes = webp_file("split-lossless.webp");
    let h = webp::header_within(&bytes, u64::MAX).unwrap();
    crate::testalloc::fail_sizes(4 * h.pixels() as usize, 0, 1);
    let r = webp_rgba(&bytes, &h, 1);
    crate::testalloc::fail_sizes(0, 0, 0);
    assert!(r.is_err());
}
