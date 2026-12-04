//! `measure shadow-heap [page]`: what a component-heavy page costs once loaded and settled
//! (docs/js/j2-design.md section 20): the allocator's live bytes (without the strip cache),
//! the JS heap by QuickJS's own count, and the node count. Run it from a build with
//! `--features js-web-components` (the shim) and from one with `--features js-shadow-dom` (the
//! engine) to compare; the page is `testpages/shadow-components.html`.

use std::path::PathBuf;

use embedded_browser::{Browser, Config, FileNet, ScriptHost};

use crate::alloc::{self, Cat};

const MB: f64 = 1024.0 * 1024.0;

pub fn run(args: &[String]) {
    let page = args.first().filter(|a| !a.starts_with("--")).map_or_else(
        || PathBuf::from("testpages/shadow-components.html"),
        PathBuf::from,
    );
    let config = Config::default();
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let mut fb = vec![0u16; w * h];
    let url = crate::heap_cap::url_of(&page.to_string_lossy());
    let base = alloc::snapshot();
    let host = embedded_browser_js::QuickJsHost::new(embedded_browser_js::HostOptions::new(
        &config.limits,
    ));
    let lines = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let l = lines.clone();
    let r = alloc::in_phase(Cat::Dom, || {
        let mut b = Browser::new(config, FileNet::default()).with_scripts(host);
        b.set_logger(move |line| l.borrow_mut().push(line.message));
        b.load(&url);
        for _ in 0..2000 {
            b.tick();
            if b.is_idle() {
                break;
            }
        }
        b.render_raw(&mut fb, w);
        b.host_mut().gc();
        let meter = b.host().meter().map_or(0, |m| m.used());
        let js = b.host().heap_bytes().unwrap_or(0);
        let nodes = b.page_counts().map_or(0, |c| c.nodes);
        let shadow = b.page_counts().map_or(0, |c| c.shadow);
        #[cfg(any(feature = "js-shadow-dom", feature = "ha-fit-shadow-dom"))]
        println!("{:?}", b.shadow_counts().unwrap_or_default());
        (js, meter, nodes, shadow, alloc::snapshot())
    });
    let (js, meter, nodes, shadow, snap) = r;
    let live =
        snap.total - base.total - (snap.live[Cat::Strip as usize] - base.live[Cat::Strip as usize]);
    println!(
        "mode={} nodes={nodes} node_bytes={} shadow_state={shadow} allocator_live={live} \
         js_heap={js} js_meter={meter} engine_and_dom_approx={} log={:?}",
        if cfg!(any(
            feature = "js-shadow-dom",
            feature = "ha-fit-shadow-dom"
        )) {
            "engine"
        } else {
            "shim"
        },
        std::mem::size_of::<blitz_dom::Node>(),
        live - js as isize,
        lines.borrow().last(),
    );
    println!(
        "| {} | {nodes} | {:.2} | {:.2} | {:.2} |",
        if cfg!(any(
            feature = "js-shadow-dom",
            feature = "ha-fit-shadow-dom"
        )) {
            "engine"
        } else {
            "shim"
        },
        live as f64 / MB,
        js as f64 / MB,
        (live - js as isize) as f64 / MB,
    );
}
