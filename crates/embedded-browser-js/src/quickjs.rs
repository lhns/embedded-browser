//! The QuickJS-ng engine (rquickjs). Compile-only, bytecode and eval-function go through raw
//! `JSValue`s: a `Value` holds a context reference that would leak if forgotten when
//! ownership passes to `JS_EvalFunction`.

use std::cell::Cell;
use std::ffi::CString;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::convert::Coerced;
use rquickjs::{Context, Ctx, Runtime, Value, qjs};

use crate::alloc::{Counter, CountingAllocator};
use crate::{Engine, Error, Heap, Limits};

pub struct QuickJs {
    // Declared before `rt` so the context drops first.
    ctx: Context,
    rt: Runtime,
    counter: Rc<Counter>,
    deadline: Rc<Cell<Option<Instant>>>,
    /// Set by the interrupt handler when it ends a call; read by the script host.
    interrupted: Rc<Cell<bool>>,
    time: Option<Duration>,
    #[cfg(feature = "js-lazy-functions")]
    lazy: crate::lazy::Lazy,
}

/// A compiled function, freed on drop unless `run` consumes it.
pub struct Script<'e> {
    engine: &'e QuickJs,
    value: qjs::JSValue,
}

impl Script<'_> {
    fn into_raw(self) -> qjs::JSValue {
        ManuallyDrop::new(self).value
    }
}

impl Drop for Script<'_> {
    fn drop(&mut self) {
        // SAFETY: `value` is an owned reference in this engine's context, which the borrow
        // keeps alive.
        self.engine
            .ctx
            .with(|ctx| unsafe { qjs::JS_FreeValue(ctx.as_raw().as_ptr(), self.value) });
    }
}

/// `Name: message` of a thrown value; a fixed text for null (the engine had no memory left
/// to build an error object).
pub(crate) fn exception_text(ctx: &Ctx) -> String {
    let v = ctx.catch();
    if v.is_null() || v.is_undefined() {
        return "out of memory (null exception)".into();
    }
    if let Some(o) = v.as_object() {
        let msg: Option<String> = o.get("message").ok();
        if let Some(m) = msg {
            let name: Option<String> = o.get("name").ok();
            return format!("{}: {m}", name.unwrap_or_else(|| "Error".into()));
        }
    }
    match v.get::<Coerced<String>>() {
        Ok(s) => s.0,
        Err(_) => format!("{v:?}"),
    }
}

fn js_err(ctx: &Ctx) -> Error {
    Error::Js(exception_text(ctx))
}

impl QuickJs {
    /// Starts a call's time budget.
    fn arm(&self) {
        self.deadline.set(self.time.map(|t| Instant::now() + t));
        #[cfg(feature = "js-lazy-functions")]
        self.lazy.set_allowance(self.time.unwrap_or_default());
    }

    fn compile_raw(&self, name: &str, source: &str) -> Result<qjs::JSValue, Error> {
        let csrc = CString::new(source).map_err(|_| Error::Engine("source contains NUL".into()))?;
        let cname = CString::new(name).map_err(|_| Error::Engine("name contains NUL".into()))?;
        let flags = (qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_COMPILE_ONLY) as i32;
        self.arm();
        self.ctx.with(|ctx| {
            // SAFETY: csrc is NUL-terminated as JS_Eval requires.
            let raw = unsafe {
                qjs::JS_Eval(
                    ctx.as_raw().as_ptr(),
                    csrc.as_ptr(),
                    source.len() as _,
                    cname.as_ptr(),
                    flags,
                )
            };
            if unsafe { qjs::JS_IsException(raw) } {
                return Err(js_err(&ctx));
            }
            Ok(raw)
        })
    }

    /// Runs a compiled function (consuming it), then the pending jobs; returns the completion
    /// value as a string when `want` is set.
    fn run_raw(&self, func: qjs::JSValue, want: bool) -> Result<String, Error> {
        self.arm();
        self.ctx.with(|ctx| {
            // SAFETY: JS_EvalFunction takes ownership of `func`; its result is owned and
            // released by Value's drop.
            let r = unsafe {
                Value::from_raw(
                    ctx.clone(),
                    qjs::JS_EvalFunction(ctx.as_raw().as_ptr(), func),
                )
            };
            if r.is_exception() {
                return Err(js_err(&ctx));
            }
            let text = if want {
                match r.get::<Coerced<String>>() {
                    Ok(s) => s.0,
                    Err(_) => return Err(js_err(&ctx)),
                }
            } else {
                String::new()
            };
            drop(r);
            // Not Ctx::execute_pending_job: it discards the exception of a failed job.
            let rt = unsafe { qjs::JS_GetRuntime(ctx.as_raw().as_ptr()) };
            loop {
                let mut job_ctx = std::ptr::null_mut();
                let n = unsafe { qjs::JS_ExecutePendingJob(rt, &mut job_ctx) };
                if n < 0 {
                    return Err(js_err(&ctx));
                }
                if n == 0 {
                    break;
                }
            }
            Ok(text)
        })
    }

