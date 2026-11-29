// Shared runaway/idle probe harness, included by each engine probe with #[path].
// Capped global allocator (returns null past PROBE_CAP_MB), runs on a PROBE_STACK_KB thread.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct Capped;
pub static CUR: AtomicUsize = AtomicUsize::new(0);
pub static PEAK: AtomicUsize = AtomicUsize::new(0);
pub static CAP: AtomicUsize = AtomicUsize::new(usize::MAX);
pub static REFUSED: AtomicUsize = AtomicUsize::new(0);

fn take(n: usize) -> bool {
    let c = CUR.fetch_add(n, Relaxed) + n;
    if c > CAP.load(Relaxed) {
        CUR.fetch_sub(n, Relaxed);
        REFUSED.fetch_add(1, Relaxed);
        return false;
    }
    PEAK.fetch_max(c, Relaxed);
    true
}

unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !take(l.size()) {
            return std::ptr::null_mut();
        }
        let p = unsafe { System.alloc(l) };
        if p.is_null() {
            CUR.fetch_sub(l.size(), Relaxed);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if !take(l.size()) {
            return std::ptr::null_mut();
        }
        let p = unsafe { System.alloc_zeroed(l) };
        if p.is_null() {
            CUR.fetch_sub(l.size(), Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        CUR.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if new > l.size() && !take(new - l.size()) {
            return std::ptr::null_mut();
        }
        let q = unsafe { System.realloc(p, l, new) };
        if q.is_null() {
            if new > l.size() {
                CUR.fetch_sub(new - l.size(), Relaxed);
            }
        } else if new < l.size() {
            CUR.fetch_sub(l.size() - new, Relaxed);
        }
        q
    }
}

/// Engine-side heap limit every probe asks for (where the engine has the knob): argv[3] in MB,
/// default 16. The allocator cap is argv[2] in MB above the baseline, default 48.
static HEAP_LIMIT_BYTES: AtomicUsize = AtomicUsize::new(16 << 20);
pub fn heap_limit() -> usize {
    HEAP_LIMIT_BYTES.load(Relaxed)
}
pub const TIME_LIMIT_MS: u64 = 2000;
/// JS stack limit the engine is told, below the thread's stack.
pub const STACK_LIMIT: usize = 192 << 10;

pub fn case_source(name: &str) -> Option<String> {
    let deep = 100_000;
    // The stub DOM with no-op hooks; reports what its control object offers.
    if let Some(path) = name.strip_prefix("stub:") {
        let stub = std::fs::read_to_string(path).ok()?;
        return Some(format!("globalThis.__eb_log = function () {{}}; globalThis.__eb_err = function (s) {{ throw new Error(s) }}; globalThis.__eb_parse = function () {{ return '[]' }};
var __ctl = {stub}
;Object.keys(__ctl).join(',')"));
    }
    if let Some(src) = name.strip_prefix("eval:") {
        return Some(src.to_string());
    }
    Some(match name {
        "smoke" => "var o = {a: [1, 2, 3]}; JSON.stringify(o) + ' ' + (function f(n) { return n < 2 ? n : f(n - 1) + f(n - 2) })(15)".into(),
        "alloc_push" => "var a = []; for (;;) a.push({x: a.length, y: [1, 2]});".into(),
        "alloc_push_catch" => "var r; try { var a = []; for (;;) a.push({x: a.length, y: [1, 2]}); } catch (e) { a = null; r = 'caught ' + e; } r".into(),
        "alloc_string" => "var s = 'xxxxxxxx'; for (;;) s = s + s;".into(),
        "alloc_string_catch" => "var r; try { var s = 'xxxxxxxx'; for (;;) s = s + s; } catch (e) { s = null; r = 'caught ' + e; } r".into(),
        "alloc_bigarray" => "var r; try { var a = new Array(1e8).fill(0); r = 'filled ' + a.length; } catch (e) { r = 'caught ' + e; } r".into(),
        "alloc_arraybuffer" => "var r; try { var b = new ArrayBuffer(1e9); r = 'got ' + b.byteLength; } catch (e) { r = 'caught ' + e; } r".into(),
        "loop" => "for (;;) {}".into(),
        "loop_catch" => "for (;;) { try { for (;;) {} } catch (e) {} }".into(),
        "regex" => "/(a+)+$/.test('a'.repeat(40) + 'b')".into(),
        "recurse" => "function f() { return f() + 1 } f()".into(),
        "recurse_catch" => "function f() { return f() + 1 } var r; try { f() } catch (e) { r = 'caught ' + e } r".into(),
        "parse_nested" => format!("{}1{}", "(".repeat(deep), ")".repeat(deep)),
        "json_parse_deep" => format!("var r; try {{ JSON.parse('{}{}'); r = 'parsed' }} catch (e) {{ r = 'caught ' + e }} r", "[".repeat(deep), "]".repeat(deep)),
        "props" => "var o = {}; for (var i = 0; ; i++) o['k' + i] = i;".into(),
        "push_num" => "var a = []; for (;;) a.push(1.5);".into(),
        "map_grow" => "var m = new Map(); for (var i = 0; ; i++) m.set(i, i);".into(),
        "repeat" => "var r; try { r = 'len ' + 'x'.repeat(1 << 27).length } catch (e) { r = 'caught ' + e } r".into(),
        "join" => "var r; try { r = 'len ' + new Array(1e7).join('abcdefgh').length } catch (e) { r = 'caught ' + e } r".into(),
        "concat" => "var a = [1, 2, 3, 4]; for (;;) a = a.concat(a);".into(),
        "bigint" => "var b = 3n; for (;;) b = b * b;".into(),
        "spread" => "var r; try { r = 'max ' + Math.max.apply(null, new Array(1e7).fill(1)) } catch (e) { r = 'caught ' + e } r".into(),
        "steady" => "var keep; for (var i = 0; i < 3e6; i++) { keep = {a: [i, i + 1], s: 'v' + i}; } 'done ' + keep.a[0]".into(),
        "json_stringify_deep" => "var o = {}, c = o; for (var i = 0; i < 100000; i++) { c.a = {}; c = c.a } var r; try { JSON.stringify(o); r = 'ok' } catch (e) { r = 'caught ' + e } r".into(),
        _ => return None,
    })
}

pub const CASES: &[&str] = &[
    "smoke", "alloc_push", "alloc_push_catch", "alloc_string", "alloc_string_catch", "alloc_bigarray",
    "alloc_arraybuffer", "loop", "loop_catch", "regex", "recurse", "recurse_catch", "parse_nested",
    "json_parse_deep", "json_stringify_deep", "props", "push_num", "map_grow", "repeat", "join",
    "concat", "bigint", "spread", "steady",
];

/// `run(sources)` evaluates each source in order in one fresh engine and returns one line each.
/// `idle()` builds a runtime plus a full context and returns it boxed, so the harness can read the heap.
pub fn main_with(run: fn(&[String]) -> Vec<String>, idle: fn() -> Box<dyn std::any::Any>) {
    let arg = |i: usize, d: usize| std::env::args().nth(i).and_then(|v| v.parse().ok()).unwrap_or(d);
    let cap_mb: usize = arg(2, 48);
    HEAP_LIMIT_BYTES.store(arg(3, 16) << 20, Relaxed);
    let stack_kb: usize = 256;
    let case = std::env::args().nth(1).unwrap_or_else(|| "smoke".into());
    let body = move || {
        if case == "idle" {
            let before = CUR.load(Relaxed);
            let keep = idle();
            println!("RESULT idle: {} bytes (peak {})", CUR.load(Relaxed) - before, PEAK.load(Relaxed));
            drop(keep);
            return;
        }
        let Some(src) = case_source(&case) else {
            println!("unknown case {case}; cases: idle {}", CASES.join(" "));
            return;
        };
        let base = CUR.load(Relaxed);
        CAP.store(base + (cap_mb << 20), Relaxed);
        let t = std::time::Instant::now();
        let out = run(&[src, "'reuse ' + (1 + 1)".into()]);
        let ms = t.elapsed().as_millis();
        let peak = PEAK.load(Relaxed);
        let refused = REFUSED.load(Relaxed);
        // A new engine in the same process after the old one was dropped, and what is left.
        let left = CUR.load(Relaxed) as isize - base as isize;
        let fresh = run(&["'fresh ' + (1 + 1)".into()]);
        CAP.store(usize::MAX, Relaxed);
        println!(
            "RESULT {case}: {} | after: {} | {ms} ms, peak {} KB, refused allocs {refused} | dropped: {} KB left, {}",
            out.first().map(|s| s.as_str()).unwrap_or("-"),
            out.get(1).map(|s| s.as_str()).unwrap_or("-"),
            peak >> 10,
            left >> 10,
            fresh.first().map(|s| s.as_str()).unwrap_or("-"),
        );
    };
    #[cfg(target_family = "wasm")]
    {
        let _ = stack_kb;
        body();
    }
    #[cfg(not(target_family = "wasm"))]
    std::thread::Builder::new().stack_size(stack_kb << 10).spawn(body).unwrap().join().unwrap();
}

pub fn clip(s: String) -> String {
    let s = s.replace('\n', " ");
    if s.len() > 160 { format!("{}...", &s[..s.char_indices().nth(160).map(|c| c.0).unwrap_or(s.len())]) } else { s }
}
