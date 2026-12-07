//! Runs one corpus page in a fresh QuickJS-ng runtime: stub DOM, scripts in document order
//! (as if deferred), DOMContentLoaded/load, a virtual-clock event loop with canned network
//! replies, then a synthetic click or change on every element with a handler.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::promise::PromiseState;
use rquickjs::{
    Context, Ctx, Function, Module, Object, Persistent, Runtime, Value, module::Declared, qjs,
};

use crate::alloc::{Counter, CountingAllocator};

mod html;

const STUB_DOM: &str = include_str!("harness/stub_dom.js");
/// Virtual time the event loop runs after load, and after each interaction.
const LOAD_LOOP_MS: f64 = 10_000.0;
const INTERACT_LOOP_MS: f64 = 3_000.0;
/// Caps so polling pages and big SPAs end.
const MAX_TASKS: usize = 5_000;
const MAX_INTERACTIONS: usize = 200;

/// Read access to the page, its scripts and modules; paths are as the page names them,
/// normalised (`..` and `.` resolved).
pub trait Files {
    fn read(&self, path: &Path) -> Option<String>;
}

/// In-memory files keyed by `/`-separated normalised path.
#[derive(Default)]
pub struct MemFiles(pub std::collections::BTreeMap<String, String>);

impl Files for MemFiles {
    fn read(&self, path: &Path) -> Option<String> {
        self.0.get(&slashed(&normalize(path))).cloned()
    }
}

fn slashed(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Run parameters.
#[derive(Debug, Clone)]
pub struct Options {
    /// `set_memory_limit` on top of the stub DOM's own heap (a device implements the DOM
    /// natively, so the stub's JS heap is excluded).
    pub cap: Option<usize>,
    /// Load page scripts as stripped bytecode (no retained source).
    pub strip_pages: bool,
    /// JS stack limit in bytes.
    pub stack: usize,
    /// Wall-clock limit of the whole run, enforced by the interrupt handler.
    pub wall_limit: Duration,
    /// How compiles are read back (feature `js-lazy-functions`).
    #[cfg(feature = "js-lazy-functions")]
    pub lazy: crate::lazy::LazyOptions,
    /// Modules compiled through a store (feature `js-lazy-functions`, `code_cache.rs`): their
    /// bodies read from it, and later runs read them instead of compiling.
    #[cfg(feature = "js-lazy-functions")]
    pub store: Option<HarnessStore>,
}

/// A store and its secret for [`Options::store`].
#[cfg(feature = "js-lazy-functions")]
#[derive(Clone)]
pub struct HarnessStore {
    pub store: Rc<RefCell<dyn embedded_browser::BlobStore>>,
    pub secret: [u8; 32],
}

#[cfg(feature = "js-lazy-functions")]
impl std::fmt::Debug for HarnessStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HarnessStore")
    }
}

/// The engine's lazy reader and the store modules compile through, once both exist.
#[cfg(feature = "js-lazy-functions")]
type Cache = Rc<RefCell<Option<(crate::lazy::Lazy, HarnessStore)>>>;
#[cfg(not(feature = "js-lazy-functions"))]
type Cache = Rc<()>;

/// Declares a module: compiled, or through the store when there is one.
fn declare<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    source: &str,
    cache: &Cache,
) -> rquickjs::Result<Module<'js, Declared>> {
    #[cfg(feature = "js-lazy-functions")]
    if let Some((lazy, hs)) = cache.borrow().clone() {
        let store = hs.store.as_ptr();
        // SAFETY: the store lives in `hs` for the call, and only nested declares use it.
        let v = unsafe {
            lazy.compile_cached(
                ctx,
                store,
                &hs.secret,
                crate::code_cache::Kind::Module,
                name,
                source,
                || compile_module(ctx, name, source),
            )
        };
        return module_from_value(ctx, name, v.ok_or(rquickjs::Error::Exception)?);
    }
    #[cfg(not(feature = "js-lazy-functions"))]
    let _ = cache;
    Module::declare(ctx.clone(), name, source)
}

