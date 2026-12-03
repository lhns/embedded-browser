//! Lazy function bodies (feature `js-lazy-functions`, ADR 0018). Every script and module the
//! runtime compiles is written as bytecode whose functions are split into headers and bodies
//! and read back at once, so each nested function is only a header until its first call. Its
//! body is then read from the script's [`BodyStore`], and cold bodies can be dropped again
//! ([`QuickJs::evict`](crate::QuickJs::evict)). The store is the browser's [`BlobStore`] when
//! the host has one and a secret ([`Lazy::compile_cached`], `code_cache.rs`), else the blob in
//! RAM, charged to the JS heap.
//!
//! The C side is the `QJS_LAZY_FUNCTIONS` patch of our QuickJS-ng fork (lhns/quickjs-ng):
//! `JS_SetLazyCompile`, `JS_ReadObjectLazy`, `JS_EvictFunctionBodies`. They are declared here
//! because rquickjs-sys's pre-generated bindings do not have them.

use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};
use std::rc::Rc;
use std::time::{Duration, Instant};

use embedded_browser::BlobStore;
use rquickjs::{Ctx, qjs};

use crate::alloc::Counter;
use crate::code_cache::{self, Key, Keys, Kind, Loaded, Reads, Verified};

/// `JS_WRITE_OBJ_LAZY`: sized function records.
#[cfg(test)]
const WRITE_OBJ_LAZY: u32 = 1 << 6;
/// `JS_EVICT_ALL`: also bodies called since the last pass.
const EVICT_ALL: c_int = 1;

#[repr(C)]
struct JsLazySource {
    read: Option<unsafe extern "C" fn(*mut c_void, *mut u8, u32, u32) -> c_int>,
    done: Option<unsafe extern "C" fn(*mut c_void)>,
    release: Option<unsafe extern "C" fn(*mut qjs::JSRuntime, *mut c_void)>,
    opaque: *mut c_void,
    min_size: u32,
    /// Set by QuickJS for the compile hook: the blob's head, all `JS_ReadObjectLazy` needs.
    head_len: u32,
}

type StoreFn = unsafe extern "C" fn(
    *mut qjs::JSContext,
    *mut c_void,
    *const u8,
    usize,
    *mut JsLazySource,
) -> c_int;

/// What the lazy reader did in a runtime so far.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LazyStats {
    /// Functions read as a header only.
    pub stubs: u64,
    /// Bodies read on a first call (or after an eviction).
    pub loads: u64,
    /// Bodies dropped.
    pub evictions: u64,
    /// Bytes the loads read from their stores.
    pub bytes_read: u64,
}

unsafe extern "C" {
    fn JS_SetLazyCompile(
        rt: *mut qjs::JSRuntime,
        store: Option<StoreFn>,
        opaque: *mut c_void,
        write_flags: c_int,
    );
    fn JS_ReadObjectLazy(
        ctx: *mut qjs::JSContext,
        buf: *const u8,
        buf_len: usize,
        flags: c_int,
        src: *const JsLazySource,
    ) -> qjs::JSValue;
    fn JS_EvictFunctionBodies(rt: *mut qjs::JSRuntime, flags: c_int) -> c_int;
    fn JS_GetLazyStats(rt: *mut qjs::JSRuntime, stats: *mut LazyStats);
}

/// Where the bodies of one script come from: the bytes its lazy bytecode was written as.
///
/// Every read must return exactly those bytes: QuickJS does not validate bytecode, so a store
/// outside RAM must check each read's integrity (j2-design section 7's threat model), not only
/// the blob's at load time ([`StoredBlob`]).
pub trait BodyStore {
    /// Copies `buf.len()` bytes at `offset` of the blob into `buf`; false if it cannot (the
    /// call that needed the body then throws an `InternalError`).
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> bool;
    /// Bytes this store keeps in RAM; they count against the JS heap's meter while any
    /// function of the script lives.
    fn resident(&self) -> usize;
}

/// The blob in RAM, outside QuickJS's heap but charged to its meter.
impl BodyStore for Vec<u8> {
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> bool {
        let start = offset as usize;
        match self.get(start..start + buf.len()) {
            Some(src) => {
                buf.copy_from_slice(src);
                true
            }
            None => false,
        }
    }

    fn resident(&self) -> usize {
        self.capacity()
    }
}

/// How scripts are compiled for lazy reading.
#[derive(Clone, Copy, Debug)]
pub struct LazyOptions {
    /// Off: scripts are compiled as usual, every body in RAM.
    pub enabled: bool,
    /// Function records shorter than this are read at once (their header costs about as
    /// much as their body).
    pub min_size: u32,
    /// Keep each function's source in the blob, so `Function.prototype.toString` returns it
    /// (read again from the store on each call). Without it, toString returns QuickJS's
    /// `[native code]` stub, as stripped bytecode does (j2-design section 7).
    pub keep_source: bool,
    /// Keep line and column tables, so stack traces have positions.
    pub keep_debug: bool,
}

