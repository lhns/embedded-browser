//! `IntersectionObserver` and `ResizeObserver` from the last layout (observe.rs).

use super::Page;

const PAGE: &str = "<body style='margin:0'>
     <div id=top style='height:100px'>top</div>
     <div id=below style='margin-top:2000px;height:100px'>below</div>
     <div id=half style='position:absolute;top:550px;height:100px;width:10px'></div>
     <script>0</script></body>";

#[test]
fn intersection_reports_first_then_crossings_as_the_page_scrolls() {
    let mut p = Page::open(PAGE);
    p.run(
        "const $ = id => document.getElementById(id);
         window.io = new IntersectionObserver((entries, o) => {
           for (const e of entries)
             console.log('io', e.target.id, e.isIntersecting, e.intersectionRatio,
                         e.boundingClientRect.top, e.rootBounds.height, o === io,
                         e instanceof IntersectionObserverEntry);
         });
         io.observe($('top')); io.observe($('below')); io.observe($('top'));
         console.log(io.root, io.rootMargin, JSON.stringify(io.thresholds),
                     'intersectionRatio' in IntersectionObserverEntry.prototype)",
    );
    assert!(p.has("null 0px 0px 0px 0px [0] true"), "{:?}", p.lines());
    p.advance(5);
    let first: Vec<_> = p
        .info()
        .into_iter()
        .filter(|l| l.starts_with("io "))
        .collect();
    assert_eq!(
        first,
        [
            "io top true 1 0 600 true true",
            "io below false 0 2100 600 true true"
        ],
        "{:?}",
        p.lines()
    );
    // Nothing changed: nothing reported.
    let n = p.info().len();
    p.advance(50);
    assert_eq!(p.info().len(), n, "{:?}", p.lines());
    // Scrolled to the end (1600 px): both cross.
    p.b.scroll_by(2000);
    p.advance(20); // The next frame.
    assert_eq!(
        p.info()[n..],
        [
            "io top false 0 -1600 600 true true",
            "io below true 1 500 600 true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn intersection_thresholds_margin_unobserve_and_disconnect() {
    let mut p = Page::open(PAGE);
    p.run(
        "const $ = id => document.getElementById(id);
         // `half` shows 50 of its 100 px.
         window.t = new IntersectionObserver(es => es.forEach(e =>
             console.log('t', e.target.id, e.isIntersecting, e.intersectionRatio)),
           { threshold: [1, 0.25] });
         t.observe($('half'));
         // 1500 px of margin below reaches `below`.
         window.m = new IntersectionObserver(es => es.forEach(e =>
             console.log('m', e.target.id, e.isIntersecting)), { rootMargin: '0px 0px 1500px' });
         m.observe($('below'));
         window.u = new IntersectionObserver(es => es.forEach(e => console.log('u', e.target.id)));
         u.observe($('top')); u.unobserve($('top'));
         window.d = new IntersectionObserver(es => es.forEach(e => console.log('d', e.target.id)));
         d.observe($('top')); d.disconnect();
         console.log(JSON.stringify(t.thresholds), m.rootMargin)",
    );
    p.advance(5);
    let got: Vec<_> = p.info().into_iter().collect();
    assert_eq!(
        got,
        [
            "[0.25,1] 0px 0px 1500px 0px",
            "t half true 0.5",
            "m below true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn intersection_options_are_checked() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const err = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         console.log(err(() => new IntersectionObserver(() => {}, { threshold: 2 })),
                     err(() => new IntersectionObserver(() => {}, { rootMargin: 'lots' })),
                     err(() => new IntersectionObserver(5)),
                     err(() => new IntersectionObserver(() => {}, { root: {} })),
                     err(() => new IntersectionObserver(() => {}).observe({})),
                     err(() => new IntersectionObserver(() => {}, { rootMargin: '10% 5px', threshold: 0.5 })),
                     err(() => new ResizeObserver()))",
    );
    assert_eq!(
        got,
        ["RangeError SyntaxError TypeError TypeError TypeError ok TypeError"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn resize_reports_the_size_first_and_on_change_but_not_a_zero_size_at_first() {
    let mut p = Page::open(
        "<body style='margin:0'><div id=a style='width:100px;height:50px'></div>
         <div id=z style='width:0;height:0'></div><script>0</script></body>",
    );
    p.run(
        "const $ = id => document.getElementById(id);
         window.ro = new ResizeObserver((es, o) => es.forEach(e =>
           console.log('ro', e.target.id, e.contentRect.width, e.contentRect.height,
                       e.borderBoxSize[0].inlineSize, e.contentBoxSize[0].blockSize, o === ro,
                       e instanceof ResizeObserverEntry)));
         ro.observe($('a')); ro.observe($('z'))",
    );
    p.advance(5);
    assert_eq!(
        p.info(),
        ["ro a 100 50 100 50 true true"],
        "{:?}",
        p.lines()
    );
    p.run("document.getElementById('a').style.width = '200px'");
    p.advance(20);
    p.advance(5);
    assert_eq!(
        p.info(),
        [
            "ro a 100 50 100 50 true true",
            "ro a 200 50 200 50 true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_throwing_callback_is_reported_and_the_others_still_run() {
    let mut p = Page::open("<div id=a>a</div><script>0</script>");
    p.run(
        "const a = document.getElementById('a');
         new IntersectionObserver(() => { throw new Error('boom'); }).observe(a);
         new IntersectionObserver(es => console.log('second', es.length)).observe(a)",
    );
    p.advance(5);
    assert!(p.has("second 1"), "{:?}", p.lines());
    assert!(
        p.lines().iter().any(|l| l.contains("uncaught Error: boom")),
        "{:?}",
        p.lines()
    );
}

/// Ticks only when the page asks for one, within a few frames: no tick a real loop would
/// not make.
fn settle(p: &mut Page) {
    for _ in 0..10 {
        match p.b.next_wake() {
            Some(w) if w <= 2 * super::super::observe::FRAME_MS => p.advance(w),
            _ => break,
        }
    }
}

#[test]
fn a_change_made_by_script_is_seen_without_an_outside_tick() {
    let mut p = Page::open("<body style='margin:0'><script>0</script></body>");
    p.run(
        "window.el = document.createElement('div');
         el.style.cssText = 'width:100px;height:20px';
         document.body.appendChild(el);
         new ResizeObserver(es => console.log('ro', es[0].contentRect.width)).observe(el);
         new IntersectionObserver(es => console.log('io', es[0].isIntersecting)).observe(el)",
    );
    settle(&mut p);
    assert_eq!(p.info(), ["ro 100", "io true"], "{:?}", p.lines());
    p.run("el.style.width = '300px'; el.style.marginTop = '5000px'");
    settle(&mut p);
    assert_eq!(
        p.info(),
        ["ro 100", "io true", "ro 300", "io false"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn at_the_cap_detached_elements_make_room() {
    let mut p = Page::open("<div id=a>a</div><script>0</script>");
    p.run(
        "const o = new IntersectionObserver(es => console.log('seen', es.length,
             es.some(e => e.target.id === 'a')));
         for (let i = 0; i < 512; i++) o.observe(document.createElement('i'));
         o.observe(document.getElementById('a'))",
    );
    p.advance(5);
    // The 512 detached ones went to make room; `a` is the only one left.
    assert!(p.has("seen 1 true"), "{:?}", p.lines());
}

#[test]
fn page_setters_on_the_prototypes_do_not_run_while_entries_are_made() {
    // A setter on `Object.prototype` (or `Array.prototype`) that calls back into the observer:
    // the host must not assign through it while it holds its observers.
    let mut p = Page::open("<div id=a>a</div><div id=b>b</div><script>0</script>");
    p.run(
        "window.hits = 0;
         const a = document.getElementById('a'), b = document.getElementById('b');
         window.io = new IntersectionObserver(es => console.log('io', es.length, hits));
         for (const k of ['target', 'time', 'isIntersecting', 'x', 'inlineSize'])
           Object.defineProperty(Object.prototype, k, { set(v) { hits++; io.disconnect(); io.observe(b); },
                                                       configurable: true });
         Object.defineProperty(Array.prototype, '0', { set(v) { hits++; io.unobserve(a); },
                                                     configurable: true });
         io.observe(a); io.observe(b);
         new ResizeObserver(es => console.log('ro', es.length, hits)).observe(a)",
    );
    p.advance(50);
    assert!(p.has("io 2 0"), "{:?}", p.lines());
    assert!(p.has("ro 1 0"), "{:?}", p.lines());
}

#[test]
fn resize_reports_the_content_box_so_copying_it_settles() {
    let mut p = Page::open(
        "<body style='margin:0'><div id=a style='width:100px;height:20px;padding:10px;border:2px solid'></div>
         <script>0</script></body>",
    );
    p.run(
        "const a = document.getElementById('a');
         new ResizeObserver(es => { const e = es[0];
           console.log('ro', e.contentRect.width, e.contentRect.x, e.contentBoxSize[0].inlineSize,
                       e.borderBoxSize[0].inlineSize);
           a.style.width = e.contentRect.width + 'px'; }).observe(a)",
    );
    p.advance(200);
    let ro: Vec<_> = p
        .info()
        .into_iter()
        .filter(|l| l.starts_with("ro "))
        .collect();
    assert_eq!(ro, ["ro 100 10 100 124"], "{:?}", p.lines());
}

#[test]
fn checks_come_once_a_frame_even_when_callbacks_keep_changing_sizes() {
    let mut p = Page::open(
        "<body style='margin:0'><div id=a style='width:10px;height:10px'></div><script>0</script></body>",
    );
    p.run(
        "const a = document.getElementById('a'); window.n = 0;
         new ResizeObserver(() => { n++; a.style.width = (n % 2 ? 20 : 10) + 'px'; }).observe(a)",
    );
    p.advance(160);
    let got = p.run("console.log('n', n)");
    let n: u32 = got[0].trim_start_matches("n ").parse().unwrap();
    // About one a frame (16 ms) over 160 ms, not one a tick.
    assert!((3..=12).contains(&n), "{n} reports: {:?}", p.lines());
}

#[test]
fn thresholds_convert_and_are_capped_and_the_document_root_is_the_viewport() {
    let mut p = Page::open("<div id=a>a</div><script>0</script>");
    p.run(
        "const many = Array.from({ length: 300 }, (_, i) => i / 299);
         const t = new IntersectionObserver(() => {}, { threshold: many }).thresholds;
         console.log(t.length, t[0], t[t.length - 1],
                     JSON.stringify(new IntersectionObserver(() => {}, { threshold: '0.5' }).thresholds));
         new IntersectionObserver(es => console.log('doc', es[0].isIntersecting, es[0].rootBounds.height),
                                  { root: document }).observe(document.getElementById('a'))",
    );
    p.advance(50);
    assert!(p.has("128 0 1 [0.5]"), "{:?}", p.lines());
    assert!(p.has("doc true 600"), "{:?}", p.lines());
}

#[test]
fn a_clock_that_goes_back_starts_a_new_frame() {
    let mut p = Page::open("<div id=a>a</div><script>0</script>");
    p.b.set_clock(10_000.0);
    p.run(
        "new IntersectionObserver(es => console.log('io', es[0].isIntersecting))
           .observe(document.getElementById('a'))",
    );
    p.b.tick();
    p.b.tick();
    assert!(p.has("io true"), "{:?}", p.lines());
    // The clock goes back (a new page's, say): the tick at 0 is a new frame, so the next
    // look is a frame later, not 10 s later.
    p.b.set_clock(0.0);
    p.run(
        "new IntersectionObserver(es => console.log('again', es[0].isIntersecting))
           .observe(document.getElementById('a'))",
    );
    let wake = p.b.next_wake();
    assert!(wake.is_some_and(|w| w <= 16), "{wake:?}");
    p.b.set_clock(16.0);
    p.b.tick();
    assert!(p.has("again true"), "{:?}", p.lines());
}