/// `Module::declare` without the wrapper: the module value, `None` with the exception pending.
#[cfg(feature = "js-lazy-functions")]
fn compile_module(ctx: &Ctx, name: &str, source: &str) -> Option<qjs::JSValue> {
    let (src, cname) = (CString::new(source).ok()?, CString::new(name).ok()?);
    let flags =
        qjs::JS_EVAL_TYPE_MODULE | qjs::JS_EVAL_FLAG_STRICT | qjs::JS_EVAL_FLAG_COMPILE_ONLY;
    // SAFETY: NUL-terminated input; the value is checked before use.
    let v = unsafe {
        qjs::JS_Eval(
            ctx.as_raw().as_ptr(),
            src.as_ptr(),
            source.len() as _,
            cname.as_ptr(),
            flags as i32,
        )
    };
    (!unsafe { qjs::JS_IsException(v) }).then_some(v)
}

#[cfg(feature = "js-lazy-functions")]
thread_local! {
    static MODULE_DEF: std::cell::Cell<*mut qjs::JSModuleDef> =
        const { std::cell::Cell::new(std::ptr::null_mut()) };
}

/// rquickjs's `Module` of a module value (its only way in is a load function).
#[cfg(feature = "js-lazy-functions")]
fn module_from_value<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    v: qjs::JSValue,
) -> rquickjs::Result<Module<'js, Declared>> {
    unsafe extern "C" fn take(
        _ctx: *mut qjs::JSContext,
        _name: *const std::ffi::c_char,
    ) -> *mut qjs::JSModuleDef {
        MODULE_DEF.with(|m| m.replace(std::ptr::null_mut()))
    }
    // SAFETY: a module value of this context; QuickJS's module list owns the module.
    MODULE_DEF.with(|m| m.set(unsafe { qjs::JS_VALUE_GET_PTR(v) }.cast()));
    unsafe { Module::from_load_fn(ctx.clone(), name, take) }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            cap: None,
            strip_pages: false,
            stack: 512 << 10,
            wall_limit: Duration::from_secs(20),
            #[cfg(feature = "js-lazy-functions")]
            lazy: crate::lazy::LazyOptions::default(),
            #[cfg(feature = "js-lazy-functions")]
            store: None,
        }
    }
}

pub struct Item {
    pub name: String,
    pub page: PathBuf,
    pub fixtures: String,
}

#[derive(Debug, Default, Clone)]
pub struct ScriptStat {
    pub name: String,
    pub bytes: usize,
    pub module: bool,
    pub compile: Duration,
    pub run: Duration,
    /// Stripped bytecode size and the time to load it (`JS_ReadObject`), stripped runs only.
    pub bytecode: usize,
    pub load: Duration,
}

#[derive(Debug, Default, Clone)]
pub struct Outcome {
    /// QuickJS-accounted heap of the stub DOM, excluded from caps.
    pub stub_qjs: usize,
    /// Allocator peak while the stub DOM was compiled and run.
    pub stub_peak: usize,
    /// Heap after runtime and a full context (all intrinsics), before the stub DOM.
    pub context: usize,
    /// Heap after runtime, context and stub DOM, before the page (allocator view).
    pub baseline: usize,
    /// Peak heap over the whole run (allocator view).
    pub peak: usize,
    /// Peak heap while scripts were compiled and run, before events (allocator view).
    pub peak_scripts: usize,
    /// Live heap at the end, after a GC.
    pub end: usize,
    /// QuickJS's own accounting at the end (what `set_memory_limit` is checked against).
    pub qjs_malloc_size: i64,
    pub qjs_obj_count: i64,
    /// After the end: every idle function body evicted (lazy builds) and a GC, the heap
    /// (allocator view) and QuickJS's breakdown.
    pub settled: usize,
    pub settled_usage: Option<rquickjs::qjs::JSMemoryUsage>,
    /// The modules imported, in order.
    pub module_names: Vec<String>,
    pub scripts: Vec<ScriptStat>,
    pub modules_loaded: usize,
    pub module_bytes: usize,
    pub events_time: Duration,
    pub errors: Vec<String>,
    pub apis: BTreeSet<String>,
    pub phases: Vec<&'static str>,
    pub elements: i64,
    pub tasks_run: i64,
    pub interactions: usize,
    pub net: Vec<String>,
    pub body_text: String,
    /// What lazy reading did, and the bytes of blobs in RAM at the end (feature
    /// `js-lazy-functions`; they are part of `end` and `peak`).
    #[cfg(feature = "js-lazy-functions")]
    pub lazy: crate::lazy::LazyStats,
    #[cfg(feature = "js-lazy-functions")]
    pub lazy_blobs: usize,
    /// Modules read from the store instead of compiled (feature `js-lazy-functions`).
    #[cfg(feature = "js-lazy-functions")]
    pub store_hits: u64,
    /// Timed phases (start-up, push, tap), only with a scenario.
    pub marks: Vec<Mark>,
    /// `Scenario::check` at each step.
    pub checks: Vec<String>,
}

