//! `ha-fit`: the smallest page budget at which a recorded web app still works, and what it then
//! takes at rest and at its peak (docs/js/ha-fit.md). The workload is Home Assistant's stock
//! frontend, replayed from a tape the simulator recorded against a test instance
//! ([`TapeNet`]); nothing in the browser knows about it. CI runs the unit tests only: the
//! tapes hold the app's code and are never committed.
//!
//! ```text
//! ha-fit --tape <file> --tokens <file> --work <dir> [--wasm m.wasm] [--methods a,b] [--jobs N]
//!     primes a store with an uncapped run, runs the uncapped oracle, then searches
//!     `page_heap` in 0.5 MB steps (N caps per round, in parallel) and runs the answer and one
//!     step above again. Prints every verdict and the answer's full output.
//! ha-fit-run --tape <file> --tokens <file> --store <dir> [--page-heap-mb N] [--methods a,b]
//!            [--bounds]
//!     (both take `--store-cap-mb N`: the store's cap, 256 by default; the result line's
//!     `store_written` is the bytes the page load put into the store)
//!     one run (a fresh process): the scenario, the probes, the `ha-fit-result` line, the
//!     live blocks by size, the host's pressure and census; `--bounds` then drops the app's
//!     data in place and reports what that freed (bound 8).
//! ```
//!
//! Environment: `HA_FIT_DATA` (host folder seen as `/data` by a wasm run), `HA_FIT_NODE`
//! (command for `node`), `HA_FIT_TRACE` (requests, messages and log lines to stderr),
//! `HA_FIT_PROBE` (a script run after the first probe).
//!
//! **Scenario** (engine clock, not wall time): load and run 150 s; a state push (the tape's
//! subscription events up to the one naming `light.bed_light`), 30 s; a tap (`action` on the
//! first tile card, which opens the more-info dialog and imports its chunks), 10 s.
//!
//! **Pass:** the probe after the load and after the push find the same elements, cards and
//! states as the uncapped run; the push changed `light.bed_light`; after the tap the dialog
//! exists and the page has the uncapped run's node count; no facade write was refused (the
//! core's `script write refused` line); no out of memory, scripts stopped or `function body
//! unavailable` in the log; the same requests missing from the tape as uncapped; and the
//! page looks as it did when it was right (`ha-fit/reference.txt`: `hidden`, `boxes` and the
//! cards' left edges `layout` for this entity count; a difference is a `problem`).
//!
//! **Methods** (`--methods`, each a switch): `store` (compiled code in the browser's store;
//! every run starts from the priming run's store, so it is warm), `intl` and `idb` (test-only
//! shims put in front of the page, `ha-fit/*.js`; with the feature `ha-fit-native-intl` the
//! `intl` shim is skipped and the engine's native `Intl` is the row), `strips` (a strip cache of
//! one screen), `eager` (lazy function bodies off, for the lazy row). With the feature
//! `ha-fit-shadow-dom` the engine's Shadow DOM replaces the host's shim.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use embedded_browser::{
    BlobStore, Browser, Class, Config, FolderStore, LogLine, PinnedBlob, Put, StoreSecret,
    TieredStore,
};
use embedded_browser_js::{HostOptions, QuickJsHost, local_storage_entry};

use crate::alloc::{self, Cat, SIZE_CLASSES};
use crate::opt;
use crate::tape::TapeNet;

const MB: f64 = 1024.0 * 1024.0;
const SHIM_PREFIX: &str = "/__ha_fit/";
const PUSH_MARKER: &str = "light.bed_light";

const STATE_JS: &str = include_str!("../ha-fit/state.js");
const TAP_JS: &str = include_str!("../ha-fit/tap.js");
const INTL_JS: &str = include_str!("../ha-fit/intl.js");
const IDB_JS: &str = include_str!("../ha-fit/idb.js");
const DROP_JS: &str = include_str!("../ha-fit/drop-data.js");
/// What the page should look like per entity count (see [`check_reference`]).
const REFERENCE: &str = include_str!("../ha-fit/reference.txt");

