//! The pages `heap-cap` generates beside the corpus: shapes at the edges of the ledger
//! (docs/m1/heap.md, "Stress run"), written under `target/`, not committed. Each starts with
//! the text field the keyboard run taps.

use std::path::PathBuf;

/// The field the keyboard run taps (`heap_cap::KB_FIELD`), at a fixed place.
const KB_INPUT: &str =
    "<input id=kbfield style='position:absolute;left:40px;top:20px;width:300px;height:40px'>";

/// A generated page of 50 k nodes in 0.5 MB, over `Limits::dom_nodes`: the ledger cuts it short
/// (roadmap `eng-defect-parse-before-node-limit`). Two nodes per block, so it is the lightest
/// per node and the heaviest per charged byte of the generated pages. Written under `target/`,
/// not committed.
pub(crate) fn oversized_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-oversized.html");
    let mut html = format!("<!doctype html><title>oversized</title>{KB_INPUT}");
    for i in 0..25_000 {
        html.push_str(&format!("<p>paragraph {i}</p>"));
    }
    std::fs::write(&path, html).expect("write the oversized page");
    path
}

/// A text page of about 36 k nodes and 1.8 MB, heavy per node (three sentences with bold,
/// italic and a link per paragraph): without the page cut it ran out of the heap (roadmap
/// `eng-defect-nodes-over-heap-abort`). Close to `Limits::document_bytes`, so the navigation
/// row also shows the new document's bytes arriving while the old page was still alive
/// (roadmap `eng-nav-heap-overhead`).
pub(crate) fn truncated_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-truncated.html");
    let mut html = String::from("<!doctype html><title>truncated</title><body>");
    html.push_str(KB_INPUT);
    for i in 0..4000 {
        html.push_str(&format!(
            "<p>Paragraph {i} of a long article. The quick brown fox jumps over the lazy dog,              and then it <b>runs back</b> across the field while the farmer waves.              Another sentence follows, with some <i>emphasis</i> and a <a href=\"#p{i}\">link</a>.              A last sentence ends the paragraph, long enough to wrap onto several lines of text              at this width, as the paragraphs of an encyclopedia article do.</p>"
        ));
    }
    std::fs::write(&path, html).expect("write the truncated page");
    path
}

/// A text page of about 3 MB, over the P4's `document_bytes` (2 MB) and far over the S3's: the
/// download is cut at the limit and the page shows the first part with the note
/// (docs/m1/streaming-and-images.md, slice A1). Written under `target/`, not committed.
pub(crate) fn bigdoc_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-bigdoc.html");
    let mut html = String::from("<!doctype html><title>bigdoc</title><body>");
    html.push_str(KB_INPUT);
    let mut i = 0;
    while html.len() < 3 << 20 {
        html.push_str(&format!(
            "<p>Paragraph {i} of a very long article. The quick brown fox jumps over the lazy dog, and then it <b>runs back</b> across the field while the farmer waves. Another sentence follows, with some <i>emphasis</i> and a <a href=\"#p{i}\">link</a>.</p>"
        ));
        i += 1;
    }
    std::fs::write(&path, html).expect("write the big document page");
    path
}

/// 1.5 MB of log lines in one `<pre>`: a single text node, whose layout costs far more per
/// byte than many small ones.
pub(crate) fn long_pre_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-pre.html");
    let mut html = format!("<!doctype html><title>pre</title>{KB_INPUT}<pre>");
    for i in 0..30_000 {
        html.push_str(&format!(
            "{i:06} INFO worker-{} request handled in {} ms
",
            i % 16,
            i % 97
        ));
    }
    html.push_str("</pre>");
    std::fs::write(&path, html).expect("write the pre page");
    path
}

/// 400 paragraphs of 4 KB of plain prose: text in mid-sized blocks costs about 40 B per byte,
/// twice what the fit without such pages charged (docs/m1/truncate.md, "Refit").
pub(crate) fn prose_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-prose.html");
    let line =
        "The quick brown fox jumps over the lazy dog while the farmer waves from the field. ";
    let para: String = line.chars().cycle().take(4096).collect();
    let mut html = format!("<!doctype html><title>prose</title><body>{KB_INPUT}");
    for _ in 0..400 {
        html.push_str(&format!("<p>{para}</p>"));
    }
    std::fs::write(&path, html).expect("write the prose page");
    path
}