impl Outcome {
    pub fn completed(&self) -> bool {
        self.phases.last() == Some(&"interactions")
    }
    /// A heap figure without the stub DOM's share (a device implements the DOM natively).
    pub fn page_heap(&self, v: usize) -> usize {
        v.saturating_sub(self.baseline.saturating_sub(self.context))
    }
    pub fn source_bytes(&self) -> usize {
        self.scripts.iter().map(|s| s.bytes).sum::<usize>() + self.module_bytes
    }
}

/// Resolves module specifiers against the importing file, and absolute paths against the
/// page directory.
struct PathResolver {
    root: PathBuf,
}

impl Resolver for PathResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let path = if let Some(abs) = name.strip_prefix('/') {
            self.root.join(abs)
        } else if name.starts_with('.') {
            Path::new(base).parent().unwrap_or(Path::new("")).join(name)
        } else {
            return Err(rquickjs::Error::new_resolving(base, name));
        };
        Ok(slashed(&normalize(&path)))
    }
}

pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

#[derive(Default)]
struct ModuleStats {
    names: Vec<String>,
    count: usize,
    bytes: usize,
    compile: Duration,
}

struct FileLoader {
    files: Rc<dyn Files>,
    stats: Rc<RefCell<ModuleStats>>,
    root: PathBuf,
    origin: String,
    cache: Cache,
}

/// Gives a module an http `import.meta.url` under the page origin, since bundles resolve
/// assets with `new URL(x, import.meta.url)`.
fn set_meta_url(m: &Module<Declared>, path: &str, root: &Path, origin: &str) {
    let root = slashed(&normalize(root));
    let rel = path
        .strip_prefix(root.as_str())
        .unwrap_or(path)
        .trim_start_matches('/');
    if let Ok(meta) = m.meta() {
        let _ = meta.set("url", format!("{}/{rel}", origin.trim_end_matches('/')));
    }
}

/// The origin of the page URL in the fixtures, e.g. `http://host:8123`.
fn fixture_origin(fixtures: &str) -> String {
    let url = fixtures
        .split("\"url\"")
        .nth(1)
        .and_then(|r| r.split('"').nth(1))
        .unwrap_or("http://localhost/");
    let after = url.find("//").map_or(0, |i| i + 2);
    let end = url[after..].find('/').map_or(url.len(), |i| after + i);
    url[..end].to_string()
}

impl Loader for FileLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let src = self
            .files
            .read(Path::new(name))
            .ok_or_else(|| rquickjs::Error::new_loading(name))?;
        let t = Instant::now();
        #[cfg(feature = "js-lazy-functions")]
        let lazy = self.cache.borrow().as_ref().map(|(l, _)| l.clone());
        #[cfg(feature = "js-lazy-functions")]
        let m = match lazy {
            Some(l) => l.nested(|| declare(ctx, name, &src, &self.cache))?,
            None => declare(ctx, name, &src, &self.cache)?,
        };
        #[cfg(not(feature = "js-lazy-functions"))]
        let m = declare(ctx, name, &src, &self.cache)?;
        set_meta_url(&m, name, &self.root, &self.origin);
        let mut s = self.stats.borrow_mut();
        s.names.push(name.to_string());
        s.count += 1;
        s.bytes += src.len();
        s.compile += t.elapsed();
        Ok(m)
    }
}

fn exception_text(ctx: &Ctx) -> String {
    let v = ctx.catch();
    value_text(&v)
}

fn value_text(v: &Value) -> String {
    if let Some(o) = v.as_object() {
        let msg: Option<String> = o.get("message").ok();
        let stack: Option<String> = o.get("stack").ok();
        let name: Option<String> = o.get("name").ok();
        if let Some(m) = msg {
            let first = stack
                .as_deref()
                .and_then(|s| s.lines().find(|l| !l.trim().is_empty()))
                .unwrap_or("")
                .trim()
                .to_string();
            return format!("{}: {m} {first}", name.unwrap_or_else(|| "Error".into()));
        }
    }
    if let Some(s) = v.as_string() {
        return s.to_string().unwrap_or_default();
    }
    format!("{v:?}")
}

