//! Responsive images that scripts set up: lazy loaders that copy `data-srcset` into `srcset`,
//! set `src` and `srcset` as properties, or build a `<picture>`. The core chooses (the Blitz
//! fork's `responsive.rs`); these check that the script's changes reach it.

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config};

use super::{HostOptions, QuickJsHost};

const PAGE: &str = "http://t/";

/// The image URLs a page with `body` asks for, at a 1024 px wide viewport.
fn requested(body: &str) -> Vec<String> {
    let mut net = FixtureNet::new();
    let html = format!("<body style='margin:0'>{body}");
    net.page(PAGE, 200, &[("content-type", "text/html")], html.as_bytes());
    let mut b =
        Browser::new(Config::default(), net).with_scripts(QuickJsHost::new(HostOptions::default()));
    b.set_logger(|_| {});
    b.set_clock(0.0);
    b.load(PAGE);
    for _ in 0..60 {
        b.tick();
    }
    b.net()
        .requests
        .iter()
        .filter(|r| r.url != PAGE)
        .map(|r| r.url.trim_start_matches(PAGE).to_owned())
        .collect()
}

const WIDTHS: &str = "w320.jpg 320w, w640.jpg 640w, w1024.jpg 1024w";

#[test]
fn a_lazy_loader_copies_data_srcset() {
    let urls = requested(&format!(
        "<img class=lazy src='blank.gif' data-srcset='{WIDTHS}' sizes='300px'>\
         <script>for (const i of document.querySelectorAll('img.lazy'))\
           i.setAttribute('srcset', i.getAttribute('data-srcset'));</script>"
    ));
    assert_eq!(urls, ["blank.gif", "w320.jpg"]);
}

#[test]
fn properties_set_src_srcset_and_sizes() {
    let urls = requested(&format!(
        "<script>const i = document.createElement('img');\
           i.sizes = '600px'; i.srcset = '{WIDTHS}'; i.src = 'w320.jpg';\
           document.body.appendChild(i);\
           const j = document.createElement('img'); j.src = 'plain.png';\
           document.body.appendChild(j);\
           console.log(i.srcset === '{WIDTHS}', i.sizes);</script>"
    ));
    assert_eq!(urls, ["w640.jpg", "plain.png"]);
}

#[test]
fn a_script_built_picture_picks_its_source() {
    let urls = requested(
        "<script>const p = document.createElement('picture');\
           const a = document.createElement('source'); a.type = 'image/avif'; a.srcset = 'x.avif';\
           const s = document.createElement('source'); s.media = '(min-width: 800px)';\
           s.srcset = 'wide.jpg';\
           const i = document.createElement('img'); i.src = 'narrow.jpg';\
           p.appendChild(a); p.appendChild(s); p.appendChild(i); document.body.appendChild(p);</script>",
    );
    assert_eq!(urls, ["wide.jpg"]);
}

/// The image URLs requested and the console lines of a page with `body`.
fn run(body: &str) -> (Vec<String>, Vec<String>) {
    let mut net = FixtureNet::new();
    let html = format!("<body style='margin:0'>{body}");
    net.page(PAGE, 200, &[("content-type", "text/html")], html.as_bytes());
    let mut b = Browser::new(Config::default(), net)
        .with_scripts(QuickJsHost::new(HostOptions::default()));
    let lines = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let l = lines.clone();
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    b.set_clock(0.0);
    b.load(PAGE);
    for _ in 0..60 {
        b.tick();
    }
    let urls = (b.net().requests.iter())
        .filter(|r| r.url != PAGE)
        .map(|r| r.url.trim_start_matches(PAGE).to_owned())
        .collect();
    let lines = lines.borrow().clone();
    (urls, lines)
}

#[test]
fn src_is_absolute_and_current_src_is_the_choice() {
    let (_, lines) = run(&format!(
        "<img id=a src='a.png'><img id=b srcset='{WIDTHS}' sizes='600px' src='w320.jpg'>\
         <img id=c><script>for (const id of ['a', 'b', 'c']) {{\
           const i = document.getElementById(id);\
           console.log(id + ' ' + i.src + ' ' + i.currentSrc); }}</script>"
    ));
    for want in [
        "a http://t/a.png http://t/a.png",
        "b http://t/w320.jpg http://t/w640.jpg",
        "c  ",
    ] {
        assert!(lines.iter().any(|l| l == want), "{want}: {lines:?}");
    }
}
