//! The device measurement suite: engine idle heap, the J2 corpus through the stub-DOM
//! harness, a cold load of a 104 KB script, body reloads from a store (lazy builds), and the
//! runaway guards. Every line starts with `js: ` and carries `key value` figures (bytes as
//! `N B`, times as `N.N ms`) so a serial log can be grepped; with
//! [`BenchConfig::speed_lines`] the reloads also print a `speed: page=js-reload` line for the
//! P4 speed gate. `js: done` is printed only when every check passed.

mod corpus;
#[cfg(feature = "js-lazy-functions")]
pub mod reload;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::harness::{self, Files, Item, Options};
use crate::{Engine, Error, Limits, QuickJs};

#[derive(Debug, Clone)]
pub struct BenchConfig {
    /// The board's malloc view (bytes in use), for a second idle figure.
    pub sys_heap_used: Option<fn() -> usize>,
    /// Heap cap of the runaway cases.
    pub runaway_memory: usize,
    /// Interrupt time of the runaway loops (each interrupt case costs this long).
    pub runaway_time: Duration,
    /// JS stack limit.
    pub stack: usize,
    /// Wall-clock limit of each corpus run.
    pub wall_limit: Duration,
    /// Timing repeats; the minimum is reported.
    pub repeat: usize,
    /// Also run each corpus item from stripped bytecode (doubles the corpus time).
    pub stripped: bool,
    /// Also print the reloads as a `speed: page=js-reload` line (scripts/qemu-p4-speed-gate.py).
    pub speed_lines: bool,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            sys_heap_used: None,
            runaway_memory: 2 << 20,
            runaway_time: Duration::from_secs(2),
            stack: 256 << 10,
            wall_limit: Duration::from_secs(600),
            repeat: 1,
            stripped: true,
            speed_lines: false,
        }
    }
}

struct Report<'a> {
    out: &'a mut dyn FnMut(&str),
    ok: bool,
}

impl Report<'_> {
    fn line(&mut self, s: &str) {
        (self.out)(&format!("js: {s}"));
    }
    #[cfg(feature = "js-lazy-functions")]
    fn raw(&mut self, s: &str) {
        (self.out)(s);
    }
    fn fail(&mut self, what: &str) {
        self.ok = false;
        self.line(&format!("FAIL {what}"));
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_secs_f64() * 1e3)
}

/// Runs the suite, printing through `out`; true when every check passed.
pub fn run(cfg: &BenchConfig, out: &mut dyn FnMut(&str)) -> bool {
    let mut r = Report { out, ok: true };
    r.line(&format!("engine {}", QuickJs::name()));
    idle(cfg, &mut r);
    corpus(cfg, &mut r);
    cold(cfg, &mut r);
    #[cfg(feature = "js-lazy-functions")]
    reloads(cfg, &mut r);
    runaway(cfg, &mut r);
    if r.ok {
        r.line("done");
    }
    r.ok
}

fn limits(cfg: &BenchConfig) -> Limits {
    Limits {
        memory: 64 << 20,
        stack: cfg.stack,
        time: Some(cfg.wall_limit),
    }
}

fn idle(cfg: &BenchConfig, r: &mut Report) {
    let sys0 = cfg.sys_heap_used.map(|f| f());
    match QuickJs::new(&limits(cfg)) {
        Ok(e) => {
            let sys = match (sys0, cfg.sys_heap_used) {
                (Some(a), Some(f)) => format!(", sys {} B", f().saturating_sub(a)),
                _ => String::new(),
            };
            r.line(&format!("idle alloc {} B{sys}", e.heap().current));
        }
        Err(e) => r.fail(&format!("idle: {e}")),
    }
}

