//! Page scripts in the headless run (feature `js`, flag `--js`): the QuickJS host with the P4's
//! script features, and flags for measuring a large site on the host (docs/js/ha-stock-real-host.md).
//!
//! ```text
//! --js                       run the page's scripts
//! --limit name=value         override a `Limits` field (bytes take K or M): page_heap, js_heap,
//!                            script_bytes, document_bytes, subresource_bytes, subresources, dom_nodes
//! --js-option name=value     override a `HostOptions` field: load_ms, script_ms, callback_ms,
//!                            interrupts, interrupt_window_ms, stack, stream_queue
//! --seed-storage origin key file
//!                            put `key` (the file's text) into `localStorage` for `origin` before
//!                            the load (a test harness's login; needs `--cache-dir`)
//! --eval file              (a step) run the file as a script of the page, then settle
//! --heap-report             at the end and after each --eval: evict idle function bodies,
//!                            collect, then the JS heap by category (the meter's terms,
//!                            QuickJS's breakdown)
//! --stats                    after the load and each step: heap (process, peak since the last
//!                            line), JS heap, page nodes, time in the browser's calls; the
//!                            meter's limit, collections and evictions so far
//! ```
//!
//! The defaults are the board's; the flags are for measurement only.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use embedded_browser::{BlobStore, Browser, Config, Limits};
use embedded_browser_js::{HostOptions, QuickJsHost};

use crate::{Event, Step};
use embedded_browser_sim::net::SimNet;

/// The process heap, counted (current and peak since the last report).
struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// Live blocks, and what ESP-IDF's TLSF heap would charge for them through `malloc` (the
/// size rounded to 4 bytes, at least 12, plus its 4-byte header): for `--heap-report`.
static BLOCKS: AtomicUsize = AtomicUsize::new(0);
static TLSF: AtomicUsize = AtomicUsize::new(0);

fn tlsf(n: usize) -> usize {
    n.div_ceil(4).max(3) * 4 + 4
}

impl Counting {
    fn add(n: usize) {
        let now = CURRENT.fetch_add(n, Relaxed) + n;
        PEAK.fetch_max(now, Relaxed);
        BLOCKS.fetch_add(1, Relaxed);
        TLSF.fetch_add(tlsf(n), Relaxed);
    }
    fn sub(n: usize) {
        CURRENT.fetch_sub(n, Relaxed);
        BLOCKS.fetch_sub(1, Relaxed);
        TLSF.fetch_sub(tlsf(n), Relaxed);
    }
}

// SAFETY: forwards to `System`, only counting sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            Self::add(layout.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as above.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            Self::add(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(p, layout) };
        Self::sub(layout.size());
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as above.
        let q = unsafe { System.realloc(p, layout, size) };
        if !q.is_null() {
            Self::sub(layout.size());
            Self::add(size);
        }
        q
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// `name=value` pairs of every `flag` in `args`.
fn pairs<'a>(args: &'a [String], flag: &str) -> Result<Vec<(&'a str, &'a str)>, String> {
    args.windows(2)
        .filter(|w| w[0] == flag)
        .map(|w| {
            w[1].split_once('=')
                .ok_or_else(|| format!("bad {flag} {}, expected name=value", w[1]))
        })
        .collect()
}

/// `123`, `64K` or `24M`.
fn size(v: &str) -> Result<usize, String> {
    let (n, mul) = match v.as_bytes().last() {
        Some(b'K' | b'k') => (&v[..v.len() - 1], 1 << 10),
        Some(b'M' | b'm') => (&v[..v.len() - 1], 1 << 20),
        _ => (v, 1),
    };
    n.parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(mul))
        .ok_or_else(|| format!("bad size {v}"))
}

pub fn apply_limits(args: &[String], limits: &mut Limits) -> Result<(), String> {
    for (name, v) in pairs(args, "--limit")? {
        let field = match name {
            "page_heap" => &mut limits.page_heap,
            "js_heap" => &mut limits.js_heap,
            "script_bytes" => &mut limits.script_bytes,
            "document_bytes" => &mut limits.document_bytes,
            "subresource_bytes" => &mut limits.subresource_bytes,
            "subresources" => &mut limits.subresources,
            "dom_nodes" => &mut limits.dom_nodes,
            _ => return Err(format!("unknown --limit {name}")),
        };
        *field = size(v)?;
    }
    Ok(())
}

pub fn seed_storage<S: BlobStore>(args: &[String], store: &mut S) -> Result<(), String> {
    let mut by_origin: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for i in args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--seed-storage")
        .map(|(i, _)| i)
    {
        let [origin, key, file] = [1, 2, 3].map(|k| args.get(i + k));
        let (Some(origin), Some(key), Some(file)) = (origin, key, file) else {
            return Err("--seed-storage needs origin key file".into());
        };
        let value = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        match by_origin.iter_mut().find(|(o, _)| o == origin) {
            Some((_, items)) => items.push((key.clone(), value)),
            None => by_origin.push((origin.clone(), vec![(key.clone(), value)])),
        }
    }
    if !by_origin.is_empty() && !store.enabled() {
        return Err("--seed-storage needs --cache-dir".into());
    }
    for (origin, items) in by_origin {
        let (key, blob) = embedded_browser_js::local_storage_entry(&origin, &items);
        store.put(&key, &blob, embedded_browser::Class::Data);
    }
    Ok(())
}

