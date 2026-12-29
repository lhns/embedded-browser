//! The host through the real `Browser` with a fixture `Net`: scripts, console, timers,
//! microtasks, the probe's bindings, events and the stop policy.

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::embedded_graphics_core::prelude::Point;
use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, LogLevel, LogLine, NoStore, ScriptHost, TouchEvent};

use super::{HostOptions, QuickJsHost};

/// A `BlobStore` over a shared map, for tests of what a store keeps across pages.
#[derive(Clone, Default)]
pub(crate) struct MapStore(pub(crate) Rc<RefCell<std::collections::HashMap<String, Vec<u8>>>>);

impl embedded_browser::BlobStore for MapStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        self.0.borrow().get(key).cloned()
    }
    fn put(
        &mut self,
        key: &str,
        value: &[u8],
        _class: embedded_browser::Class,
    ) -> embedded_browser::Put {
        self.0.borrow_mut().insert(key.to_owned(), value.to_vec());
        embedded_browser::Put::Stored
    }
    fn remove(&mut self, key: &str) {
        self.0.borrow_mut().remove(key);
    }
}

type B = Browser<FixtureNet, NoStore, QuickJsHost>;

const URL: &str = "http://dev.local/";

struct Page {
    b: B,
    log: Rc<RefCell<Vec<LogLine>>>,
    clock: f64,
}

impl Page {
    fn open(html: &str) -> Self {
        Self::with(html, HostOptions::default())
    }

    fn with(html: &str, options: HostOptions) -> Self {
        Self::with_config(html, options, Config::default())
    }

    fn with_config(html: &str, options: HostOptions, config: Config) -> Self {
        let mut net = FixtureNet::new();
        net.page(URL, 200, &[("content-type", "text/html")], html.as_bytes());
        net.page(
            "http://dev.local/two",
            200,
            &[("content-type", "text/html")],
            b"<p id=two>two</p><script>console.log('two ran')</script>",
        );
        // A stylesheet for the CSSOM tests (`link.sheet`).
        net.page(
            "http://dev.local/s.css",
            200,
            &[("content-type", "text/css")],
            b"em { color: red }",
        );
        // A classic script for the order tests (`defer`, `async`).
        net.page(
            "http://dev.local/said.js",
            200,
            &[("content-type", "text/javascript")],
            b"console.log('said', document.currentScript.id)",
        );
        let mut b = Browser::new(config, net).with_scripts(QuickJsHost::new(options));
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        b.set_logger(move |line| l.borrow_mut().push(line));
        b.set_clock(0.0);
        b.load(URL);
        let mut p = Self { b, log, clock: 0.0 };
        p.settle();
        p
    }

    /// Ticks until the page is idle and `load` has fired.
    fn settle(&mut self) {
        for _ in 0..200 {
            self.b.tick();
        }
        assert!(self.b.is_idle(), "page did not settle");
    }

    /// Advances the virtual clock by `ms`, ticking at each timer due on the way.
    fn advance(&mut self, ms: u64) {
        let end = self.clock + ms as f64;
        loop {
            self.b.tick();
            let next = self.b.next_wake().map(|w| self.clock + w as f64);
            match next {
                Some(t) if t <= end => self.clock = t.max(self.clock),
                _ => break,
            }
            self.b.set_clock(self.clock);
        }
        self.clock = end;
        self.b.set_clock(end);
        self.b.tick();
    }

    fn tap(&mut self, x: i32, y: i32) {
        let p = Point::new(x, y);
        self.b.touch(TouchEvent::Down(p));
        self.b.touch(TouchEvent::Up(p));
        self.b.tick();
    }

    /// Console lines (and other log lines), in order.
    fn lines(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|l| l.message.clone())
            .collect()
    }

    fn info(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .filter(|l| l.level == LogLevel::Info)
            .map(|l| l.message.clone())
            .collect()
    }

    /// Runs `source` in the page at the next tick; the info lines it logged.
    fn run(&mut self, source: &str) -> Vec<String> {
        let before = self.info().len();
        self.b.host_mut().queue_eval(source);
        self.b.tick();
        self.info()[before..].to_vec()
    }

    fn has(&self, needle: &str) -> bool {
        self.lines().iter().any(|l| l.contains(needle))
    }

    /// Value strings in the JS heap by QuickJS's count, after a collection: a string held
    /// `n` times counts `1/n` each time, and atoms are not counted.
    fn js_strings(&mut self) -> i64 {
        let r = self.b.host_mut().memory_report().expect("a page");
        let at = r.find(", strings ").expect("strings in the report") + ", strings ".len();
        r[at..].split(' ').next().unwrap().parse().unwrap()
    }
}

