//! The core's [`ScriptHost`] over QuickJS-ng (docs/js/j2-design.md, sections 1 and 4).
//!
//! One runtime and context per document, made when its scripts are about to run and dropped
//! at the next navigation. Every call into JS goes through [`Page::enter`]: it lends the
//! bindings the core's [`HostCx`], moves the JS stack limit's origin to the current stack
//! (`JS_UpdateStackTop`) and arms the time budget. After each entry the page is stopped,
//! and stays a static page, when it ran out of memory, was interrupted three times within a
//! minute or used up its load budget.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use embedded_browser::{
    DomEvent, EventKind, HostCx, JsMeter, LogLevel, LogLine, NetError, NodeHandle, Outcome,
    PageScript, ReqId, Response, ScriptHost, StreamEvent, js_slack,
};
use rquickjs::{Array, Ctx, Persistent, Value, qjs};

use crate::quickjs::QuickJs;
use crate::{Engine, Limits};

mod attr;
mod bind;
mod computed;
mod cssom;
#[cfg(feature = "js-custom-elements")]
mod custom;
mod date;
mod document;
mod dom_api;
mod encoding;
mod events;
mod form;
#[cfg(feature = "js-intl")]
mod intl;
#[cfg(feature = "js-modules")]
mod modules;
mod mutation;
mod net;
mod node;
mod observe;
mod perf;
#[cfg(feature = "js-api-census")]
mod profile;
// With `js-shadow-dom` only the rule splitter is used (`cssRules`).
#[cfg(feature = "js-shadow-shim")]
#[cfg_attr(feature = "js-shadow-dom", allow(dead_code))]
mod scope;
#[cfg(feature = "js-shadow-shim")]
mod shadow;
#[cfg(any(test, not(target_os = "espidf")))]
mod stats;
mod stubs;
mod table;
mod timers;
#[cfg(feature = "js-dom-traversal")]
mod traversal;
mod views;
mod wc;
mod web;
mod window;

pub use web::local_storage_entry;

use timers::{Fired, Timers};

/// The host's limits (docs/js/j2-design.md, sections 1 and 4).
#[derive(Clone, Debug)]
pub struct HostOptions {
    /// The JS heap's limit when the core sets none. The core does (the shared budget,
    /// docs/js/j2-design.md section 4): through the host's [`JsMeter`], whatever the page
    /// leaves, so this applies only before the core took the meter.
    pub memory: usize,
    /// Native stack the JS may use, counted from each entry.
    pub stack: usize,
    /// Each page script may run this long, compile included.
    pub script_ms: u32,
    /// Each event dispatch, timer or other callback may run this long.
    pub callback_ms: u32,
    /// Time inside JS from the first page script to the end of the `load` handlers. Past it
    /// the page's scripts are stopped.
    pub load_ms: u32,
    /// The page's scripts are stopped at this many interrupted entries within a minute of
    /// engine clock.
    pub interrupts: u32,
    /// What one EventSource's or WebSocket's events may hold while they wait for JS: past it
    /// the stream is closed (1009). One message larger than this closes it too.
    pub stream_queue: usize,
    /// Measurement only: compile page scripts with every body in RAM (lazy bodies off), to
    /// price what they save. On by default.
    #[doc(hidden)]
    #[cfg(feature = "js-lazy-functions")]
    pub lazy: bool,
    /// The engine clock the interrupts count within, in ms.
    pub interrupt_window_ms: u32,
}

/// `js-api-census`: a proxy at the end of each host prototype chain logs the names read there
/// and found nowhere (feature tests included), once per page.
#[cfg(feature = "js-api-census")]
const API_CENSUS: &str = r#"(() => {
  const seen = new Set(), P = Object.prototype, g = globalThis;
  const note = (where, k) => {
    if (typeof k !== 'string') return;
    const key = where + '.' + k;
    if (!seen.has(key)) { seen.add(key); console.warn('api-census: missing ' + key); }
  };
  const label = (r, fixed) => r === g ? 'window' : (fixed || P.toString.call(r).slice(8, -1));
  const end = fixed => new Proxy(Object.create(P), {
    get(t, k, r) { if (!(k in t)) note(label(r, fixed), k); return Reflect.get(t, k, r); },
    has(t, k) { const h = k in t; if (!h) note((fixed || 'node') + ' (in)', k); return h; },
  });
  const hook = (o, fixed) => {
    try {
      let p = o;
      while (Object.getPrototypeOf(p) && Object.getPrototypeOf(p) !== P) p = Object.getPrototypeOf(p);
      Object.setPrototypeOf(p, end(fixed));
    } catch (e) {}
  };
  // Errors a page catches and logs (React's, for one) show where they came from.
  const err = console.error;
  console.error = function (...a) {
    return err.apply(console, a.map(x => x instanceof Error && x.stack
      ? x.name + ': ' + x.message + ' @ ' + String(x.stack).split('\n').slice(0, 3).join(' | ') : x));
  };
  hook(g, 'window');
  hook(EventTarget.prototype);
  hook(Event.prototype);
  for (const n of ['navigator', 'history', 'location', 'CSS', 'console', 'localStorage']) {
    try { if (g[n]) hook(g[n], n); } catch (e) {}
  }
})()"#;

/// The JS stack limit of the default options (docs/js/j2-design.md, section 12).
pub const DEFAULT_JS_STACK: usize = 256 << 10;
/// The JS stack limit of the large-sites preset: what Home Assistant's frontend needed
/// (docs/js/ha-stock-real-host.md).
pub const LARGE_SITES_JS_STACK: usize = 512 << 10;
/// What the engine thread needs besides the JS stack limit: native code that JS calls at its
/// limit and that recurses with the tree (about 264 KB at the parse's 256-level bound, 456
/// and 468 KB measured with a 256 KB limit, 54 KB for the engine alone), plus margin.
const ENGINE_BEYOND_JS_STACK: usize = 512 << 10;

/// The engine thread's stack for a JS stack limit: the engine's own high-water mark with
/// room for the JS stack, plus margin. 768 KB for the default, 1 MB for the large-sites
/// preset.
pub const fn engine_stack(js_stack: usize) -> usize {
    js_stack + ENGINE_BEYOND_JS_STACK
}