impl Default for LazyOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            min_size: 64,
            keep_source: false,
            keep_debug: true,
        }
    }
}

impl LazyOptions {
    fn write_flags(&self) -> u32 {
        let mut flags = 0;
        if !self.keep_source {
            flags |= qjs::JS_WRITE_OBJ_STRIP_SOURCE;
        }
        if !self.keep_debug {
            flags |= qjs::JS_WRITE_OBJ_STRIP_DEBUG;
        }
        flags
    }
}

/// The engine's side of lazy reading: the options, the meter that a blob in RAM is charged
/// to, the call deadline that a store's read time moves, and that time. Shared (the host keeps
/// a handle for its compiles); QuickJS holds the address of `Inner` as the compile hook's
/// `opaque`.
#[derive(Clone)]
pub(crate) struct Lazy(Rc<Inner>);

struct Inner {
    options: Cell<LazyOptions>,
    counter: Rc<Counter>,
    credit: Credit,
    /// Bytes the live stores keep in RAM.
    resident: Rc<Cell<usize>>,
    /// Where the hook writes the next compile's bytecode (`compile_cached`).
    target: RefCell<Option<Target>>,
    /// The stored blobs' read window and failures.
    reads: Rc<Reads>,
    /// Whether the window is charged to the meter (with the first stored blob).
    window_charged: Cell<bool>,
    /// Compiles served from the store.
    hits: Cell<u64>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if self.window_charged.get() {
            self.counter.discharge(Reads::WINDOW_BYTES);
        }
    }
}

/// The store entry of the compile in progress.
struct Target {
    /// Valid while the target is set (`compile_cached`'s contract).
    store: *mut dyn BlobStore,
    keys: Keys,
    key: Key,
}

/// How a read of stored bytecode went.
enum Read {
    /// The value, or `None` with the exception pending (as a compile's error).
    Done(Option<qjs::JSValue>),
    /// The stored bytes failed (dropped from the store) or the meter refused them: compile.
    Compile,
}

/// What a store's reads may add to the current call's deadline. Only the read itself counts
/// (not parsing the body, nor a GC during the load), only when it succeeds, and at most the
/// call's own budget in total, so a script that retries a failing or huge load in a loop
/// still ends at about twice its budget.
#[derive(Clone)]
struct Credit {
    deadline: Rc<Cell<Option<Instant>>>,
    /// Left to give in this call.
    left: Rc<Cell<Duration>>,
    /// Given since the host last took it.
    spent: Rc<Cell<Duration>>,
}

impl Credit {
    fn give(&self, took: Duration) {
        let took = took.min(self.left.get());
        self.left.set(self.left.get() - took);
        self.spent.set(self.spent.get() + took);
        if let Some(d) = self.deadline.get() {
            self.deadline.set(Some(d + took));
        }
    }
}

/// The clock reads are timed with; tests move it by hand.
fn now() -> Instant {
    #[cfg(test)]
    if let Some(t) = tests::CLOCK.with(Cell::get) {
        return t;
    }
    Instant::now()
}

/// One script's store, owned by QuickJS through `opaque` until it calls `release`.
struct Source {
    store: Box<dyn BodyStore>,
    charged: usize,
    counter: Rc<Counter>,
    credit: Credit,
    resident: Rc<Cell<usize>>,
}

unsafe extern "C" fn read_body(opaque: *mut c_void, buf: *mut u8, off: u32, len: u32) -> c_int {
    // SAFETY: `opaque` is the `Source` QuickJS holds, alive until `release`; QuickJS passes a
    // buffer of `len` bytes.
    let src = unsafe { &mut *opaque.cast::<Source>() };
    let buf = unsafe { std::slice::from_raw_parts_mut(buf, len as usize) };
    let start = now();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| src.store.read(off, buf))) {
        Ok(true) => {
            src.credit.give(now().saturating_duration_since(start));
            0
        }
        _ => -1,
    }
}

unsafe extern "C" fn release(_rt: *mut qjs::JSRuntime, opaque: *mut c_void) {
    // SAFETY: QuickJS calls this exactly once, after the last read.
    let src = unsafe { Box::from_raw(opaque.cast::<Source>()) };
    src.counter.discharge(src.charged);
    src.resident.set(src.resident.get() - src.charged);
}