fn corpus(cfg: &BenchConfig, r: &mut Report) {
    let files: Rc<dyn Files> = Rc::new(corpus::files());
    for &(name, page, fixtures) in corpus::ITEMS {
        if !corpus::available(name) {
            r.line(&format!("corpus {name}: skipped (not fetched)"));
            continue;
        }
        let item = Item {
            name: name.into(),
            page: PathBuf::from(page),
            fixtures: files.read(fixtures.as_ref()).unwrap_or_else(|| "{}".into()),
        };
        let opts = Options {
            stack: cfg.stack,
            wall_limit: cfg.wall_limit,
            ..Options::default()
        };
        let mut best = harness::run(files.clone(), &item, &opts);
        for _ in 1..cfg.repeat {
            let o = harness::run(files.clone(), &item, &opts);
            for (b, s) in best.scripts.iter_mut().zip(&o.scripts) {
                b.compile = b.compile.min(s.compile);
                b.run = b.run.min(s.run);
            }
            best.events_time = best.events_time.min(o.events_time);
        }
        let compile: Duration = best.scripts.iter().map(|s| s.compile).sum();
        let run: Duration = best.scripts.iter().map(|s| s.run).sum();
        r.line(&format!(
            "corpus {name}: script {} B, compile {} ms, run {} ms, events {} ms, peak {} B, \
             end {} B, errors {}, completed {}",
            best.source_bytes(),
            ms(compile),
            ms(run),
            ms(best.events_time),
            best.page_heap(best.peak),
            best.page_heap(best.end),
            best.errors.len(),
            if best.completed() { "yes" } else { "no" },
        ));
        #[cfg(feature = "js-lazy-functions")]
        r.line(&format!(
            "corpus {name} lazy: {} headers, {} bodies read ({} B)",
            best.lazy.stubs, best.lazy.loads, best.lazy.bytes_read
        ));
        if !best.completed() || !best.errors.is_empty() {
            let first = best.errors.first().map_or("", String::as_str);
            let first: String = first.chars().take(200).collect();
            r.fail(&format!(
                "corpus {name}: phase {}, errors {}: {first}",
                best.phases.last().unwrap_or(&"none"),
                best.errors.len()
            ));
        }
        if cfg.stripped {
            let s = harness::run(
                files.clone(),
                &item,
                &Options {
                    strip_pages: true,
                    ..opts
                },
            );
            r.line(&format!(
                "corpus {name} stripped: peak {} B, errors {}, completed {}",
                s.page_heap(s.peak),
                s.errors.len(),
                if s.completed() { "yes" } else { "no" },
            ));
            if !s.completed() || !s.errors.is_empty() {
                r.fail(&format!("corpus {name} stripped: did not complete cleanly"));
            }
        }
    }
}

/// htmx.min.js twice, each copy wrapped so that running it only creates closures: the
/// 104 KB input of the engine bake-off.
fn cold_source() -> Option<String> {
    let htmx = corpus::files().read(corpus::HTMX_JS.as_ref())?;
    let one = format!("(function(){{ {htmx}\n}});\n");
    Some(format!("{one}{one}"))
}

fn cold(cfg: &BenchConfig, r: &mut Report) {
    let Some(src) = cold_source() else {
        return r.fail("cold: htmx missing");
    };
    let lim = limits(cfg);
    let (mut compile, mut run) = (Duration::MAX, Duration::MAX);
    let (mut heap, mut bytecode) = (0, Vec::new());
    for _ in 0..cfg.repeat.max(1) {
        let e = match QuickJs::new(&lim) {
            Ok(e) => e,
            Err(e) => return r.fail(&format!("cold: {e}")),
        };
        let t = Instant::now();
        let script = match e.compile("cold.js", &src) {
            Ok(s) => s,
            Err(e) => return r.fail(&format!("cold compile: {e}")),
        };
        compile = compile.min(t.elapsed());
        match e.to_bytecode(&script) {
            Ok(b) => bytecode = b,
            Err(e) => return r.fail(&format!("cold bytecode: {e}")),
        }
        let t = Instant::now();
        if let Err(e) = e.run(script) {
            return r.fail(&format!("cold run: {e}"));
        }
        run = run.min(t.elapsed());
        heap = e.heap().current;
    }
    r.line(&format!(
        "cold {} B: compile {} ms, run {} ms, heap {heap} B",
        src.len(),
        ms(compile),
        ms(run)
    ));
    // A fresh engine, so the load shares nothing with the compile above.
    let mut load = Duration::MAX;
    for _ in 0..cfg.repeat.max(1) {
        let e = match QuickJs::new(&lim) {
            Ok(e) => e,
            Err(e) => return r.fail(&format!("cold: {e}")),
        };
        let t = Instant::now();
        // SAFETY: `bytecode` comes from `to_bytecode` of this build, above.
        let script = match unsafe { e.from_bytecode(&bytecode) } {
            Ok(s) => s,
            Err(e) => return r.fail(&format!("cold load: {e}")),
        };
        load = load.min(t.elapsed());
        if let Err(e) = e.run(script) {
            return r.fail(&format!("cold bytecode run: {e}"));
        }
    }
    r.line(&format!(
        "bytecode {} B: load {} ms",
        bytecode.len(),
        ms(load)
    ));
}