impl HostOptions {
    /// The design's budgets, with the heap cap from the browser's limits.
    pub fn new(limits: &embedded_browser::Limits) -> Self {
        Self {
            memory: limits.js_heap,
            stack: DEFAULT_JS_STACK,
            script_ms: 2_000,
            callback_ms: 200,
            load_ms: 5_000,
            interrupts: 3,
            stream_queue: net::STREAM_QUEUE,
            #[cfg(feature = "js-lazy-functions")]
            lazy: true,
            interrupt_window_ms: 60_000,
        }
    }

    /// For big single-page apps (Home Assistant's frontend) on a board with the PSRAM and
    /// the CPU for them: 180 s per page load, 30 s per script, 2 s per callback and a
    /// 512 KB JS stack ([`engine_stack`] gives the thread's size). The per-tick budget stays
    /// `Limits::js_tick_ms`. **A runaway page can hang the panel for that long**: a script
    /// loop is interrupted only after 30 s, and the page is stopped only after three of them.
    pub fn large_sites(limits: &embedded_browser::Limits) -> Self {
        Self {
            stack: LARGE_SITES_JS_STACK,
            script_ms: 30_000,
            callback_ms: 2_000,
            load_ms: 180_000,
            ..Self::new(limits)
        }
    }
}

impl Default for HostOptions {
    fn default() -> Self {
        Self::new(&embedded_browser::Limits::default())
    }
}

/// Runs pages' scripts in QuickJS-ng: `Browser::with_scripts(QuickJsHost::new(options))`.
pub struct QuickJsHost {
    options: HostOptions,
    page: Option<Page>,
    /// The JS heap's live bytes and limit, shared with the core.
    meter: JsMeter,
    /// What `sessionStorage` (and `localStorage` without a store) keeps across pages.
    memory: Rc<RefCell<web::Memory>>,
    /// Sources a test harness runs at the next `run_tasks`.
    test_eval: Vec<String>,
}

impl QuickJsHost {
    pub fn new(options: HostOptions) -> Self {
        Self {
            options,
            page: None,
            meter: JsMeter::default(),
            memory: Rc::default(),
            test_eval: Vec::new(),
        }
    }

    /// Runs `source` as a classic script of the page at the next tick's tasks: for tests and
    /// test harnesses (the simulator's `--eval`), never for page content.
    #[doc(hidden)]
    pub fn queue_eval(&mut self, source: &str) {
        self.test_eval.push(source.to_owned());
    }

    /// Live wrappers of the current page (tests).
    #[cfg(test)]
    pub(crate) fn wrappers(&self) -> usize {
        self.page
            .as_ref()
            .map_or(0, |p| p.shared.dom.borrow().count())
    }

    /// Detached roots the sweep still keeps (tests).
    #[cfg(test)]
    pub(crate) fn detached_roots(&self) -> usize {
        self.page
            .as_ref()
            .map_or(0, |p| p.shared.dom.borrow().roots.borrow().len())
    }

    /// Whether the current page has a running script context (false before its scripts
    /// start, after they were stopped and after navigation).
    pub fn is_running(&self) -> bool {
        self.page.is_some()
    }

    /// Collections of the current page's heap seen so far (approximate: several between two
    /// interrupt checks count once).
    pub fn gc_count(&self) -> Option<usize> {
        self.page.as_ref().map(|p| p.engine.gc_count())
    }

    /// The most the JS heap held on this page, by the engine's own accounting.
    pub fn heap_peak(&self) -> Option<usize> {
        self.page.as_ref().map(|p| p.engine.heap().peak)
    }

    /// Modules the loader was asked for that were not fetched first, and modules compiled
    /// inside another one's compile (tests).
    #[cfg(all(test, feature = "js-modules"))]
    pub(crate) fn module_counts(&self) -> (usize, usize) {
        self.page.as_ref().map_or((0, 0), |p| {
            let m = p.shared.modules.borrow();
            (m.misses, m.nested)
        })
    }

    /// Compile spans summed into [`compile_time`](Self::compile_time) (tests).
    #[cfg(all(test, feature = "js-modules"))]
    pub(crate) fn compile_spans(&self) -> usize {
        self.page
            .as_ref()
            .map_or(0, |p| p.shared.compile_spans.get())
    }

    /// Time spent compiling the current page's scripts and modules (it does not count
    /// against a script's or callback's budget, only against the load budget).
    pub fn compile_time(&self) -> Option<Duration> {
        self.page.as_ref().map(|p| p.shared.compile.get())
    }

    /// Bytes the page's lazy bodies keep in RAM (blobs without a store, MAC tables and the
    /// read window with one), included in [`heap_bytes`](Self::heap_bytes).
    #[cfg(feature = "js-lazy-functions")]
    pub fn blob_bytes(&self) -> Option<usize> {
        self.page.as_ref().map(|p| p.engine.lazy().resident())
    }

    /// Compiles the current page read from the store (tests).
    #[cfg(all(test, feature = "js-lazy-functions"))]
    pub(crate) fn store_hits(&self) -> u64 {
        self.page.as_ref().map_or(0, |p| p.engine.lazy().hits())
    }

    /// Code memory by category (feature `js-code-census`), for measurement tools.
    #[cfg(feature = "js-code-census")]
    #[doc(hidden)]
    pub fn code_census(&self) -> Option<crate::census::CodeCensus> {
        self.page.as_ref().map(|p| p.engine.code_census())
    }

    /// See `QuickJs::code_body_bytes_ptr`.
    #[cfg(feature = "js-code-census")]
    #[doc(hidden)]
    pub fn code_body_bytes_ptr(&self) -> Option<*const i64> {
        self.page.as_ref().map(|p| p.engine.code_body_bytes_ptr())
    }

    /// The JS heap in use, by the engine's own accounting.
    pub fn heap_bytes(&self) -> Option<usize> {
        self.page.as_ref().map(|p| p.engine.heap().current)
    }

    /// Applies the stop policy after an entry: drops the page when it must stop.
    fn settle(&mut self, cx: &mut HostCx, end: Entry) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let reason = page.check(end, &self.options);
        if let Some(reason) = reason {
            // Its requests and streams end with it.
            page.shared.net.borrow_mut().abort_all(cx);
            #[cfg(feature = "js-modules")]
            page.shared.modules.borrow().abort_all(cx);
            // The detached nodes JS made or detached go with the scripts.
            node::release_all(&page.shared, &mut *cx.dom);
            self.page = None;
            (cx.log)(LogLine::new(
                LogLevel::Warn,
                format!("js: scripts stopped ({reason}); the page stays static"),
            ));
        }
    }
}