fn methods(args: &[String]) -> Vec<String> {
    opt(args, "--methods")
        .unwrap_or("")
        .split(',')
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The page's origin and URL: the tape's first request.
fn page_url(tape: &Path) -> String {
    let text = std::fs::read(tape).expect("tape");
    let first = text.split(|&b| b == b'\n').next().unwrap_or_default();
    let line = String::from_utf8_lossy(first);
    line.split(' ')
        .nth(6)
        .expect("tape starts with the page")
        .to_owned()
}

fn origin(url: &str) -> String {
    let u = url::Url::parse(url).expect("url");
    u.origin().ascii_serialization()
}

/// The browser's config for the run: the P4's defaults, with what this app needs raised
/// (docs/js/ha-stock-real-host.md, capped fit): larger scripts and subresources, more of them.
fn config(page_heap: usize, m: &[String]) -> Config {
    let mut c = Config {
        keyboard: false,
        // The board's heap reading, as the devices wire it (ADR 0030: a counting allocator).
        heap: Some(crate::alloc::hooks()),
        ..Config::default()
    };
    c.limits.page_heap = page_heap;
    c.limits.script_bytes = 2 << 20;
    c.limits.subresource_bytes = 2 << 20;
    c.limits.subresources = 2_000;
    // JS time per tick counts wall time too (see `host_options`).
    c.limits.js_tick_ms = u32::MAX / 2;
    if m.iter().any(|x| x == "strips") {
        c.strip_margin = 0;
    }
    if m.iter().any(|x| x == "store") {
        c.store_secret = Some(StoreSecret([7; 32]));
    }
    c
}

/// The board's large-sites preset (`HostOptions::large_sites`, a 512 KB JS stack) with its
/// time budgets far out of reach: they count wall time, which under wasm is 20 to 40 times
/// the host's and would make runs differ. They still stop a page that loops for good (a
/// starved page can retry forever): two minutes per script or callback, then it is
/// interrupted, which fails the checks. The yardstick measures memory, not time.
fn host_options(c: &Config, m: &[String]) -> HostOptions {
    let mut o = HostOptions::large_sites(&c.limits);
    o.load_ms = u32::MAX / 2;
    o.script_ms = 120_000;
    o.callback_ms = 120_000;
    o.interrupts = 1_000;
    // The replay hands over every reply at once; at 500 entities they queue to about 0.3 MB.
    o.stream_queue = 1 << 20;
    o.lazy = !m.iter().any(|x| x == "eager");
    o
}

type B = Browser<TapeNet, Counted, QuickJsHost>;

/// The run's store: the layer the boards use (ADR 0024) over one folder, counting the bytes it
/// is asked to write (flash wear: every accepted put is a rewrite of that many bytes).
/// With `flat`, `Cache` and `Code` count as one class (the comparison of ADR 0024's ordering).
struct Counted(TieredStore, Rc<std::cell::Cell<u64>>, bool);

impl BlobStore for Counted {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        self.0.get(key)
    }
    fn put(&mut self, key: &str, value: &[u8], class: Class) -> Put {
        self.put_parts(key, &[value], class)
    }
    fn put_parts(&mut self, key: &str, parts: &[&[u8]], class: Class) -> Put {
        let class = if self.2 && class == Class::Cache {
            Class::Code
        } else {
            class
        };
        let ok = self.0.put_parts(key, parts, class);
        if ok.stored() {
            self.1
                .set(self.1.get() + parts.iter().map(|p| p.len() as u64).sum::<u64>());
        }
        ok
    }
    fn remove(&mut self, key: &str) {
        self.0.remove(key);
    }
    fn pin(&mut self, key: &str) -> Option<Box<dyn PinnedBlob>> {
        self.0.pin(key)
    }
}

/// The code census at the allocator's peak (feature `ha-fit-code-census`): the census is taken
/// whenever the peak has grown by 32 KB since the last one (checked after each tick batch), so
/// the last sample is the census at the peak, to a tick.
#[cfg(feature = "ha-fit-code-census")]
mod code_census {
    use std::cell::RefCell;

    use embedded_browser_js::census::CodeCensus;

    use super::{B, MB, alloc};

    #[derive(Default)]
    pub struct Sampler {
        base: isize,
        last_peak: isize,
        pub samples: usize,
        /// (engine ms, allocator peak, live total, census) of the last sample.
        pub at_peak: Option<(f64, isize, isize, CodeCensus)>,
    }

    thread_local! {
        pub static SAMPLER: RefCell<Sampler> = RefCell::default();
    }

    pub fn start(base: isize) {
        SAMPLER.with(|s| {
            *s.borrow_mut() = Sampler {
                base,
                ..Sampler::default()
            }
        });
    }

    /// Has the allocator read the runtime's body counter wherever it sets a new peak.
    pub fn watch(b: &B) {
        if let Some(p) = b.host().code_body_bytes_ptr() {
            alloc::body::watch(p);
        }
    }

    pub fn sample(b: &B, ms: f64) {
        // The page exists from the first tick on; a watch of the same counter is idempotent.
        watch(b);
        SAMPLER.with(|s| {
            let mut s = s.borrow_mut();
            let peak = alloc::peak_now();
            if peak < s.last_peak + (32 << 10) {
                return;
            }
            let Some(c) = b.host().code_census() else {
                return;
            };
            let live = alloc::snapshot().total;
            s.samples += 1;
            s.at_peak = Some((ms, peak - s.base, live - s.base, c));
            s.last_peak = alloc::peak_now();
        });
    }

    fn mb(v: i64) -> String {
        format!("{:.2}", v as f64 / MB)
    }

