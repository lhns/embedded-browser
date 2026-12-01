//! `measure js-heap`: QuickJS's view of its heap against the allocator's, and the GC pause, at a
//! large heap (docs/js/j2-design.md, section 4, "One budget"). The shared budget counts the
//! engine's own figure (`Heap::current`, the per-block accounting of `alloc.rs` in
//! embedded-browser-js); the device pays what the allocator hands out, so the ratio of the two
//! sizes the margin.

use std::time::Instant;

use embedded_browser_js::{Engine, Limits, QuickJs};

use crate::alloc::{self, Cat};
use crate::{mb, opt};

/// Build a heap of about `target` bytes of mixed shapes (objects with properties, strings,
/// arrays, closures, a Map), then measure; free half and collect, measure again.
pub fn run(args: &[String]) {
    let target_mb: f64 = opt(args, "--mb").map_or(5.0, |m| m.parse().expect("--mb"));
    let target = (target_mb * 1024.0 * 1024.0) as usize;
    let base = alloc::snapshot();
    alloc::in_phase(Cat::Other, || {
        let js = QuickJs::new(&Limits {
            memory: 4 * target,
            stack: 256 << 10,
            time: None,
        })
        .expect("engine");
        let idle_engine = js.heap().current;
        let idle_alloc = (alloc::snapshot().total - base.total) as usize;
        js.eval(
            "init",
            "globalThis.keep = []; globalThis.map = new Map(); globalThis.n = 0;\
             globalThis.grow = function (k) {\
               for (let i = 0; i < k; i++) {\
                 const o = { id: n, name: 'item ' + n, tags: ['a', 'b', String(n)],\
                             f: () => o.id, nested: { x: n * 2, y: [n, n + 1] } };\
                 keep.push(o); map.set('k' + n, o.name + '!'); n++;\
               }\
             };",
        )
        .expect("init");
        let mut rounds = 0;
        while js.heap().current < target && rounds < 10_000 {
            js.eval("grow", "grow(1000)").expect("grow");
            rounds += 1;
        }
        js.gc();
        let engine = js.heap().current;
        let real = (alloc::snapshot().total - base.total) as usize;
        let t = Instant::now();
        js.gc();
        let gc_live_us = t.elapsed().as_micros();
        // Half of it becomes garbage; the next collection frees it.
        js.eval("drop", "keep.length = keep.length >> 1; map.clear();")
            .expect("drop");
        let t = Instant::now();
        js.gc();
        let gc_garbage_us = t.elapsed().as_micros();
        let engine_after = js.heap().current;
        let real_after = (alloc::snapshot().total - base.total) as usize;
        println!(
            "target={target} engine={engine} allocator={real} ratio={:.3} \
             idle_engine={idle_engine} idle_allocator={idle_alloc} \
             gc_live_us={gc_live_us} gc_garbage_us={gc_garbage_us} \
             after_engine={engine_after} after_allocator={real_after} ratio_after={:.3} \
             objects={}",
            real as f64 / engine as f64,
            real_after as f64 / engine_after as f64,
            rounds * 1000,
        );
        println!(
            "| QuickJS heap | engine count MB | allocator MB | allocator / engine | GC, all live | GC, half garbage |\n|---|---|---|---|---|---|\n| {} MB of objects | {} | {} | {:.3} | {:.1} ms | {:.1} ms |",
            target_mb,
            mb(engine as isize),
            mb(real as isize),
            real as f64 / engine as f64,
            gc_live_us as f64 / 1000.0,
            gc_garbage_us as f64 / 1000.0,
        );
    });
}