fn drain_jobs(ctx: &Ctx) {
    while ctx.execute_pending_job() {}
}

/// A compiled classic script, owned until `run_compiled` consumes it.
struct Compiled(qjs::JSValue);

/// Compiles a classic script without running it, so parse/compile and run time separate.
/// Raw values are used because a `Value` holds a context reference that would leak if the
/// value were forgotten when ownership passes to `JS_EvalFunction`.
fn compile_classic(ctx: &Ctx, src: &str, name: &str) -> Result<Compiled, String> {
    let csrc = CString::new(src).map_err(|_| "script contains NUL".to_string())?;
    let cname = CString::new(name).unwrap_or_default();
    let flags = (qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_COMPILE_ONLY) as i32;
    // SAFETY: csrc is NUL-terminated as JS_Eval requires.
    let raw = unsafe {
        qjs::JS_Eval(
            ctx.as_raw().as_ptr(),
            csrc.as_ptr(),
            src.len() as _,
            cname.as_ptr(),
            flags,
        )
    };
    if unsafe { qjs::JS_IsException(raw) } {
        return Err(exception_text(ctx));
    }
    Ok(Compiled(raw))
}

/// Round-trips compiled bytecode through `JS_WriteObject` without the per-function source
/// copies QuickJS-ng otherwise keeps for `Function.prototype.toString` (and, with `debug`,
/// without line tables). This is how precompiled bytecode would be loaded on a device.
fn strip(ctx: &Ctx, func: Compiled, debug: bool) -> Result<(Compiled, usize, Duration), String> {
    let c = ctx.as_raw().as_ptr();
    let mut flags = qjs::JS_WRITE_OBJ_BYTECODE | qjs::JS_WRITE_OBJ_STRIP_SOURCE;
    if debug {
        flags |= qjs::JS_WRITE_OBJ_STRIP_DEBUG;
    }
    // SAFETY: func.0 is an owned compiled function; the buffer is freed with js_free.
    unsafe {
        let mut len = 0;
        let buf = qjs::JS_WriteObject(c, &mut len, func.0, flags as i32);
        qjs::JS_FreeValue(c, func.0);
        if buf.is_null() {
            return Err(format!("JS_WriteObject: {}", exception_text(ctx)));
        }
        let t = Instant::now();
        let v = qjs::JS_ReadObject(c, buf, len, qjs::JS_READ_OBJ_BYTECODE as i32);
        let load = t.elapsed();
        qjs::js_free(c, buf.cast());
        if qjs::JS_IsException(v) {
            return Err(format!("JS_ReadObject: {}", exception_text(ctx)));
        }
        Ok((Compiled(v), len as usize, load))
    }
}

fn run_compiled<'js>(ctx: &Ctx<'js>, func: Compiled) -> Result<Value<'js>, String> {
    // SAFETY: JS_EvalFunction takes ownership of the compiled function; its result is owned
    // and released by Value's drop.
    let r = unsafe {
        Value::from_raw(
            ctx.clone(),
            qjs::JS_EvalFunction(ctx.as_raw().as_ptr(), func.0),
        )
    };
    if r.is_exception() {
        return Err(exception_text(ctx));
    }
    Ok(r)
}

