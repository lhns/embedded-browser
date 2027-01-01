//! `page-gap <page.html | js corpus dir> [--page-heap-mb 9] [--ms 20000]`: what the page budget
//! charges against what the page allocates. The engine's fixed part (an empty page in the same
//! browser) is measured first and taken off; the strip cache is not in either. Prints the
//! ledger's terms at their largest total and at the allocator's engine peak.

use std::path::Path;

use embedded_browser::instrument::LedgerTerms;
use embedded_browser::{Browser, Config, NoStore, ScriptHost};
use embedded_browser_js::replay::Replayer;
use embedded_browser_js::{HostOptions, QuickJsHost};

use crate::alloc::{self, Cat};
use crate::opt;

const MB: f64 = 1024.0 * 1024.0;
const SITE: &str = "http://page.local";

fn mb(v: isize) -> String {
    format!("{:.3}", v as f64 / MB)
}

fn terms(t: &LedgerTerms) -> String {
    let m = |v: usize| mb(v as isize);
    format!(
        "total={} rules={} images={} laid={} charge={} css_reserve={} js_reserve={} note={} \
         js_used={} slack={} crossing2={}",
        m(t.total()),
        m(t.rules),
        m(t.images),
        m(t.laid),
        m(t.charge),
        m(t.css_reserve),
        m(t.js_reserve),
        m(t.note),
        m(t.js_used),
        m(t.slack),
        m(t.crossing2),
    )
}

pub fn run(args: &[String]) {
    let path = Path::new(args.first().expect("page or corpus dir"));
    let heap_mb: f64 = opt(args, "--page-heap-mb").map_or(9.0, |v| v.parse().expect("mb"));
    let ms: f64 = opt(args, "--ms").map_or(20_000.0, |v| v.parse().expect("ms"));
    let (mut net, url) = if path.is_dir() {
        let fixtures = std::fs::read_to_string(path.join("fixtures.json")).expect("fixtures");
        let mut net = Replayer::new(&fixtures);
        let url = net.url.clone();
        serve_dir(&mut net, path, &url, "index.html");
        // Third-party scripts the corpus pages load as `../../fetched/<name>/` (Tasmota's and
        // ESPHome's, fetched by tools/js-spike/fetch_corpus.py, not committed), as the J2 bench
        // has them.
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let fetched = path.join("../../fetched").join(&name);
        if fetched.is_dir() {
            let root = url.rsplit_once('/').map_or(url.as_str(), |(r, _)| r);
            serve_dir(&mut net, &fetched, &format!("{root}/fetched/{name}/"), "");
        }
        (net, url)
    } else {
        let mut net = Replayer::default();
        let dir = path.parent().expect("dir");
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        serve_dir(&mut net, dir, &format!("{SITE}/"), &name);
        (net, format!("{SITE}/{name}"))
    };
    let empty = format!("{SITE}/__empty.html");
    net.serve(
        &empty,
        "text/html",
        b"<!doctype html><title>e</title><body></body>",
    );
    let mut config = Config::default();
    config.limits.page_heap = (heap_mb * MB) as usize;
    // Time budgets count wall time, which under wasm and a loaded host varies: far out of
    // reach, so that a shape is measured whole (this measures memory, not time).
    config.limits.js_tick_ms = u32::MAX / 2;
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let mut fb = vec![0u16; w * h];
    let mut options = HostOptions::new(&config.limits);
    (options.load_ms, options.script_ms, options.callback_ms) = (u32::MAX / 2, 120_000, 120_000);
    let host = QuickJsHost::new(options);
    let base = alloc::snapshot();
    alloc::in_phase(Cat::Dom, || {
        let mut b: Browser<Replayer, NoStore, QuickJsHost> =
            Browser::new(config, net).with_scripts(host);
        let mut clock = 0.0;
        b.set_clock(clock);
        b.load(&empty);
        run_for(&mut b, &mut clock, 1_000.0, &mut fb, w, &mut |_| {});
        let s = alloc::snapshot();
        let fixed = s.total - s.live[Cat::Strip as usize] - base.total;
        let empty_live = s.live;
        alloc::reset_peak();
        let mut at_max: Option<(LedgerTerms, isize)> = None;
        let mut last_peak = 0;
        let mut at_peak: Option<(LedgerTerms, isize)> = None;
        b.load(&url);
        run_for(&mut b, &mut clock, ms, &mut fb, w, &mut |b| {
            let t = b.ledger_terms();
            let s = alloc::snapshot();
            let engine = s.total - s.live[Cat::Strip as usize] - base.total;
            if at_max.is_none_or(|(m, _)| t.total() > m.total()) {
                at_max = Some((t, engine));
            }
            if s.engine_peak > last_peak {
                last_peak = s.engine_peak;
                at_peak = Some((t, engine));
            }
        });
        // At rest: a collection, then the page's own bytes against its charges.
        b.host_mut().gc();
        b.tick();
        let r = alloc::snapshot();
        let t = b.ledger_terms();
        let live = r.total - r.live[Cat::Strip as usize] - base.total - fixed;
        // Without the scripts: the meter's bytes and the claim's reserves.
        let page_real = live - t.js_used as isize;
        let page_charged = (t.rules + t.images + t.laid + t.charge) as isize;
        println!(
            "page-gap at=rest page_live={} page_real={} page_charged={} {}",
            mb(live),
            mb(page_real),
            mb(page_charged),
            terms(&t)
        );
        // The page's live bytes by phase, past the empty page's: what parse, style, layout
        // and scripts keep (`dom`), what painting keeps (`raster`).
        let by_cat: Vec<String> = alloc::CATS
            .iter()
            .filter(|&&c| c != Cat::Strip)
            .map(|&c| {
                format!(
                    "{}={}",
                    c.name(),
                    mb(r.live[c as usize] - empty_live[c as usize])
                )
            })
            .filter(|s| !s.ends_with("=0.000"))
            .collect();
        println!("page-gap at=rest by_phase {}", by_cat.join(" "));
        let s = alloc::snapshot();
        let c = b.page_counts().unwrap_or_default();
        let nodes = c.nodes;
        println!("page-gap fonts={} glyphs={}", c.fonts, c.glyphs);
        // What the layout bound counted, for fitting its weights (tools/measure/page-gap-shapes.py).
        println!("page-gap counts {c:?}");
        let split: Vec<String> = (b.charge_split().iter())
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        println!("page-gap split {}", split.join(" "));
        let kinds: Vec<String> = (b.hidden_kinds().iter())
            .map(|(k, n, bytes)| format!("{k}={n}/{bytes}"))
            .collect();
        println!("page-gap hidden {}", kinds.join(" "));
        println!(
            "page-gap page={} page_heap={heap_mb} nodes={nodes} fixed={} engine_peak={} \
             page_peak={} js_heap={}",
            path.display(),
            mb(fixed),
            mb(s.engine_peak - base.total),
            mb(s.engine_peak - base.total - fixed),
            mb(b.host().heap_bytes().unwrap_or(0) as isize),
        );
        if let Some((t, e)) = at_max {
            println!(
                "page-gap at=ledger-max page_live={} {}",
                mb(e - fixed),
                terms(&t)
            );
        }
        if let Some((t, e)) = at_peak {
            println!(
                "page-gap at=engine-peak page_live={} {}",
                mb(e - fixed),
                terms(&t)
            );
        }
    });
}

