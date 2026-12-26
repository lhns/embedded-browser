//! Responsive images (`srcset`, `sizes`, `<picture>`; the Blitz fork's `responsive.rs`) through
//! the engine, and what the HTTP cache keeps of them: each candidate is its own entry, and
//! only the bytes as received are stored, never decoded or scaled pixels.

use std::collections::HashMap;
use std::path::Path;

use blitz_dom::LocalName;

use crate::fixture::FixtureNet;
use crate::*;

/// A store that keeps every write, to check what was written.
#[derive(Default)]
struct RecStore {
    map: HashMap<String, Vec<u8>>,
    puts: Vec<(String, Vec<u8>)>,
}

impl BlobStore for RecStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        self.map.get(key).cloned()
    }

    fn put(&mut self, key: &str, value: &[u8], _class: Class) -> Put {
        self.puts.push((key.to_owned(), value.to_vec()));
        self.map.insert(key.to_owned(), value.to_vec());
        Put::Stored
    }

    fn remove(&mut self, key: &str) {
        self.map.remove(key);
    }
}

const PAGE: &str = "http://t/p.html";
const FRESH: [(&str, &str); 1] = [("cache-control", "max-age=3600")];

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(w, h, image::Rgba([10, 200, 30, 255]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// A fixture serving `html` at `PAGE` and `images` (path, bytes) under `http://t/`.
fn net(html: &str, images: &[(&str, Vec<u8>)]) -> FixtureNet {
    let mut n = FixtureNet::new();
    let page_headers = [("content-type", "text/html"), FRESH[0]];
    n.page(PAGE, 200, &page_headers, html.as_bytes());
    for (path, bytes) in images {
        n.page(&format!("http://t/{path}"), 200, &FRESH, bytes);
    }
    n
}

fn config(ratio: f32) -> Config {
    Config {
        device_pixel_ratio: ratio,
        ..Config::default()
    }
}

fn settle<S: BlobStore>(b: &mut Browser<FixtureNet, S>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn open<S: BlobStore>(config: Config, net: FixtureNet, store: S) -> Browser<FixtureNet, S> {
    let mut b = Browser::with_store(config, net, store);
    b.load(PAGE);
    settle(&mut b);
    b
}

/// The image requests made, as paths under `http://t/`.
fn requested<S: BlobStore>(b: &Browser<FixtureNet, S>) -> Vec<String> {
    b.net()
        .requests
        .iter()
        .filter(|r| r.url != PAGE)
        .map(|r| r.url.trim_start_matches("http://t/").to_owned())
        .collect()
}

/// Each `<img>`'s laid-out width and its pixels' width, in document order.
fn imgs<S: BlobStore>(b: &mut Browser<FixtureNet, S>) -> Vec<(f32, Option<u32>)> {
    let doc = b.engine.doc_mut();
    doc.tree()
        .iter()
        .filter(|(_, n)| n.data.is_element_with_tag_name(&LocalName::from("img")))
        .map(|(_, n)| {
            let px = n
                .element_data()
                .unwrap()
                .raster_image_data()
                .map(|r| r.width);
            (n.final_layout().size.width, px)
        })
        .collect()
}

const X_SET: &str = "<body style='margin:0'><img style='display:block' \
                     src='http://t/s.png' srcset='http://t/b.png 2x'>";

#[test]
fn the_pixel_ratio_picks_the_candidate_and_the_box_stays() {
    let images = [("s.png", png(20, 10)), ("b.png", png(40, 20))];
    let mut b = open(config(1.0), net(X_SET, &images), NoStore);
    assert_eq!(requested(&b), ["s.png"]);
    assert_eq!(imgs(&mut b), [(20.0, Some(20))]);
    // At 2x the larger file, laid out at the same 20 CSS px.
    let mut b = open(config(2.0), net(X_SET, &images), NoStore);
    assert_eq!(requested(&b), ["b.png"]);
    assert_eq!(imgs(&mut b), [(20.0, Some(40))]);
}

#[test]
fn widths_sizes_and_sources_choose_on_the_panel() {
    // 1024 px panel: 50vw is 512 px, so 640w; the AVIF source is skipped (not decoded here),
    // the narrow-screen source does not match, the PNG source does.
    let html = "<body style='margin:0'>\
        <img id=a srcset='http://t/w320.png 320w, http://t/w640.png 640w, http://t/w1024.png 1024w' \
             sizes='(min-width: 768px) 50vw, 100vw' src='http://t/w320.png'>\
        <picture><source type='image/avif' srcset='http://t/x.avif'>\
          <source media='(max-width: 600px)' srcset='http://t/narrow.png'>\
          <source type='image/png' srcset='http://t/p1.png 1x, http://t/p2.png 2x'>\
          <img src='http://t/fallback.png'></picture>";
    let images = [("w640.png", png(64, 32)), ("p1.png", png(30, 30))];
    let mut b = open(config(1.0), net(html, &images), NoStore);
    assert_eq!(requested(&b), ["w640.png", "p1.png"]);
    // 640w at 512 px is density 1.25: the 64 px file lays out 51.2 px wide (rounded to 51).
    assert_eq!(imgs(&mut b), [(51.0, Some(64)), (30.0, Some(30))]);
}

#[test]
fn a_smaller_candidate_after_a_larger_one_is_its_own_entry() {
    let images = [("s.png", png(20, 10)), ("b.png", png(40, 20))];
    // The 2x file is cached first...
    let mut b = open(config(2.0), net(X_SET, &images), RecStore::default());
    assert_eq!(requested(&b), ["b.png"]);
    let store = std::mem::take(b.store_mut());
    // ...then at 1x the page (fresh, from the store) asks for the 1x file: from the network,
    // not the 2x copy under another name.
    let mut b = open(config(1.0), net(X_SET, &images), store);
    assert_eq!(requested(&b), ["s.png"]);
    assert_eq!(imgs(&mut b), [(20.0, Some(20))]);
    // And at 2x again the 2x copy is served from the store, the right one.
    let store = std::mem::take(b.store_mut());
    let mut b = open(config(2.0), net(X_SET, &images), store);
    assert_eq!(requested(&b), Vec::<String>::new());
    assert_eq!(imgs(&mut b), [(20.0, Some(40))]);
}

#[test]
fn no_decoded_pixels_are_stored() {
    // A JPEG over the pixel cap (decoded at 1/2), a PNG Blitz decodes, a PNG over the cap
    // (decoded at 1/2 by rows), a srcset candidate at 2x and the same page again at 1x: every blob written is an entry's header or, byte for
    // byte, a body the network served. Decoded or scaled pixels never reach the store.
    let photo = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testpages/jpeg/photo-progressive.jpg"),
    )
    .unwrap();
    let html = "<body><img src='http://t/photo.jpg'><img src='http://t/s.png' \
                srcset='http://t/b.png 2x'><img src='http://t/flat.png'>\
                <img src='http://t/big.png'>";
    let images = [
        ("photo.jpg", photo),
        ("big.png", png(1200, 1000)),
        ("s.png", png(20, 10)),
        ("b.png", png(40, 20)),
        ("flat.png", png(8, 8)),
    ];
    let served: Vec<Vec<u8>> = std::iter::once(html.as_bytes().to_vec())
        .chain(images.iter().map(|(_, b)| b.clone()))
        .collect();
    let mut b = open(config(2.0), net(html, &images), RecStore::default());
    let store = std::mem::take(b.store_mut());
    let mut b = open(config(1.0), net(html, &images), store);
    // The 1280 px photo is shown at 1/2 (over the 1 MP cap): a reduced decode ran.
    let shown: Vec<Option<u32>> = imgs(&mut b).iter().map(|i| i.1).collect();
    assert_eq!(shown, [Some(640), Some(20), Some(8), Some(600)]);
    let store = std::mem::take(b.store_mut());
    let bodies: Vec<&Vec<u8>> = store
        .puts
        .iter()
        .filter(|(k, _)| k.ends_with(".b"))
        .map(|(_, v)| v)
        .collect();
    assert_eq!(bodies.len(), 6, "the page and five images");
    for (key, value) in &store.puts {
        let is_head = key.ends_with(".h") && value.starts_with(b"EBC");
        assert!(
            is_head || served.contains(value),
            "{key}: {} bytes that the network never served",
            value.len()
        );
    }
}

#[test]
fn a_cached_image_is_reduced_for_each_load() {
    // A PNG over the pixel cap is cached as served, then shown from the store under a tighter
    // cap: decoded again from the bytes, at the scale that load needs, never another load's
    // pixels. Only the encoded body is ever written.
    let big = png(1200, 1000);
    let html = "<body><img src='http://t/big.png'>";
    let images = [("big.png", big.clone())];
    let mut b = open(config(1.0), net(html, &images), RecStore::default());
    assert_eq!(requested(&b), ["big.png"]);
    assert_eq!(imgs(&mut b)[0].1, Some(600));
    let store = std::mem::take(b.store_mut());
    let mut tight = config(1.0);
    tight.limits.image_pixels = 100_000;
    let mut b = open(tight, net(html, &images), store);
    assert_eq!(requested(&b), Vec::<String>::new(), "served from the store");
    assert_eq!(imgs(&mut b)[0].1, Some(300));
    let store = std::mem::take(b.store_mut());
    let mut b = open(config(1.0), net(html, &images), store);
    assert_eq!(imgs(&mut b)[0].1, Some(600));
    let store = std::mem::take(b.store_mut());
    for (key, value) in store.puts.iter().filter(|(k, _)| k.ends_with(".b")) {
        assert!(
            value == &big || value == html.as_bytes(),
            "{key}: not a served body"
        );
    }
}

#[test]
fn a_redirected_image_is_shown() {
    let html = "<body style='margin:0'><img style='display:block' src='http://t/old.png'>";
    let mut n = net(html, &[("new.png", png(12, 6))]);
    n.page(
        "http://t/old.png",
        302,
        &[("location", "http://t/new.png")],
        b"",
    );
    let mut b = open(config(1.0), n, NoStore);
    assert_eq!(requested(&b), ["old.png", "new.png"]);
    assert_eq!(imgs(&mut b), [(12.0, Some(12))]);
}