/// What the bindings share with the host: the core's context while JS runs, the timers, the
/// node wrappers.
pub(crate) struct Shared {
    /// The core's context for the current entry, null outside entries.
    cx: Cell<*mut HostCx<'static>>,
    /// The engine clock at the current entry.
    now: Cell<u64>,
    /// The nesting level of the running timer callback (0 outside timers).
    nesting: Cell<u32>,
    /// When the current entry is interrupted.
    deadline: Cell<Option<Instant>>,
    /// Set when an exception of the current entry was out of memory.
    out_of_memory: Cell<bool>,
    /// Each timer's `[callback, ...arguments]`.
    timers: RefCell<Timers<Persistent<Array<'static>>>>,
    dom: RefCell<bind::DomState>,
    /// CSSOM table keys whose objects were finalized while `dom` was borrowed: their weak
    /// entries go at the next `known` or `make` (`cssom.rs`). Outside `dom` so a finalizer can
    /// always reach it.
    css_dead: RefCell<Vec<cssom::Key>>,
    /// The JS heap's meter: wrappers count their bytes outside the JS heap on it.
    meter: JsMeter,
    /// The meter's live bytes after the last collection a refused write ran in this entry
    /// batch (`table::retrying`), which paces the next one; `None` until one ran.
    retry_gc_at: Cell<Option<usize>>,
    /// The core's budget epoch and the JS bytes in use when a refused write was last retried
    /// and refused again: until either moves, a retry is skipped (`table::retrying`).
    retry_refused: Cell<Option<(u64, usize)>>,
    /// The network objects' requests, streams and queue (`host/net.rs`).
    net: RefCell<net::NetState>,
    /// What `history` and `location` changed on this page (`web.rs`).
    web: RefCell<web::Web>,
    /// The host's storage memory.
    memory: Rc<RefCell<web::Memory>>,
    /// A binding's panic, resumed once the entry is back in Rust (unwinding cannot cross
    /// QuickJS's frames).
    panic: Cell<Option<Box<dyn std::any::Any + Send>>>,
    /// The engine's own deadline (its interrupt handler's), moved with `deadline`.
    engine_deadline: Rc<Cell<Option<Instant>>>,
    /// Time spent compiling the page's scripts and modules.
    compile: Cell<Duration>,
    /// How many separate compile spans `compile` sums (tests: a counter, not a clock).
    #[cfg(test)]
    compile_spans: Cell<usize>,
    /// The page's modules and the scripts waiting to run (`modules.rs`).
    #[cfg(feature = "js-modules")]
    modules: RefCell<modules::Modules>,
    /// Promises rejected with no handler during the current jobs, with their reasons: logged
    /// once the jobs ran, unless a handler came meanwhile. The promise is held so its identity
    /// (`identity`) cannot be reused; the reason is only formatted after the jobs, outside this
    /// borrow, because formatting runs page JS (`toString`, `toJSON`, `stack`).
    rejections: RefCell<Vec<Rejection>>,
    /// Rejections past `MAX_REJECTIONS` in the current jobs, not tracked.
    rejections_dropped: Cell<u32>,
    /// The script element running now (`document.currentScript`).
    current_script: Cell<Option<NodeHandle>>,
    /// The viewport's last size and the `MediaQueryList`s kept for `change` (`window.rs`).
    watch: RefCell<window::Watch>,
    /// The `IntersectionObserver`s and `ResizeObserver`s observing something (`observe.rs`).
    observers: RefCell<observe::Observers>,
    /// The `MutationObserver`s and their queued records (`mutation.rs`).
    mutations: RefCell<mutation::Mutations>,
    /// Entries into JS so far, to tell whether any ran since a point.
    entries: Cell<u32>,
    /// `Config::time_zone` as resolved for `Date` (`bind::timezone_offset`), made on first use.
    pub(crate) zone: RefCell<Option<crate::zone::ZoneCache>>,
    /// The engine's lazy reader, for compiles through the store (`compile_page`).
    #[cfg(feature = "js-lazy-functions")]
    lazy: crate::lazy::Lazy,
}

impl Shared {
    /// Whether the current entry's time is up (everything further would be interrupted).
    pub(crate) fn past_deadline(&self) -> bool {
        self.deadline.get().is_some_and(|d| Instant::now() > d)
    }

    /// The core's context, for the length of `f`. Only inside an entry (always, since JS
    /// runs nowhere else); outside, `None`.
    pub(crate) fn with_cx<R>(&self, f: impl FnOnce(&mut HostCx) -> R) -> Option<R> {
        let p = self.cx.get();
        if p.is_null() {
            return None;
        }
        // SAFETY: `p` is set by `Page::enter` from a `&mut HostCx` that outlives the entry
        // and is reset before the entry returns. Bindings call this one at a time and never
        // run JS inside `f`, so this is the only reference in use.
        Some(f(unsafe { &mut *p }))
    }

    pub(crate) fn log(&self, level: LogLevel, message: String) {
        self.with_cx(|cx| (cx.log)(LogLine::new(level, message)));
    }

    /// A compile took `took`: it does not count against the entry's time (the parser cannot
    /// be interrupted, and `script_bytes` bounds it), so the deadline moves by as much. The
    /// load budget still counts it.
    pub(crate) fn compiled(&self, took: Duration) {
        self.compile.set(self.compile.get() + took);
        #[cfg(test)]
        self.compile_spans.set(self.compile_spans.get() + 1);
        if let Some(d) = self.deadline.get() {
            self.deadline.set(Some(d + took));
            self.engine_deadline.set(Some(d + took));
        }
    }

    /// Drops every value that roots JS objects, so the context can be freed.
    fn clear(&self) {
        #[cfg(feature = "js-modules")]
        self.modules.borrow_mut().clear(&self.meter);
        self.timers.borrow_mut().clear_all();
        self.rejections.borrow_mut().clear();
        self.dom.borrow_mut().clear();
        self.net.borrow_mut().clear();
        self.web.borrow_mut().clear();
        self.watch.borrow_mut().clear(&self.meter);
        self.observers.borrow_mut().clear(&self.meter);
        self.mutations.borrow_mut().clear(&self.meter);
    }
}

