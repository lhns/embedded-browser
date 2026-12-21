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
    fn JS_ResolveModuleLazy(ctx: *mut qjs::JSContext, obj: qjs::JSValue) -> c_int;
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
        match start
            .checked_add(buf.len())
            .and_then(|end| self.get(start..end))
        {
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
    /// Scripts the meter kept eager (their blob did not fit).
    refused: Cell<u64>,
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
/// still ends at about twice its budget. Nothing during a compile through the store: the
/// compile's time already moves the deadline (and counts against the load budget).
#[derive(Clone)]
struct Credit {
    /// Compiles through the store in progress.
    compiling: Rc<Cell<u32>>,
    deadline: Rc<Cell<Option<Instant>>>,
    /// Left to give in this call.
    left: Rc<Cell<Duration>>,
    /// Given since the host last took it.
    spent: Rc<Cell<Duration>>,
}

impl Credit {
    fn give(&self, took: Duration) {
        if self.compiling.get() > 0 {
            return;
        }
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
    /// Charged to the meter: the store's RAM and the two boxes this source takes.
    charged: usize,
    /// The store's RAM alone (`LazyFunctions::resident`).
    resident_bytes: usize,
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
    #[cfg(test)]
    tests::STALL.with(|s| {
        if let Some(f) = s.borrow().as_ref() {
            f()
        }
    });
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
    src.resident.set(src.resident.get() - src.resident_bytes);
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
    // Tests: as if this compile's write had failed before reaching the hook.
    #[cfg(test)]
    if inner.target.borrow().is_some() && tests::SKIP_HOOK.with(|c| c.replace(false)) {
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
    let refuse = || {
        inner.refused.set(inner.refused.get() + 1);
        -1
    };
    if !inner.counter.charge(len) {
        return refuse();
    }
    let mut copy = Vec::new();
    let copied = copy.try_reserve_exact(len).is_ok();
    inner.counter.discharge(len);
    if !copied {
        return refuse();
    }
    copy.extend_from_slice(bytes);
    match inner.source(Box::new(copy)) {
        Some(spec) => {
            unsafe { *src = spec };
            0
        }
        None => refuse(),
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
        // The two boxes this makes are Rust heap too: the counting allocator sees them, so the
        // meter must (ADR 0030, the cancellation gate).
        let resident_bytes = store.resident();
        let charged =
            resident_bytes + std::mem::size_of_val(&*store) + std::mem::size_of::<Source>();
        if !self.counter.charge(charged) {
            return None;
        }
        let src = Box::new(Source {
            store,
            charged,
            resident_bytes,
            counter: self.counter.clone(),
            credit: self.credit.clone(),
            resident: self.resident.clone(),
        });
        self.resident.set(self.resident.get() + resident_bytes);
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
                compiling: Rc::new(Cell::new(0)),
                deadline,
                left: Rc::new(Cell::new(Duration::ZERO)),
                spent: Rc::new(Cell::new(Duration::ZERO)),
            },
            resident: Rc::new(Cell::new(0)),
            refused: Cell::new(0),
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
    #[cfg(any(test, feature = "harness", not(target_os = "espidf")))]
    pub(crate) fn hits(&self) -> u64 {
        self.0.hits.get()
    }

    /// Scripts compiled eagerly because the meter refused their blob.
    pub(crate) fn refused(&self) -> u64 {
        self.0.refused.get()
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
        let mut keys: Vec<String> = std::mem::take(&mut *self.0.reads.failed.borrow_mut())
            .into_iter()
            .map(|(_, k)| k)
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    /// Runs `f` (a module loader: the compiles of a module's imports) with no target set, so
    /// none of its compiles writes under the key of the compile it is nested in (whose own
    /// write may have failed and left the target set).
    pub(crate) fn nested<R>(&self, f: impl FnOnce() -> R) -> R {
        let outer = self.0.target.replace(None);
        let r = f();
        self.0.target.replace(outer);
        r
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
        let compiling = &self.0.credit.compiling;
        // SAFETY (each `&mut *store` here): valid per the contract, and no reference to it is
        // held across the reads and compiles that may nest.
        if !options.enabled
            || source.len() < code_cache::MIN_SOURCE
            || !unsafe { &*store }.enabled()
        {
            compiling.set(compiling.get() + 1);
            let v = self.nested(compile);
            compiling.set(compiling.get() - 1);
            return v;
        }
        compiling.set(compiling.get() + 1);
        let keys = Keys::new(secret);
        let key = Key::new(&keys, kind, name, source, &options);
        let reads = &self.0.reads;
        let loaded = code_cache::load(unsafe { &mut *store }, &keys, &key, reads, &self.0.counter);
        let mut v = None;
        if let Loaded::Hit(hit) = loaded {
            match self.read_verified(ctx, hit, kind) {
                Read::Done(r) => {
                    self.0.hits.set(self.0.hits.get() + 1);
                    v = Some(r);
                }
                Read::Compile => unsafe { &mut *store }.remove(&key.name),
            }
        }
        let v = v.unwrap_or_else(|| {
            // Only this compile's own hook takes the target: nested compiles run in `nested`.
            let outer = self.0.target.replace(Some(Target { store, keys, key }));
            let v = compile();
            self.0.target.replace(outer);
            v
        });
        compiling.set(compiling.get() - 1);
        v
    }

    /// Reads checked stored bytecode, a module resolved.
    fn read_verified(&self, ctx: &Ctx, v: Verified, kind: Kind) -> Read {
        let (head, blob) = v.into_parts();
        let id = blob.id();
        // `load` charged the head to the meter.
        let Some(spec) = self.0.stored_source(blob) else {
            self.0.counter.discharge(head.len());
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
        self.0.counter.discharge(head.len());
        drop(head);
        // SAFETY: a value just returned. `JS_ResolveModuleLazy`, not `JS_ResolveModule`: on
        // failure the latter frees every unresolved module, among them importers whose read is
        // still in progress further up this stack; the lazy one frees nothing and marks the
        // module failed (importing it throws), so `v` stays valid either way.
        let ok = !unsafe { qjs::JS_IsException(v) }
            && (kind == Kind::Script || unsafe { JS_ResolveModuleLazy(c, v) } >= 0);
        if ok {
            return Read::Done(Some(v));
        }
        let mut failed = self.0.reads.failed.borrow_mut();
        if failed.iter().any(|(b, _)| *b == id) {
            // This blob's bytes failed (the read stopped before the module was exposed, so
            // QuickJS freed what it had read): compile instead.
            failed.retain(|(b, _)| *b != id);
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

/// Drops the bodies not called since the last pass (all of them with `all`), except pinned ones:
/// a function with a running or suspended frame (generators, async functions), or being
/// written. Returns how many were dropped.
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
pub(crate) mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{Engine, Error, Limits, QuickJs};

    thread_local! {
        /// A hand-moved clock for `now()` (None: the real one).
        pub(super) static CLOCK: Cell<Option<Instant>> = const { Cell::new(None) };
        /// Runs at each body read (moves the hand clock).
        pub(crate) static STALL: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
        /// The next hook with a target set returns at once, without taking it.
        pub(crate) static SKIP_HOOK: Cell<bool> = const { Cell::new(false) };
        /// The module loader of `modules_engine`.
        static LOADER: RefCell<Option<TestLoader>> = const { RefCell::new(None) };
    }

    const SECRET: [u8; 32] = [3; 32];

    /// Modules by name, compiled through a store, as the host's loader does; normalising
    /// `fail_at.0` fails on its `fail_at.1`-th time.
    struct TestLoader {
        lazy: Lazy,
        store: crate::code_cache::tests::Mem,
        sources: std::collections::HashMap<String, String>,
        fail_at: Option<(String, u32)>,
        seen: u32,
    }

    unsafe extern "C" fn test_normalize(
        ctx: *mut qjs::JSContext,
        _base: *const std::ffi::c_char,
        name: *const std::ffi::c_char,
        _opaque: *mut c_void,
    ) -> *mut std::ffi::c_char {
        let n = unsafe { std::ffi::CStr::from_ptr(name) };
        let fail = LOADER.with(|l| {
            let mut l = l.borrow_mut();
            let l = l.as_mut().unwrap();
            match &l.fail_at {
                Some((f, at)) if f.as_bytes() == n.to_bytes() => {
                    l.seen += 1;
                    l.seen == *at
                }
                _ => false,
            }
        });
        if fail {
            unsafe { qjs::JS_ThrowOutOfMemory(ctx) };
            return std::ptr::null_mut();
        }
        let len = n.to_bytes_with_nul().len();
        // SAFETY: QuickJS frees the name with js_free.
        unsafe {
            let p = qjs::js_malloc(ctx, len as _).cast::<std::ffi::c_char>();
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(n.as_ptr(), p, len);
            }
            p
        }
    }

    unsafe extern "C" fn test_load(
        ctx: *mut qjs::JSContext,
        name: *const std::ffi::c_char,
        _opaque: *mut c_void,
    ) -> *mut qjs::JSModuleDef {
        let name = unsafe { std::ffi::CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned();
        let (lazy, mut store, src) = LOADER.with(|l| {
            let l = l.borrow();
            let l = l.as_ref().unwrap();
            (
                l.lazy.clone(),
                l.store.clone(),
                l.sources.get(&name).cloned(),
            )
        });
        let Some(src) = src else {
            return std::ptr::null_mut();
        };
        let c = unsafe { Ctx::from_raw(std::ptr::NonNull::new_unchecked(ctx)) };
        let store: *mut dyn BlobStore = &mut store;
        let v = lazy.nested(|| unsafe {
            lazy.compile_cached(&c, store, &SECRET, Kind::Module, &name, &src, || {
                module_compile(ctx, &name, &src)
            })
        });
        v.map_or(std::ptr::null_mut(), |v| {
            unsafe { qjs::JS_VALUE_GET_PTR(v) }.cast()
        })
    }

    fn module_compile(ctx: *mut qjs::JSContext, name: &str, src: &str) -> Option<qjs::JSValue> {
        let (csrc, cname) = (
            std::ffi::CString::new(src).unwrap(),
            std::ffi::CString::new(name).unwrap(),
        );
        let flags = qjs::JS_EVAL_TYPE_MODULE | qjs::JS_EVAL_FLAG_COMPILE_ONLY;
        let v = unsafe {
            qjs::JS_Eval(
                ctx,
                csrc.as_ptr(),
                src.len() as _,
                cname.as_ptr(),
                flags as c_int,
            )
        };
        (!unsafe { qjs::JS_IsException(v) }).then_some(v)
    }

    /// An engine whose modules come from `sources` through `store`.
    fn modules_engine(
        store: &crate::code_cache::tests::Mem,
        sources: &[(&str, String)],
        fail_at: Option<(&str, u32)>,
        min_size: u32,
    ) -> QuickJs {
        // A call budget, so read time could be credited.
        let mut e = QuickJs::new(&Limits {
            memory: 64 << 20,
            stack: 256 << 10,
            time: Some(Duration::from_secs(100)),
        })
        .unwrap();
        e.set_lazy_options(LazyOptions {
            min_size,
            ..Default::default()
        });
        LOADER.with(|l| {
            *l.borrow_mut() = Some(TestLoader {
                lazy: e.lazy().clone(),
                store: store.clone(),
                sources: sources
                    .iter()
                    .map(|(n, s)| (n.to_string(), s.clone()))
                    .collect(),
                fail_at: fail_at.map(|(n, at)| (n.to_string(), at)),
                seen: 0,
            })
        });
        // SAFETY: a live runtime; the functions only use the thread's LOADER.
        unsafe {
            qjs::JS_SetModuleLoaderFunc(
                e.raw_runtime(),
                Some(test_normalize),
                Some(test_load),
                std::ptr::null_mut(),
            )
        };
        e
    }

    /// Imports `name` from a small module of its own and returns what `check` gives, or the
    /// error.
    fn import(e: &QuickJs, name: &str, check: &str) -> Result<String, Error> {
        e.eval(
            "main.js",
            &format!(
                "globalThis.out = 'pending'; import('{name}').then(m => {{ out = {check}; }},                  err => {{ out = 'failed: ' + err.message; }}); 1"
            ),
        )?;
        e.eval("x.js", "out")
    }

    fn padded(src: &str) -> String {
        format!("{src}\n/* {} */", "x".repeat(crate::code_cache::MIN_SOURCE))
    }

    #[test]
    fn a_failed_resolve_inside_a_read_frees_nothing_still_held() {
        let store = crate::code_cache::tests::Mem::default();
        let sources = [
            (
                "a.js",
                padded(
                    "import { b } from 'b.js'; import { c } from 'c.js'; export const a = b + c;",
                ),
            ),
            (
                "b.js",
                padded("import { x } from 'x.js'; export const b = x * 2;"),
            ),
            ("x.js", padded("export const x = 3;")),
            ("c.js", padded("export const c = 4;")),
        ];
        // Cold: compiled and kept.
        let e = modules_engine(&store, &sources, None, 0);
        assert_eq!(import(&e, "a.js", "m.a").unwrap(), "10");
        drop(e);
        assert_eq!(store.0.borrow().len(), 4);
        // Warm, with `b`'s resolve failing (out of memory) while `a` is half read: `b`'s read
        // resolves `x` once, its resolve a second time.
        let e = modules_engine(&store, &sources, Some(("x.js", 2)), 0);
        let r = import(&e, "a.js", "m.a").unwrap();
        assert!(r.starts_with("failed"), "{r}");
        assert_eq!(e.eval("x.js", "1 + 1").unwrap(), "2");
        e.gc();
        drop(e);
        // A fresh engine still loads the graph from the store.
        let e = modules_engine(&store, &sources, None, 0);
        assert_eq!(import(&e, "a.js", "m.a").unwrap(), "10");
        assert_eq!(e.lazy().hits(), 4);
    }

    #[test]
    fn reads_during_a_compile_through_the_store_are_not_credited() {
        let store = crate::code_cache::tests::Mem::default();
        // Small functions are read with their parent, during the compile.
        let src = padded(
            &(0..200)
                .map(|i| format!("export function f{i}() {{ return {i}; }}\n"))
                .collect::<String>(),
        );
        let sources = [("s.js", src)];
        let e = modules_engine(&store, &sources, None, u32::MAX);
        assert_eq!(import(&e, "s.js", "m.f7()").unwrap(), "7");
        drop(e);
        let e = modules_engine(&store, &sources, None, u32::MAX);
        e.lazy().take_spent();
        CLOCK.with(|c| c.set(Some(Instant::now())));
        let stalls = Rc::new(Cell::new(0u32));
        let st = stalls.clone();
        STALL.with(|s| {
            *s.borrow_mut() = Some(Box::new(move || {
                st.set(st.get() + 1);
                CLOCK.with(|c| c.set(c.get().map(|t| t + Duration::from_millis(5))));
            }))
        });
        let r = import(&e, "s.js", "m.f150()");
        STALL.with(|s| *s.borrow_mut() = None);
        CLOCK.with(|c| c.set(None));
        assert_eq!(r.unwrap(), "150");
        assert_eq!(e.lazy().hits(), 1);
        assert!(stalls.get() > 0);
        assert_eq!(e.lazy().take_spent(), Duration::ZERO);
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
        // The suspended frame pins the body it resumes into.
        e.evict(true);
        assert_eq!(e.eval("x.js", "g.next().value").unwrap(), "2");
    }

    #[test]
    fn generator_and_async_bodies_go_once_no_frame_is_left() {
        let e = engine();
        let src = r#"
            function* gen() { let i = 0; while (true) yield i++ + [1, 2, 3, 4, 5, 6, 7, 8].length; }
            async function wait(p) { const v = await p; return v + [1, 2, 3, 4, 5, 6, 7, 8].length; }
            globalThis.g = gen(); g.next();
            globalThis.res = 0;
            wait(new Promise(r => { globalThis.go = r; })).then(v => { res = v; });
        "#;
        run(&e, src, "1");
        e.evict(true);
        // Both suspended: they resume into the bodies they pinned.
        assert_eq!(e.eval("x.js", "go(1); g.next().value").unwrap(), "9");
        assert_eq!(e.eval("x.js", "res").unwrap(), "9");
        // No frame left: the bodies go, and the next calls read them again.
        e.eval("x.js", "g = null; 0").unwrap();
        e.evict(true);
        let before = e.lazy_stats().loads;
        e.eval("x.js", "globalThis.g2 = gen(); 0").unwrap();
        assert_eq!(e.lazy_stats().loads, before + 1, "generator body evicted");
        e.eval("x.js", "wait(1); 0").unwrap();
        assert_eq!(e.lazy_stats().loads, before + 2, "async body evicted");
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

    /// A template's raw strings that equal their cooked strings are the same string (one
    /// reference each), also after an eviction and a reload; escapes keep both.
    #[test]
    fn template_raw_strings_share_the_cooked_ones() {
        let e = engine();
        let src = r#"
            function tag(s) { return s; }
            globalThis.same = () => tag`aa${1}bb${2}cc`;
            globalThis.esc = () => tag`x\n${1}yy`;
            globalThis.s1 = same();
            globalThis.s2 = esc();
        "#;
        let check = r#"[s1.raw.join('|'), s1.join('|'), s2.raw.join('|'), s2.join('|'),
            Object.isFrozen(s1) + ',' + Object.isFrozen(s1.raw), s1.length, s1.raw.length,
            (same() === s1) + ',' + (esc() === s2)].join(';')"#;
        let want = "aa|bb|cc;aa|bb|cc;x\\n|yy;x\n|yy;true,true;3;3;true,true";
        assert_eq!(run(&e, src, check), want);
        #[cfg(feature = "js-code-census")]
        {
            // The census counts a string once however many references it has.
            let census = |src: &str| {
                let e = engine();
                run(&e, src, "1");
                e.code_census().cpool_str_count
            };
            let tag = "function tag(s) { return s; } globalThis.f = () => ";
            // Equal pairs: 3 strings, not 6. The escape's pair stays two strings.
            assert_eq!(census(&format!("{tag}tag`aa${{1}}bb${{2}}cc`; f();")), 3);
            assert!(census(&format!("{tag}tag`x\\n${{1}}yy`; f();")) >= 2);
        }
        assert!(e.evict(true) >= 2);
        assert_eq!(e.eval("x.js", check).unwrap(), want);
    }

    /// Identity across eviction (docs/js/code-to-store.md section 2, tests 2 to 4 and 6): a
    /// template held only as a `WeakMap` key, closures made before and after an eviction, and a
    /// nested function with no closure left whose template the page holds all find the same
    /// object again; a page cannot stamp a private field on a template.
    #[test]
    fn evicted_records_keep_template_identity_whoever_holds_it() {
        let e = engine();
        let src = r#"
            function tag(s) { return s; }
            function wsite() { return tag`w${1}`; }
            globalThis.wsite = wsite;
            globalThis.wm = new WeakMap([[wsite(), 1]]);
            function outer() { return function inner() { return tag`c${1}`; }; }
            globalThis.outer = outer;
            globalThis.a = outer();
            globalThis.ta = a();
            function outer2() { function inner2() { return tag`r${1}`; } return inner2(); }
            globalThis.outer2 = outer2;
            globalThis.held = outer2();
            class Base { constructor(o) { return o; } }
            class Stamp extends Base { #x = 1; static has(o) { return #x in o; } }
            globalThis.stamp = (o) => { try { new Stamp(o); return 'stamped'; }
                catch (err) { return err instanceof TypeError && !Stamp.has(o); } };
        "#;
        run(&e, src, "1");
        e.gc();
        assert!(e.evict(true) >= 4);
        assert_eq!(
            e.eval(
                "x.js",
                "[wm.has(wsite()), outer()() === ta, a() === ta, outer2() === held, \
                 stamp(held)].join()"
            )
            .unwrap(),
            "true,true,true,true,true"
        );
    }

    /// What the stub keeps needs no record; what the record holds comes back with it.
    #[test]
    fn stubs_answer_without_their_record_and_positions_come_back() {
        let e = engine();
        let src = "function named(x, y, z) { return x + y + z; }\n\
                   function mk(k) { return (q) => k + q; }\n\
                   globalThis.named = named; globalThis.mk = mk;\n\
                   globalThis.pos = [named.lineNumber, named.columnNumber].join();\n";
        run(&e, src, "1");
        e.evict(true);
        let before = e.lazy_stats().loads;
        assert_eq!(
            e.eval("x.js", "named.name + named.length").unwrap(),
            "named3"
        );
        assert_eq!(
            e.lazy_stats().loads,
            before,
            "name and length are the stub's"
        );
        assert_eq!(e.eval("x.js", "mk(1).length").unwrap(), "1");
        assert_eq!(e.lazy_stats().loads, before + 1, "only mk read");
        e.evict(true);
        assert_eq!(
            e.eval(
                "x.js",
                "[named.lineNumber, named.columnNumber].join() === pos && named.fileName"
            )
            .unwrap(),
            "lazy.js"
        );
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
        // The measurement counters saw the refusal.
        assert!(e.pacing().1 > 0);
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
        assert_eq!(e.lazy().refused(), 1);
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
        // The copy and the two boxes the source takes.
        assert!((e.heap().current - before).abs_diff(1 << 20) < 256);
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