/// The compile hook: keeps a copy of the blob in RAM as the script's store.
unsafe extern "C" fn store_blob(
    _ctx: *mut qjs::JSContext,
    opaque: *mut c_void,
    blob: *const u8,
    len: usize,
    src: *mut JsLazySource,
) -> c_int {
    // SAFETY: `opaque` is the `Inner` of the engine that installed the hook, which outlives
    // its runtime; QuickJS passes `len` readable bytes and a source to fill.
    let inner = unsafe { &*opaque.cast::<Inner>() };
    if !inner.options.get().enabled {
        return -1;
    }
    let bytes = unsafe { std::slice::from_raw_parts(blob, len) };
    if let Some(t) = inner.target.borrow_mut().take() {
        // SAFETY: `compile_cached` set the target around the compile this hook runs in, and
        // holds the store's borrow until it clears it; nothing else uses the store meanwhile.
        let store = unsafe { &mut *t.store };
        let head_len = unsafe { (*src).head_len };
        let stored = code_cache::write(store, &t.keys, &t.key, bytes, head_len, &inner.reads);
        if let Some(spec) = stored.and_then(|s| inner.stored_source(s)) {
            unsafe { *src = spec };
            return 0;
        }
    }
    // The meter first: the copy can be several MB. Refused, the script stays as compiled.
    if !inner.counter.charge(len) {
        return -1;
    }
    let mut copy = Vec::new();
    let copied = copy.try_reserve_exact(len).is_ok();
    inner.counter.discharge(len);
    if !copied {
        return -1;
    }
    copy.extend_from_slice(bytes);
    match inner.source(Box::new(copy)) {
        Some(spec) => {
            unsafe { *src = spec };
            0
        }
        None => -1,
    }
}

impl Inner {
    /// A source over stored bytecode, with the read window charged on the first one.
    fn stored_source(&self, blob: code_cache::StoredBlob) -> Option<JsLazySource> {
        if !self.window_charged.get() {
            if !self.counter.charge(Reads::WINDOW_BYTES) {
                return None;
            }
            self.window_charged.set(true);
        }
        self.source(Box::new(blob))
    }

    /// A source over `store`, its RAM charged to the meter; `None` if the meter refuses it.
    fn source(&self, store: Box<dyn BodyStore>) -> Option<JsLazySource> {
        let charged = store.resident();
        if !self.counter.charge(charged) {
            return None;
        }
        let src = Box::new(Source {
            store,
            charged,
            counter: self.counter.clone(),
            credit: self.credit.clone(),
            resident: self.resident.clone(),
        });
        self.resident.set(self.resident.get() + charged);
        Some(JsLazySource {
            read: Some(read_body),
            done: None,
            release: Some(release),
            opaque: Box::into_raw(src).cast(),
            min_size: self.options.get().min_size,
            head_len: 0,
        })
    }
}

impl Lazy {
    /// Installs the compile hook in `rt`, which allocates through `counter`.
    pub(crate) fn install(
        rt: *mut qjs::JSRuntime,
        counter: Rc<Counter>,
        deadline: Rc<Cell<Option<Instant>>>,
    ) -> Self {
        let lazy = Self(Rc::new(Inner {
            options: Cell::new(LazyOptions::default()),
            counter,
            credit: Credit {
                deadline,
                left: Rc::new(Cell::new(Duration::ZERO)),
                spent: Rc::new(Cell::new(Duration::ZERO)),
            },
            resident: Rc::new(Cell::new(0)),
            target: RefCell::new(None),
            reads: Rc::default(),
            window_charged: Cell::new(false),
            hits: Cell::new(0),
        }));
        lazy.set_options(rt, LazyOptions::default());
        lazy
    }

    pub(crate) fn set_options(&self, rt: *mut qjs::JSRuntime, options: LazyOptions) {
        self.0.options.set(options);
        let opaque = Rc::as_ptr(&self.0).cast_mut().cast();
        // SAFETY: a live runtime; `Inner` stays at this address until the engine drops its
        // handle, after its runtime (the host's handle drops with the page, before it).
        unsafe { JS_SetLazyCompile(rt, Some(store_blob), opaque, options.write_flags() as c_int) };
    }

    /// Bytes the live scripts' blobs keep in RAM (charged to the meter), the stored blobs'
    /// read window included.
    pub(crate) fn resident(&self) -> usize {
        let window = if self.0.window_charged.get() {
            Reads::WINDOW_BYTES
        } else {
            0
        };
        self.0.resident.get() + window
    }

    /// Compiles served from the store so far.
    pub(crate) fn hits(&self) -> u64 {
        self.0.hits.get()
    }

    /// Read time credited to calls since the last call of this.
    pub(crate) fn take_spent(&self) -> Duration {
        self.0.credit.spent.replace(Duration::ZERO)
    }

    /// A call with `budget` starts: its reads may move its deadline by at most that much.
    pub(crate) fn set_allowance(&self, budget: Duration) {
        self.0.credit.left.set(budget);
    }

