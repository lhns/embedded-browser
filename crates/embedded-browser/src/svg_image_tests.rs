//! Image tests for SVG (feature `svg`): files and inline icons, shown and
//! charged, and the bombs that must stay within their budget. The decode tests are in
//! `image_tests.rs`.

use blitz_dom::LocalName;

use crate::image_tests::{
    H, HoldingNet, W, crc32, file, frame, open_img, open_img_with, open_imgs_on, rgb,
};
use crate::*;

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