    /// A script's value belongs to the runtime that compiled it.
    fn own(&self, script: &Script<'_>) -> Result<(), Error> {
        if std::ptr::eq(script.engine, self) {
            Ok(())
        } else {
            Err(Error::Engine("script belongs to another engine".into()))
        }
    }

    /// An engine whose heap counts into `meter` and stops at its limit (the shared budget,
    /// docs/js/j2-design.md section 4); `limits.memory` is not applied then.
    pub fn metered(limits: &Limits, meter: embedded_browser::JsMeter) -> Result<Self, Error> {
        let limits = Limits {
            memory: usize::MAX,
            ..limits.clone()
        };
        Self::with_counter(&limits, Counter::metered(meter))
    }

    fn with_counter(limits: &Limits, counter: Counter) -> Result<Self, Error> {
        let counter = Rc::new(counter);
        #[cfg(feature = "js-compact-arena")]
        let pages = crate::alloc::pages::PageDefaults::set(&counter);
        let rt = Runtime::new_with_alloc(CountingAllocator(counter.clone()))
            .map_err(|e| Error::Engine(format!("runtime: {e}")))?;
        #[cfg(feature = "js-compact-arena")]
        drop(pages);
        rt.set_memory_limit(limits.memory);
        rt.set_max_stack_size(limits.stack);
        let deadline = Rc::new(Cell::new(None::<Instant>));
        let interrupted = Rc::new(Cell::new(false));
        let (d, hit) = (deadline.clone(), interrupted.clone());
        rt.set_interrupt_handler(Some(Box::new(move || {
            let late = d.get().is_some_and(|d| Instant::now() > d);
            if late {
                hit.set(true);
            }
            late
        })));
        let ctx = Context::full(&rt).map_err(|e| Error::Engine(format!("context: {e}")))?;
        // A runtime made without the page defaults would put every block in its own
        // allocation, silently.
        #[cfg(feature = "js-compact-arena")]
        debug_assert!(counter.arena_pages() > 0, "the runtime took no arena pages");
        counter.set_runtime(raw_rt(&ctx));
        #[cfg(feature = "js-lazy-functions")]
        let lazy = crate::lazy::Lazy::install(raw_rt(&ctx), counter.clone(), deadline.clone());
        Ok(Self {
            ctx,
            rt,
            #[cfg(feature = "js-lazy-functions")]
            lazy,
            counter,
            deadline,
            interrupted,
            time: limits.time,
        })
    }

    /// Collections of this engine's heap seen so far (only counted when metered).
    pub fn gc_count(&self) -> usize {
        self.counter.gc_count()
    }

    /// Collections while the pacer held the threshold down, and blocks the meter refused.
    pub fn pacing(&self) -> (u64, u64) {
        self.counter.pacing()
    }

    /// Runs a garbage collection (heap figures at rest).
    pub fn gc(&self) {
        self.rt.run_gc();
    }

    pub(crate) fn context(&self) -> &Context {
        &self.ctx
    }

    /// The cell `set_deadline` writes, for a host that moves the deadline from inside a call.
    pub(crate) fn deadline_cell(&self) -> Rc<Cell<Option<Instant>>> {
        self.deadline.clone()
    }

    /// Ends JS calls at `deadline` instead of the per-call time limit (the script host's
    /// budgets), until set back to `None`.
    pub(crate) fn set_deadline(&self, deadline: Option<Instant>) {
        self.deadline.set(deadline);
        #[cfg(feature = "js-lazy-functions")]
        self.lazy
            .set_allowance(deadline.map_or(Duration::ZERO, |d| {
                d.saturating_duration_since(Instant::now())
            }));
    }

    pub(crate) fn runtime(&self) -> &Runtime {
        &self.rt
    }

    /// Whether the interrupt ended a call since the last time this was asked.
    pub(crate) fn take_interrupted(&self) -> bool {
        self.interrupted.replace(false)
    }

    #[cfg(feature = "js-lazy-functions")]
    pub(crate) fn raw_runtime(&self) -> *mut qjs::JSRuntime {
        raw_rt(&self.ctx)
    }
}