/// A document's scripts: the engine and what the bindings keep.
struct Page {
    shared: Rc<Shared>,
    engine: QuickJs,
    /// From the first page script until `load` has been dispatched.
    loading: bool,
    /// Time inside JS while loading.
    load_time: Duration,
    /// Engine clock of the latest interrupted entries, at most `HostOptions::interrupts`.
    interrupts: Vec<u64>,
    /// Engine clock and compile time of the entries after load that compiled, within a
    /// minute.
    compiles: Vec<(u64, Duration)>,
    meter: JsMeter,
    /// The engine clock at the last periodic collection, and whether JS ran since.
    last_gc: u64,
    ran: bool,
    /// Eviction passes run because the heap was short of room, and evict-alls after
    /// out of memory (measurement: whether eviction ran).
    #[cfg(feature = "js-lazy-functions")]
    cold_passes: Cell<u64>,
    #[cfg(feature = "js-lazy-functions")]
    oom_evicts: u64,
}

impl Drop for Page {
    fn drop(&mut self) {
        #[cfg(feature = "js-api-census")]
        profile::dump();
        // Persistent values first; the engine (context, then runtime) after them.
        self.shared.clear();
    }
}

/// How an entry ended, for the stop policy.
#[derive(Default)]
struct Entry {
    elapsed: Duration,
    out_of_memory: bool,
    interrupted: bool,
    /// Time it spent compiling (outside its budget, `Shared::compiled`).
    compile: Duration,
    /// The engine clock at the entry.
    at_ms: u64,
    /// Compiled code in the store failed a check or a read (`code_cache.rs`).
    store_failed: bool,
    /// A binding panicked (a host bug): the page's scripts stop, the browser goes on.
    panicked: Option<String>,
}

impl Page {
    fn new(
        options: &HostOptions,
        meter: &JsMeter,
        memory: &Rc<RefCell<web::Memory>>,
    ) -> Result<Self, crate::Error> {
        let limits = Limits {
            memory: options.memory,
            stack: options.stack,
            time: None,
        };
        // The core's limit, or the options' until the core sets one.
        if meter.limit() == usize::MAX {
            meter.set_limit(options.memory);
        }
        #[allow(unused_mut)]
        let mut engine = QuickJs::metered(&limits, meter.clone())?;
        #[cfg(feature = "js-lazy-functions")]
        if !options.lazy {
            engine.set_lazy_options(crate::lazy::LazyOptions {
                enabled: false,
                ..Default::default()
            });
        }
        let shared = Rc::new(Shared {
            cx: Cell::new(std::ptr::null_mut()),
            now: Cell::new(0),
            nesting: Cell::new(0),
            deadline: Cell::new(None),
            out_of_memory: Cell::new(false),
            timers: RefCell::new(Timers::default()),
            dom: RefCell::new(bind::DomState::default()),
            css_dead: RefCell::new(Vec::new()),
            meter: meter.clone(),
            retry_gc_at: Cell::new(None),
            retry_refused: Cell::new(None),
            net: RefCell::new(net::NetState::new(meter.clone(), options.stream_queue)),
            web: RefCell::new(web::Web::default()),
            memory: memory.clone(),
            panic: Cell::new(None),
            engine_deadline: engine.deadline_cell(),
            compile: Cell::new(Duration::ZERO),
            #[cfg(test)]
            compile_spans: Cell::new(0),
            #[cfg(feature = "js-modules")]
            modules: RefCell::default(),
            rejections: RefCell::default(),
            rejections_dropped: Cell::new(0),
            current_script: Cell::new(None),
            watch: RefCell::default(),
            observers: RefCell::default(),
            mutations: RefCell::default(),
            entries: Cell::new(0),
            zone: RefCell::new(None),
            #[cfg(feature = "js-lazy-functions")]
            lazy: engine.lazy().clone(),
        });
        let weak = Rc::downgrade(&shared);
        engine
            .runtime()
            .set_host_promise_rejection_tracker(Some(Box::new(
                move |ctx, promise, reason, handled| {
                    let Some(s) = weak.upgrade() else {
                        return;
                    };
                    let key = identity(&promise);
                    let mut list = s.rejections.borrow_mut();
                    if handled {
                        list.retain(|r| r.key != key);
                    } else if list.len() < MAX_REJECTIONS {
                        list.push(Rejection {
                            key,
                            _promise: Persistent::save(&ctx, promise),
                            reason: Persistent::save(&ctx, reason),
                        });
                    } else {
                        s.rejections_dropped.set(s.rejections_dropped.get() + 1);
                    }
                },
            )));
        engine
            .context()
            .with(|ctx| bind::install(&ctx, &shared))
            .map_err(|e| crate::Error::Engine(format!("bindings: {e}")))?;
        // Only when asked at run time, so that `--all-features` test runs see no census lines.
        #[cfg(feature = "js-api-census")]
        if std::env::var_os("EB_API_CENSUS").is_some() {
            engine.context().with(|ctx| {
                let _ = ctx.eval::<(), _>(API_CENSUS);
            });
        }
        Ok(Self {
            shared,
            engine,
            loading: true,
            load_time: Duration::ZERO,
            interrupts: Vec::new(),
            compiles: Vec::new(),
            meter: meter.clone(),
            last_gc: 0,
            ran: false,
            #[cfg(feature = "js-lazy-functions")]
            cold_passes: Cell::new(0),
            #[cfg(feature = "js-lazy-functions")]
            oom_evicts: 0,
        })
    }

    /// After a batch of JS entries: frees the detached subtrees no wrapper reaches; every
    /// `GC_MS` of engine clock in which JS ran, collects garbage first (cycles the allocation
    /// threshold misses on a page that allocates little) and drops dead handles from the
    /// document anchor (docs/js/j2-design.md section 3).
    fn after(&mut self, cx: &mut HostCx, periodic: bool) {
        if periodic && self.ran && cx.now_ms.saturating_sub(self.last_gc) >= GC_MS {
            self.ran = false;
            self.last_gc = cx.now_ms;
            self.evict_cold();
            self.engine.gc();
            let shared = self.shared.clone();
            let _lent = Lent::new(&shared, cx);
            self.engine.context().with(|ctx| {
                let _ = node::prune(&ctx, &shared);
            });
        }
        node::sweep(&self.shared, &mut *cx.dom);
        // A refused write may collect again, once, in the next batch.
        self.shared.retry_gc_at.set(None);
        self.shared.retry_refused.set(None);
    }

