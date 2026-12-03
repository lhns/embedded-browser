//! Time of Home Assistant's real frontend in the M0 harness (docs/js/home-assistant-real.md,
//! "Time"): start-up to the first full render, one `state_changed` push, one toggle tap.
//!
//! ```sh
//! cargo run --release -p js-spike --example ha_time -- <hass_frontend dir> <page.html> <fixtures.json> [runs]
//! ```
//!
//! `ha_time cache <hass_frontend dir> <list of chunk paths>` times the bytecode-cache path
//! instead: compile every listed chunk and write stripped bytecode (what a build step does),
//! then load all blobs into a fresh runtime (what a device would do at start-up).
//!
//! Prints wall time and QuickJS collections per phase, with compile and run split. The phase
//! functions `eb_mark_*` let `valgrind --tool=callgrind --dump-before=eb_mark_render ...` cut
//! instruction counts at the same points.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use embedded_browser_js::harness::{self, Files, Item, Options, Scenario};
use rquickjs::{Context, Module, Runtime, module::WriteOptions};

struct Disk;

impl Files for Disk {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// `light.bed_light` goes off: a `subscribe_entities` change, as the frontend receives it.
const PUSH: &str = r#"{"id":$ID,"type":"event","event":{"c":{"light.bed_light":{"+":{"s":"off","lc":1796251000.5,"lu":1796251000.5,"c":"01M8WEA3ZV6Y6F9G6ETK339SPZ"}}}}}"#;

/// The bed light's state in `hass` and the class of its tile's `ha-card` (`active` while on).
const CHECK: &str = "(function w(r){for(const e of r.querySelectorAll('*')){if(e.tagName==='HUI-TILE-CARD'&&e._config.entity==='light.bed_light')return e.hass.states['light.bed_light'].state+' card=['+e.shadowRoot.querySelector('ha-card').className+']';if(e.shadowRoot){const x=w(e.shadowRoot);if(x)return x}}})(document)";

/// A hash of every element's tag, class and own text, shadow roots included (the overview has
/// no light tile to read).
const CHECK_ALL: &str = "(function(){let h=0,n=0;(function w(r){for(const e of r.querySelectorAll('*')){if(e.tagName==='STYLE')continue;n++;let t=e.tagName+e.className;for(const c of e.childNodes)if(c.nodeType===3)t+=c.data;for(let i=0;i<t.length;i++)h=(h*31+t.charCodeAt(i))|0;if(e.shadowRoot)w(e.shadowRoot)}})(document);return n+':'+h})()";

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

// Phase markers for callgrind's `--dump-before`, as in the harness.
macro_rules! marks {
    ($($f:ident = $n:expr),*) => { $(
        #[unsafe(no_mangle)]
        #[inline(never)]
        pub extern "C" fn $f() {
            // A distinct body per mark, or the linker folds them into one symbol.
            std::hint::black_box($n);
        }
    )* };
}
marks!(
    eb_mark_cache_compile = 11,
    eb_mark_cache_load = 12,
    eb_mark_cache_end = 13
);

fn cache(dir: &Path, list: &Path) {
    let chunks: Vec<String> = std::fs::read_to_string(list)
        .expect("list")
        .lines()
        .map(str::trim)
        .filter(|l| l.ends_with(".js"))
        .map(String::from)
        .collect();
    let strip = || WriteOptions {
        strip_source: true,
        strip_debug: true,
        ..Default::default()
    };
    let mut blobs = Vec::with_capacity(chunks.len());
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    eb_mark_cache_compile();
    let t = std::time::Instant::now();
    ctx.with(|ctx| {
        for name in &chunks {
            let src = std::fs::read_to_string(dir.join(name)).expect(name);
            let m = Module::declare(ctx.clone(), name.as_str(), src).expect("compile");
            blobs.push(m.write(strip()).expect("write"));
        }
    });
    let compile = t.elapsed();
    drop(ctx);
    drop(rt);
    let bytes: usize = blobs.iter().map(Vec::len).sum();
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    eb_mark_cache_load();
    let t = std::time::Instant::now();
    ctx.with(|ctx| {
        for b in &blobs {
            // SAFETY: written above by this build of QuickJS.
            unsafe { Module::load(ctx.clone(), b) }.expect("load");
        }
    });
    let load = t.elapsed();
    eb_mark_cache_end();
    println!(
        "cache: {} chunks, {:.2} MiB stripped bytecode, compile+write {:.1} ms, load {:.1} ms",
        chunks.len(),
        bytes as f64 / 1048576.0,
        ms(compile),
        ms(load)
    );
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.first().map(String::as_str) == Some("cache") && a.len() == 3 {
        cache(Path::new(&a[1]), Path::new(&a[2]));
        return;
    }
    if a.len() < 3 {
        eprintln!("usage: ha_time <dir> <page> <fixtures> [runs]");
        return;
    }
    let runs: usize = a.get(3).and_then(|r| r.parse().ok()).unwrap_or(1);
    let dir = Path::new(&a[0]);
    let page: PathBuf = dir.join(Path::new(&a[1]).file_name().unwrap());
    let item = Item {
        name: "home-assistant".into(),
        page,
        fixtures: std::fs::read_to_string(&a[2]).expect("fixtures"),
    };
    #[allow(unused_mut)]
    let mut opts = Options {
        wall_limit: Duration::from_secs(600),
        ..Options::default()
    };
    // EB_LAZY=off (every body in RAM), source (lazy, sources kept) or stripped (no source,
    // every body read at once): baselines for the lazy default.
    #[cfg(feature = "lazy")]
    match std::env::var("EB_LAZY").as_deref() {
        Ok("off") => opts.lazy.enabled = false,
        Ok("source") => opts.lazy.keep_source = true,
        Ok("stripped") => opts.lazy.min_size = u32::MAX,
        _ => {}
    }
    // EB_STORE=<dir>: modules compile through a folder store there, their bodies read from it;
    // a second run (or one on a filled folder) reads them instead of compiling.
    #[cfg(feature = "lazy")]
    if let Ok(dir) = std::env::var("EB_STORE") {
        opts.store = Some(harness::HarnessStore {
            store: Rc::new(std::cell::RefCell::new(embedded_browser::FolderStore::new(
                dir,
                1 << 30,
            ))),
            secret: [7; 32],
        });
    }
    // Taps need the light panel; on the overview only start-up and the push are measured.
    let light = a[2].contains("light");
    let sc = Scenario {
        push: PUSH.into(),
        check: if light { CHECK } else { CHECK_ALL }.into(),
        taps: if light {
            vec![(
                "tap-toggle",
                "action:ha-tile-icon@entity=light.bed_light".into(),
            )]
        } else {
            vec![]
        },
    };
    for run in 1..=runs {
        let o = harness::run_with(Rc::new(Disk), &item, &opts, Some(&sc));
        // Imports are dynamic (`import()` in jobs), so the modules compile inside the loop;
        // the loader's own sum is the compile time of every chunk but the entry scripts.
        let compile: Duration = o.scripts.iter().map(|s| s.compile).sum();
        let startup = o.marks.first().map_or(Duration::ZERO, |m| m.wall);
        println!(
            "run {run}: phases {:?}, errors {}, compile {:.1} ms, run (rest of start-up) {:.1} ms",
            o.phases.last(),
            o.errors.len(),
            ms(compile),
            ms(startup.saturating_sub(compile))
        );
        for e in o.errors.iter().take(5) {
            println!("  error {}", e.chars().take(200).collect::<String>());
        }
        for n in o.net.iter().filter(|n| n.contains("call_service")) {
            println!("  net {}", n.chars().take(160).collect::<String>());
        }
        println!(
            "  check before push / after push / after tap: {:?}",
            o.checks
        );
        println!(
            "  heap: peak {} B, end {} B (after the final GC)",
            o.peak, o.end
        );
        #[cfg(feature = "lazy")]
        println!(
            "  lazy: {} headers, {} bodies read ({} B), blobs in RAM at the end {} B, {} modules from the store",
            o.lazy.stubs, o.lazy.loads, o.lazy.bytes_read, o.lazy_blobs, o.store_hits
        );
        for m in &o.marks {
            println!("  {} wall {:.1} ms, gcs {}", m.name, ms(m.wall), m.gcs);
        }
        // The census of docs/js/ha-stock-real-host.md: the same categories as the host's
        // `--heap-report`, after evicting every idle body and a GC.
        if let Some(m) = &o.settled_usage {
            let mb = |n: i64| n as f64 / (1 << 20) as f64;
            println!(
                "settled: heap {} B (stub DOM {} B); QuickJS: malloc {:.2} MB, objects {} \
                 ({:.2} MB), properties {} ({:.2} MB), shapes {} ({:.2} MB), strings {} ({:.2} \
                 MB), atoms {} ({:.2} MB), functions {} ({:.2} MB, code {:.2} MB, line tables \
                 {:.2} MB), arrays {} (fast {}, {} elements), binary objects {} ({:.2} MB), C \
                 functions {}, memory blocks {} ({:.2} MB)",
                o.settled,
                o.stub_qjs,
                mb(m.malloc_size),
                m.obj_count,
                mb(m.obj_size),
                m.prop_count,
                mb(m.prop_size),
                m.shape_count,
                mb(m.shape_size),
                m.str_count,
                mb(m.str_size),
                m.atom_count,
                mb(m.atom_size),
                m.js_func_count,
                mb(m.js_func_size),
                mb(m.js_func_code_size),
                mb(m.js_func_pc2line_size),
                m.array_count,
                m.fast_array_count,
                m.fast_array_elements,
                m.binary_object_count,
                mb(m.binary_object_size),
                m.c_func_count,
                m.memory_used_count,
                mb(m.memory_used_size),
            );
        }
        if std::env::var_os("EB_MODULES").is_some() {
            for n in &o.module_names {
                println!("  module {n}");
            }
        }
    }
}