/// 30 000 links laid out as grid items: inline elements given boxes by CSS, the tightest
/// shape of the fit per node.
pub(crate) fn grid_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-grid.html");
    let mut html = format!(
        "<!doctype html><title>grid</title>\
         <style>body{{display:grid;grid-template-columns:repeat(8,1fr)}}</style><body>{KB_INPUT}"
    );
    for i in 0..30_000 {
        html.push_str(&format!("<a href='#{i}'>link {i}</a>"));
    }
    std::fs::write(&path, html).expect("write the grid page");
    path
}

/// Shapes that set the weights of the styled bound (docs/m1/truncate.md, "Style, then cut"),
/// each large enough to be cut: `::before`/`::after` boxes, inline custom elements in one text
/// layout, a dense table, and visible rows after hidden ones.
pub(crate) fn styled_pages() -> Vec<PathBuf> {
    let line =
        "The quick brown fox jumps over the lazy dog while the farmer waves from the field. ";
    let pages = [
        (
            "heap-cap-pseudo",
            "<style>p::before{content:'> '}p::after{content:' <'}</style>".to_owned()
                + &(0..6000)
                    .map(|i| format!("<p>row {i}</p>"))
                    .collect::<String>(),
        ),
        (
            "heap-cap-inline",
            (0..12_000)
                .map(|i| format!("<x-row>row {i}</x-row>"))
                .collect(),
        ),
        (
            "heap-cap-cells",
            "<table>".to_owned()
                + &"<tr><td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x".repeat(1500),
        ),
        (
            "heap-cap-hidden",
            "<style>.h{display:none}</style>".to_owned()
                + &(0..3000)
                    .map(|i| format!("<div class=h><p title='hidden {i}'>{line}<b>x</b></p></div>"))
                    .collect::<String>()
                + &(0..3000)
                    .map(|i| format!("<p>Visible {i}: {line}</p>"))
                    .collect::<String>(),
        ),
    ];
    pages
        .into_iter()
        .map(|(name, body)| {
            let path = PathBuf::from(format!("target/{name}.html"));
            let html = format!("<!doctype html><title>{name}</title>{KB_INPUT}{body}");
            std::fs::write(&path, html).expect("write a styled page");
            path
        })
        .collect()
}

/// A synthetic photo of `w` x `h`: smooth colour fields plus a little noise, so the JPEG is a
/// few hundred KB, as a real photo of that size is. Deterministic; no third-party image.
fn photo_pixels(w: u32, h: u32, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761) | 1;
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for y in 0..h {
        for x in 0..w {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let noise = (state & 15) as f32;
            let (fx, fy, s) = (x as f32 / w as f32, y as f32 / h as f32, seed as f32);
            for (k, phase) in [0.0f32, 2.1, 4.2].into_iter().enumerate() {
                let v =
                    128.0 + 90.0 * ((fx * (3.0 + s) + fy * (2.0 + k as f32) + phase).sin()) + noise;
                rgb.push(v.clamp(0.0, 255.0) as u8);
            }
        }
    }
    rgb
}

/// A photo page, the shape of an APOD page (docs/m1/streaming-and-images.md): one large
/// picture near the pixel cap, two PNGs, and a strip of 640 x 360 JPEGs. The images cost 8 B
/// per pixel at the raster peak, so the ledger must charge that and turn what does not fit into
/// placeholders (roadmap `eng-defect-image-undercharge`). At 4 B per pixel the page peaked
/// above the 12 MB cap. Images and page are written under `target/`, not committed.
pub(crate) fn photo_page() -> PathBuf {
    use image::ImageEncoder;
    let dir = PathBuf::from("target/heap-cap-photo");
    std::fs::create_dir_all(&dir).expect("photo dir");
    let jpeg = |name: &str, w: u32, h: u32, seed: u32| {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
            .write_image(
                &photo_pixels(w, h, seed),
                w,
                h,
                image::ExtendedColorType::Rgb8,
            )
            .expect("encode jpeg");
        assert!(out.len() < 1 << 20, "{name} is over the image byte cap");
        std::fs::write(dir.join(name), out).expect("write jpeg");
    };
    let png = |name: &str, w: u32, h: u32, seed: u32| {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                &photo_pixels(w, h, seed),
                w,
                h,
                image::ExtendedColorType::Rgb8,
            )
            .expect("encode png");
        assert!(out.len() < 1 << 20, "{name} is over the image byte cap");
        std::fs::write(dir.join(name), out).expect("write png");
    };
    jpeg("hero.jpg", 1000, 1000, 1);
    png("diagram-a.png", 800, 500, 2);
    png("diagram-b.png", 800, 500, 3);
    let mut html = format!(
        "<!doctype html><title>photo</title><body>{KB_INPUT}<h1>Photo</h1>\
         <img src='heap-cap-photo/hero.jpg'><p>The picture of the day.</p>\
         <img src='heap-cap-photo/diagram-a.png'><img src='heap-cap-photo/diagram-b.png'>"
    );
    for i in 0..14 {
        jpeg(&format!("t{i}.jpg"), 640, 360, 10 + i);
        html.push_str(&format!(
            "<p><img src='heap-cap-photo/t{i}.jpg'> Archive {i}</p>"
        ));
    }
    let path = PathBuf::from("target/heap-cap-photo.html");
    std::fs::write(&path, html).expect("write the photo page");
    path
}