/// Lazy function bodies (ADR 0018).
#[cfg(feature = "js-lazy-functions")]
impl QuickJs {
    /// How later scripts are compiled for lazy reading.
    pub fn set_lazy_options(&mut self, options: crate::lazy::LazyOptions) {
        self.lazy.set_options(self.raw_runtime(), options);
    }

    /// Drops the bodies of functions not called since the last pass (with `all`, of every
    /// function that is not running), to be read again on their next call. Returns how many.
    pub fn evict(&self, all: bool) -> usize {
        crate::lazy::evict(self.raw_runtime(), all)
    }

    pub fn lazy_stats(&self) -> crate::lazy::LazyStats {
        crate::lazy::stats(self.raw_runtime())
    }

    /// Compiles a global script through `store` as the script host does for page scripts
    /// (`Lazy::compile_cached`): read from the store when it holds the script, else compiled
    /// and written there, its bodies then read from it.
    ///
    /// # Safety
    ///
    /// `store` is valid for the call and nothing else uses it meanwhile.
    #[cfg(feature = "bench")]
    pub(crate) unsafe fn compile_stored<'e>(
        &'e self,
        store: *mut dyn embedded_browser::BlobStore,
        secret: &[u8; 32],
        name: &str,
        source: &str,
    ) -> Result<Script<'e>, Error> {
        let csrc = CString::new(source).map_err(|_| Error::Engine("source contains NUL".into()))?;
        let cname = CString::new(name).map_err(|_| Error::Engine("name contains NUL".into()))?;
        let flags = (qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_COMPILE_ONLY) as i32;
        self.arm();
        let value = self.ctx.with(|ctx| {
            let kind = crate::code_cache::Kind::Script;
            let c = ctx.as_raw().as_ptr();
            // SAFETY: per this function's contract; csrc is NUL-terminated as JS_Eval requires.
            let v = unsafe {
                self.lazy
                    .compile_cached(&ctx, store, secret, kind, name, source, || {
                        let v = qjs::JS_Eval(
                            c,
                            csrc.as_ptr(),
                            source.len() as _,
                            cname.as_ptr(),
                            flags,
                        );
                        (!qjs::JS_IsException(v)).then_some(v)
                    })
            };
            v.ok_or_else(|| js_err(&ctx))
        })?;
        Ok(Script {
            engine: self,
            value,
        })
    }

    /// Code memory by category, from the fork's census (feature `js-code-census`).
    #[cfg(feature = "js-code-census")]
    pub fn code_census(&self) -> crate::census::CodeCensus {
        crate::census::compute(self.raw_runtime())
    }

    /// Where the runtime counts its resident lazy body bytes, for a tool that reads it at an
    /// instant of its own (an allocator's peak). Valid while the runtime lives.
    #[cfg(feature = "js-code-census")]
    pub fn code_body_bytes_ptr(&self) -> *const i64 {
        crate::census::body_bytes_ptr(self.raw_runtime())
    }

    pub(crate) fn lazy(&self) -> &crate::lazy::Lazy {
        &self.lazy
    }

    #[cfg(test)]
    pub(crate) fn to_lazy_bytecode(&self, script: &Script<'_>) -> Vec<u8> {
        // SAFETY: the script's value is a live function of this context.
        self.ctx
            .with(|ctx| unsafe { self.lazy.write(&ctx, script.value) })
            .expect("lazy bytecode")
    }
}

/// `JSMemoryUsageDetail` in the fork's quickjs.h: the parts of `JS_ComputeMemoryUsage`'s
/// totals that `JSMemoryUsage` has no field for (`js_func_size` includes the first two,
/// `memory_used_size` the Map/Set part).
#[cfg(not(target_os = "espidf"))]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MemoryDetail {
    pub var_ref_count: i64,
    pub var_ref_size: i64,
    pub closure_var_slots: i64,
    pub closure_var_size: i64,
    pub map_count: i64,
    pub map_record_count: i64,
    pub map_size: i64,
}

#[cfg(not(target_os = "espidf"))]
unsafe extern "C" {
    fn JS_ComputeMemoryUsageDetail(rt: *mut qjs::JSRuntime, d: *mut MemoryDetail);
}

#[cfg(not(target_os = "espidf"))]
impl QuickJs {
    /// Closure variables and Map/Set records, for the memory report.
    pub(crate) fn memory_detail(&self) -> MemoryDetail {
        let mut d = MemoryDetail::default();
        // SAFETY: a live runtime and a struct of the C layout.
        unsafe { JS_ComputeMemoryUsageDetail(raw_rt(&self.ctx), &mut d) };
        d
    }
}