/// A timed scenario after load (docs/js/home-assistant-real.md, "Time"): one WebSocket push
/// and one tap, each measured on its own.
#[derive(Debug, Clone)]
pub struct Scenario {
    /// A WebSocket message delivered to the page's socket; `$ID` becomes the id of its
    /// `subscribe_*` command.
    pub push: String,
    /// Taps in order, each `(name, tag@key=value)`: the first element named `tag` that has a
    /// tap listener, inside the card whose `_config[key]` is `value`. With an `action:` prefix the tap is the
    /// `action` event HA's action handler fires once it has resolved a pointer tap (it needs
    /// layout to resolve one, which the stub has not); otherwise pointer events and a click.
    pub taps: Vec<(&'static str, String)>,
    /// A JS expression evaluated on the page before the push, after it and after each tap, to
    /// show the DOM changed.
    pub check: String,
}

/// Wall time and collections of one phase of a run.
#[derive(Debug, Clone)]
pub struct Mark {
    pub name: &'static str,
    pub wall: Duration,
    pub gcs: usize,
}

// Empty functions with stable names, so `valgrind --tool=callgrind --dump-before=eb_mark_*`
// cuts the instruction counts at the same points as `Outcome::marks`.
macro_rules! marks {
    ($($f:ident = $n:expr),*) => { $(
        #[unsafe(no_mangle)]
        #[inline(never)]
        pub extern "C" fn $f() {
            // A distinct body per mark, or the linker folds them into one symbol.
            std::hint::black_box($n);
        }
    )* };
}
marks!(
    eb_mark_scripts = 1,
    eb_mark_render = 2,
    eb_mark_push = 3,
    eb_mark_tap = 4,
    eb_mark_done = 5,
    eb_mark_end = 6
);

/// Runs `item` once.
#[cfg(feature = "js-lazy-functions")]
fn raw_runtime(ctx: &Context) -> *mut qjs::JSRuntime {
    // SAFETY: a live context.
    ctx.with(|c| unsafe { qjs::JS_GetRuntime(c.as_raw().as_ptr()) })
}

pub fn run(files: Rc<dyn Files>, item: &Item, opts: &Options) -> Outcome {
    run_with(files, item, opts, None)
}

/// Runs `item` once, then the optional timed scenario.
pub fn run_with(
    files: Rc<dyn Files>,
    item: &Item,
    opts: &Options,
    scenario: Option<&Scenario>,
) -> Outcome {
    let (cap, strip_pages) = (opts.cap, opts.strip_pages);
    let mut out = Outcome::default();
    // A scenario counts collections, which needs the metered counter; unlimited, so QuickJS's
    // own pacing stays.
    let counter = Rc::new(if scenario.is_some() {
        Counter::metered(embedded_browser::JsMeter::default())
    } else {
        Counter::default()
    });
    let errors = Rc::new(RefCell::new(Vec::<String>::new()));
    let apis = Rc::new(RefCell::new(BTreeSet::<String>::new()));
    let mstats = Rc::new(RefCell::new(ModuleStats::default()));

    #[cfg(feature = "js-compact-arena")]
    let pages = crate::alloc::pages::PageDefaults::set(&counter);
    let rt = match Runtime::new_with_alloc(CountingAllocator(counter.clone())) {
        Ok(rt) => rt,
        Err(e) => {
            out.errors.push(format!("runtime: {e}"));
            return out;
        }
    };
    #[cfg(feature = "js-compact-arena")]
    drop(pages);
    rt.set_max_stack_size(opts.stack);
    let deadline = Instant::now() + opts.wall_limit;
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    {
        let errors = errors.clone();
        rt.set_host_promise_rejection_tracker(Some(Box::new(move |_ctx, _p, reason, handled| {
            if !handled {
                errors
                    .borrow_mut()
                    .push(format!("unhandled rejection: {}", value_text(&reason)));
            }
        })));
    }
    let root = item.page.parent().unwrap_or(Path::new(".")).to_path_buf();
    let cache = Cache::default();
    rt.set_loader(
        PathResolver { root: root.clone() },
        FileLoader {
            files: files.clone(),
            stats: mstats.clone(),
            root: root.clone(),
            origin: fixture_origin(&item.fixtures),
            cache: cache.clone(),
        },
    );

    let ctx = match Context::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            out.errors.push(format!("context: {e}"));
            out.peak = counter.peak();
            return out;
        }
    };
    #[cfg(feature = "js-compact-arena")]
    debug_assert!(counter.arena_pages() > 0, "the runtime took no arena pages");
    // Every compile from here on goes through the lazy writer (ADR 0018). The runtime calls
    // the hook only while compiling, so `_lazy` may drop before it.
    #[cfg(feature = "js-lazy-functions")]
    let _lazy = crate::lazy::Lazy::install(
        raw_runtime(&ctx),
        counter.clone(),
        Rc::new(std::cell::Cell::new(None)),
    );
    #[cfg(feature = "js-lazy-functions")]
    _lazy.set_options(raw_runtime(&ctx), opts.lazy);
    #[cfg(feature = "js-lazy-functions")]
    if let Some(hs) = &opts.store {
        *cache.borrow_mut() = Some((_lazy.clone(), hs.clone()));
    }
    if scenario.is_some() {
        // SAFETY: a live context of this runtime.
        counter.set_runtime(ctx.with(|c| unsafe { qjs::JS_GetRuntime(c.as_raw().as_ptr()) }));
    }
    out.context = counter.current();
    out.phases.push("context");

    let Some(html_src) = files.read(&item.page) else {
        out.errors
            .push(format!("page {}: cannot read", item.page.display()));
        return out;
    };

    let m_context = rt.memory_usage().malloc_size;
    let saved = ctx.with(|ctx| -> Result<Persistent<Object<'static>>, String> {
        let g = ctx.globals();
        let a = apis.clone();
        let e = errors.clone();
        let hooks = (|| -> rquickjs::Result<()> {
            g.set(
                "__eb_log",
                Function::new(ctx.clone(), move |s: String| {
                    a.borrow_mut().insert(s);
                })?,
            )?;
            g.set(
                "__eb_err",
                Function::new(ctx.clone(), move |s: String| e.borrow_mut().push(s))?,
            )?;
            g.set(
                "__eb_parse",
                Function::new(ctx.clone(), |s: String| html::to_json(&html::parse(&s)))?,
            )
        })();
        hooks.map_err(|e| format!("hooks: {e}"))?;
        let compiled = compile_classic(&ctx, STUB_DOM, "stub_dom.js")?;
        let ctl = run_compiled(&ctx, strip(&ctx, compiled, true)?.0)
            .map_err(|e| format!("stub DOM: {e}"))?
            .into_object()
            .ok_or("stub DOM returned no control object")?;
        ctx.run_gc();
        Ok(Persistent::save(&ctx, ctl))
    });
    let saved = match saved {
        Ok(p) => p,
        Err(e) => {
            out.errors.push(format!("aborted: {e}"));
            out.peak = counter.peak();
            return out;
        }
    };
    out.baseline = counter.current();
    out.stub_peak = counter.peak();
    // Page peaks start here, so the stub's own compile peak does not count.
    counter.reset_peak();
    out.stub_qjs = (rt.memory_usage().malloc_size - m_context) as usize;
    if let Some(c) = cap {
        rt.set_memory_limit(c + out.stub_qjs);
    }
    out.phases.push("stub");

    ctx.with(|ctx| {
        let res: Result<(), String> = (|| {
            let ctl: Object = saved.restore(&ctx).map_err(|e| e.to_string())?;
            let call = |name: &str| -> Result<Function, String> {
                ctl.get::<_, Function>(name).map_err(|e| e.to_string())
            };

            let list: Vec<Object> = call("load")?
                .call((html_src.clone(), item.fixtures.clone()))
                .map_err(|_| format!("load: {}", exception_text(&ctx)))?;
            let scripts: Vec<(Option<String>, String, String)> = list
                .iter()
                .map(|o| {
                    (
                        o.get("src").unwrap_or(None),
                        o.get("text").unwrap_or_default(),
                        o.get("type").unwrap_or_default(),
                    )
                })
                .collect();
            out.phases.push("dom");

            let t_scripts = Instant::now();
            let gc0 = counter.gc_count();
            eb_mark_scripts();
            for (i, (src, inline, ty)) in scripts.iter().enumerate() {
                let module = ty == "module";
                if !(ty.is_empty()
                    || module
                    || ty.contains("javascript")
                    || ty.contains("ecmascript"))
                {
                    continue;
                }
                let (name, source) = match src {
                    Some(s) => {
                        let path = root.join(s.trim_start_matches('/'));
                        let path = normalize(&path);
                        match files.read(&path) {
                            Some(t) => (slashed(&path), t),
                            None => {
                                errors
                                    .borrow_mut()
                                    .push(format!("script {s}: cannot read {}", path.display()));
                                continue;
                            }
                        }
                    }
                    None => (format!("inline-{i}"), inline.clone()),
                };
                let _: () = call("setCurrentScript")?
                    .call((i as i32,))
                    .map_err(|e| e.to_string())?;
                let mut stat = ScriptStat {
                    name: name.clone(),
                    bytes: source.len(),
                    module,
                    ..Default::default()
                };
                if module {
                    let t = Instant::now();
                    let declared = declare(&ctx, &name, &source, &cache);
                    stat.compile = t.elapsed();
                    if let Ok(m) = &declared {
                        set_meta_url(m, &name, &root, &fixture_origin(&item.fixtures));
                    }
                    let t = Instant::now();
                    match declared.and_then(|m| m.eval()) {
                        Ok((_, promise)) => {
                            drain_jobs(&ctx);
                            if promise.state() == PromiseState::Rejected {
                                let reason: Value = promise
                                    .result::<Value>()
                                    .and_then(|r| r.err())
                                    .map(|_| ctx.catch())
                                    .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                                errors
                                    .borrow_mut()
                                    .push(format!("module {name}: {}", value_text(&reason)));
                            }
                        }
                        Err(_) => errors
                            .borrow_mut()
                            .push(format!("module {name}: {}", exception_text(&ctx))),
                    }
                    stat.run = t.elapsed();
                } else {
                    let t = Instant::now();
                    let compiled = compile_classic(&ctx, &source, &name).and_then(|c| {
                        stat.compile = t.elapsed();
                        if strip_pages {
                            let (c, bytes, load) = strip(&ctx, c, false)?;
                            stat.bytecode = bytes;
                            stat.load = load;
                            Ok(c)
                        } else {
                            Ok(c)
                        }
                    });
                    match compiled {
                        Ok(f) => {
                            let t = Instant::now();
                            if let Err(e) = run_compiled(&ctx, f).map(drop) {
                                errors.borrow_mut().push(format!("script {name}: {e}"));
                            }
                            drain_jobs(&ctx);
                            stat.run = t.elapsed();
                        }
                        Err(e) => {
                            stat.compile = t.elapsed();
                            errors.borrow_mut().push(format!("compile {name}: {e}"));
                        }
                    }
                }
                out.scripts.push(stat);
            }
            let _: () = call("setCurrentScript")?
                .call((-1,))
                .map_err(|e| e.to_string())?;
            out.peak_scripts = counter.peak();
            out.phases.push("scripts");

            let t = Instant::now();
            let _: () = call("domReady")?
                .call(())
                .map_err(|_| format!("domReady: {}", exception_text(&ctx)))?;
            drain_jobs(&ctx);
            out.phases.push("load-events");

            let step = call("step")?;
            let now = call("now")?;
            let mut tasks = 0usize;
            let mut run_loop = |for_ms: f64| -> Result<(), String> {
                let start: f64 = now.call(()).map_err(|e| e.to_string())?;
                while tasks < MAX_TASKS {
                    let ran: bool = step
                        .call((start + for_ms,))
                        .map_err(|_| format!("event loop: {}", exception_text(&ctx)))?;
                    if !ran {
                        break;
                    }
                    tasks += 1;
                    drain_jobs(&ctx);
                }
                Ok(())
            };
            run_loop(LOAD_LOOP_MS)?;
            out.phases.push("event-loop");
            if scenario.is_some() {
                eb_mark_render();
                out.marks.push(Mark {
                    name: "startup",
                    wall: t_scripts.elapsed(),
                    gcs: counter.gc_count() - gc0,
                });
            }
            if let Some(sc) = scenario {
                let card = call("evalCheck")?;
                let mut checks = vec![];
                let read = |checks: &mut Vec<String>| {
                    checks.push(card.call((sc.check.clone(),)).unwrap_or_default());
                };
                read(&mut checks);
                let push = call("wsPush")?;
                let find = call("findTap")?;
                let mut timed = |name: &'static str,
                                 mark: extern "C" fn(),
                                 f: &mut dyn FnMut() -> Result<(), String>|
                 -> Result<(), String> {
                    let (g, t) = (counter.gc_count(), Instant::now());
                    mark();
                    f()?;
                    drain_jobs(&ctx);
                    run_loop(INTERACT_LOOP_MS)?;
                    eb_mark_done();
                    out.marks.push(Mark {
                        name,
                        wall: t.elapsed(),
                        gcs: counter.gc_count() - g,
                    });
                    Ok(())
                };
                timed("push", eb_mark_push, &mut || {
                    push.call::<_, ()>((sc.push.clone(),))
                        .map_err(|_| format!("wsPush: {}", exception_text(&ctx)))
                })?;
                read(&mut checks);
                let interact = call("interact")?;
                let tap_action = call("tapAction")?;
                for (name, spec) in &sc.taps {
                    let found: i32 = find
                        .call((spec.clone(),))
                        .map_err(|_| format!("findTap: {}", exception_text(&ctx)))?;
                    if found < 0 {
                        return Err(format!("no tap target {spec}"));
                    }
                    let f = if spec.starts_with("action:") {
                        &tap_action
                    } else {
                        &interact
                    };
                    timed(name, eb_mark_tap, &mut || {
                        f.call::<_, ()>((found,))
                            .map_err(|_| format!("interact: {}", exception_text(&ctx)))
                    })?;
                }
                read(&mut checks);
                out.checks = checks;
                eb_mark_end();
            }

            let targets: usize = call("collectTargets")?
                .call(())
                .map_err(|e| e.to_string())?;
            let interact = call("interact")?;
            for i in 0..targets.min(MAX_INTERACTIONS) {
                let _: () = interact
                    .call((i,))
                    .map_err(|_| format!("interact: {}", exception_text(&ctx)))?;
                drain_jobs(&ctx);
                run_loop(INTERACT_LOOP_MS)?;
                out.interactions += 1;
            }
            out.events_time = t.elapsed();
            out.phases.push("interactions");

            let summary: Object = call("summary")?.call(()).map_err(|e| e.to_string())?;
            out.elements = summary.get("elements").unwrap_or(0);
            out.tasks_run = summary.get("tasksRun").unwrap_or(0);
            out.net = summary.get("net").unwrap_or_default();
            out.body_text = summary.get("bodyText").unwrap_or_default();
            Ok(())
        })();
        if let Err(e) = res {
            errors.borrow_mut().push(format!("aborted: {e}"));
        }
        ctx.run_gc();
    });
    out.peak = counter.peak();
    out.end = counter.current();
    #[cfg(feature = "js-code-census")]
    if let Ok(dir) = std::env::var("HA_FIT_SC_DIR") {
        let path = format!("{dir}/sc-{}.bin", item.name);
        let n = crate::census::string_dump(raw_runtime(&ctx), &path);
        eprintln!("sc {} n={n}", item.name);
    }
    #[cfg(feature = "js-code-census")]
    if let Ok(dir) = std::env::var("HA_FIT_OC_DIR") {
        let path = format!("{dir}/oc-{}.txt", item.name);
        let n = crate::census::object_dump(raw_runtime(&ctx), &path);
        eprintln!("oc {} n={n}", item.name);
    }
    #[cfg(feature = "js-lazy-functions")]
    {
        out.lazy = crate::lazy::stats(raw_runtime(&ctx));
        out.lazy_blobs = _lazy.resident();
        out.store_hits = _lazy.hits();
    }
    let mu = rt.memory_usage();
    out.qjs_malloc_size = mu.malloc_size;
    out.qjs_obj_count = mu.obj_count;
    #[cfg(feature = "js-lazy-functions")]
    crate::lazy::evict(raw_runtime(&ctx), true);
    rt.run_gc();
    out.settled = counter.current();
    out.settled_usage = Some(rt.memory_usage());
    let ms = mstats.borrow();
    out.module_names = ms.names.clone();
    out.modules_loaded = ms.count;
    out.module_bytes = ms.bytes;
    if ms.count > 0 {
        out.scripts.push(ScriptStat {
            name: format!("{} imported modules", ms.count),
            bytes: 0,
            module: true,
            compile: ms.compile,
            run: Duration::ZERO,
            ..Default::default()
        });
    }
    out.errors.extend(errors.borrow().iter().cloned());
    out.apis = apis.borrow().clone();
    out
}

/// Runs an empty page, for the runtime + context + stub DOM baseline.
pub fn run_empty(opts: &Options) -> Outcome {
    let page = PathBuf::from("empty/index.html");
    let files = MemFiles(
        [(
            slashed(&page),
            "<!doctype html><html><head></head><body></body></html>".to_string(),
        )]
        .into(),
    );
    run(
        Rc::new(files),
        &Item {
            name: "empty".into(),
            page,
            fixtures: "{}".into(),
        },
        opts,
    )
}