/// Pictures between paragraphs, cut short: 40 JPEGs of 640 x 360 (1.8 MB each at 8 B per
/// pixel), each before 4 KB of text. Images compete with text near the budget, where the
/// measured check's credit for what the estimate over-charges matters (ADR 0030, amendment
/// 2026-12-28): a change to the image charge must not cut such a page earlier.
pub(crate) fn photo_prose_page() -> PathBuf {
    use image::ImageEncoder;
    let dir = PathBuf::from("target/heap-cap-photo-prose");
    std::fs::create_dir_all(&dir).expect("photo dir");
    let line =
        "The quick brown fox jumps over the lazy dog while the farmer waves from the field. ";
    let para: String = line.chars().cycle().take(4096).collect();
    let mut html = format!("<!doctype html><title>photo prose</title><body>{KB_INPUT}");
    for i in 0..40 {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
            .write_image(
                &photo_pixels(640, 360, 100 + i),
                640,
                360,
                image::ExtendedColorType::Rgb8,
            )
            .expect("encode jpeg");
        std::fs::write(dir.join(format!("p{i}.jpg")), out).expect("write jpeg");
        html.push_str(&format!(
            "<p><img src='heap-cap-photo-prose/p{i}.jpg'></p><p>{para}</p>"
        ));
    }
    let path = PathBuf::from("target/heap-cap-photo-prose.html");
    std::fs::write(&path, html).expect("write the photo prose page");
    path
}

/// A page of big photos, over the pixel cap and the ledger before scaled decoding
/// (docs/m1/streaming-and-images.md, B1b): a 1280 x 853 progressive JPEG (1.09 MP, just over the
/// P4's 1 MP; a fixture Pillow made once, since `image`'s encoder is baseline only) and a
/// generated 2400 x 1600 baseline one. Before, both are grey; after, both are shown. The
/// progressive one comes first: each image takes the largest scale that fits what the earlier
/// ones left, and the baseline one at 1/2 (0.96 MP, 7.7 MB) would leave no room for the other.
/// Written under `target/`.
pub(crate) fn photo_big_page() -> PathBuf {
    use image::ImageEncoder;
    let dir = PathBuf::from("target/heap-cap-photo-big");
    std::fs::create_dir_all(&dir).expect("photo dir");
    let (w, h) = (2400, 1600);
    let mut baseline = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut baseline, 60)
        .write_image(&photo_pixels(w, h, 4), w, h, image::ExtendedColorType::Rgb8)
        .expect("encode jpeg");
    assert!(
        baseline.len() < 1 << 20,
        "wide.jpg is over the image byte cap"
    );
    std::fs::write(dir.join("wide.jpg"), baseline).expect("write jpeg");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testpages/jpeg/photo-progressive.jpg"
        ),
        dir.join("steady.jpg"),
    )
    .expect("copy the progressive photo");
    let html = format!(
        "<!doctype html><title>photo</title><body>{KB_INPUT}<h1>Big photos</h1>         <img src='heap-cap-photo-big/steady.jpg'><p>The picture of the day.</p>         <img src='heap-cap-photo-big/wide.jpg'><p>Another picture.</p>"
    );
    let path = PathBuf::from("target/heap-cap-photo-big.html");
    std::fs::write(&path, html).expect("write the photo page");
    path
}

