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

use crate::quickjs::{QuickJs, exception_text};
use crate::{Engine, Limits};

mod bind;
#[cfg(feature = "js-custom-elements")]
mod custom;
mod dom_api;
mod events;
mod net;
mod node;
#[cfg(feature = "js-shadow-shim")]
mod scope;
#[cfg(feature = "js-shadow-shim")]
mod shadow;
#[cfg(test)]
mod stats;
mod stubs;
mod table;
mod timers;
#[cfg(feature = "js-dom-traversal")]
mod traversal;
mod views;
mod wc;
mod web;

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
}

impl HostOptions {
    /// The design's budgets, with the heap cap from the browser's limits.
    pub fn new(limits: &embedded_browser::Limits) -> Self {
        Self {
            memory: limits.js_heap,
            stack: 256 << 10,
            script_ms: 2_000,
            callback_ms: 200,
            load_ms: 5_000,
            interrupts: 3,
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
    /// Sources a test runs at the next `run_tasks`.
    #[cfg(test)]
    test_eval: Vec<String>,
}

impl QuickJsHost {
    pub fn new(options: HostOptions) -> Self {
        Self {
            options,
            page: None,
            meter: JsMeter::default(),
            memory: Rc::default(),
            #[cfg(test)]
            test_eval: Vec::new(),
        }
    }

    /// Runs `source` at the next tick's tasks (tests).
    #[cfg(test)]
    pub(crate) fn queue_eval(&mut self, source: &str) {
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
    /// The JS heap's meter: wrappers count their bytes outside the JS heap on it.
    meter: JsMeter,
    /// The network objects' requests, streams and queue (`host/net.rs`).
    net: RefCell<net::NetState>,
    /// What `history` and `location` changed on this page (`web.rs`).
    web: RefCell<web::Web>,
    /// The host's storage memory.
    memory: Rc<RefCell<web::Memory>>,
    /// A binding's panic, resumed once the entry is back in Rust (unwinding cannot cross
    /// QuickJS's frames).
    panic: Cell<Option<Box<dyn std::any::Any + Send>>>,
}

impl Shared {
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

    /// Drops every value that roots JS objects, so the context can be freed.
    fn clear(&self) {
        self.timers.borrow_mut().clear_all();
        self.dom.borrow_mut().clear();
        self.net.borrow_mut().clear();
        self.web.borrow_mut().clear();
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
    meter: JsMeter,
    /// The engine clock at the last periodic collection, and whether JS ran since.
    last_gc: u64,
    ran: bool,
}

impl Drop for Page {
    fn drop(&mut self) {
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
    /// The engine clock at the entry.
    at_ms: u64,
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
        let engine = QuickJs::metered(&limits, meter.clone())?;
        let shared = Rc::new(Shared {
            cx: Cell::new(std::ptr::null_mut()),
            now: Cell::new(0),
            nesting: Cell::new(0),
            deadline: Cell::new(None),
            out_of_memory: Cell::new(false),
            timers: RefCell::new(Timers::default()),
            dom: RefCell::new(bind::DomState::default()),
            meter: meter.clone(),
            net: RefCell::new(net::NetState::new(meter.clone())),
            web: RefCell::new(web::Web::default()),
            memory: memory.clone(),
            panic: Cell::new(None),
        });
        engine
            .context()
            .with(|ctx| bind::install(&ctx, &shared))
            .map_err(|e| crate::Error::Engine(format!("bindings: {e}")))?;
        Ok(Self {
            shared,
            engine,
            loading: true,
            load_time: Duration::ZERO,
            interrupts: Vec::new(),
            meter: meter.clone(),
            last_gc: 0,
            ran: false,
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
    }

    /// Drops function bodies not called since the last pass when the heap holds over half of
    /// its limit (ADR 0018); they are read again on their next call.
    fn evict_cold(&self) {
        #[cfg(feature = "js-lazy-functions")]
        if self.engine.heap().current > self.meter.limit() / 2 {
            self.engine.evict(false);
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
        let _lent = Lent::new(&shared, cx);
        let start = Instant::now();
        let deadline = start + Duration::from_millis(budget_ms.into());
        self.engine.set_deadline(Some(deadline));
        shared.deadline.set(Some(deadline));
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
            run_jobs(&ctx, &shared);
        });
        self.engine.set_deadline(None);
        shared.deadline.set(None);
        end.out_of_memory = shared.out_of_memory.replace(false);
        end.elapsed = start.elapsed();
        // Reading function bodies is memory work, not the script's time (ADR 0018).
        #[cfg(feature = "js-lazy-functions")]
        {
            end.elapsed = end.elapsed.saturating_sub(self.engine.lazy().take_spent());
        }
        end.interrupted = self.engine.take_interrupted();
        if let Some(panic) = shared.panic.take() {
            std::panic::resume_unwind(panic);
        }
        end
    }

    /// The stop policy after an entry; `Some(reason)` when the page's scripts must stop.
    fn check(&mut self, end: Entry, options: &HostOptions) -> Option<String> {
        if self.loading {
            self.load_time += end.elapsed;
            if self.load_time > Duration::from_millis(options.load_ms.into()) {
                return Some(format!("over the {} ms load budget", options.load_ms));
            }
        }
        if end.interrupted {
            // A window, not the page's lifetime: a handler that passes its budget now and then
            // (one that grows with the page) is not a runaway; three in a row of a minute are.
            let since = end.at_ms.saturating_sub(INTERRUPT_WINDOW_MS);
            self.interrupts.retain(|&t| t >= since);
            self.interrupts.push(end.at_ms);
            let n = self.interrupts.len();
            if n >= options.interrupts as usize {
                return Some(format!("interrupted {n} times within a minute"));
            }
        }
        if end.out_of_memory {
            // Out of memory may be a spike that is garbage now; stop only if it is not: when
            // the heap cannot take its slack more, which the page side always leaves it
            // (`js_slack`), so only the scripts' own bytes can get it there.
            #[cfg(feature = "js-lazy-functions")]
            self.engine.evict(true);
            self.engine.gc();
            let used = self.engine.heap().current;
            if used + js_slack(used) > self.meter.limit() {
                return Some(format!("out of memory, {} KB in use", used / 1024));
            }
        }
        None
    }

    fn eval(&mut self, cx: &mut HostCx, budget_ms: u32, script: &PageScript, n: usize) -> Entry {
        let name = script
            .src
            .clone()
            .unwrap_or_else(|| format!("inline script {n}"));
        let source = script.source.as_str();
        self.enter(cx, budget_ms, |ctx, _| eval_script(ctx, &name, source))
    }
}

/// Engine-clock time between periodic collections.
const GC_MS: u64 = 10_000;

/// Interrupted entries count toward the stop within this much engine clock.
const INTERRUPT_WINDOW_MS: u64 = 60_000;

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

/// Compiles and runs a classic script in the global scope.
fn eval_script(ctx: &Ctx, name: &str, source: &str) -> rquickjs::Result<()> {
    let csrc = std::ffi::CString::new(source)
        .map_err(|_| rquickjs::Exception::throw_syntax(ctx, "script contains NUL"))?;
    let cname = std::ffi::CString::new(name.replace('\0', ""))
        .map_err(|_| rquickjs::Exception::throw_internal(ctx, "bad script name"))?;
    // SAFETY: csrc and cname are NUL-terminated; the result is owned and freed by Value.
    let r = unsafe {
        let raw = qjs::JS_Eval(
            ctx.as_raw().as_ptr(),
            csrc.as_ptr(),
            source.len() as _,
            cname.as_ptr(),
            qjs::JS_EVAL_TYPE_GLOBAL as i32,
        );
        Value::from_raw(ctx.clone(), raw)
    };
    if r.is_exception() {
        Err(rquickjs::Error::Exception)
    } else {
        Ok(())
    }
}

/// Logs the pending exception; a null one is out of memory.
fn report(ctx: &Ctx, shared: &Shared) {
    let text = exception_text(ctx);
    // Null (no memory for the error object) or an InternalError QuickJS could still build.
    if text.contains("out of memory") {
        shared.out_of_memory.set(true);
    }
    shared.log(LogLevel::Error, format!("js: uncaught {text}"));
}

/// Runs the pending promise jobs (microtasks); a failed one is logged and the rest still run.
fn run_jobs(ctx: &Ctx, shared: &Shared) {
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
        self.page = Some(page);
        for (n, script) in scripts.iter().enumerate() {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            let end = page.eval(cx, self.options.script_ms, script, n);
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
        if let Some(page) = self.page.as_mut() {
            page.after(cx, false);
        }
    }

    fn dispatch(&mut self, cx: &mut HostCx, event: &DomEvent, path: &[NodeHandle]) -> Outcome {
        let mut outcome = Outcome::default();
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
        #[cfg(test)]
        for source in std::mem::take(&mut self.test_eval) {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            let end = page.enter(cx, self.options.script_ms, |ctx, _| {
                eval_script(ctx, "test", &source)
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
        if let Some(page) = self.page.as_mut() {
            page.after(cx, true);
        }
    }

    fn next_wake(&self) -> Option<u64> {
        let shared = &self.page.as_ref()?.shared;
        let timer = shared.timers.borrow().next_due();
        let net = shared.net.borrow().next_wake(shared.now.get());
        timer.into_iter().chain(net).min()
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