/// Every body of a stored script evicted and read again (`reload.rs`): the time per body and
/// per KiB of record.
#[cfg(feature = "js-lazy-functions")]
fn reloads(cfg: &BenchConfig, r: &mut Report) {
    let result = QuickJs::new(&limits(cfg))
        .map_err(|e| e.to_string())
        .and_then(|e| reload::run(&e, cfg.repeat));
    let m = match result {
        Ok(m) => m,
        Err(e) => return r.fail(&format!("reload: {e}")),
    };
    let us = |d: Duration| d.as_micros() as u64;
    let reload_us = us(m.reload());
    let body_ns = reload_us * 1000 / m.bodies;
    let kb_ns = reload_us * 1000 * 1024 / m.bytes.max(1);
    r.line(&format!(
        "reload {} bodies, {} B: resident {} ms, evicted {} ms, reload {} ms,          {:.1} us per body, {:.1} us per KiB",
        m.bodies,
        m.bytes,
        ms(m.warm),
        ms(m.cold),
        ms(m.reload()),
        body_ns as f64 / 1000.0,
        kb_ns as f64 / 1000.0,
    ));
    if cfg.speed_lines {
        r.raw(&format!(
            "speed: page=js-reload reload_us={reload_us} warm_us={} bodies={} bytes={}              body_ns={body_ns} kb_ns={kb_ns}",
            us(m.warm),
            m.bodies,
            m.bytes,
        ));
    }
}

fn runaway(cfg: &BenchConfig, r: &mut Report) {
    // (name, source, text the error must contain)
    let cases: [(&str, &str, &str); 4] = [
        (
            "memory",
            "var a = []; for (;;) a.push({x: a.length, y: [1, 2]});",
            "out of memory",
        ),
        ("loop", "for (;;) {}", "interrupted"),
        (
            "loop-catch",
            "try { for (;;) {} } catch (e) {}",
            "interrupted",
        ),
        (
            "stack",
            "function f(n) { return 1 + f(n + 1); } f(0);",
            "RangeError",
        ),
    ];
    for (name, src, want) in cases {
        // The memory case must hit the heap cap, not the clock: on a slow emulator filling
        // the cap takes longer than the interrupt cases' budget. wall_limit still bounds it.
        let time = if name == "memory" {
            cfg.wall_limit
        } else {
            cfg.runaway_time
        };
        let lim = Limits {
            memory: cfg.runaway_memory,
            stack: cfg.stack,
            time: Some(time),
        };
        let result = match QuickJs::new(&lim) {
            Ok(e) => e.eval("runaway.js", src),
            Err(e) => Err(e),
        };
        let detail = match &result {
            Err(Error::Js(t)) if t.contains(want) => None,
            Err(e) => Some(format!("expected {want}, got error {e}")),
            Ok(v) => Some(format!("expected {want}, got result {v}")),
        };
        // The engine is gone; a fresh one must work.
        let fresh = QuickJs::new(&Limits::default()).and_then(|e| e.eval("t.js", "1+1"));
        if !matches!(&fresh, Ok(v) if v == "2") {
            r.fail(&format!("runaway {name}: fresh engine gave {fresh:?}"));
        }
        match detail {
            None => {
                let text = result.err().map(|e| e.to_string()).unwrap_or_default();
                r.line(&format!("runaway {name}: ok ({text})"));
            }
            Some(d) => r.fail(&format!("runaway {name}: {d}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suite_passes() {
        let mut lines = Vec::new();
        let ok = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut lines = Vec::new();
                let cfg = BenchConfig {
                    wall_limit: Duration::from_secs(60),
                    ..BenchConfig::default()
                };
                let ok = run(&cfg, &mut |l| lines.push(l.to_string()));
                (ok, lines)
            })
            .unwrap()
            .join()
            .unwrap();
        lines.extend(ok.1);
        assert!(lines.iter().all(|l| l.starts_with("js: ")), "{lines:#?}");
        assert!(ok.0, "{lines:#?}");
        assert_eq!(lines.last().map(String::as_str), Some("js: done"));
    }
}