#[test]
fn listeners_of_one_type_share_its_string() {
    let mut p = Page::open("<div id=d></div><script>globalThis.fs = [];</script>");
    let before = p.js_strings();
    // A type made at run time, so the page holds no literal of it.
    let got = p.run(
        "const d = document.getElementById('d');
         for (let i = 0; i < 300; i++) { const f = () => {}; fs.push(f); d.addEventListener(['c', 'l', 'i', 'c', 'k'].join(''), f); }
         let n = 0; d.addEventListener('click', () => n++); d.dispatchEvent(new Event('click')); console.log(n);",
    );
    assert_eq!(got, ["1"], "{:?}", p.lines());
    let after = p.js_strings();
    // One string for the type (its atom, not counted), not one per listener.
    assert!(after - before < 30, "{before} -> {after}");
    // Removing by an equal type still finds the listener.
    let got = p.run(
        "for (const f of fs) d.removeEventListener('click', f);
         let m = 0; for (const f of fs) d.addEventListener('click', () => m++, { once: true });
         d.dispatchEvent(new Event('click')); d.dispatchEvent(new Event('click')); console.log(m);",
    );
    assert_eq!(got, ["300"], "{:?}", p.lines());
}

#[test]
fn scripts_run_in_order_then_dom_content_loaded_then_load() {
    let p = Page::open(
        "<script>console.log('a', 1, true, null);
           document.addEventListener('DOMContentLoaded', e => console.log('dcl', e.type));
           addEventListener('DOMContentLoaded', () => console.log('dcl at window'));
           addEventListener('load', () => console.log('load'));</script>
         <p>text</p>
         <script>console.log('b')</script>",
    );
    assert_eq!(
        p.info(),
        [
            "a 1 true null",
            "b",
            "dcl DOMContentLoaded",
            "dcl at window",
            "load"
        ]
    );
    assert!(p.b.host().is_running());
}

#[test]
fn console_levels_reach_the_logger() {
    let p = Page::open(
        "<script>console.warn('w'); console.error('e'); console.debug('d');
         console.info({toString() { return 'obj' }})</script>",
    );
    let got: Vec<(LogLevel, String)> = p
        .log
        .borrow()
        .iter()
        .map(|l| (l.level, l.message.clone()))
        .collect();
    assert_eq!(
        got,
        [
            (LogLevel::Warn, "w".into()),
            (LogLevel::Error, "e".into()),
            (LogLevel::Debug, "d".into()),
            (LogLevel::Info, "obj".into()),
        ]
    );
}

#[test]
fn an_uncaught_error_is_logged_and_later_scripts_still_run() {
    let p = Page::open(
        "<script>null.x</script><script>throw new RangeError('r')</script>
         <script>Promise.reject(new Error('in a job'))</script>
         <script>console.log('after')</script>",
    );
    assert!(p.has("js: uncaught TypeError"), "{:?}", p.lines());
    assert!(p.has("js: uncaught RangeError: r"));
    assert!(p.info().contains(&"after".to_string()));
}

#[test]
fn microtasks_run_at_the_end_of_each_entry() {
    let p = Page::open(
        "<script>Promise.resolve().then(() => console.log('then'));
           queueMicrotask(() => console.log('micro'));
           console.log('sync')</script>
         <script>console.log('next script')</script>",
    );
    assert_eq!(p.info(), ["sync", "then", "micro", "next script"]);
}

#[test]
fn timers_run_on_the_engine_clock() {
    let mut p = Page::open(
        "<script>
           setTimeout((a, b) => console.log('t100', a, b), 100, 'x', 2);
           setTimeout(() => console.log('t50'), 50);
           const gone = setTimeout(() => console.log('never'), 10);
           clearTimeout(gone);
           let n = 0;
           const i = setInterval(() => { console.log('i' + ++n); if (n == 3) clearInterval(i); }, 40);
           setTimeout(() => setTimeout(() => console.log('nested'), 0), 200);
         </script>",
    );
    assert!(p.info().is_empty(), "nothing before time passes");
    assert_eq!(p.b.next_wake(), Some(40));
    p.advance(110);
    assert_eq!(p.info(), ["i1", "t50", "i2", "t100 x 2"]);
    p.advance(200);
    assert_eq!(p.info(), ["i1", "t50", "i2", "t100 x 2", "i3", "nested"]);
    assert_eq!(p.b.next_wake(), None);
}