    /// The lazy bytecode of `func` (borrowed), or `None` with an exception pending.
    ///
    /// # Safety
    ///
    /// `func` must be a function or module value of `ctx`.
    #[cfg(test)]
    pub(crate) unsafe fn write(&self, ctx: &Ctx, func: qjs::JSValue) -> Option<Vec<u8>> {
        let c = ctx.as_raw().as_ptr();
        let flags =
            qjs::JS_WRITE_OBJ_BYTECODE | WRITE_OBJ_LAZY | self.0.options.get().write_flags();
        let mut len = 0;
        // SAFETY: `func` is a live value of `ctx`; the buffer is freed with js_free.
        unsafe {
            let buf = qjs::JS_WriteObject(c, &mut len, func, flags as c_int);
            if buf.is_null() {
                return None;
            }
            let blob = std::slice::from_raw_parts(buf, len as _).to_vec();
            qjs::js_free(c, buf.cast());
            Some(blob)
        }
    }

    /// Entries of the store whose bytecode failed a check or a read since the last call: the
    /// functions that needed them threw, and the host stops the page's scripts and drops them.
    pub(crate) fn take_failed(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.reads.failed.borrow_mut())
    }

    /// Compiles `source` (`compile`, `None` with the exception pending) through the store:
    /// with an entry for it, reads that instead; without one, the hook writes the compile's
    /// bytecode there and serves the bodies from it. Without room in the store, or for a
    /// short source, the blob stays in RAM as without a store.
    ///
    /// # Safety
    ///
    /// `store` is valid for the whole call, and nothing else uses it meanwhile except nested
    /// calls of this (a module's imports, compiled from inside its compile or read).
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn compile_cached(
        &self,
        ctx: &Ctx,
        store: *mut dyn BlobStore,
        secret: &[u8; 32],
        kind: Kind,
        name: &str,
        source: &str,
        compile: impl FnOnce() -> Option<qjs::JSValue>,
    ) -> Option<qjs::JSValue> {
        let options = self.0.options.get();
        // SAFETY (each `&mut *store` here): valid per the contract, and no reference to it is
        // held across the reads and compiles that may nest.
        if !options.enabled
            || source.len() < code_cache::MIN_SOURCE
            || !unsafe { &*store }.enabled()
        {
            return compile();
        }
        let keys = Keys::new(secret);
        let key = Key::new(&keys, kind, name, source, &options);
        let loaded = code_cache::load(unsafe { &mut *store }, &keys, &key, &self.0.reads);
        if let Loaded::Hit(v) = loaded {
            match self.read_verified(ctx, v, kind, &key) {
                Read::Done(v) => {
                    self.0.hits.set(self.0.hits.get() + 1);
                    return v;
                }
                Read::Compile => unsafe { &mut *store }.remove(&key.name),
            }
        }
        let outer = self.0.target.replace(Some(Target { store, keys, key }));
        let v = compile();
        self.0.target.replace(outer);
        v
    }

    /// Reads checked stored bytecode, a module resolved.
    fn read_verified(&self, ctx: &Ctx, v: Verified, kind: Kind, key: &Key) -> Read {
        let (head, blob) = v.into_parts();
        let Some(spec) = self.0.source(Box::new(blob)) else {
            return Read::Compile;
        };
        let c = ctx.as_raw().as_ptr();
        // SAFETY: `head` and every read the source serves passed `Verified`'s checks: bytes
        // this build wrote. QuickJS owns `opaque` from here and calls `release` exactly once.
        let v = unsafe {
            JS_ReadObjectLazy(
                c,
                head.as_ptr(),
                head.len(),
                qjs::JS_READ_OBJ_BYTECODE as c_int,
                &spec,
            )
        };
        drop(head);
        // SAFETY: a value just returned. A module that fails to resolve is freed by QuickJS
        // with the other unresolved ones, so its value is not touched after.
        let ok = !unsafe { qjs::JS_IsException(v) }
            && (kind == Kind::Script || unsafe { qjs::JS_ResolveModule(c, v) } >= 0);
        if ok {
            return Read::Done(Some(v));
        }
        let mut failed = self.0.reads.failed.borrow_mut();
        if failed.contains(&key.name) {
            // The store, not the code: compile instead.
            failed.retain(|k| *k != key.name);
            drop(failed);
            let _ = ctx.catch();
            return Read::Compile;
        }
        // The code's own error (an import that failed): as its compile would report it.
        Read::Done(None)
    }

    /// Reads lazy bytecode `bytes`, whose bodies `store` serves later.
    ///
    /// # Safety
    ///
    /// `bytes`, and every read `store` serves, must be lazy bytecode written by this build.
    #[cfg(test)]
    pub(crate) unsafe fn read_from(
        &self,
        ctx: &Ctx,
        bytes: &[u8],
        store: Box<dyn BodyStore>,
    ) -> Result<qjs::JSValue, ()> {
        let spec = self.0.source(store).ok_or(())?;
        // SAFETY: QuickJS owns `opaque` from here and calls `release` exactly once.
        let v = unsafe {
            JS_ReadObjectLazy(
                ctx.as_raw().as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                qjs::JS_READ_OBJ_BYTECODE as c_int,
                &spec,
            )
        };
        if unsafe { qjs::JS_IsException(v) } {
            Err(())
        } else {
            Ok(v)
        }
    }
}