    /// One row per category: count, then bytes at the peak, at the end of the scenario and at rest.
    pub fn table(peak: &CodeCensus, end: &CodeCensus, rest: &CodeCensus) -> String {
        type F = fn(&CodeCensus) -> (i64, i64);
        let rows: [(&str, F); 16] = [
            ("function headers", |c| {
                (c.func_count, c.func_count * c.header_size)
            }),
            ("  with a body in RAM", |c| (c.func_loaded, 0)),
            ("closure variables", |c| {
                (
                    c.closure_var_count,
                    c.closure_var_count * c.closure_var_size,
                )
            }),
            ("vardefs (resident)", |c| {
                (c.vardef_count, c.vardef_count * c.vardef_size)
            }),
            ("constant-pool slots", |c| {
                (c.cpool_slots, c.cpool_slots * 8)
            }),
            ("constant strings in pools", |c| {
                (c.cpool_str_count, c.cpool_str_bytes)
            }),
            ("template objects (both arrays)", |c| {
                (c.cpool_tmpl_count, c.cpool_tmpl_bytes)
            }),
            ("bytecode (resident)", |c| (0, c.code_bytes)),
            ("line tables (resident)", |c| (0, c.pc2line_bytes)),
            ("source (resident)", |c| (0, c.source_bytes)),
            ("resident body bytes, high-water", |c| (0, c.body_peak)),
            ("lazy blobs' atom tables", |c| {
                (c.blob_atom_entries, c.blob_table_bytes)
            }),
            ("atoms by code: headers", |c| {
                (c.atom_code_count, c.atom_code_count * c.atom_header_size)
            }),
            ("atoms by code: characters", |c| (0, c.atom_code_chars)),
            ("other atoms: headers", |c| {
                (c.atom_other_count, c.atom_other_count * c.atom_header_size)
            }),
            ("other atoms: characters", |c| (0, c.atom_other_chars)),
        ];
        let mut out = String::from("category | count peak / end / rest | MB peak / end / rest\n");
        for (name, f) in rows {
            let (p, e, r) = (f(peak), f(end), f(rest));
            out += &format!(
                "ha-fit-code-census-row {name} | {} / {} / {} | {} / {} / {}\n",
                p.0,
                e.0,
                r.0,
                mb(p.1),
                mb(e.1),
                mb(r.1)
            );
        }
        for (name, f) in [
            (
                "atom array and hash table",
                (|c: &CodeCensus| c.atom_table_bytes) as fn(&CodeCensus) -> i64,
            ),
            ("predefined atoms (headers and characters)", |c| {
                c.atom_builtin_count * c.atom_header_size + c.atom_builtin_chars
            }),
        ] {
            out += &format!(
                "ha-fit-code-census-row {name} | | {} / {} / {}\n",
                mb(f(peak)),
                mb(f(end)),
                mb(f(rest))
            );
        }
        out
    }
}

/// The page budget against the allocator: the ledger's terms at the allocator's peak (sampled
/// after each tick batch once the peak grew by 32 KB) and at the ledger's own peak.
mod ledger {
    use std::cell::RefCell;

    use embedded_browser::instrument::{LedgerTerms, PageCounts};

    use super::{B, MB, alloc};

    #[derive(Default)]
    pub struct Sampler {
        base: isize,
        last_peak: isize,
        /// Allocator peak and live bytes, strips, JS heap, the terms and counts at that sample.
        pub at_alloc_peak: Option<(isize, isize, isize, usize, LedgerTerms, PageCounts)>,
        /// The terms when their total was largest, with the live bytes then.
        pub at_ledger_peak: Option<(LedgerTerms, isize, usize)>,
        /// The ledger's terms by name then (`Browser::charge_split`).
        pub split_at_ledger_peak: Vec<(&'static str, usize)>,
    }

    thread_local! {
        pub static SAMPLER: RefCell<Sampler> = RefCell::default();
    }

    pub fn start(base: isize) {
        SAMPLER.with(|s| {
            *s.borrow_mut() = Sampler {
                base,
                ..Sampler::default()
            }
        });
    }

    pub fn sample(b: &B) {
        let snap = alloc::snapshot();
        let t = b.ledger_terms();
        let js = b.host().heap_bytes().unwrap_or(0);
        SAMPLER.with(|s| {
            let mut s = s.borrow_mut();
            let live = snap.total - s.base;
            if s.at_ledger_peak
                .is_none_or(|(p, _, _)| t.total() > p.total())
            {
                s.at_ledger_peak = Some((t, live, js));
                s.split_at_ledger_peak = b.charge_split();
            }
            if snap.peak - s.last_peak >= 32 << 10 {
                s.last_peak = snap.peak;
                let strips = snap.live[alloc::Cat::Strip as usize];
                let counts = b.page_counts().unwrap_or_default();
                s.at_alloc_peak = Some((snap.peak - s.base, live, strips, js, t, counts));
            }
        });
    }

    fn mb(v: usize) -> String {
        format!("{:.2}", v as f64 / MB)
    }