#[test]
fn a_page_has_at_most_256_timers() {
    let p = Page::open(
        "<script>let ids = [];
           for (let i = 0; i < 300; i++) ids.push(setTimeout(() => {}, 1000));
           console.log(ids.filter(x => x > 0).length, ids[299])</script>",
    );
    assert_eq!(p.info(), ["256 0"]);
    assert!(p.has("timer refused"));
}

#[test]
fn the_probe_bindings_read_and_change_the_document() {
    let p = Page::open(
        "<div id=box class=c><span>one</span></div>
         <script>
           const box = document.querySelector('#box');
           console.log(box.tagName, box.id, box.nodeType, document.nodeType);
           console.log(box.innerHTML);
           console.log(box === document.querySelector('div.c'), box.parentNode === document.body);
           box.innerHTML = '<b id=made>two</b> three';
           console.log(box.textContent, document.querySelector('#made').parentNode === box);
           console.log(document.querySelector('#none'));
           try { document.querySelector('['); } catch (e) { console.log(e.name); }
         </script>",
    );
    assert_eq!(
        p.info(),
        [
            "DIV box 1 9",
            "<span>one</span>",
            "true true",
            "two three true",
            "null",
            "SyntaxError"
        ]
    );
    assert!(p.b.element_by_id("made").is_some());
}

#[test]
fn table_members_check_this_and_arguments_and_reflect_attributes() {
    let p = Page::open(
        "<section id=box></section>
         <script>
           const box = document.querySelector('#box');
           const err = f => { try { f(); return 'no error'; } catch (e) { return e.name; } };
           const get = (o, k) => Object.getOwnPropertyDescriptor(o, k).get;
           console.log(err(() => get(Object.getPrototypeOf(Object.getPrototypeOf(box)), 'nodeType').call({})),
                       err(() => box.querySelector()), err(() => box.addEventListener('x', 1)),
                       err(() => box.addEventListener('x', null)));
           box.id = 'renamed';
           console.log(box.id, document.querySelector('#renamed') === box, Object.keys(Object.getPrototypeOf(box)).join());
           console.log(typeof setTimeout, setTimeout.length, box.querySelector.name, 'querySelector' in box);
         </script>",
    );
    // `attachInternals` joins `HTMLElement`'s members with custom elements.
    let members = "style,dataset,hidden,innerText,click,focus,blur,getBoundingClientRect,getClientRects,scrollIntoView";
    let members = match cfg!(feature = "js-custom-elements") {
        true => format!("{members},attachInternals"),
        false => members.to_owned(),
    };
    assert_eq!(
        p.info(),
        [
            "TypeError TypeError TypeError no error".to_owned(),
            format!("renamed true {members}"),
            "function 1 querySelector true".to_owned()
        ]
    );
}

#[test]
fn a_click_reaches_listeners_and_can_prevent_the_default() {
    let mut p = Page::open(
        "<a id=link href=two style='display:block;width:200px;height:100px'>go</a>
         <script>
           const a = document.querySelector('#link');
           a.addEventListener('click', e => {
             console.log('click', e.target.id, e.currentTarget === a);
             e.preventDefault();
           });
           document.body.addEventListener('click', e => console.log('bubbled', e.target.id, e.defaultPrevented));
           addEventListener('click', e => console.log('window'));
         </script>",
    );
    p.tap(50, 50);
    p.settle();
    assert_eq!(p.info(), ["click link true", "bubbled link true", "window"]);
    assert!(
        p.b.url().is_some_and(|u| u == URL),
        "the link was not followed"
    );
}

#[test]
fn stop_propagation_stops_bubbling() {
    let mut p = Page::open(
        "<div id=d style='width:200px;height:100px'>x</div>
         <script>
           document.querySelector('#d').addEventListener('click', e => e.stopPropagation());
           document.body.addEventListener('click', () => console.log('bubbled'));
         </script>",
    );
    p.tap(50, 50);
    assert!(p.info().is_empty());
}