/// Serves the files of `dir` under `url`'s directory; `index` at `url` itself too.
fn serve_dir(net: &mut Replayer, dir: &Path, url: &str, index: &str) {
    let root = url.rsplit_once('/').map_or(url, |(r, _)| r);
    for e in std::fs::read_dir(dir).expect("dir").flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let ct = match p.extension().and_then(|x| x.to_str()) {
            Some("html") => "text/html",
            Some("css") => "text/css",
            Some("js") => "text/javascript",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            _ => "application/octet-stream",
        };
        let body = std::fs::read(&p).expect("read");
        if name == index {
            net.serve(url, ct, &body);
        }
        net.serve(&format!("{root}/{name}"), ct, &body);
    }
}

/// Engine time on the page's own clock, rendering as a panel would, sampling after each tick.
fn run_for(
    b: &mut Browser<Replayer, NoStore, QuickJsHost>,
    clock: &mut f64,
    ms: f64,
    fb: &mut [u16],
    w: usize,
    sample: &mut dyn FnMut(&Browser<Replayer, NoStore, QuickJsHost>),
) {
    let end = *clock + ms;
    loop {
        for _ in 0..50 {
            b.tick();
            sample(b);
            if b.is_idle() {
                break;
            }
        }
        alloc::in_phase(Cat::Raster, || b.render_raw(fb, w));
        sample(b);
        let wake = b.next_wake().map_or(f64::INFINITY, |w| w.max(1) as f64);
        if *clock >= end {
            return;
        }
        *clock = (*clock + wake.min(100.0)).min(end);
        b.set_clock(*clock);
    }
}
