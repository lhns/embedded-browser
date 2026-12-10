//! The measured check's reading and the script meter count the same allocator calls
//! (ADR 0030): the live JS bytes are in `real` (the counting allocator sees QuickJS's blocks,
//! arenas included) and in `made` (`JsMeter::used`), and must cancel to the byte, or the
//! difference is a permanent false `under`.
//!
//! One test in a binary of its own: the allocator's counter is the process's, so nothing else
//! may allocate while it runs.

use embedded_browser::JsMeter;
use embedded_browser_js::{Engine, Limits, QuickJs};

embedded_browser::counting_allocator!(hooks, std::alloc::System, 16 << 10);

/// JS-only work: allocation churn (strings, arrays, objects, closures, maps), garbage that a
/// collection frees and survivors it keeps.
const CHURN: &str = "
globalThis.keep = globalThis.keep || [];
for (let i = 0; i < 2000; i++) {
  const s = 'x'.repeat(100 + (i % 50)) + i;
  const o = { a: [i, i + 1, i + 2], b: new Map([[i, s]]), c: () => s.length };
  if (i % 100 === 0) globalThis.keep.push(o);
}
globalThis.keep.length";

#[test]
fn the_allocator_and_the_meter_count_the_same_bytes() {
    let heap = hooks();
    let meter = JsMeter::default();
    let js = QuickJs::metered(&Limits::default(), meter.clone()).expect("engine");
    // The runtime's own structures are made; what follows is JS-only.
    js.eval("warm", "1 + 1").unwrap();
    js.gc();
    let (count0, meter0) = ((heap.used)() as isize, meter.used() as isize);
    assert!(meter0 > 0, "the meter counts the engine's heap");
    for round in 0..8 {
        js.eval("churn", CHURN).unwrap();
        if round % 2 == 1 {
            js.gc();
        }
        let (count, used) = ((heap.used)() as isize, meter.used() as isize);
        assert_eq!(
            count - count0,
            used - meter0,
            "after round {round}: the allocator saw {} bytes more, the meter {}",
            count - count0,
            used - meter0
        );
    }
    js.gc();
    let (count, used) = ((heap.used)() as isize, meter.used() as isize);
    assert_eq!(count - count0, used - meter0, "after the last collection");
    // Something survived, so the equality is not between two zeros.
    assert!(used > meter0, "no survivors");
}