#[test]
fn out_of_memory_stops_the_scripts_and_the_page_stays() {
    let (options, config) = small_heap();
    let mut p = Page::with_config(
        "<p id=kept>kept</p>
         <script>
           setTimeout(() => { globalThis.a = []; for (;;) a.push({x: a.length}); }, 10);
           setTimeout(() => console.log('after'), 20);
         </script>",
        options,
        config,
    );
    p.advance(30);
    assert!(p.has("out of memory"), "{:?}", p.lines());
    assert!(p.has("js: scripts stopped (out of memory"));
    assert!(!p.b.host().is_running());
    assert!(!p.info().contains(&"after".to_string()));
    assert!(p.b.element_by_id("kept").is_some());
    assert_eq!(p.b.next_wake(), None);
}

/// A 2 MB page, whose room a filling loop reaches fast, and a callback budget far longer
/// than that, so a loaded machine cannot turn the out of memory into an interrupt.
fn small_heap() -> (HostOptions, Config) {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let options = HostOptions {
        callback_ms: 60_000,
        ..HostOptions::default()
    };
    (options, config)
}

/// When QuickJS can still build the error object, out of memory is an `InternalError`, and
/// the same policy applies.
#[test]
fn an_out_of_memory_internal_error_also_stops_a_full_heap() {
    let (options, config) = small_heap();
    let mut p = Page::with_config(
        "<script>
           setTimeout(() => {
             globalThis.keep = [];
             try { for (;;) keep.push('y'.repeat(2048)); } catch (e) {}
             keep.length -= 20;
             'x'.repeat(300 << 10);
           }, 10);
           setTimeout(() => console.log('after'), 20);
         </script>",
        options,
        config,
    );
    p.advance(30);
    assert!(
        p.has("js: uncaught InternalError: out of memory"),
        "{:?}",
        p.lines()
    );
    assert!(
        p.has("js: scripts stopped (out of memory"),
        "{:?}",
        p.lines()
    );
    assert!(!p.info().contains(&"after".to_string()));
}

#[test]
fn out_of_memory_that_the_gc_takes_back_is_an_ordinary_error() {
    let (options, config) = small_heap();
    let mut p = Page::with_config(
        "<script>
           setTimeout(() => { let a = []; for (;;) a.push({x: a.length}); }, 10);
           setTimeout(() => console.log('after'), 20);
         </script>",
        options,
        config,
    );
    p.advance(30);
    assert!(p.has("out of memory"), "{:?}", p.lines());
    assert!(!p.has("scripts stopped"), "{:?}", p.lines());
    assert!(p.info().contains(&"after".to_string()));
    assert!(p.b.host().is_running());
}

#[test]
fn three_interrupts_stop_the_scripts() {
    let options = HostOptions {
        callback_ms: 20,
        ..HostOptions::default()
    };
    let mut p = Page::with(
        "<script>
           let n = 0;
           const i = setInterval(() => { console.log('run ' + ++n); try { for (;;) {} } catch (e) {} }, 10);
         </script>",
        options,
    );
    p.advance(100);
    assert_eq!(p.info(), ["run 1", "run 2", "run 3"]);
    assert!(p.has("interrupted"));
    assert!(p.has("js: scripts stopped (interrupted 3 times within a minute)"));
    assert!(!p.b.host().is_running());
}

/// A handler that passes its budget now and then (one whose work grows with the page) is not a
/// runaway: the interrupts count within a minute of engine clock, not over the page's life.
#[test]
fn interrupts_far_apart_do_not_stop_the_scripts() {
    let options = HostOptions {
        callback_ms: 20,
        ..HostOptions::default()
    };
    let mut p = Page::with(
        "<script>
           let n = 0;
           setInterval(() => { n++; try { for (;;) {} } catch (e) {} }, 40_000);
           setInterval(() => {}, 1_000);
         </script>",
        options,
    );
    p.advance(400_000);
    assert!(p.has("interrupted"), "{:?}", p.lines());
    assert!(!p.has("scripts stopped"), "{:?}", p.lines());
    assert!(p.b.host().is_running());
    assert_eq!(p.run("console.log(n)"), ["10"]);
}

/// Three within a minute stop the page even with healthy entries between them (a consecutive
/// count would never see three in a row).
#[test]
fn three_interrupts_within_a_minute_stop_the_scripts_between_healthy_entries() {
    let options = HostOptions {
        callback_ms: 20,
        ..HostOptions::default()
    };
    let mut p = Page::with(
        "<script>
           setInterval(() => { try { for (;;) {} } catch (e) {} }, 15_000);
           setInterval(() => {}, 1_000);
         </script>",
        options,
    );
    p.advance(50_000);
    assert!(
        p.has("js: scripts stopped (interrupted 3 times within a minute)"),
        "{:?}",
        p.lines()
    );
}

