//! JPEGs decoded in the core and handed to Blitz as pixels (ADR 0014), and the fork's natural
//! size: pixels smaller than the image keep its layout and paint scaled up.

use std::path::Path;

use blitz_dom::LocalName;

use crate::jpeg;
use crate::*;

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
    // Below the raster's 8 B per pixel: RGB and its RGBA expansion.
    assert_eq!(h.decode_peak(1), 7 * 64 * 32);
    let h = jpeg::header(&read("jpeg/split-progressive.jpg")).unwrap();
    assert!(h.progressive);
    assert_eq!(h.decode_peak(1), 48 * 192 + 3 * 64 * 32);
    // No chroma subsampling: every coefficient of three full planes, over 8 B per pixel.
    let h = jpeg::header(&read("jpeg/split-444-progressive.jpg")).unwrap();
    assert_eq!(h.blocks, 96);
    assert_eq!(h.decode_peak(1), 96 * 192 + 3 * 64 * 32);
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

#[cfg(feature = "svg")]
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
    // A `<use>` cycle: usvg leaves it out.
    let cycle = "<g id='a'><use href='#b'/></g><g id='b'><use xlink:href='#a'/></g>";
    let b = svg_page(&[], &svg(cycle), Config::default());
    assert_eq!(b.engine.image_counts(), (1, 0));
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
        let (b, peak) = crate::testalloc::peak(|| svg_page(&[], &body, Config::default()));
        assert_eq!(b.engine.image_counts(), (0, 1), "{name}");
        assert_eq!(b.engine.image_bytes(), 0, "{name}");
        assert!(peak < 16 << 20, "{name}: {peak}");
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