    pub fn line(t: &LedgerTerms) -> String {
        format!(
            "total={} page_heap={} rules={} images={} laid={} charge={} css_reserve={}              js_reserve={} note={} js_used={} js_limit={} slack={} crossing2={}",
            mb(t.total()),
            mb(t.page_heap),
            mb(t.rules),
            mb(t.images),
            mb(t.laid),
            mb(t.charge),
            mb(t.css_reserve),
            mb(t.js_reserve),
            mb(t.note),
            mb(t.js_used),
            mb(t.js_limit.min(1 << 30)),
            mb(t.slack),
            mb(t.crossing2),
        )
    }
}

fn split_line(v: &[(&'static str, usize)]) -> String {
    v.iter()
        .map(|(k, b)| format!("{k}={b}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn trace() -> bool {
    std::env::var_os("HA_FIT_TRACE").is_some()
}

/// Runs `ms` of engine time from `clock`. At each time the browser ticks until it is idle
/// (scripts that ran leave layout to do, done by the next tick), at most 8 times. Then the
/// clock jumps to the page's next timer, or moves one frame (16 ms) while the page is still
/// busy. Replies are instant, so no time passes for them.
fn run_for(b: &mut B, clock: &mut f64, ms: f64) {
    let end = *clock + ms;
    let mut n = 0u64;
    loop {
        for _ in 0..8 {
            b.tick();
            n += 1;
            if b.is_idle() && !b.net().pending() {
                break;
            }
        }
        #[cfg(feature = "ha-fit-code-census")]
        code_census::sample(b, *clock);
        ledger::sample(b);
        if *clock >= end {
            return;
        }
        // Not idle after 8 ticks: work is still going (a load, or a page that changes on
        // every tick): a frame's time passes. Idle: the clock jumps to the next timer.
        let wake = b.next_wake().map_or(f64::INFINITY, |w| w.max(1) as f64);
        let wake = if b.is_idle() { wake } else { wake.min(16.0) };
        *clock = (*clock + wake).min(end);
        b.set_clock(*clock);
        if trace() && n % 1000 < 8 {
            let nodes = b.page_counts().map_or(0, |c| c.nodes);
            eprintln!("t={clock:.0} ticks={n} idle={} nodes={nodes}", b.is_idle());
        }
    }
}

/// Runs `src` as a script of the page (at the next tick), with 100 ms of engine time after it.
/// Ticks at the current time until the strip cache stops growing: the bands around the
/// screen a device would have drawn by now (prefetch draws one band per tick).
fn fill_strips(b: &mut B, fb: &mut [u16], w: usize) {
    b.render_raw(fb, w);
    let (mut last, mut same) = (0, 0);
    for _ in 0..400 {
        b.tick();
        let now = b.strip_cache_bytes();
        same = if now == last { same + 1 } else { 0 };
        last = now;
        if same >= 8 {
            break;
        }
    }
    #[cfg(feature = "ha-fit-code-census")]
    code_census::sample(b, f64::NAN);
    ledger::sample(b);
}

/// `HA_FIT_SHOT=<prefix>`: the screen as `<prefix>-<name>.png` (the panel's RGB565, widened),
/// to compare what two builds show.
fn shot(fb: &[u16], w: usize, h: usize, name: &str) {
    let Some(prefix) = std::env::var_os("HA_FIT_SHOT") else {
        return;
    };
    let rgba: Vec<u8> = fb
        .iter()
        .flat_map(|&p| {
            let (r, g, b) = ((p >> 11) & 31, (p >> 5) & 63, p & 31);
            [
                (r << 3 | r >> 2) as u8,
                (g << 2 | g >> 4) as u8,
                (b << 3 | b >> 2) as u8,
                255,
            ]
        })
        .collect();
    let path = PathBuf::from(format!("{}-{name}.png", prefix.to_string_lossy()));
    crate::engine::save_png(&path, &rgba, w as u32, h as u32);
}

fn eval(b: &mut B, clock: &mut f64, src: &str) {
    b.host_mut().queue_eval(src);
    run_for(b, clock, 100.0);
}

/// One run: prints `ha-fit-result` and `ha-fit-census` lines.
pub fn page(args: &[String]) {
    let tape = PathBuf::from(opt(args, "--tape").expect("--tape"));
    let tokens = std::fs::read_to_string(opt(args, "--tokens").expect("--tokens")).expect("tokens");
    let heap_mb: f64 = opt(args, "--page-heap-mb").map_or(400.0, |v| v.parse().expect("mb"));
    let store_dir = PathBuf::from(opt(args, "--store").expect("--store"));
    let m = methods(args);
    let url = page_url(&tape);

    // Before the baseline: the panel's framebuffer, the replayer's index, the store's folder.
    let config = config((heap_mb * MB) as usize, &m);
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let mut fb = vec![0u16; w * h];
    let mut net = TapeNet::open(&tape).expect("tape");
    let shims: Vec<(&str, &str)> = [("intl", INTL_JS), ("idb", IDB_JS)]
        .into_iter()
        .filter(|(n, _)| m.iter().any(|x| x == n))
        // The engine's own `Intl` (feature `ha-fit-native-intl`) replaces the shim.
        .filter(|(n, _)| !(cfg!(feature = "ha-fit-native-intl") && *n == "intl"))
        .collect();
    if !shims.is_empty() {
        let tags: String = shims
            .iter()
            .map(|(n, _)| format!("<script src=\"{SHIM_PREFIX}{n}.js\"></script>"))
            .collect();
        for (n, src) in &shims {
            net.overrides.insert(
                format!("{}{SHIM_PREFIX}{n}.js", origin(&url)),
                ("text/javascript".into(), src.as_bytes().to_vec()),
            );
        }
        net.rewrite = Some((
            url.clone(),
            Box::new(move |body: Vec<u8>| {
                let html = String::from_utf8_lossy(&body);
                html.replacen("<head>", &format!("<head>{tags}"), 1)
                    .into_bytes()
            }),
        ));
    }
    // `--store-cap-mb`: the store's cap (a flash partition's usable size, say); 256 MB else.
    let cap_mb: f64 = opt(args, "--store-cap-mb").map_or(256.0, |v| v.parse().expect("mb"));
    let written = Rc::new(std::cell::Cell::new(0u64));
    let mut store = Counted(
        TieredStore::new(vec![Box::new(FolderStore::new(
            &store_dir,
            (cap_mb * MB) as u64,
        ))]),
        written.clone(),
        args.iter().any(|a| a == "--flat-cache-code"),
    );
    let (key, blob) = local_storage_entry(&origin(&url), &[("hassTokens".into(), tokens)]);
    store.put(&key, &blob, Class::Data);
    assert!(
        store.get(&key).is_some(),
        "the store keeps nothing in {store_dir:?}"
    );
    let options = host_options(&config, &m);

    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    alloc::reset_peak();
    alloc::trace::start();
    written.set(0);
    let base = alloc::snapshot();
    #[cfg(feature = "ha-fit-code-census")]
    code_census::start(base.total);
    ledger::start(base.total);
    let mut b: B = Browser::with_store(config, net, store).with_scripts(QuickJsHost::new(options));
    {
        let log = log.clone();
        b.set_logger(move |l: LogLine| {
            let keep = [
                "ha-state",
                "ha-tap",
                "ha-drop",
                "write refused",
                "exhausted",
                "out of memory",
                "unavailable",
            ]
            .iter()
            .any(|k| l.message.contains(k))
                || l.message.contains("stopped");
            if trace() || l.message.starts_with("taghist") {
                eprintln!("log: {}", l.message.chars().take(3000).collect::<String>());
            }
            if keep {
                log.borrow_mut().push(l.message);
            }
        });
    }
    let mut clock = 0.0;
    b.set_clock(clock);
    b.load(&url);
    #[cfg(feature = "ha-fit-code-census")]
    code_census::watch(&b);
    run_for(&mut b, &mut clock, 150_000.0);
    fill_strips(&mut b, &mut fb, w);
    eval(&mut b, &mut clock, STATE_JS);
    // Cumulative counts (`bodies read`) after the load and the push: the reads per push and tap
    // are the differences to the next line (docs/js/code-to-store.md, the gates).
    println!(
        "ha-fit-pressure-at load {}",
        b.host().pressure().unwrap_or_default()
    );
    if let Some(f) = std::env::var_os("HA_FIT_PROBE") {
        let src = std::fs::read_to_string(f).expect("HA_FIT_PROBE");
        eval(&mut b, &mut clock, &src);
    }
    let pushed = b.net_mut().push(PUSH_MARKER);
    run_for(&mut b, &mut clock, 30_000.0);
    fill_strips(&mut b, &mut fb, w);
    shot(&fb, w, h, "push");
    eval(&mut b, &mut clock, STATE_JS);
    println!(
        "ha-fit-pressure-at push {}",
        b.host().pressure().unwrap_or_default()
    );
    eval(&mut b, &mut clock, TAP_JS);
    run_for(&mut b, &mut clock, 10_000.0);
    fill_strips(&mut b, &mut fb, w);
    shot(&fb, w, h, "tap");
    eval(&mut b, &mut clock, STATE_JS);
    let counts = b.page_counts().unwrap_or_default();
    let charges = b.page_charges();
    let measured = b.measured_bytes();
    let nodes = counts.nodes;
    #[cfg(feature = "ha-fit-shadow-dom")]
    let shadow = b.shadow_counts().unwrap_or_default();
    let pressure = b.host().pressure().unwrap_or_default();
    let peak = alloc::snapshot();
    #[cfg(feature = "ha-fit-code-census")]
    let census_end = b.host().code_census().expect("a page");
    let census = b.host_mut().memory_report().unwrap_or_default();
    #[cfg(feature = "ha-fit-code-census")]
    let census_rest = b.host().code_census().expect("a page");
    let rest = alloc::snapshot();
    alloc::trace::mark();
    alloc::trace::end();
    let js = b.host().heap_bytes().unwrap_or(0);
    let strips = rest.live[Cat::Strip as usize];
    let lines = log.borrow().clone();
    let states: Vec<&String> = lines.iter().filter(|l| l.starts_with("ha-state")).collect();
    let layout = states
        .get(1)
        .map_or("?".to_owned(), |l| crate::field(l, "layout").to_owned());
    let (hidden, boxes) = (counts.hidden, counts.boxes);
    let states_n = states
        .get(1)
        .map_or("?".to_owned(), |l| crate::field(l, "states").to_owned());
    let reference = check_reference(
        REFERENCE,
        cfg!(feature = "ha-fit-shadow-dom"),
        &states_n,
        hidden,
        boxes,
        &layout,
    );
    let mut problems = lines.iter().filter(|l| !l.starts_with("ha-")).count();
    if let Err(diff) = &reference {
        println!("ha-fit-reference differs: {diff}");
        problems += 1;
    }
    let reference = match reference {
        Ok(true) => "ok",
        Ok(false) => "skipped (no entry)",
        Err(_) => "differs",
    };
    let misses = b.net().misses.clone();
    let probe = |i: usize, k: &str| {
        states
            .get(i)
            .map_or("?".to_owned(), |l| crate::field(l, k).to_owned())
    };
    let mbs = |v: isize| format!("{:.2}", v as f64 / MB);
    println!(
        "ha-fit-result page_heap={heap_mb} probes={} nodes={nodes} hidden={hidden} boxes={boxes} layout={layout} reference={reference} elements={} elements_push={} \
         states={} bed={},{} dialog={} roots={} containers={} styles={} cards={} refused={} problems={problems} pushed={pushed} \
         http_miss={} ws_by_type={} ws_unknown={} rest={} rest_device={} peak={} peak_device={} \
         js={} strips={} blocks={} blocks_peak={} store_written={}",
        states.len(),
        probe(0, "elements"),
        probe(1, "elements"),
        probe(1, "states"),
        probe(0, "bed"),
        probe(1, "bed"),
        probe(2, "dialog"),
        probe(2, "roots"),
        probe(2, "containers"),
        probe(2, "styles"),
        states
            .get(1)
            .and_then(|l| l.split("cards=").nth(1))
            .unwrap_or("?")
            .replace(' ', ""),
        lines.iter().filter(|l| l.contains("write refused")).count(),
        misses.http.len(),
        misses.ws_by_type,
        misses.ws_unknown.len(),
        mbs(rest.total - base.total),
        mbs(rest.device - base.device),
        mbs(peak.peak - base.total),
        mbs(peak.device_at_peak - base.device),
        mbs(js as isize),
        mbs(strips),
        rest.blocks - base.blocks,
        peak.blocks_at_peak - base.blocks,
        written.get(),
    );
    let hist: Vec<String> = rest
        .hist
        .iter()
        .zip(base.hist.iter())
        .enumerate()
        .map(|(i, (r, b0))| {
            let name = SIZE_CLASSES
                .get(i)
                .map_or("big".to_owned(), |c| format!("le{c}"));
            format!("{name}={}/{}", r.0 - b0.0, mbs(r.1 - b0.1))
        })
        .collect();
    ledger::SAMPLER.with(|s| {
        let s = s.borrow();
        if let Some((peak, live, strips, js, t, c)) = &s.at_alloc_peak {
            println!(
                "ha-fit-ledger at=alloc-peak peak={} live={} strips={} js_heap={} nodes={}                  hidden={} inline={} boxes={} pseudos={} text_nodes={} ws_text_nodes={} text={}                  longest_block={} fonts={} glyphs={} text_after_text={} ws_after_text={} editors={} list_items={} {}",
                mbs(*peak),
                mbs(*live),
                mbs(*strips),
                mbs(*js as isize),
                c.nodes,
                c.hidden,
                c.inline,
                c.boxes,
                c.pseudos,
                c.text_nodes,
                c.ws_text_nodes,
                c.text,
                c.longest_block,
                c.fonts,
                c.glyphs,
                c.text_after_text,
                c.ws_after_text,
                c.editors,
                c.list_items,
                ledger::line(t)
            );
        }
        if let Some((t, live, js)) = &s.at_ledger_peak {
            println!(
                "ha-fit-ledger at=ledger-peak live={} js_heap={} {}",
                mbs(*live),
                mbs(*js as isize),
                ledger::line(t)
            );
            println!("ha-fit-split at=ledger-peak {}", split_line(&s.split_at_ledger_peak));
        }
    });
    println!("ha-fit-split at=rest {}", split_line(&b.charge_split()));
    let kinds: Vec<String> = b
        .hidden_kinds()
        .iter()
        .map(|(k, n, bytes)| format!("{k}={n}/{bytes}"))
        .collect();
    println!(
        "ha-fit-hidden slot={} {}",
        embedded_browser::instrument::SLOT_BYTES,
        kinds.join(" ")
    );
    let t = b.ledger_terms();
    println!(
        "ha-fit-ledger at=rest live={} js_heap={} {}",
        mbs(rest.total - base.total),
        mbs(js as isize),
        ledger::line(&t)
    );
    println!("ha-fit-blocks {}", hist.join(" "));
    println!("ha-fit-page {counts:?}");
    #[cfg(feature = "ha-fit-shadow-dom")]
    println!(
        "ha-fit-shadow roots={} slots={} sheets={} cascade_lists={} cascade_selectors={} \
         host_context_bytes={} sheet_charge={} styles_charge={}",
        shadow.roots,
        shadow.slots,
        shadow.sheets,
        shadow.cascade_lists,
        shadow.cascade_selectors,
        shadow.host_context_bytes,
        shadow.sheet_charge,
        shadow.styles_charge
    );
    println!("ha-fit-charge ledger={} script={}", charges.0, charges.1);
    if let Some((real, made)) = measured {
        // The measured check's terms at the end (ADR 0030): the page's own bytes and what the
        // estimate says it made.
        println!(
            "ha-fit-measured real={real} made={made} under={}",
            real.saturating_sub(made)
        );
    }
    println!("ha-fit-pressure {pressure}");
    println!("ha-fit-census {census}");
    #[cfg(feature = "ha-fit-code-census")]
    {
        let (ms, sample_peak, live, at_peak) = code_census::SAMPLER
            .with(|s| s.borrow().at_peak)
            .expect("a census sample");
        let samples = code_census::SAMPLER.with(|s| s.borrow().samples);
        println!(
            "ha-fit-code-census at=peak samples={samples} t_ms={ms:.0} sample_peak={} live={} \
             final_peak={} body_at_peak={} {}",
            mbs(sample_peak),
            mbs(live),
            mbs(peak.peak - base.total),
            alloc::body::at_peak(),
            at_peak.line()
        );
        println!("ha-fit-code-census at=end {}", census_end.line());
        println!("ha-fit-code-census at=rest {}", census_rest.line());
        print!(
            "{}",
            code_census::table(&at_peak, &census_end, &census_rest)
        );
    }
    // Bound 8: the app data a page could load again, dropped in place (destructive, so last).
    if args.iter().any(|a| a == "--bounds") {
        eval(&mut b, &mut clock, DROP_JS);
        let after = b.host_mut().memory_report().unwrap_or_default();
        let js_after = b.host().heap_bytes().unwrap_or(0);
        let total_after = alloc::snapshot();
        let drop = log
            .borrow()
            .iter()
            .find(|l| l.starts_with("ha-drop"))
            .cloned()
            .unwrap_or_default();
        println!(
            "ha-fit-bound json={} data_js={} data_total={} data_device={}",
            crate::field(&drop, "json"),
            mbs(js as isize - js_after as isize),
            mbs(rest.total - total_after.total),
            mbs(rest.device - total_after.device),
        );
        println!("ha-fit-census-after-drop {after}");
    }
    for l in lines.iter().filter(|l| !l.starts_with("ha-")).take(5) {
        println!("ha-fit-log {}", l.chars().take(600).collect::<String>());
    }
    for u in misses.http.iter().take(5) {
        println!("ha-fit-miss http {u}");
    }
    for t in misses.ws_unknown.iter().take(5) {
        println!("ha-fit-miss ws {t}");
    }
    #[cfg(feature = "ha-fit-code-census")]
    alloc::body::watch(std::ptr::null());
    drop(b);
    drop(fb);
}

/// Spawns `ha-fit-run` and returns its stdout, or the error.
fn spawn(wasm: Option<&str>, run: &[String]) -> Result<String, String> {
    let mut cmd = match wasm {
        Some(w) => {
            // `HA_FIT_NODE` replaces `node` (words): Node's WASI on Windows has no
            // `fd_readdir`, which the store needs, so there it runs in a Linux container
            // (`docker exec <name> node`).
            let node = std::env::var("HA_FIT_NODE").unwrap_or_else(|_| "node".into());
            let mut words = node.split_whitespace();
            let mut c = Command::new(words.next().expect("HA_FIT_NODE"));
            c.args(words);
            c.args([
                "--no-warnings",
                "--stack-size=8000",
                "tools/measure/wasi-run.mjs",
                w,
            ]);
            c
        }
        None => Command::new(std::env::current_exe().expect("exe")),
    };
    cmd.arg("ha-fit-run").args(run);
    // A run takes under a minute; one that has not ended in 15 is a hung page: a fail.
    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn ha-fit-run");
    let start = std::time::Instant::now();
    while child.try_wait().expect("wait").is_none() {
        if start.elapsed().as_secs() > 15 * 60 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("hung: no end after 15 min".into());
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let out = child.wait_with_output().expect("run output");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() && stdout.contains("ha-fit-result") {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("crashed")
            .to_owned())
    }
}

/// The result against `ha-fit/reference.txt`: the page's `hidden` nodes, laid-out `boxes` and
/// the cards' boxes (`layout`, `x:width` pairs) for this entity count and Shadow DOM
/// configuration, from a run where the page looked right. A broken layout (the sections view's
/// grid squeezed into one column when `getComputedStyle` returned nothing) changes the counts
/// the uncapped run itself measures, so comparing runs with each other cannot see it. A tape
/// that reported no entity count is a difference; one with no entry for its entity count and
/// configuration is skipped (`Ok(false)`), since a configuration nobody has a reference for
/// cannot be wrong against it.
fn check_reference(
    reference: &str,
    shadow: bool,
    states: &str,
    hidden: usize,
    boxes: usize,
    layout: &str,
) -> Result<bool, String> {
    let shadow = if shadow { "1" } else { "0" };
    if states == "?" {
        return Err("the run did not report its entity count (states)".into());
    }
    let Some(want) = reference
        .lines()
        .filter(|l| !l.starts_with('#'))
        .find(|l| crate::field(l, "states") == states && crate::field(l, "shadow") == shadow)
    else {
        // No entry for this configuration (the shim's, say): nothing to compare, not a failure.
        return Ok(false);
    };
    let mut diff = Vec::new();
    for (k, got) in [
        ("hidden", hidden.to_string()),
        ("boxes", boxes.to_string()),
        ("layout", layout.to_owned()),
    ] {
        // A key the entry leaves out is not checked.
        let w = crate::field(want, k);
        if w != "?" && w != got {
            diff.push(format!("{k} {got}, the reference has {w}"));
        }
    }
    match diff.is_empty() {
        true => Ok(true),
        false => Err(diff.join("; ")),
    }
}

/// The run's verdict against the uncapped run.
fn passes(r: &str, oracle: &str) -> Result<(), String> {
    let f = |l: &str, k: &str| crate::field(l, k).to_owned();
    for k in [
        "elements",
        "elements_push",
        "states",
        "cards",
        "nodes",
        "http_miss",
        "ws_unknown",
        "hidden",
        "boxes",
        "layout",
    ] {
        if f(r, k) != f(oracle, k) {
            return Err(format!("{k} {} != {}", f(r, k), f(oracle, k)));
        }
    }
    let bed = f(r, "bed");
    if bed
        .split(',')
        .collect::<Vec<_>>()
        .windows(2)
        .any(|w| w[0] == w[1])
    {
        return Err(format!("push not seen ({bed})"));
    }
    if f(r, "dialog") != "1" {
        return Err("no dialog".into());
    }
    for k in ["refused", "problems"] {
        if f(r, k) != "0" {
            return Err(format!("{k} {}", f(r, k)));
        }
    }
    Ok(())
}

pub fn run(args: &[String]) {
    let wasm = opt(args, "--wasm");
    let data = |p: &str| -> String {
        // Under wasm the host's paths are seen through the `/data` preopen (wasi-run.mjs).
        match (wasm, std::env::var("HA_FIT_DATA")) {
            (Some(_), Ok(d)) => {
                let rel = Path::new(p)
                    .strip_prefix(&d)
                    .expect("paths under HA_FIT_DATA");
                format!("/data/{}", rel.to_string_lossy().replace('\\', "/"))
            }
            _ => p.to_owned(),
        }
    };
    let tape = opt(args, "--tape").expect("--tape");
    let tokens = opt(args, "--tokens").expect("--tokens");
    let work = PathBuf::from(opt(args, "--work").expect("--work (a scratch folder)"));
    let m = opt(args, "--methods").unwrap_or("").to_owned();
    let jobs: usize = opt(args, "--jobs").map_or(1, |v| v.parse().expect("jobs"));
    let n = std::sync::atomic::AtomicUsize::new(0);
    let once = |mb: f64, from: Option<&Path>| -> Result<String, String> {
        let k = n.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let dir = work.join(format!("run{k}"));
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(src) = from {
            copy_dir(src, &dir);
        }
        let mut run_args: Vec<String> = Vec::new();
        if args.iter().any(|a| a == "--flat-cache-code") {
            run_args.push("--flat-cache-code".into());
        }
        if let Some(cap) = opt(args, "--store-cap-mb") {
            run_args.extend(["--store-cap-mb".into(), cap.to_owned()]);
        }
        run_args.extend([
            "--tape".into(),
            data(tape),
            "--tokens".into(),
            data(tokens),
            "--store".into(),
            data(&dir.to_string_lossy()),
            "--page-heap-mb".into(),
            mb.to_string(),
            "--methods".into(),
            m.clone(),
        ]);
        let r = spawn(wasm, &run_args);
        // A run from nothing is the priming run: its folder is kept.
        if from.is_some() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        r
    };
    // Every run starts from the same store: a first, uncapped run's (the HTTP cache, the
    // page's saved storage and, with `store`, its compiled scripts), as on a device that has
    // shown the page before.
    let primed = work.join("primed");
    let _ = std::fs::remove_dir_all(&primed);
    std::fs::create_dir_all(&work).expect("work");
    once(400.0, None).expect("priming run");
    std::fs::rename(work.join("run1"), &primed).expect("keep the primed store");
    let primed = Some(primed.as_path());
    let result = |out: &str| {
        out.lines()
            .find(|l| l.starts_with("ha-fit-result"))
            .unwrap_or("")
            .to_owned()
    };
    let oracle = result(&once(400.0, primed).expect("uncapped run"));
    println!("uncapped {oracle}");
    passes(&oracle, &oracle).expect("the uncapped run passes its own checks");
    // Runs at several caps at once (`--jobs`); each verdict printed, outputs kept.
    let verdicts = |caps: &[f64]| -> Vec<(bool, String)> {
        let out: Vec<(bool, String)> = std::thread::scope(|sc| {
            let hs: Vec<_> = caps
                .iter()
                .map(|&mb| sc.spawn(move || once(mb, primed)))
                .collect();
            hs.into_iter()
                .map(|h| {
                    let r = h.join().expect("run thread");
                    let ok = match &r {
                        Ok(o) => passes(&result(o), &oracle),
                        Err(e) => Err(e.clone()),
                    };
                    (ok, r.unwrap_or_default())
                })
                .map(|(ok, o)| (ok.map_err(|e| println!("    ({e})")).is_ok(), o))
                .collect()
        });
        for (mb, (ok, _)) in caps.iter().zip(&out) {
            println!("  {mb:>5.1} MB: {}", if *ok { "pass" } else { "fail" });
        }
        out
    };
    // The bracket: around the uncapped peak (`page_heap` is the meter's budget, which the page
    // and JS heap use, so the floor sits near the measured total).
    let peak: f64 = crate::field(&oracle, "peak").parse().expect("peak");
    let (mut lo, mut hi) = ((peak - 6.0).floor().max(1.0), (peak + 6.0).ceil());
    loop {
        let v = verdicts(&[lo, hi]);
        if !v[1].0 {
            (lo, hi) = (hi, hi + 12.0);
        } else if v[0].0 {
            (lo, hi) = ((lo - 12.0).max(0.5), lo);
        } else {
            break;
        }
    }
    // k-ary search in 0.5 MB steps: `jobs` caps between a failing `lo` and a passing `hi`.
    while hi - lo > 0.5 {
        let steps = ((hi - lo) / 0.5) as usize;
        let k = jobs.min(steps - 1).max(1);
        let caps: Vec<f64> = (1..=k)
            .map(|i| lo + 0.5 * ((i * steps) as f64 / (k + 1) as f64).round().max(1.0))
            .collect();
        let v = verdicts(&caps);
        for (mb, (ok, _)) in caps.iter().zip(&v) {
            if *ok {
                hi = hi.min(*mb);
            } else {
                lo = lo.max(*mb);
            }
        }
        if lo >= hi {
            // Not monotonic: a pass below a fail. Take the highest failing cap as the floor.
            hi = lo + 0.5;
        }
    }
    // The boundary: the answer passes again and one step above passes (one step below
    // failed in the search).
    let v = verdicts(&[hi, hi + 0.5]);
    println!(
        "ha-fit page_heap={hi} boundary={} methods={m}",
        if v[0].0 && v[1].0 { "clean" } else { "flaky" }
    );
    for l in v[0].1.lines() {
        println!("{l}");
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for e in std::fs::read_dir(from).expect("read_dir").flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).expect("copy");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::check_reference;

    const REF: &str =
        "# a comment\nstates=125 shadow=1 hidden=2837 boxes=697 layout=288:107,656:336\n";

    #[test]
    fn tape_reference_counts_a_broken_layout_as_a_difference() {
        assert_eq!(
            check_reference(REF, true, "125", 2837, 697, "288:107,656:336"),
            Ok(true)
        );
        let err = check_reference(REF, true, "125", 2069, 888, "656:107").unwrap_err();
        assert!(
            err.contains("hidden 2069") && err.contains("boxes 888") && err.contains("layout"),
            "{err}"
        );
        // The widths count: the same left edges squeezed narrow differ.
        assert!(check_reference(REF, true, "125", 2837, 697, "288:50,656:50").is_err());
    }

    #[test]
    fn tape_reference_without_an_entry_is_skipped_and_without_states_is_a_problem() {
        assert_eq!(check_reference(REF, true, "7", 1, 1, "?"), Ok(false));
        assert_eq!(
            check_reference(REF, false, "125", 2837, 697, "288:107,656:336"),
            Ok(false)
        );
        assert!(check_reference(REF, true, "?", 2837, 697, "288:107,656:336").is_err());
    }
}