#[test]
fn the_load_budget_stops_slow_pages() {
    let options = HostOptions {
        load_ms: 60,
        ..HostOptions::default()
    };
    let spin = "<script>{ const t = Date.now(); while (Date.now() - t < 40) {} console.log('spun'); }</script>";
    let p = Page::with(&format!("{spin}{spin}{spin}"), options);
    // The third script never runs (a slow machine may stop after the first already).
    let spun = p.info().len();
    assert!((1..=2).contains(&spun), "{:?}", p.lines());
    assert!(p.has("js: scripts stopped (over the 60 ms load budget)"));
}

#[test]
fn the_load_budget_ends_with_the_load_event() {
    let options = HostOptions {
        load_ms: 60,
        ..HostOptions::default()
    };
    let mut p = Page::with(
        "<script>setInterval(() => { const t = Date.now(); while (Date.now() - t < 30) {} }, 10)</script>",
        options,
    );
    p.advance(200);
    assert!(!p.has("scripts stopped"), "{:?}", p.lines());
    assert!(p.b.host().is_running());
}

#[test]
fn navigation_drops_the_context_and_its_timers() {
    let mut p = Page::open("<script>setInterval(() => console.log('tick'), 50)</script>");
    p.advance(60);
    assert_eq!(p.info(), ["tick"]);
    p.b.load("http://dev.local/two");
    assert!(
        !p.b.host().is_running(),
        "the old context is gone at navigation start"
    );
    p.settle();
    p.advance(200);
    assert_eq!(p.info(), ["tick", "two ran"]);
    assert!(p.b.host().is_running());
}

#[test]
fn the_js_heap_is_what_the_page_leaves() {
    // One budget (docs/js/j2-design.md section 4): past the old 1.5 MB slice, up to what the
    // 4 MB page leaves; past that, out of memory and the page stays.
    let mut config = Config::default();
    config.limits.page_heap = 4 << 20;
    let p = Page::with_config(
        "<p>x</p><script>globalThis.big = 'x'.repeat(2 << 20); console.log(big.length);         try { globalThis.huge = 'y'.repeat(5 << 20) } catch (e) { console.log('refused') }</script>",
        HostOptions::default(),
        config,
    );
    assert!(p.has(&(2 << 20).to_string()), "{:?}", p.lines());
    let meter = p.b.host().meter().unwrap();
    assert!(
        meter.used() > 2 << 20 && meter.used() <= 4 << 20,
        "{}",
        meter.used()
    );
    assert!(meter.used() <= meter.limit());
}

#[test]
fn a_dom_write_refused_for_room_is_retried_after_a_gc() {
    // Cyclic garbage (only a collection frees cycles) takes most of the room the page leaves;
    // the `innerHTML` write needs more than is left, and succeeds after the host's GC and retry.
    let mut config = Config::default();
    config.limits.page_heap = 3 << 20;
    let p = Page::with_config(
        "<p id=p>x</p><script>
         function junk() { const a = {}; const b = { a }; a.b = b; a.pad = 'x'.repeat(16 << 10); return a }
         const html = '<b title=' + 'y'.repeat(200 << 10) + '>y</b>';
         let keep = []; for (let i = 0; i < 120; i++) keep.push(junk());
         // Nothing allocates between dropping the garbage and the write, so QuickJS's own
         // collection (paced near the limit) cannot free it first.
         const el = document.querySelector('#p');
         keep = null;
         try { el.innerHTML = html;
               console.log('written') } catch (e) { console.log('refused: ' + e) }</script>",
        HostOptions::default(),
        config,
    );
    assert!(p.has("written"), "{:?}", p.lines());
    assert!(super::table::retries() > 0, "the write needed the GC");
    // Not refused after all: no refusal is logged (`ha-fit` counts those lines).
    assert!(!p.has("write refused"), "{:?}", p.lines());
}