/// Drops the bodies not called since the last pass (all of them with `all`), except running
/// functions, generators and async functions. Returns how many were dropped.
pub(crate) fn evict(rt: *mut qjs::JSRuntime, all: bool) -> usize {
    // SAFETY: a live runtime, not inside a GC (callers are outside QuickJS).
    unsafe { JS_EvictFunctionBodies(rt, if all { EVICT_ALL } else { 0 }) as usize }
}

pub(crate) fn stats(rt: *mut qjs::JSRuntime) -> LazyStats {
    let mut s = LazyStats::default();
    // SAFETY: a live runtime; the struct matches JSLazyStats.
    unsafe { JS_GetLazyStats(rt, &mut s) };
    s
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{Engine, Error, Limits, QuickJs};

    thread_local! {
        /// A hand-moved clock for `now()` (None: the real one).
        pub(super) static CLOCK: Cell<Option<Instant>> = const { Cell::new(None) };
    }

    /// Every nested function lazy, whatever its size.
    fn engine() -> QuickJs {
        let mut e = QuickJs::new(&Limits {
            memory: 64 << 20,
            stack: 256 << 10,
            time: None,
        })
        .unwrap();
        e.set_lazy_options(LazyOptions {
            min_size: 0,
            ..Default::default()
        });
        e
    }

    /// Runs `src` as a lazy script, then evaluates `check` (eagerly) to a string.
    fn run(e: &QuickJs, src: &str, check: &str) -> String {
        e.run(e.compile("lazy.js", src).unwrap()).unwrap();
        e.eval("check.js", check).unwrap()
    }

    #[test]
    fn nested_functions_start_as_headers_and_load_on_their_first_call() {
        let e = engine();
        let src = r#"
            function used(a) { return a * 2 + helper(a); }
            function helper(a) { return a + 1; }
            function unused() { var s = 0; for (var i = 0; i < 100; i++) s += i * i; return s; }
            globalThis.r = used(20);
        "#;
        assert_eq!(run(&e, src, "r"), "61");
        let s = e.lazy_stats();
        assert_eq!(s.stubs, 3, "{s:?}");
        assert_eq!(s.loads, 2, "{s:?}");
        assert_eq!(run(&e, "", "unused()"), "328350");
        assert_eq!(e.lazy_stats().loads, 3);
    }

    #[test]
    fn modules_compile_lazily_too() {
        let e = engine();
        e.context().with(|ctx| {
            let src = "export function f(x) { return x + 1; } globalThis.mr = f(1);";
            let m = rquickjs::Module::declare(ctx.clone(), "m.js", src).unwrap();
            let (_, p) = m.eval().unwrap();
            p.finish::<()>().unwrap();
        });
        assert_eq!(e.eval("x.js", "mr").unwrap(), "2");
        assert_eq!(e.lazy_stats().loads, 1);
    }

    #[test]
    fn closures_capture_the_variables_of_lazy_parents() {
        let e = engine();
        let src = r#"
            function counter(start) {
                let n = start;
                var step = 2;
                function inc() { n += step; return n; }
                return { inc, get: () => n, set(v) { n = v; } };
            }
            globalThis.c = counter(10);
            c.inc(); c.inc();
            var shared = 1;
            globalThis.addShared = (x) => (shared += x);
        "#;
        assert_eq!(run(&e, src, "c.get()"), "14");
        e.evict(true);
        assert_eq!(
            e.eval(
                "x.js",
                "c.set(1); c.inc() + ',' + addShared(5) + ',' + addShared(1)"
            )
            .unwrap(),
            "3,6,7"
        );
    }

    #[test]
    fn generators_async_functions_and_direct_eval_work_lazily() {
        let e = engine();
        let src = r#"
            function* gen(n) { for (let i = 0; i < n; i++) yield i * i; }
            async function twice(p) { const v = await p; return v * 2; }
            function withEval(a) { var b = 3; return eval("a * b"); }
            globalThis.out = [];
            const g = gen(4);
            out.push(g.next().value);
            twice(Promise.resolve(21)).then(v => out.push(v));
            out.push(withEval(5));
            class A { #x = 1; m() { return this.#x + 1; } static s() { return 'S'; } }
            out.push(new A().m(), A.s());
            out.push(...g);
        "#;
        assert_eq!(run(&e, src, "out.join(',')"), "0,15,2,S,1,4,9,42");
    }

    #[test]
    fn a_suspended_generator_survives_an_eviction() {
        let e = engine();
        let src = r#"
            function* gen() { let i = 0; while (true) yield i++; }
            globalThis.g = gen();
            g.next(); g.next();
        "#;
        run(&e, src, "1");
        // Generators keep a pc into their code, so they are never evicted.
        e.evict(true);
        assert_eq!(e.eval("x.js", "g.next().value").unwrap(), "2");
    }

    #[test]
    fn evicted_bodies_reload_and_keep_template_identity() {
        let e = engine();
        let src = r#"
            function tag(s) { return s; }
            function site() { return tag`a${1}b`; }
            globalThis.first = site();
            globalThis.f = (x) => x + 1;
        "#;
        run(&e, src, "1");
        let n = e.evict(true);
        assert!(n >= 2, "evicted {n}");
        let before = e.lazy_stats();
        assert_eq!(
            e.eval("x.js", "(site() === first) + ',' + f(1)").unwrap(),
            "true,2"
        );
        assert!(e.lazy_stats().loads > before.loads);
    }

    #[test]
    fn cold_bodies_are_evicted_and_called_ones_kept() {
        let e = engine();
        run(
            &e,
            "globalThis.a = () => 1; globalThis.b = () => 2; a(); b();",
            "1",
        );
        // The first pass clears the marks of what ran, the second drops what did not run since.
        assert_eq!(e.evict(false), 0);
        e.eval("x.js", "a()").unwrap();
        assert_eq!(e.evict(false), 1);
    }

    #[test]
    fn stack_traces_keep_positions() {
        let e = engine();
        let src =
            "function inner() {\n  throw new Error('deep');\n}\nfunction outer() { inner(); }\n";
        run(&e, src, "1");
        e.evict(true);
        let stack = e
            .eval("x.js", "try { outer(); } catch (err) { err.stack }")
            .unwrap();
        assert!(stack.contains("inner (lazy.js:2"), "{stack}");
        assert!(stack.contains("outer (lazy.js:4"), "{stack}");
    }

    #[test]
    fn to_string_reads_the_source_again_when_it_is_kept() {
        let mut e = engine();
        e.set_lazy_options(LazyOptions {
            min_size: 0,
            keep_source: true,
            ..Default::default()
        });
        run(
            &e,
            "globalThis.f = function add(a, b) { return a + b; };",
            "1",
        );
        assert_eq!(
            e.eval("x.js", "f.toString()").unwrap(),
            "function add(a, b) { return a + b; }"
        );
        let e = engine();
        run(
            &e,
            "globalThis.f = function add(a, b) { return a + b; };",
            "1",
        );
        assert!(
            e.eval("x.js", "f.toString()")
                .unwrap()
                .contains("[native code]")
        );
        assert_eq!(e.eval("x.js", "f.name + f.length").unwrap(), "add2");
    }

    /// A store that fails or stalls on demand.
    struct Flaky {
        blob: Vec<u8>,
        fail: Rc<Cell<bool>>,
        stall: Duration,
    }

    impl BodyStore for Flaky {
        fn read(&mut self, offset: u32, buf: &mut [u8]) -> bool {
            match CLOCK.with(Cell::get) {
                Some(t) => CLOCK.with(|c| c.set(Some(t + self.stall))),
                None => std::thread::sleep(self.stall),
            }
            !self.fail.get() && self.blob.read(offset, buf)
        }
        fn resident(&self) -> usize {
            0
        }
    }

    fn flaky(e: &QuickJs, src: &str, stall: Duration) -> Rc<Cell<bool>> {
        let fail = Rc::new(Cell::new(false));
        let blob = e.to_lazy_bytecode(&e.compile("flaky.js", src).unwrap());
        // The compile above went through the hook too; only the store below matters.
        e.context().with(|ctx| {
            let c = ctx.as_raw().as_ptr();
            let store = Flaky {
                blob: blob.clone(),
                fail: fail.clone(),
                stall,
            };
            // SAFETY: lazy bytecode from this build, served unchanged.
            let v = unsafe { e.lazy().read_from(&ctx, &blob, Box::new(store)) }.unwrap();
            let r = unsafe { qjs::JS_EvalFunction(c, v) };
            assert!(!unsafe { qjs::JS_IsException(r) });
            unsafe { qjs::JS_FreeValue(c, r) };
        });
        fail
    }

    #[test]
    fn an_unavailable_body_is_a_catchable_error_and_the_engine_survives() {
        let e = engine();
        let fail = flaky(
            &e,
            "globalThis.f = function () { return 7; };",
            Duration::ZERO,
        );
        fail.set(true);
        let r = e.eval(
            "x.js",
            "try { f() } catch (err) { err.name + ': ' + err.message }",
        );
        assert_eq!(r.unwrap(), "InternalError: function body unavailable");
        fail.set(false);
        assert_eq!(e.eval("x.js", "f()").unwrap(), "7");
    }

    #[test]
    fn reading_a_body_does_not_use_up_the_call_budget() {
        let mut e = QuickJs::new(&Limits {
            memory: 64 << 20,
            stack: 256 << 10,
            time: Some(Duration::from_millis(150)),
        })
        .unwrap();
        e.set_lazy_options(LazyOptions {
            min_size: 0,
            ..Default::default()
        });
        let src = "globalThis.fs = []; for (let i = 0; i < 4; i++) fs.push(eval('(function () { return ' + i + '; })'));\
                   globalThis.a = function () { return 1; }; globalThis.b = function () { return 2; };\
                   globalThis.c = function () { return 3; }; globalThis.d = function () { return 4; };";
        flaky(&e, src, Duration::from_millis(60));
        // Four body reads of 60 ms each in one 150 ms call.
        assert_eq!(e.eval("x.js", "a() + b() + c() + d()").unwrap(), "10");
    }

    /// Read time credited to calls, on a hand-moved clock: only successful reads, and at most
    /// the call's budget in total.
    #[test]
    fn only_successful_reads_are_credited_and_at_most_the_budget() {
        let mut e = QuickJs::new(&Limits {
            memory: 64 << 20,
            stack: 256 << 10,
            time: Some(Duration::from_secs(10)),
        })
        .unwrap();
        e.set_lazy_options(LazyOptions {
            min_size: 0,
            ..Default::default()
        });
        let src = (0..8)
            .map(|i| format!("globalThis.f{i} = function () {{ return {i}; }};"))
            .collect::<String>();
        let fail = flaky(&e, &src, Duration::from_secs(3));
        CLOCK.with(|c| c.set(Some(Instant::now())));
        e.lazy().take_spent();
        // One successful read of 3 s.
        assert_eq!(e.eval("x.js", "f0()").unwrap(), "0");
        assert_eq!(e.lazy().take_spent(), Duration::from_secs(3));
        // A failing load retried in a loop earns nothing.
        fail.set(true);
        let r = e.eval(
            "x.js",
            "let n = 0; for (let i = 0; i < 50; i++) try { f1() } catch (e) { n++ } n",
        );
        assert_eq!(r.unwrap(), "50");
        assert_eq!(e.lazy().take_spent(), Duration::ZERO);
        // Five reads of 3 s in one call of 10 s earn 10 s, not 15.
        fail.set(false);
        assert_eq!(
            e.eval("x.js", "f1() + f2() + f3() + f4() + f5()").unwrap(),
            "15"
        );
        assert_eq!(e.lazy().take_spent(), Duration::from_secs(10));
        CLOCK.with(|c| c.set(None));
    }

    #[test]
    fn reloading_an_evicted_wrapper_that_does_not_fit_fails_cleanly() {
        // A bundle-style wrapper: its record holds every nested record, so reading it again
        // needs a buffer of nearly the whole blob, which the meter must refuse cleanly.
        let meter = embedded_browser::JsMeter::default();
        let mut e = QuickJs::metered(
            &Limits {
                memory: usize::MAX,
                stack: 256 << 10,
                time: None,
            },
            meter.clone(),
        )
        .unwrap();
        e.set_lazy_options(LazyOptions {
            min_size: 0,
            ..Default::default()
        });
        let inner = (0..300)
            .map(|i| format!("function g{i}(x) {{ return x * {i} + 'pad{i}'.length; }}"))
            .collect::<String>();
        let src = format!("globalThis.wrap = function () {{ {inner} return g7(1); }};");
        e.run(e.compile("w.js", &src).unwrap()).unwrap();
        assert_eq!(e.eval("x.js", "wrap()").unwrap(), "11");
        assert!(e.evict(true) > 0);
        e.gc();
        meter.set_limit(e.heap().current + 4096);
        let r = e.eval("x.js", "wrap()");
        assert!(
            matches!(&r, Err(Error::Js(t)) if t.contains("out of memory")),
            "{r:?}"
        );
        meter.set_limit(usize::MAX);
        assert_eq!(e.eval("x.js", "wrap()").unwrap(), "11");
    }

    #[test]
    fn the_hook_asks_the_meter_before_it_copies_a_blob() {
        let meter = embedded_browser::JsMeter::default();
        let e = QuickJs::metered(
            &Limits {
                memory: usize::MAX,
                stack: 256 << 10,
                time: None,
            },
            meter.clone(),
        )
        .unwrap();
        let blob = vec![0u8; 1 << 20];
        let inner: *const Inner = &*e.lazy().0;
        let mut spec = JsLazySource {
            read: None,
            done: None,
            release: None,
            opaque: std::ptr::null_mut(),
            min_size: 0,
            head_len: 0,
        };
        // No room for a copy: refused (the script then stays as compiled), nothing kept.
        meter.set_limit(e.heap().current + (64 << 10));
        let r = unsafe {
            store_blob(
                std::ptr::null_mut(),
                inner.cast_mut().cast(),
                blob.as_ptr(),
                blob.len(),
                &mut spec,
            )
        };
        assert_eq!(r, -1);
        assert!(spec.opaque.is_null());
        assert_eq!(e.lazy().resident(), 0);
        // With room it keeps a copy, charged.
        meter.set_limit(usize::MAX);
        let before = e.heap().current;
        let r = unsafe {
            store_blob(
                std::ptr::null_mut(),
                inner.cast_mut().cast(),
                blob.as_ptr(),
                blob.len(),
                &mut spec,
            )
        };
        assert_eq!(r, 0);
        assert_eq!(e.lazy().resident(), 1 << 20);
        assert_eq!(e.heap().current - before, 1 << 20);
        // SAFETY: the source the hook made, released as QuickJS would.
        unsafe { release(std::ptr::null_mut(), spec.opaque) };
        assert_eq!(e.lazy().resident(), 0);
        assert_eq!(e.heap().current, before);
    }

    #[test]
    fn a_body_that_does_not_fit_the_meter_is_out_of_memory_and_loads_later() {
        let meter = embedded_browser::JsMeter::default();
        let e = QuickJs::metered(
            &Limits {
                memory: usize::MAX,
                stack: 256 << 10,
                time: None,
            },
            meter.clone(),
        )
        .unwrap();
        let body = (0..400)
            .map(|i| format!("s += {i} * x;"))
            .collect::<String>();
        let src = format!("globalThis.big = function (x) {{ var s = 0; {body} return s; }};");
        e.run(e.compile("m.js", &src).unwrap()).unwrap();
        e.gc();
        meter.set_limit(e.heap().current + 1024);
        let r = e.eval("x.js", "big(1)");
        assert!(
            matches!(&r, Err(Error::Js(t)) if t.contains("out of memory")),
            "{r:?}"
        );
        meter.set_limit(usize::MAX);
        assert_eq!(e.eval("x.js", "big(1)").unwrap(), "79800");
    }

    #[test]
    fn cyclic_garbage_is_collected_before_the_limit_with_a_large_blob() {
        // As the host test of the same name, with a blob of about a tenth of the limit
        // charged to the meter: the collector must be paced against what QuickJS itself may
        // still take, or the garbage runs into the limit.
        let meter = embedded_browser::JsMeter::default();
        let e = QuickJs::metered(
            &Limits {
                memory: usize::MAX,
                stack: 256 << 10,
                time: None,
            },
            meter.clone(),
        )
        .unwrap();
        let funcs = (0..4000)
            .map(|i| format!("function g{i}(a) {{ var s = 0; for (var j = 0; j < a; j++) s += j * {i} + 'pad'.length; return s; }}
"))
            .collect::<String>();
        e.run(e.compile("blob.js", &funcs).unwrap()).unwrap();
        e.gc();
        let blob = e.lazy().resident();
        meter.set_limit(4 << 20);
        assert!(blob > (4 << 20) / 16, "blob {blob}");
        let r = e.eval(
            "c.js",
            "function cycle() { const a = {}; const b = { a }; a.b = b; a.pad = 'x'.repeat(4 << 10); return a }
             const keep = []; for (let i = 0; i < 250; i++) keep.push(cycle());
             try { for (let i = 0; i < 2000; i++) cycle(); 'allocated' } catch (e) { 'failed: ' + e }",
        );
        assert_eq!(r.unwrap(), "allocated");
    }

    #[test]
    fn lazy_reading_keeps_unused_bodies_out_of_the_heap() {
        // 200 functions of about 20 statements each, one of which runs.
        let body = (0..20)
            .map(|k| format!("if (t.length > {k}) t[{k}] = t[{k}] * a + '{k}';"))
            .collect::<String>();
        let funcs = (0..200)
            .map(|i| format!("function f{i}(a) {{ var t = []; for (var j = 0; j < a; j++) t.push(j * {i}); {body} return t.join('-') + 'pad{i}'; }}
"))
            .collect::<String>();
        let src = format!("{funcs} globalThis.r = f1(3);");
        let mut eager = engine();
        eager.set_lazy_options(LazyOptions {
            enabled: false,
            ..Default::default()
        });
        eager.run(eager.compile("e.js", &src).unwrap()).unwrap();
        eager.gc();
        let lazy = engine();
        lazy.run(lazy.compile("l.js", &src).unwrap()).unwrap();
        lazy.gc();
        let (e, l) = (eager.heap().current, lazy.heap().current);
        assert!(l * 10 < e * 9, "eager {e}, lazy {l} (blob included)");
        assert_eq!(
            lazy.eval("x.js", "r").unwrap(),
            eager.eval("x.js", "r").unwrap()
        );
    }
}