type Hook<S> = Box<dyn FnMut(&mut Browser<SimNet, S, QuickJsHost>, Event)>;

/// The host for `--js`, and the hook that runs `--eval` steps and prints `--stats`.
pub fn host<S: BlobStore>(
    args: &[String],
    config: &Config,
) -> Result<(QuickJsHost, Hook<S>), String> {
    let mut options = HostOptions::new(&config.limits);
    for (name, v) in pairs(args, "--js-option")? {
        let n: u32 = v
            .parse()
            .map_err(|_| format!("bad --js-option {name}={v}"))?;
        match name {
            "load_ms" => options.load_ms = n,
            "script_ms" => options.script_ms = n,
            "callback_ms" => options.callback_ms = n,
            "interrupts" => options.interrupts = n,
            "interrupt_window_ms" => options.interrupt_window_ms = n,
            "stack" => options.stack = n as usize,
            "stream_queue" => options.stream_queue = n as usize,
            _ => return Err(format!("unknown --js-option {name}")),
        }
    }
    let stats = args.iter().any(|a| a == "--stats");
    let heap_report = args.iter().any(|a| a == "--heap-report");
    let hook: Hook<S> = Box::new(move |browser, event| match event {
        Event::Step(Step::Eval(file)) => match std::fs::read_to_string(file) {
            Ok(src) => browser.host_mut().queue_eval(&src),
            Err(e) => eprintln!("--eval {file}: {e}"),
        },
        Event::Step(_) => {}
        Event::End if heap_report => report(browser, "end"),
        Event::End => {}
        Event::Done(phase, busy) => {
            // After an `--eval` too, so a probe can drop something and see what it held.
            if heap_report && phase.starts_with("Eval") {
                report(browser, phase);
            }
            if stats {
                println!("{}", line(phase, browser, busy));
                if let Some(p) = browser.host().pressure() {
                    println!("pressure {phase}: {p}");
                }
            }
            PEAK.store(CURRENT.load(Relaxed), Relaxed);
        }
    });
    Ok((QuickJsHost::new(options), hook))
}

/// `--heap-report`: the process heap and the host's census of the JS heap.
fn report<S: BlobStore>(browser: &mut Browser<SimNet, S, QuickJsHost>, phase: &str) {
    if let Some(r) = browser.host_mut().memory_report() {
        const MB: f64 = (1 << 20) as f64;
        println!(
            "heap report {phase}: process heap {:.2} MB in {} blocks (TLSF malloc {:.2} MB), \
             strips {:.2} MB; {r}",
            CURRENT.load(Relaxed) as f64 / MB,
            BLOCKS.load(Relaxed),
            TLSF.load(Relaxed) as f64 / MB,
            browser.strip_cache_bytes() as f64 / MB
        );
    }
}

#[cfg(feature = "js-lazy-functions")]
fn blobs(host: &QuickJsHost) -> usize {
    host.blob_bytes().unwrap_or(0)
}

#[cfg(not(feature = "js-lazy-functions"))]
fn blobs(_: &QuickJsHost) -> usize {
    0
}

fn line<S: BlobStore>(phase: &str, b: &Browser<SimNet, S, QuickJsHost>, busy: Duration) -> String {
    const MB: f64 = (1 << 20) as f64;
    let mb = |n: usize| n as f64 / MB;
    let host = b.host();
    let page = b.page_counts();
    let work = crate::take_work();
    format!(
        "stats {phase}: busy {:.0} ms, work {:.0} ms in {} ticks, compile {:.0} ms, gcs {}; process heap {:.2} MB \
         (peak {:.2}); js heap {:.2} MB (peak {:.2}, blobs {:.2}); strips {:.2} MB; nodes {} \
         (hidden {}, boxes {}, inline {}, text {}, whitespace {})",
        busy.as_secs_f64() * 1e3,
        work.0.as_secs_f64() * 1e3,
        work.1,
        host.compile_time().unwrap_or_default().as_secs_f64() * 1e3,
        host.gc_count().unwrap_or(0),
        mb(CURRENT.load(Relaxed)),
        mb(PEAK.load(Relaxed)),
        mb(host.heap_bytes().unwrap_or(0)),
        mb(host.heap_peak().unwrap_or(0)),
        mb(blobs(host)),
        mb(b.strip_cache_bytes()),
        page.as_ref().map_or(0, |p| p.nodes),
        page.as_ref().map_or(0, |p| p.hidden),
        page.as_ref().map_or(0, |p| p.boxes),
        page.as_ref().map_or(0, |p| p.inline),
        page.as_ref().map_or(0, |p| p.text_nodes),
        page.as_ref().map_or(0, |p| p.ws_text_nodes),
    )
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_parse_and_overflow_is_an_error() {
        assert_eq!(size("64K"), Ok(64 << 10));
        assert_eq!(size("2m"), Ok(2 << 20));
        assert_eq!(size("7"), Ok(7));
        assert!(size("18446744073709551615M").is_err());
        assert!(size("x").is_err());
    }
}