#[test]
fn refused_writes_caught_in_a_loop_do_not_collect_at_each() {
    // A live string leaves no room for the attribute however often the page collects; the
    // page catches the refusal 300 times. The retry's collection is paced by the meter's
    // growth, which catching does not make.
    let mut config = Config::default();
    config.limits.page_heap = 3 << 20;
    let before = super::table::retry_collections();
    let p = Page::with_config(
        "<p id=p>x</p><script>
         globalThis.live = 'x'.repeat(2 << 20);
         const v = 'y'.repeat(400 << 10), p = document.querySelector('#p');
         let refused = 0;
         for (let i = 0; i < 300; i++) { try { p.setAttribute('data-v', v) } catch (e) { refused++ } }
         console.log('refused ' + refused);</script>",
        HostOptions::default(),
        config,
    );
    assert!(p.has("refused 300"), "{:?}", p.lines());
    let collections = super::table::retry_collections() - before;
    assert!(collections <= 2, "{collections} collections");
}

#[test]
fn throwaway_detached_trees_many_times_the_budget_are_swept_without_refusals() {
    // Each tree's wrappers die by reference count at once; the sweep at a refused write gives
    // their charge back, whether or not the retry collects.
    let mut config = Config::default();
    config.limits.page_heap = 3 << 20;
    let p = Page::with_config(
        "<p id=p>x</p><script>
         const v = 'z'.repeat(4000);
         let made = 0;
         for (let i = 0; i < 200; i++) {
           const d = document.createElement('div');
           for (let j = 0; j < 5; j++) d.appendChild(document.createElement('span')).setAttribute('data-v', v);
           made++;
         }
         console.log('made ' + made);</script>",
        HostOptions::default(),
        config,
    );
    assert!(p.has("made 200"), "{:?}", p.lines());
    assert!(!p.has("write refused"), "{:?}", p.lines());
}

#[test]
fn cyclic_garbage_past_a_mostly_live_heap_is_collected_before_the_limit() {
    // 3 MB stay live, then cycles that are garbage at once keep coming. QuickJS would next
    // collect at 1.5 times the live heap, past the 4 MB page's limit: without pacing the
    // garbage ran into it and the script got out of memory.
    let mut config = Config::default();
    config.limits.page_heap = 4 << 20;
    let p = Page::with_config(
        "<p>x</p><script>
         function cycle() { const a = {}; const b = { a }; a.b = b; a.pad = 'x'.repeat(4 << 10); return a }
         const keep = []; for (let i = 0; i < 700; i++) keep.push(cycle());
         try { for (let i = 0; i < 2000; i++) cycle(); console.log('allocated') }
         catch (e) { console.log('failed: ' + e) }</script>",
        HostOptions::default(),
        config,
    );
    assert!(p.has("allocated"), "{:?}", p.lines());
}

/// Without `JS_UpdateStackTop` on entry, the JS stack limit counts from where the runtime was
/// made, and an entry from deeper in the native stack would fail at once.
#[test]
fn an_entry_deeper_than_the_js_stack_limit_still_runs() {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            let mut p = Page::open(
                "<script>function depth() {
                   let d = 0;
                   function g(n) { d = n; g(n + 1) }
                   try { g(0) } catch (e) {}
                   return d;
                 }
                 console.log(depth());
                 setTimeout(() => console.log(depth()), 10)</script>",
            );
            fn deep(p: &mut Page, n: usize) {
                let pad = [0u8; 4096];
                std::hint::black_box(&pad);
                if n == 0 {
                    p.advance(20);
                } else {
                    deep(p, n - 1);
                }
            }
            // 100 frames of 4 KB: well past the 256 KB limit below the runtime's creation.
            deep(&mut p, 100);
            let depths: Vec<u32> = p.info().iter().map(|l| l.parse().unwrap()).collect();
            assert_eq!(depths.len(), 2, "{:?}", p.lines());
            assert!(depths[0] > 20, "{depths:?}");
            assert!(
                depths[1] * 10 >= depths[0] * 9,
                "the deep entry has the full stack: {depths:?}"
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The boards' stack probe page (testpages/js/stack-probe.html) works as they expect.
#[test]
fn the_stack_probe_page_recurses_to_the_limit_and_parses_at_depth() {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            let mut p = Page::open(include_str!("../../../../testpages/js/stack-probe.html"));
            assert_eq!(p.info(), ["probe: BODY ready"]);
            p.tap(50, 50);
            let line = p.info().pop().unwrap();
            let n: u32 = line
                .strip_prefix("probe: recursion ")
                .and_then(|l| l.split(' ').next())
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("{line}"));
            assert!(n > 20, "{line}");
            assert!(line.ends_with(&format!("then <b>{n}</b>")), "{line}");
            assert!(p.b.host().is_running());
        })
        .unwrap()
        .join()
        .unwrap();
}
#[test]
fn default_options_are_the_designs_budgets() {
    let limits = Config::default().limits;
    let o = HostOptions::new(&limits);
    assert_eq!(
        (o.stack, o.script_ms, o.callback_ms, o.load_ms),
        (256 << 10, 2_000, 200, 5_000)
    );
    assert_eq!((o.interrupts, o.interrupt_window_ms), (3, 60_000));
    assert_eq!(limits.js_tick_ms, 30);
    assert_eq!(super::engine_stack(o.stack), 768 << 10);
}

