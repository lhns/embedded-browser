//! Home Assistant gate (docs/js/home-assistant.md, Route A): how much RAM HA's own frontend
//! needs for code alone, and how far it gets on the M0 stub DOM.
//!
//! ```sh
//! cargo run --release -p js-spike --example ha_gate -- run  <hass_frontend dir> <page.html> <fixtures.json>
//! cargo run --release -p js-spike --example ha_gate -- code <hass_frontend dir> [<list of chunk paths>]
//! ```
//!
//! `run` runs the page with the M0 harness (stub DOM, canned replies) and prints the outcome
//! and every module file it loaded (one per line, `module <path>`). `code` compiles each chunk
//! as a module and reports, for the listed chunks (default: all of `frontend_latest`):
//! - source bytes;
//! - stripped bytecode bytes (`JS_WriteObject`, no source, no debug info): what flash would hold;
//! - in RAM after `JS_ReadObject` of that bytecode, by QuickJS's own count: what a device would
//!   hold in its heap for the code alone, since QuickJS-ng copies bytecode into the heap
//!   (`JS_READ_OBJ_ROM_DATA` is defined as 0, "obsolete, broken by ICs").
//!
//! The frontend is not part of the repo; extract it from the HA image or wheel you pin.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use embedded_browser_js::harness::{self, Files, Item, Options};
use rquickjs::{Context, Module, Runtime, module::WriteOptions};

/// Reads files from disk and records every path read.
struct Recording {
    seen: RefCell<Vec<PathBuf>>,
}

impl Files for Recording {
    fn read(&self, path: &Path) -> Option<String> {
        let s = std::fs::read_to_string(path).ok()?;
        self.seen.borrow_mut().push(path.to_path_buf());
        Some(s)
    }
}

fn run(dir: &Path, page: &Path, fixtures: &Path) {
    let files = Rc::new(Recording {
        seen: RefCell::default(),
    });
    let item = Item {
        name: "home-assistant-dashboard".into(),
        page: dir.join(page.file_name().unwrap()),
        fixtures: std::fs::read_to_string(fixtures).expect("fixtures"),
    };
    if page != item.page {
        std::fs::copy(page, &item.page).expect("copy page next to the frontend");
    }
    let opts = Options {
        wall_limit: Duration::from_secs(600),
        ..Options::default()
    };
    let out = harness::run(files.clone(), &item, &opts);
    println!("phases: {:?}", out.phases);
    println!(
        "modules loaded: {} ({} bytes of source)",
        out.modules_loaded, out.module_bytes
    );
    println!(
        "context {} B, baseline (with stub) {} B",
        out.context, out.baseline
    );
    println!(
        "peak (stub excluded) {} B, peak during scripts {} B, end {} B",
        out.page_heap(out.peak),
        out.page_heap(out.peak_scripts),
        out.page_heap(out.end)
    );
    println!(
        "elements {}, tasks {}, interactions {}",
        out.elements, out.tasks_run, out.interactions
    );
    for s in &out.scripts {
        println!(
            "script {} {} B compile {:?} run {:?}",
            s.name, s.bytes, s.compile, s.run
        );
    }
    for e in &out.errors {
        println!("error {}", e.chars().take(400).collect::<String>());
    }
    for n in &out.net {
        println!("net {}", n.chars().take(200).collect::<String>());
    }
    for a in &out.apis {
        println!("api {a}");
    }
    println!(
        "body {}",
        out.body_text.chars().take(600).collect::<String>()
    );
    let root = harness::normalize(dir);
    for p in files.seen.borrow().iter() {
        let p = harness::normalize(p);
        let rel = p.strip_prefix(&root).unwrap_or(&p);
        println!("module {}", rel.display().to_string().replace('\\', "/"));
    }
}

fn code(dir: &Path, list: Option<&Path>) {
    let chunks: Vec<String> = match list {
        Some(l) => std::fs::read_to_string(l)
            .expect("list")
            .lines()
            .map(str::trim)
            .filter(|l| l.ends_with(".js"))
            .map(String::from)
            .collect(),
        None => {
            let mut v: Vec<String> = std::fs::read_dir(dir.join("frontend_latest"))
                .expect("frontend_latest")
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".js"))
                .map(|n| format!("frontend_latest/{n}"))
                .collect();
            v.sort();
            v
        }
    };
    let strip = || WriteOptions {
        strip_source: true,
        strip_debug: true,
        ..Default::default()
    };
    let mut blobs = Vec::with_capacity(chunks.len());
    let mut src_total = 0usize;
    let mut source_ram = 0i64;
    // Compile in batches, each in a fresh runtime, so retained sources do not pile up.
    for batch in chunks.chunks(64) {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let before = rt.memory_usage().malloc_size;
        ctx.with(|ctx| {
            for name in batch {
                let src = std::fs::read_to_string(dir.join(name)).expect(name);
                src_total += src.len();
                match Module::declare(ctx.clone(), name.as_str(), src) {
                    Ok(m) => blobs.push(m.write(strip()).expect("write")),
                    Err(e) => eprintln!("compile {name}: {e}"),
                }
            }
        });
        source_ram += rt.memory_usage().malloc_size - before;
    }
    let bc_total: usize = blobs.iter().map(Vec::len).sum();
    // Load every blob into one runtime, as a device would hold them (atoms shared).
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    let before = rt.memory_usage();
    ctx.with(|ctx| {
        for b in &blobs {
            // SAFETY: the blobs were written above by this build of QuickJS.
            unsafe { Module::load(ctx.clone(), b) }.expect("load");
        }
    });
    let after = rt.memory_usage();
    let mib = |b: f64| b / 1048576.0;
    println!("chunks {}", chunks.len());
    println!("source {:.2} MiB", mib(src_total as f64));
    println!(
        "compiled with source retained, in RAM {:.2} MiB",
        mib(source_ram as f64)
    );
    println!("stripped bytecode (flash) {:.2} MiB", mib(bc_total as f64));
    println!(
        "loaded from bytecode, in RAM {:.2} MiB (of which function bytecode {:.2} MiB, atoms {:.2} MiB)",
        mib((after.malloc_size - before.malloc_size) as f64),
        mib((after.js_func_code_size - before.js_func_code_size) as f64),
        mib((after.atom_size - before.atom_size) as f64)
    );
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("run") if a.len() == 4 => run(Path::new(&a[1]), Path::new(&a[2]), Path::new(&a[3])),
        Some("code") if a.len() >= 2 => code(Path::new(&a[1]), a.get(2).map(Path::new)),
        _ => eprintln!("usage: ha_gate run <dir> <page> <fixtures> | ha_gate code <dir> [<list>]"),
    }
}