/// A WebP page, the shape of a news front page (roadmap `eng-webp-images`): a lossy hero at the
/// P4's pixel cap, two lossless pictures with alpha, a strip of 640 x 360 lossy pictures, and the
/// committed lossy-with-alpha badge and animation (testpages/webp). A lossy WebP the ledger has
/// no room for is decoded scaled (ADR 0031); the others are placeholders. Written by `image-webp`'s
/// encoder under `target/`, not committed.
pub(crate) fn webp_page() -> PathBuf {
    let dir = PathBuf::from("target/heap-cap-webp");
    std::fs::create_dir_all(&dir).expect("webp dir");
    let webp = |name: &str, w: u32, h: u32, seed: u32, lossy: bool| {
        let rgb = photo_pixels(w, h, seed);
        let (pixels, color) = if lossy {
            (rgb, image_webp::ColorType::Rgb8)
        } else {
            // A disc on a transparent ground.
            let rgba = rgb
                .chunks(3)
                .enumerate()
                .flat_map(|(i, p)| {
                    let (x, y) = (
                        (i as u32 % w) as f32 / w as f32,
                        (i as u32 / w) as f32 / h as f32,
                    );
                    let inside = (x - 0.5).powi(2) + (y - 0.5).powi(2) < 0.2;
                    [p[0], p[1], p[2], if inside { 255 } else { 0 }]
                })
                .collect();
            (rgba, image_webp::ColorType::Rgba8)
        };
        let mut out = Vec::new();
        let mut encoder = image_webp::WebPEncoder::new(&mut out);
        // `EncoderParams` is non-exhaustive.
        let mut params = image_webp::EncoderParams::default();
        params.use_lossy = lossy;
        params.lossy_quality = 75;
        encoder.set_params(params);
        encoder.encode(&pixels, w, h, color).expect("encode webp");
        assert!(out.len() < 1 << 20, "{name} is over the image byte cap");
        std::fs::write(dir.join(name), out).expect("write webp");
    };
    webp("hero.webp", 1000, 1000, 1, true);
    webp("diagram-a.webp", 800, 500, 2, false);
    webp("diagram-b.webp", 800, 500, 3, false);
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testpages/webp/");
    for name in [
        "badge-alpha.webp",
        "animated-green.webp",
        "crafted/hang32.webp",
        "crafted/partition-16mb.webp",
    ] {
        let to = dir.join(name.trim_start_matches("crafted/"));
        std::fs::copy(format!("{fixtures}{name}"), to).expect("copy a fixture");
    }
    std::fs::write(dir.join("groups.webp"), huffman_groups_webp(65_536)).expect("write webp");
    let mut html = format!(
        "<!doctype html><title>webp</title><body>{KB_INPUT}<h1>News</h1>         <img src='heap-cap-webp/hero.webp'><p>The main story.</p>         <img src='heap-cap-webp/diagram-a.webp'><img src='heap-cap-webp/diagram-b.webp'>         <img src='heap-cap-webp/badge-alpha.webp'><img src='heap-cap-webp/animated-green.webp'>\
         <img src='heap-cap-webp/hang32.webp'><img src='heap-cap-webp/partition-16mb.webp'>\
         <img src='heap-cap-webp/groups.webp'>"
    );
    for i in 0..14 {
        webp(&format!("t{i}.webp"), 640, 360, 10 + i, true);
        html.push_str(&format!(
            "<p><img src='heap-cap-webp/t{i}.webp'> Story {i}</p>"
        ));
    }
    let path = PathBuf::from("target/heap-cap-webp.html");
    std::fs::write(&path, html).expect("write the webp page");
    path
}

/// A 1 x 1 lossless WebP whose entropy image names group `groups - 1`, so the decoder reads
/// `groups` groups of five single-symbol codes (27 MB on the host for 65 536; review of PR
/// 159). Its charge must cover them, on wasm32 too.
fn huffman_groups_webp(groups: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut n = 0usize;
    let mut put = |v: u32, bits: u32| {
        for i in 0..bits {
            if n.is_multiple_of(8) {
                bytes.push(0u8);
            }
            *bytes.last_mut().expect("a byte") |= (((v >> i) & 1) as u8) << (n % 8);
            n += 1;
        }
    };
    let single = |put: &mut dyn FnMut(u32, u32), sym: u32| {
        put(1, 1);
        put(0, 1);
        put(1, 1);
        put(sym, 8);
    };
    put(0x2f, 8);
    put(0, 28);
    put(0, 4);
    put(0, 2);
    put(1, 1);
    put(7, 3);
    put(0, 1);
    for s in [(groups - 1) & 0xff, (groups - 1) >> 8, 0, 0, 0] {
        single(&mut put, s);
    }
    for _ in 0..groups * 5 {
        single(&mut put, 0);
    }
    let mut chunk = b"VP8L".to_vec();
    chunk.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    chunk.extend_from_slice(&bytes);
    if bytes.len() % 2 == 1 {
        chunk.push(0);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(4 + chunk.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend(chunk);
    out
}