#[test]
fn the_large_sites_preset_applies() {
    let limits = Config::default().limits;
    let o = HostOptions::large_sites(&limits);
    assert_eq!(
        (o.stack, o.script_ms, o.callback_ms, o.load_ms),
        (512 << 10, 30_000, 2_000, 180_000)
    );
    // The rest as the defaults.
    let d = HostOptions::new(&limits);
    assert_eq!(
        (o.memory, o.interrupts, o.interrupt_window_ms),
        (d.memory, d.interrupts, d.interrupt_window_ms)
    );
    assert_eq!(super::engine_stack(o.stack), 1024 << 10);
    // A page runs under it, and its callback budget is the preset's: a 300 ms callback (over
    // the default's 200 ms) is not interrupted.
    let mut p = Page::with(
        "<script>setTimeout(() => { const t = Date.now(); while (Date.now() - t < 300); console.log('done'); }, 10);</script>",
        o,
    );
    p.advance(600);
    assert!(p.has("done"));
    assert!(!p.has("interrupted"));
}

mod computed;
mod cssom;
mod documents;
mod dom;
mod forms;
mod gaps;
#[cfg(feature = "js-intl")]
mod intl;
mod mutation;
mod observe;
#[cfg(feature = "js-shadow-dom")]
mod shadow;
mod streams;
mod wc;
mod web;
mod window;
mod zone;

/// Without `js-intl` there is no `Intl`, and the built-ins keep QuickJS's own members (the
/// default image does not change).
#[cfg(not(feature = "js-intl"))]
#[test]
fn there_is_no_intl_without_the_feature() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "console.log(typeof Intl, 'Intl' in globalThis,
           typeof Date.prototype.toLocaleString, typeof ''.localeCompare,
           (1234.5).toLocaleString(), 'a'.localeCompare('b'))",
    );
    assert_eq!(
        got,
        ["undefined false function function 1234.5 -1"],
        "{:?}",
        p.lines()
    );
}

/// Cold bodies are evicted when the JS heap is short of room under its limit, not merely
/// because it holds over half of it (ADR 0018, amendment 2026-12-08): a page with room keeps
/// its bodies and does not read them again.
#[cfg(feature = "js-lazy-functions")]
#[test]
fn cold_bodies_are_evicted_only_when_room_is_short() {
    use crate::Engine;
    let mut p = Page::open("<script>function f() { return 1 } f(); globalThis.held = [];</script>");
    let state = |p: &Page| {
        let page = p.b.host().page.as_ref().expect("a page");
        (
            page.engine.heap().current,
            page.meter.limit(),
            page.cold_passes.get(),
        )
    };
    // Holds ArrayBuffers until the room under the limit is at most `room`.
    let fill_to = |p: &mut Page, room: usize| loop {
        let (current, limit, _) = state(p);
        let left = limit.saturating_sub(current);
        if left <= room {
            return;
        }
        let n = (left - room).min(64 << 10);
        p.run(&format!("held.push(new ArrayBuffer({n}))"));
    };
    let (_, limit, _) = state(&p);
    let margin = (4 << 20).min(limit / 4);
    // Over half the limit, with room above the margin: no pass.
    fill_to(&mut p, margin + (limit / 2 - margin) / 2);
    let (current, limit, before) = state(&p);
    assert!(
        current > limit / 2 && limit - current > margin,
        "{current} of {limit}"
    );
    p.b.host_mut().gc();
    assert_eq!(
        state(&p).2,
        before,
        "evicted with {} B of room",
        limit - current
    );
    // Under the margin: a pass.
    fill_to(&mut p, margin / 2);
    let (current, limit, before) = state(&p);
    assert!(limit - current < margin, "{current} of {limit}");
    p.b.host_mut().gc();
    assert_eq!(
        state(&p).2,
        before + 1,
        "kept with {} B of room",
        limit - current
    );
}