    /// Drops function bodies not called since the last pass when the heap is short of room
    /// ([`cold_eviction_due`], ADR 0018); they are read again on their next call.
    fn evict_cold(&self) {
        #[cfg(feature = "js-lazy-functions")]
        if cold_eviction_due(self.engine.heap().current, self.meter.limit()) {
            self.engine.evict(false);
            self.cold_passes.set(self.cold_passes.get() + 1);
        }
    }

    /// One entry into JS: `f` runs with the core's context lent to the bindings, the stack
    /// limit counted from here and `budget_ms` to run; then the microtasks run in the same
    /// budget. Errors are logged here.
    fn enter(
        &mut self,
        cx: &mut HostCx,
        budget_ms: u32,
        f: impl for<'js> FnOnce(&Ctx<'js>, &Rc<Shared>) -> rquickjs::Result<()>,
    ) -> Entry {
        self.ran = true;
        let shared = self.shared.clone();
        shared.entries.set(shared.entries.get().wrapping_add(1));
        let _lent = Lent::new(&shared, cx);
        let start = Instant::now();
        let deadline = start + Duration::from_millis(budget_ms.into());
        self.engine.set_deadline(Some(deadline));
        shared.deadline.set(Some(deadline));
        let compiled = shared.compile.get();
        let mut end = Entry {
            at_ms: cx.now_ms,
            ..Entry::default()
        };
        self.engine.context().with(|ctx| {
            // SAFETY: the runtime is alive and used on this thread only. Without rquickjs's
            // `parallel` feature nothing else moves the stack top, so the 256 KB limit
            // would count from where the runtime was made.
            unsafe { qjs::JS_UpdateStackTop(qjs::JS_GetRuntime(ctx.as_raw().as_ptr())) };
            if f(&ctx, &shared).is_err() {
                report(&ctx, &shared);
            }
            // Changes made outside a bound call.
            mutation::settle(&ctx, &shared);
            run_jobs(&ctx, &shared);
            #[cfg(feature = "js-modules")]
            modules::take_inserted(&ctx, &shared);
        });
        self.engine.set_deadline(None);
        shared.deadline.set(None);
        end.out_of_memory = shared.out_of_memory.replace(false);
        end.elapsed = start.elapsed();
        end.compile = shared.compile.get().saturating_sub(compiled);
        // Reading function bodies is memory work, not the script's time (ADR 0018).
        #[cfg(feature = "js-lazy-functions")]
        {
            end.elapsed = end.elapsed.saturating_sub(self.engine.lazy().take_spent());
            // Dropped, so the next load compiles them again.
            for key in self.engine.lazy().take_failed() {
                cx.net.store().remove(&key);
                end.store_failed = true;
            }
        }
        end.interrupted = self.engine.take_interrupted();
        if let Some(panic) = shared.panic.take() {
            // Where panics unwind (the desktop, the simulator) the page's scripts stop and the
            // browser goes on; the boards build with `panic = "abort"`, so there a binding's
            // panic still ends the firmware. Tests see the bug as it is.
            #[cfg(test)]
            std::panic::resume_unwind(panic);
            #[cfg(not(test))]
            {
                let text = panic
                    .downcast_ref::<&str>()
                    .map(|t| t.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a panic".into());
                end.panicked = Some(text);
            }
        }
        end
    }

    /// The stop policy after an entry; `Some(reason)` when the page's scripts must stop.
    fn check(&mut self, end: Entry, options: &HostOptions) -> Option<String> {
        if let Some(text) = &end.panicked {
            return Some(format!("a host binding failed ({text})"));
        }
        #[cfg(feature = "js-modules")]
        if self.shared.modules.borrow().broken {
            return Some("out of memory while loading modules".into());
        }
        if end.store_failed {
            // A function's body cannot be read: the page cannot run on.
            return Some("its compiled code in the store failed a check".into());
        }
        if self.loading {
            self.load_time += end.elapsed;
            if self.load_time > Duration::from_millis(options.load_ms.into()) {
                return Some(format!("over the {} ms load budget", options.load_ms));
            }
        } else if !end.compile.is_zero() {
            // Compiling is outside the entries' budgets, so after load it has an allowance of
            // its own: `load_ms` within a minute (a page that inserts a large script on every
            // timer would otherwise compile forever).
            let since = end.at_ms.saturating_sub(options.interrupt_window_ms.into());
            self.compiles.retain(|&(t, _)| t >= since);
            self.compiles.push((end.at_ms, end.compile));
            let total: Duration = self.compiles.iter().map(|&(_, d)| d).sum();
            if total > Duration::from_millis(options.load_ms.into()) {
                return Some(format!(
                    "compiled for over {} ms within {}",
                    options.load_ms,
                    span(options.interrupt_window_ms)
                ));
            }
        }
        if end.interrupted {
            // A window, not the page's lifetime: a handler that passes its budget now and then
            // (one that grows with the page) is not a runaway; three in a row of a minute are.
            let since = end.at_ms.saturating_sub(options.interrupt_window_ms.into());
            self.interrupts.retain(|&t| t >= since);
            self.interrupts.push(end.at_ms);
            let n = self.interrupts.len();
            if n >= options.interrupts as usize {
                return Some(format!(
                    "interrupted {n} times within {}",
                    span(options.interrupt_window_ms)
                ));
            }
        }
        if end.out_of_memory {
            // Out of memory may be a spike that is garbage now; stop only if it is not: when
            // the heap cannot take its slack more, which the page side always leaves it
            // (`js_slack`), so only the scripts' own bytes can get it there.
            #[cfg(feature = "js-lazy-functions")]
            {
                self.engine.evict(true);
                self.oom_evicts += 1;
            }
            self.engine.gc();
            let used = self.engine.heap().current;
            if used + js_slack(used) > self.meter.limit() {
                return Some(format!("out of memory, {} KB in use", used / 1024));
            }
        }
        None
    }

    #[cfg(not(feature = "js-modules"))]
    fn eval(&mut self, cx: &mut HostCx, budget_ms: u32, script: &PageScript, n: usize) -> Entry {
        let name = script
            .src
            .clone()
            .unwrap_or_else(|| format!("inline script {n}"));
        let source = script.source.as_str();
        self.enter(cx, budget_ms, |ctx, shared| {
            window::with_script(shared, Some(script.node), || {
                eval_script(ctx, shared, &name, source)
            })
        })
    }
}