/// The raw runtime of `ctx`.
fn raw_rt(ctx: &Context) -> *mut qjs::JSRuntime {
    // SAFETY: a live context.
    ctx.with(|c| unsafe { qjs::JS_GetRuntime(c.as_raw().as_ptr()) })
}

impl Engine for QuickJs {
    type Script<'e> = Script<'e>;

    fn new(limits: &Limits) -> Result<Self, Error> {
        Self::with_counter(limits, Counter::default())
    }

    fn name() -> String {
        // SAFETY: JS_GetVersion returns a static NUL-terminated string.
        let v = unsafe { std::ffi::CStr::from_ptr(qjs::JS_GetVersion()) };
        format!("QuickJS-ng {}", v.to_string_lossy())
    }

    fn compile<'e>(&'e self, name: &str, source: &str) -> Result<Script<'e>, Error> {
        let value = self.compile_raw(name, source)?;
        Ok(Script {
            engine: self,
            value,
        })
    }

    fn to_bytecode(&self, script: &Script<'_>) -> Result<Vec<u8>, Error> {
        self.own(script)?;
        let flags = (qjs::JS_WRITE_OBJ_BYTECODE | qjs::JS_WRITE_OBJ_STRIP_SOURCE) as i32;
        self.ctx.with(|ctx| {
            let c = ctx.as_raw().as_ptr();
            let mut len = 0;
            // SAFETY: the script's value is a live function; the buffer is freed with js_free.
            unsafe {
                let buf = qjs::JS_WriteObject(c, &mut len, script.value, flags);
                if buf.is_null() {
                    return Err(js_err(&ctx));
                }
                let bytes = std::slice::from_raw_parts(buf, len as usize).to_vec();
                qjs::js_free(c, buf.cast());
                Ok(bytes)
            }
        })
    }

    unsafe fn from_bytecode<'e>(&'e self, bytes: &[u8]) -> Result<Script<'e>, Error> {
        let value = self.ctx.with(|ctx| {
            // SAFETY: the caller passes bytecode from this build's `to_bytecode`; the buffer
            // outlives the call and JS_ReadObject copies what it keeps.
            let v = unsafe {
                qjs::JS_ReadObject(
                    ctx.as_raw().as_ptr(),
                    bytes.as_ptr(),
                    bytes.len() as _,
                    qjs::JS_READ_OBJ_BYTECODE as i32,
                )
            };
            if unsafe { qjs::JS_IsException(v) } {
                return Err(js_err(&ctx));
            }
            Ok(v)
        })?;
        Ok(Script {
            engine: self,
            value,
        })
    }

    fn run(&self, script: Script<'_>) -> Result<(), Error> {
        self.own(&script)?;
        self.run_raw(script.into_raw(), false).map(drop)
    }

    fn eval(&self, name: &str, source: &str) -> Result<String, Error> {
        let f = self.compile_raw(name, source)?;
        self.run_raw(f, true)
    }

    fn heap(&self) -> Heap {
        Heap {
            current: self.counter.current(),
            peak: self.counter.peak(),
        }
    }

    fn reset_peak(&self) {
        self.counter.reset_peak();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(memory: usize, time_ms: Option<u64>) -> QuickJs {
        QuickJs::new(&Limits {
            memory,
            stack: 256 << 10,
            time: time_ms.map(Duration::from_millis),
        })
        .unwrap()
    }

    fn js_error(r: Result<String, Error>) -> String {
        match r {
            Err(Error::Js(t)) => t,
            other => panic!("expected a JS error, got {other:?}"),
        }
    }

    #[test]
    fn compiles_and_runs() {
        let e = engine(8 << 20, None);
        assert_eq!(e.eval("a.js", "1+1").unwrap(), "2");
        let s = e.compile("b.js", "globalThis.x = 40 + 2;").unwrap();
        e.run(s).unwrap();
        assert_eq!(e.eval("c.js", "x").unwrap(), "42");
        // Jobs are drained, so a promise callback has run when `run` returns.
        let s = e
            .compile(
                "d.js",
                "Promise.resolve().then(() => { globalThis.y = 7; });",
            )
            .unwrap();
        e.run(s).unwrap();
        assert_eq!(e.eval("e.js", "y").unwrap(), "7");
    }

    #[test]
    fn reports_name_and_message() {
        let e = engine(8 << 20, None);
        assert_eq!(
            js_error(e.eval("t.js", "throw new TypeError('no')")),
            "TypeError: no"
        );
        assert!(js_error(e.eval("t.js", "var = ;")).starts_with("SyntaxError"));
        assert_eq!(js_error(e.eval("t.js", "throw 'plain'")), "plain");
        assert!(QuickJs::name().starts_with("QuickJS-ng "));
    }

    #[test]
    fn job_failure_is_an_error() {
        let e = engine(8 << 20, None);
        let s = e
            .compile("j.js", "queueMicrotask(() => { throw new Error('job'); });")
            .unwrap();
        assert_eq!(e.run(s), Err(Error::Js("Error: job".into())));
    }

    #[test]
    fn bytecode_round_trips_into_a_fresh_engine() {
        let src = "globalThis.r = [1, 2, 3].map(n => n * 2).join('-');";
        let a = engine(8 << 20, None);
        let bytes = a.to_bytecode(&a.compile("r.js", src).unwrap()).unwrap();
        drop(a);
        let b = engine(8 << 20, None);
        // SAFETY: `bytes` come from `to_bytecode` of this build.
        b.run(unsafe { b.from_bytecode(&bytes) }.unwrap()).unwrap();
        assert_eq!(b.eval("r2.js", "r").unwrap(), "2-4-6");
    }

    #[test]
    fn runaway_cases_end_as_errors_and_the_engine_survives() {
        let e = engine(2 << 20, Some(300));
        let t = js_error(e.eval(
            "m.js",
            "(function () { var a = []; for (;;) a.push({x: a.length}); })();",
        ));
        assert!(t.contains("out of memory"), "{t}");
        let t = js_error(e.eval("l.js", "for (;;) {}"));
        assert!(t.contains("interrupted"), "{t}");
        let t = js_error(e.eval("c.js", "try { for (;;) {} } catch (e) {}"));
        assert!(t.contains("interrupted"), "{t}");
        let t = js_error(e.eval("s.js", "function f() { return 1 + f(); } f();"));
        assert!(t.starts_with("RangeError"), "{t}");
        drop(e);
        assert_eq!(engine(2 << 20, None).eval("t.js", "1+1").unwrap(), "2");
    }

    #[test]
    fn a_script_runs_only_in_its_own_engine() {
        let (a, b) = (engine(8 << 20, None), engine(8 << 20, None));
        let s = a.compile("x.js", "1").unwrap();
        assert!(matches!(b.to_bytecode(&s), Err(Error::Engine(_))));
        assert!(matches!(b.run(s), Err(Error::Engine(_))));
    }

    #[test]
    fn eval_reports_a_failed_string_conversion() {
        let e = engine(8 << 20, None);
        assert!(js_error(e.eval("s.js", "Symbol()")).starts_with("TypeError"));
        assert_eq!(e.eval("t.js", "1+1").unwrap(), "2");
    }

    #[test]
    fn each_call_gets_its_own_time_budget() {
        let e = engine(8 << 20, Some(2_000));
        for _ in 0..3 {
            assert_eq!(e.eval("t.js", "1+1").unwrap(), "2");
        }
    }

    #[cfg(feature = "js-compact-arena")]
    #[test]
    fn small_blocks_live_in_arena_pages_carved_from_chunks() {
        // The page defaults reach the runtime before its first blocks, and the meter counts
        // the chunks the pages come from, whole.
        let e = engine(8 << 20, None);
        let pages = e.counter.arena_pages();
        assert!(pages > 0, "no arena pages");
        let chunk = crate::alloc::pages::CHUNK_PAGES * 4096;
        assert!(e.heap().current >= pages.div_ceil(crate::alloc::pages::CHUNK_PAGES) * chunk);
        assert_eq!(
            e.eval(
                "t.js",
                "globalThis.keep = [...Array(5000)].map((_, i) => ({ i })); keep.length"
            )
            .unwrap(),
            "5000"
        );
        assert!(e.counter.arena_pages() > pages);
    }

    #[test]
    fn idle_heap_is_small_and_script_drop_frees() {
        let e = engine(8 << 20, None);
        e.gc();
        let idle = e.heap().current;
        assert!(idle > 0 && idle < 1 << 20, "idle {idle}");
        let src = format!("globalThis.v = [{}];", "1,".repeat(5000));
        let s = e.compile("big.js", &src).unwrap();
        assert!(e.heap().current > idle);
        let grown = e.heap().current - idle;
        drop(s);
        e.gc();
        // The arena's page map keeps a 136-byte leaf per 4 MiB of address space it has seen,
        // and where the script's pages land depends on the system allocator (and so on what
        // other threads did): allow the few leaves a fresh region can add, nothing of the script.
        let left = e.heap().current.abs_diff(idle);
        assert!(
            left <= 3 * 136 && left * 10 < grown,
            "left {left} of {grown}"
        );
        e.reset_peak();
        assert_eq!(e.heap().peak, e.heap().current);
    }
}