/// Engine-clock time between periodic collections.
const GC_MS: u64 = 10_000;

/// The room under the meter's limit below which cold bodies are evicted: enough for Home
/// Assistant's biggest burst (its tap) plus the scripts' slack, so a page with room keeps its
/// bodies and does not read them again (docs/js/lazy-functions.md, "When bodies are evicted").
#[cfg(feature = "js-lazy-functions")]
const EVICT_ROOM: usize = 4 << 20;

/// Whether a periodic pass evicts cold bodies: when the room left under `limit` is under
/// [`EVICT_ROOM`], or under a quarter of the limit when that is less, so small heaps still
/// evict early (ADR 0018, amendment 2026-12-08). Out of memory evicts every idle body anyway.
#[cfg(feature = "js-lazy-functions")]
fn cold_eviction_due(current: usize, limit: usize) -> bool {
    limit.saturating_sub(current) < EVICT_ROOM.min(limit / 4)
}

/// A window for the log: "a minute" for the default.
fn span(ms: u32) -> String {
    if ms == 60_000 {
        "a minute".into()
    } else {
        format!("{ms} ms")
    }
}

/// Lends the core's context to the bindings for one entry, and takes it back on drop (also
/// when unwinding).
struct Lent<'a> {
    shared: &'a Shared,
    prev: *mut HostCx<'static>,
}

impl<'a> Lent<'a> {
    fn new(shared: &'a Shared, cx: &mut HostCx) -> Self {
        shared.now.set(cx.now_ms);
        let p = (cx as *mut HostCx).cast::<HostCx<'static>>();
        Self {
            shared,
            prev: shared.cx.replace(p),
        }
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        self.shared.cx.set(self.prev);
    }
}

/// Compiles and runs a classic script in the global scope. The compile does not count
/// against the entry's budget (`Shared::compiled`).
fn eval_script(ctx: &Ctx, shared: &Shared, name: &str, source: &str) -> rquickjs::Result<()> {
    let t = Instant::now();
    let f = compile_page(ctx, shared, name, source, qjs::JS_EVAL_TYPE_GLOBAL);
    shared.compiled(t.elapsed());
    let f = f.ok_or(rquickjs::Error::Exception)?;
    // SAFETY: JS_EvalFunction takes the function; the result is owned and freed by Value.
    let r = unsafe { Value::from_raw(ctx.clone(), qjs::JS_EvalFunction(ctx.as_raw().as_ptr(), f)) };
    if r.is_exception() {
        Err(rquickjs::Error::Exception)
    } else {
        Ok(())
    }
}

/// [`compile`] for the page's own code: with lazy bodies, a store and a secret, through the
/// store (`Lazy::compile_cached`): read from it when it holds the compiled code, else compiled
/// and kept there.
fn compile_page(
    ctx: &Ctx,
    shared: &Shared,
    name: &str,
    source: &str,
    kind: u32,
) -> Option<qjs::JSValue> {
    #[cfg(feature = "js-lazy-functions")]
    {
        let store = shared.with_cx(|cx| {
            let secret = cx.net.store_secret()?;
            let store: *mut (dyn embedded_browser::BlobStore + '_) = cx.net.store();
            // SAFETY: only the lifetime is erased; the pointer is used in this entry only.
            let store: *mut (dyn embedded_browser::BlobStore + 'static) =
                unsafe { std::mem::transmute(store) };
            Some((store, secret))
        });
        if let Some(Some((store, secret))) = store {
            let k = if kind == qjs::JS_EVAL_TYPE_MODULE {
                crate::code_cache::Kind::Module
            } else {
                crate::code_cache::Kind::Script
            };
            // SAFETY: the core's store, reached through the context this entry lends, valid
            // for the entry; a compile runs no bindings that use it, only nested compiles.
            return unsafe {
                shared
                    .lazy
                    .compile_cached(ctx, store, &secret.0, k, name, source, || {
                        compile(ctx, name, source, kind)
                    })
            };
        }
    }
    #[cfg(not(feature = "js-lazy-functions"))]
    let _ = shared;
    compile(ctx, name, source, kind)
}

/// Compiles without running (`kind`: `JS_EVAL_TYPE_GLOBAL` or `_MODULE`); `None` with the
/// exception pending. A module's value belongs to QuickJS's module list, a script's to the
/// caller.
fn compile(ctx: &Ctx, name: &str, source: &str, kind: u32) -> Option<qjs::JSValue> {
    let (Ok(src), Ok(name)) = (
        std::ffi::CString::new(source),
        std::ffi::CString::new(name.replace('\0', "")),
    ) else {
        let _ = rquickjs::Exception::throw_syntax(ctx, "script contains NUL");
        return None;
    };
    // SAFETY: NUL-terminated input; the value is checked before use.
    let v = unsafe {
        qjs::JS_Eval(
            ctx.as_raw().as_ptr(),
            src.as_ptr(),
            source.len() as _,
            name.as_ptr(),
            (kind | qjs::JS_EVAL_FLAG_COMPILE_ONLY) as i32,
        )
    };
    // SAFETY: a value just returned.
    (!unsafe { qjs::JS_IsException(v) }).then_some(v)
}

/// Logs the pending exception; a null one is out of memory.
fn report(ctx: &Ctx, shared: &Shared) {
    let v = ctx.catch();
    let text = match v.is_null() || v.is_undefined() {
        true => "out of memory (null exception)".to_owned(),
        false => rejection_text(&v),
    };
    // Null (no memory for the error object) or an InternalError QuickJS could still build.
    if text.contains("out of memory") {
        shared.out_of_memory.set(true);
    }
    shared.log(LogLevel::Error, format!("js: uncaught {text}"));
}

/// The most unhandled rejections one batch of jobs tracks.
const MAX_REJECTIONS: usize = 64;

/// A promise rejected with no handler yet.
struct Rejection {
    key: u64,
    /// Keeps the promise alive, so `key` stays its identity until it is handled or reported.
    _promise: Persistent<Value<'static>>,
    reason: Persistent<Value<'static>>,
}

/// An object's identity while a reference to it is held: its value's bits (a pointer and a tag,
/// or one NaN-boxed word on 32-bit targets).
fn identity(v: &Value) -> u64 {
    let raw = v.as_raw();
    // SAFETY: reads the plain bytes of a `JSValue` (no padding in either layout).
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (&raw as *const qjs::JSValue).cast::<u8>(),
            size_of_val(&raw),
        )
    };
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// A rejection reason as the log shows it: an error's `name: message` and the first frames of
/// its stack, anything else as a string.
fn rejection_text(reason: &Value) -> String {
    let mut text = reason
        .get::<rquickjs::Coerced<String>>()
        .map_or_else(|_| "(unprintable)".to_owned(), |c| c.0);
    // A plain object (not an error): its JSON says more.
    if text == "[object Object]" {
        match reason.ctx().json_stringify(reason.clone()) {
            Ok(Some(json)) => text = json.to_string().unwrap_or(text),
            Ok(None) => {}
            // A cycle or a throwing toJSON: drop its exception.
            Err(_) => drop(reason.ctx().catch()),
        }
    }
    let at = reason
        .as_object()
        .and_then(|o| o.get::<_, String>("stack").ok())
        .map(|s| {
            let frames: Vec<&str> = s
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(3)
                .collect();
            frames.join(", ")
        })
        .filter(|s| !s.is_empty());
    let mut text = match at {
        Some(at) => format!("{text} ({at})"),
        None => text,
    };
    text.truncate(text.floor_char_boundary(400));
    text
}

/// Logs the promises the last jobs rejected that still have no handler.
fn report_rejections(ctx: &Ctx, shared: &Shared) {
    // Taken out first: formatting a reason runs page JS, which may reject more promises.
    let list = std::mem::take(&mut *shared.rejections.borrow_mut());
    for r in list {
        let Ok(reason) = r.reason.restore(ctx) else {
            continue;
        };
        let text = rejection_text(&reason);
        shared.log(LogLevel::Error, format!("js: unhandled rejection {text}"));
    }
    let dropped = shared.rejections_dropped.replace(0);
    if dropped > 0 {
        shared.log(
            LogLevel::Error,
            format!("js: {dropped} more unhandled rejections not tracked (limit {MAX_REJECTIONS})"),
        );
    }
}

/// Runs the pending promise jobs (microtasks); a failed one is logged and the rest still run.
/// Rejections left without a handler are logged after them.
fn run_jobs(ctx: &Ctx, shared: &Shared) {
    run_jobs_only(ctx, shared);
    report_rejections(ctx, shared);
}

fn run_jobs_only(ctx: &Ctx, shared: &Shared) {
    // SAFETY: the runtime of this live context.
    let rt = unsafe { qjs::JS_GetRuntime(ctx.as_raw().as_ptr()) };
    loop {
        let mut job_ctx = std::ptr::null_mut();
        // SAFETY: a plain call on the live runtime; job_ctx is borrowed, not owned.
        let n = unsafe { qjs::JS_ExecutePendingJob(rt, &mut job_ctx) };
        if n == 0 {
            break;
        }
        if n < 0 {
            report(ctx, shared);
            // Past the deadline every further job would be interrupted at once: leave them
            // for the next entry.
            if shared.out_of_memory.get() || shared.past_deadline() {
                break;
            }
        }
    }
}

impl QuickJsHost {
    /// The page's classic scripts in order, then `DOMContentLoaded`.
    #[cfg(not(feature = "js-modules"))]
    fn run_classic(&mut self, cx: &mut HostCx, page: Page, scripts: &[PageScript]) {
        self.page = Some(page);
        for n in script_order(&*cx.dom, scripts) {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            let end = page.eval(cx, self.options.script_ms, &scripts[n], n);
            self.settle(cx, end);
        }
        // DOMContentLoaded on the document, bubbling to the window.
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let doc = cx.dom.document();
        let budget = self.options.callback_ms;
        let end = page.enter(cx, budget, |ctx, shared| {
            events::fire(ctx, shared, "DOMContentLoaded", &[doc], true).map(drop)
        });
        self.settle(cx, end);
    }
}

/// The order the page's scripts run in, as HTML has it: the classic ones in tree order, then
/// the deferred ones in tree order (modules, and `src` scripts with `defer` but not `async`;
/// `async` wins over `defer`). All of them run after the parse here, so `async` ones keep their
/// place among the classic ones.
pub(crate) fn script_order(d: &dyn embedded_browser::Dom, scripts: &[PageScript]) -> Vec<usize> {
    let deferred = |s: &PageScript| {
        s.module
            || (s.src.is_some()
                && d.attr(s.node, "defer").is_some()
                && d.attr(s.node, "async").is_none())
    };
    let mut order: Vec<usize> = (0..scripts.len())
        .filter(|&i| !deferred(&scripts[i]))
        .collect();
    order.extend((0..scripts.len()).filter(|&i| deferred(&scripts[i])));
    order
}

impl ScriptHost for QuickJsHost {
    fn start(&mut self, cx: &mut HostCx, scripts: &[PageScript]) {
        self.page = None;
        let mut page = match Page::new(&self.options, &self.meter, &self.memory) {
            Ok(p) => p,
            Err(e) => {
                (cx.log)(LogLine::new(
                    LogLevel::Error,
                    format!("js: no context: {e}"),
                ));
                return;
            }
        };
        page.last_gc = cx.now_ms;
        page.shared.dom.borrow().ready.set(1);
        // Modules: the scripts run in order as their graphs come in (`run_scripts`), also
        // from `run_tasks`.
        #[cfg(feature = "js-modules")]
        {
            modules::install(&page, cx);
            modules::page_items(&page.shared, cx, scripts);
            self.page = Some(page);
            self.run_scripts(cx, 0);
        }
        #[cfg(not(feature = "js-modules"))]
        self.run_classic(cx, page, scripts);
        if let Some(page) = self.page.as_mut() {
            page.after(cx, false);
        }
    }

    fn dispatch(&mut self, cx: &mut HostCx, event: &DomEvent, path: &[NodeHandle]) -> Outcome {
        let mut outcome = Outcome::default();
        #[cfg(feature = "js-modules")]
        if self.hold_load(event, path) {
            return outcome;
        }
        let Some(page) = self.page.as_mut() else {
            return outcome;
        };
        let load = event.kind == EventKind::Load;
        if load {
            page.shared.dom.borrow().ready.set(2);
        }
        let budget = self.options.callback_ms;
        let mut prevented = false;
        let end = page.enter(cx, budget, |ctx, shared| {
            prevented = events::from_core(ctx, shared, event, path)?;
            Ok(())
        });
        if load {
            page.loading = false;
        }
        outcome.default_prevented = prevented;
        self.settle(cx, end);
        if let Some(page) = self.page.as_mut() {
            page.after(cx, false);
        }
        outcome
    }

    fn on_response(&mut self, _cx: &mut HostCx, id: ReqId, result: Result<Response, NetError>) {
        // Queued; `run_tasks` runs it (a JS task, within the tick's budget).
        #[cfg(feature = "js-modules")]
        let result = match &self.page {
            Some(p) => match modules::response_or(&p.shared, _cx, id, result) {
                Some(r) => r,
                None => return,
            },
            None => result,
        };
        if let Some(page) = &self.page {
            page.shared.net.borrow_mut().response(id, result);
        }
    }

    fn on_stream(&mut self, cx: &mut HostCx, id: ReqId, event: StreamEvent) {
        if let Some(page) = &self.page {
            page.shared.net.borrow_mut().stream(cx, id, event);
        }
    }

    fn run_tasks(&mut self, cx: &mut HostCx, budget_ms: u32) {
        let start = Instant::now();
        let budget = Duration::from_millis(budget_ms.into());
        let now = cx.now_ms;
        // The clock `next_wake` reads: this tick's, even when no JS runs in it.
        if let Some(page) = &self.page {
            page.shared.now.set(now);
        }
        // Observers first: the layout the core resolved after the last tick is current until
        // this tick's JS changes the DOM.
        if let Some(page) = self.page.as_mut()
            && observe::changed(&page.shared, &*cx.dom, cx.now_ms)
        {
            let end = page.enter(cx, self.options.callback_ms, observe::deliver);
            self.settle(cx, end);
        }
        #[cfg(feature = "js-modules")]
        self.run_scripts(cx, budget_ms);
        for source in std::mem::take(&mut self.test_eval) {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            let end = page.enter(cx, self.options.script_ms, |ctx, shared| {
                eval_script(ctx, shared, "test", &source)
            });
            self.settle(cx, end);
        }
        while start.elapsed() < budget {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            // What the network delivered, and what is due, goes first.
            let work = page.shared.net.borrow_mut().take_work(now);
            if let Some(work) = work {
                let end = page.enter(cx, self.options.callback_ms, |ctx, shared| {
                    net::run(ctx, shared, work)
                });
                self.settle(cx, end);
                continue;
            }
            let fired = {
                let mut timers = page.shared.timers.borrow_mut();
                match timers.take_due(now) {
                    None => None,
                    Some(Fired::Once { nesting, payload }) => Some((nesting, payload)),
                    Some(Fired::Repeat(d)) => Some((d.nesting, d.payload.clone())),
                }
            };
            let Some((nesting, callback)) = fired else {
                break;
            };
            let end = page.enter(cx, self.options.callback_ms, |ctx, shared| {
                shared.nesting.set(nesting);
                let r = bind::call_timer(ctx, callback);
                shared.nesting.set(0);
                r
            });
            self.settle(cx, end);
        }
        if let Some(page) = self.page.as_mut()
            && window::resized(&page.shared, &*cx.dom)
        {
            let end = page.enter(cx, self.options.callback_ms, window::fire_changes);
            self.settle(cx, end);
        }
        if let Some(page) = &self.page {
            observe::recheck(&page.shared);
        }
        // Module evaluations that this tick's callbacks may have finished.
        #[cfg(feature = "js-modules")]
        self.poll_modules(cx);
        if let Some(page) = self.page.as_mut() {
            page.after(cx, true);
        }
    }

    fn next_wake(&self) -> Option<u64> {
        let shared = &self.page.as_ref()?.shared;
        let timer = shared.timers.borrow().next_due();
        let net = shared.net.borrow().next_wake(shared.now.get());
        // Scripts or modules ready to run or compile: the next tick, at once.
        #[cfg(feature = "js-modules")]
        if shared.modules.borrow().busy() {
            return Some(shared.now.get());
        }
        // An observation to look at: at the next frame.
        let observers = observe::wake(shared, shared.now.get());
        timer.into_iter().chain(net).chain(observers).min()
    }

    fn unload(&mut self) {
        self.page = None;
    }

    fn meter(&self) -> Option<JsMeter> {
        Some(self.meter.clone())
    }

    fn gc(&mut self) {
        if let Some(page) = &self.page {
            page.evict_cold();
            page.engine.gc();
        }
    }

    #[cfg(feature = "js-modules")]
    fn modules(&self) -> bool {
        true
    }
}

/// Writes and wrappers seen past the shared budget on this thread (tests): after each, the JS
/// heap's live bytes must be within the limit the core left it.
#[cfg(test)]
pub(crate) fn budget_violations() -> usize {
    VIOLATIONS.with(|v| v.get())
}

#[cfg(test)]
thread_local! {
    static VIOLATIONS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn check_budget(meter: &JsMeter) {
    if meter.used() > meter.limit() {
        VIOLATIONS.with(|v| v.set(v.get() + 1));
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod net_tests;

#[cfg(test)]
mod corpus_tests;

#[cfg(test)]
mod soak_tests;

#[cfg(test)]
mod safety_tests;

#[cfg(test)]
mod responsive_tests;

#[cfg(all(test, feature = "js-modules"))]
mod module_tests;

#[cfg(test)]
mod compile_tests;

#[cfg(all(test, feature = "js-lazy-functions"))]
mod store_tests;
