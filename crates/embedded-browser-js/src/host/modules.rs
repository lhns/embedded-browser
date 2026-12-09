//! ES modules and the script elements JS inserts (feature `js-modules`; docs/js/j2-design.md,
//! section 19).
//!
//! QuickJS-ng loads modules through a synchronous loader, and resolves a module's static
//! imports while it compiles it. So nothing is compiled before the whole static graph is in
//! memory: the host fetches a module, finds its static imports with [`scan`], fetches those,
//! and only then lets QuickJS load the root, its loader reading from this map ([`load`]).
//!
//! `import()` of a module that is not in yet cannot wait inside the loader. Its specifier
//! resolves to a stand-in module instead, named `<url> pending <n>`, whose only export is
//! `then`. A promise resolved with a module namespace that has a `then` adopts it, so the
//! `import()` promise settles when the stand-in's `then` does: once the host has fetched the
//! graph, it resolves the stand-in's `import.meta.ready`, and `then` imports the real module,
//! now loaded from the map.
//!
//! The loader never fails: a module it cannot give (a fetch that failed, a syntax error, a
//! specifier the scan missed) is a uniquely named module that throws. QuickJS marks a module
//! resolved before its imports are, and frees a module whose compile failed while a cycle
//! partner may already point at it, so a failed resolve would leave dangling links.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

use embedded_browser::{
    DomEvent, EventKind, HostCx, LogLevel, LogLine, NetError, NodeHandle, PageScript, ReqId,
    Response,
};
use rquickjs::{Ctx, Exception, Function, Persistent, Promise, Value, qjs};

use super::{Page, QuickJsHost, Shared, bind, compile, compile_page, eval_script, events, report};
use crate::quickjs::exception_text;

mod scan;

/// Most modules a page may know (fetched, failed or waiting); past it imports fail.
const MAX_MODULES: usize = 512;
/// Most `import()` stand-ins waiting for their graph at once, per page.
const MAX_STUBS: usize = 256;
/// Most module and script fetches in flight; the rest wait their turn.
const MAX_INFLIGHT: usize = 6;
/// Most script elements JS inserted that wait for their code.
const MAX_INSERTED: usize = 64;
/// Most script elements JS may insert over a page's life.
const MAX_INSERTED_TOTAL: usize = 1024;
/// What a page learns of a module from another origin that failed.
const FAILED_ELSEWHERE: &str = "a module failed to load";

/// A script element held for its `load` or `error`: its wrapper, which also keeps the node.
type El = Option<Persistent<Value<'static>>>;

const STUB: &str = "export function then(f, r) { import.meta.ready.then(() => import(import.meta.url)).then(f, r); }";
const FAILED: &str = "throw new TypeError(import.meta.error);";

enum State {
    Queued,
    Fetching(ReqId),
    /// Fetched, waiting to be compiled: its text (counted on the meter) and its static
    /// imports, resolved (`Err`: a specifier that does not resolve).
    Source {
        text: String,
        deps: Vec<Result<String, String>>,
        /// Bytes counted on the meter for it: the text and the imports kept.
        held: usize,
    },
    Compiled,
    Failed(String),
}

struct Entry {
    /// The URL it was requested by, or `inline module <n>`: its name in QuickJS.
    key: String,
    /// Where its imports resolve and its `import.meta.url`: where redirects led.
    base: String,
    state: State,
    /// Bumped when an `import()` retries a graph that failed, so it gets a fresh stand-in.
    generation: u32,
}

/// An `import()` stand-in waiting for its graph.
struct Wait {
    url: String,
    resolve: Persistent<Function<'static>>,
    reject: Persistent<Function<'static>>,
}

enum Code {
    /// Waiting for a fetch slot (`MAX_INFLIGHT`, and the core's bound on requests).
    Queued(String),
    Fetching(ReqId),
    /// The text, and whether it is counted on the meter (fetched by the host).
    Ready(String, bool),
    Failed(String),
}

/// A script to run: the page's, in order, or one that JS inserted, when its code is in.
enum Item {
    Classic {
        name: String,
        /// An inserted `src` script gets `load` or `error`.
        node: El,
        /// Its element, `document.currentScript` while it runs.
        script: Option<NodeHandle>,
        code: Code,
    },
    Module {
        key: String,
        node: El,
    },
}

enum Closure {
    Complete,
    Waiting,
    Failed(String),
}

/// A page's modules and the scripts waiting to run.
#[derive(Default)]
pub(crate) struct Modules {
    page: String,
    entries: Vec<Entry>,
    queue: VecDeque<String>,
    inflight: usize,
    waits: Vec<Wait>,
    /// The stand-ins' names and their URLs: only these names are stand-ins.
    stubs: Vec<(String, String)>,
    serial: u32,
    /// Inside the loader's compile: a specifier there is a static import.
    compiling: u32,
    /// Messages of the failing modules the normalizer named while compiling.
    errors: Vec<(String, String)>,
    /// The page's scripts not yet run, in order; `DOMContentLoaded` waits for them.
    items: VecDeque<Item>,
    inserted: Vec<Item>,
    /// Module evaluations still running (top-level `await`), with the element to tell.
    evaluating: Vec<(Persistent<Promise<'static>>, El)>,
    /// Script elements JS inserted on this page.
    inserted_total: usize,
    /// A module arrived, failed or compiled since `run_scripts` last settled the stand-ins.
    fresh: bool,
    pub(crate) dcl: bool,
    /// The core's `load`, held until `DOMContentLoaded` has fired.
    load: Option<(DomEvent, Vec<NodeHandle>)>,
    inline: u32,
    /// Modules the loader was asked for that were not fetched (the scan missed an import).
    pub(crate) misses: usize,
    /// Modules compiled inside another one's compile (a cycle's members).
    pub(crate) nested: usize,
    /// The loader failed (out of memory): QuickJS may hold dangling module links, so the
    /// page's scripts stop.
    pub(crate) broken: bool,
}

impl Modules {
    /// Drops what roots JS values, and takes the texts still held off the meter.
    pub(crate) fn clear(&mut self, meter: &embedded_browser::JsMeter) {
        for e in &self.entries {
            if let State::Source { held, .. } = &e.state {
                meter.sub(*held);
            }
        }
        for item in self.items.iter().chain(&self.inserted) {
            if let Item::Classic {
                code: Code::Ready(text, true),
                ..
            } = item
            {
                meter.sub(text.len());
            }
        }
        self.entries.clear();
        self.waits.clear();
        self.evaluating.clear();
        self.items.clear();
        self.inserted.clear();
        self.load = None;
    }

    /// The scripts stop: their fetches end with them.
    pub(crate) fn abort_all(&self, cx: &mut HostCx) {
        for e in &self.entries {
            if let State::Fetching(id) = e.state {
                cx.net.cancel(id);
            }
        }
        for item in &self.inserted {
            if let Item::Classic {
                code: Code::Fetching(id),
                ..
            } = item
            {
                cx.net.cancel(*id);
            }
        }
    }

    /// What the map holds (measurement): entries; those waiting as text, with the bytes held
    /// for them; compiled; failed; and the bytes of classic scripts' texts waiting to run.
    #[cfg(not(target_os = "espidf"))]
    pub(crate) fn census(&self) -> [usize; 6] {
        let mut c = [self.entries.len(), 0, 0, 0, 0, 0];
        for e in &self.entries {
            match &e.state {
                State::Source { held, .. } => {
                    c[1] += 1;
                    c[2] += held;
                }
                State::Compiled => c[3] += 1,
                State::Failed(_) => c[4] += 1,
                _ => {}
            }
        }
        for item in self.items.iter().chain(&self.inserted) {
            if let Item::Classic {
                code: Code::Ready(text, _),
                ..
            } = item
            {
                c[5] += text.len();
            }
        }
        c
    }

    fn find(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.key == key)
    }

    fn find_mut(&mut self, key: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.key == key)
    }

    /// The URL a name's specifiers resolve against: a module's base, a stand-in's URL, else
    /// the page (a classic script).
    fn base_of(&self, name: &str) -> String {
        if let Some(e) = self.find(name) {
            return e.base.clone();
        }
        let url = self
            .stubs
            .iter()
            .find(|(n, _)| n == name)
            .map_or(name, |(_, u)| u.as_str());
        match url::Url::parse(url) {
            Ok(u) => u.into(),
            Err(_) => self.page.clone(),
        }
    }

    /// Make sure `url` is known, queued for a fetch if new. False past `MAX_MODULES`.
    fn ensure(&mut self, url: &str) -> bool {
        if self.find(url).is_some() {
            return true;
        }
        if self.entries.len() >= MAX_MODULES {
            return false;
        }
        self.entries.push(Entry {
            key: url.to_owned(),
            base: url.to_owned(),
            state: State::Queued,
            generation: 0,
        });
        self.queue.push_back(url.to_owned());
        true
    }

    /// Start queued fetches, up to `MAX_INFLIGHT`: inserted scripts first, then modules.
    fn pump(&mut self, cx: &mut HostCx) {
        for item in &mut self.inserted {
            if self.inflight >= MAX_INFLIGHT {
                return;
            }
            let Item::Classic {
                code: code @ Code::Queued(_),
                ..
            } = item
            else {
                continue;
            };
            let Code::Queued(url) = &*code else { continue };
            // The page's other requests hold every slot: try again after the next answer.
            if !cx.net.can_fetch() {
                return;
            }
            *code = match cx.net.fetch_script(url) {
                Ok(id) => {
                    self.inflight += 1;
                    Code::Fetching(id)
                }
                Err(e) => {
                    log(cx, format!("script {url} failed: {e}"));
                    Code::Failed(e.to_string())
                }
            };
        }
        while self.inflight < MAX_INFLIGHT && cx.net.can_fetch() {
            let Some(url) = self.queue.pop_front() else {
                return;
            };
            let state = match cx.net.fetch_script(&url) {
                Ok(id) => {
                    self.inflight += 1;
                    State::Fetching(id)
                }
                Err(e) => {
                    log(cx, format!("js: module {url} failed: {e}"));
                    self.fresh = true;
                    State::Failed(self.shown(&url, e.to_string()))
                }
            };
            if let Some(e) = self.find_mut(&url) {
                e.state = state;
            }
        }
    }

    /// Whether `url` and its static imports are in, recursively. A failure names its module
    /// only when the page could know of it: a module named by the page or by a module of the
    /// page's origin (the stored messages are already generic for other origins).
    fn closure(&self, url: &str) -> Closure {
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut stack = vec![(url, true)];
        let mut waiting = false;
        let failed = |u: &str, named: bool, m: &str| {
            Closure::Failed(if named {
                format!("{u}: {m}")
            } else {
                FAILED_ELSEWHERE.into()
            })
        };
        while let Some((u, named)) = stack.pop() {
            if !seen.insert(u) {
                continue;
            }
            let Some(e) = self.find(u) else {
                waiting = true;
                continue;
            };
            match &e.state {
                State::Queued | State::Fetching(_) => waiting = true,
                State::Failed(m) => return failed(u, named, m),
                State::Compiled => {}
                State::Source { deps, .. } => {
                    let names = named && same_origin(&self.page, &e.base);
                    for d in deps {
                        match d {
                            Ok(d) => stack.push((d, names)),
                            Err(m) => return failed(u, named, m),
                        }
                    }
                }
            }
        }
        if waiting {
            Closure::Waiting
        } else {
            Closure::Complete
        }
    }

    /// An `import()` retries a graph that failed: its failed modules are fetched again.
    fn retry(&mut self, url: &str) {
        let mut stack = vec![url.to_owned()];
        let mut seen: Vec<String> = Vec::new();
        while let Some(u) = stack.pop() {
            if seen.contains(&u) {
                continue;
            }
            let Some(e) = self.find_mut(&u) else { continue };
            match &e.state {
                State::Failed(_) => {
                    e.state = State::Queued;
                    self.queue.push_back(u.clone());
                }
                State::Source { deps, .. } => stack.extend(deps.iter().flatten().cloned()),
                _ => {}
            }
            seen.push(u);
        }
        if let Some(e) = self.find_mut(url) {
            e.generation += 1;
        }
    }

    /// A module's text arrived: keep it, counted on the meter, and fetch its imports.
    fn arrived(
        &mut self,
        cx: &mut HostCx,
        meter: &embedded_browser::JsMeter,
        i: usize,
        text: String,
    ) {
        self.fresh = true;
        let key = self.entries[i].key.clone();
        let base = self.entries[i].base.clone();
        let specs = match scan::static_imports(&text) {
            Ok(specs) => specs,
            Err(e) => {
                log(cx, format!("js: module {key} failed: {e}"));
                self.entries[i].state = State::Failed(self.shown(&base, e));
                return;
            }
        };
        let held = text.len() + specs.iter().map(String::len).sum::<usize>();
        if !meter.fits(held) {
            self.entries[i].state = State::Failed("out of memory".into());
            return;
        }
        meter.add(held);
        let mut deps = Vec::with_capacity(specs.len());
        for spec in specs {
            let dep = resolve(&base, &spec)
                .ok_or_else(|| format!("cannot resolve the import {spec:?}"))
                .and_then(|u| {
                    if self.ensure(&u) {
                        Ok(u)
                    } else {
                        Err("too many modules".into())
                    }
                })
                .map_err(|e| self.shown(&base, e));
            deps.push(dep);
        }
        self.entries[i].state = State::Source { text, deps, held };
        self.pump(cx);
    }

    /// A module script of the page or one JS inserted: inline ones get an entry of their own.
    fn add_inline(
        &mut self,
        meter: &embedded_browser::JsMeter,
        cx: &mut HostCx,
        text: String,
    ) -> String {
        self.inline += 1;
        let key = format!("inline module {}", self.inline);
        self.entries.push(Entry {
            key: key.clone(),
            base: self.page.clone(),
            state: State::Queued,
            generation: 0,
        });
        let i = self.entries.len() - 1;
        self.arrived(cx, meter, i, text);
        key
    }

    /// The name QuickJS gets for `spec` imported from `base` (the normalizer).
    fn normalize(&mut self, cx: &mut HostCx, base: &str, spec: &str) -> Result<String, String> {
        let base_url = self.base_of(base);
        let Some(url) = resolve(&base_url, spec) else {
            let msg = self.shown(&base_url, format!("cannot resolve the import {spec:?}"));
            if self.compiling > 0 {
                return Ok(self.failing(msg));
            }
            // An inline module's own name (`run_item` loads roots by name).
            if spec.starts_with("inline module ") && self.find(spec).is_some() {
                return Ok(spec.to_owned());
            }
            return Err(msg);
        };
        if self.compiling > 0 {
            return Ok(url);
        }
        let closure = self.closure(&url);
        if matches!(closure, Closure::Complete) {
            return Ok(url);
        }
        if self.waits.len() >= MAX_STUBS || !self.ensure(&url) {
            return Err(format!("too many modules: {url}"));
        }
        if matches!(closure, Closure::Failed(_)) {
            self.retry(&url);
        }
        self.pump(cx);
        let n = self.find(&url).map_or(0, |e| e.generation);
        let name = format!("{url} pending {n}");
        if !self.stubs.iter().any(|(s, _)| *s == name) {
            self.stubs.push((name.clone(), url));
        }
        Ok(name)
    }

    /// A name for a module that throws `msg` (made here: a specifier cannot forge it).
    fn failing(&mut self, msg: String) -> String {
        self.serial += 1;
        let name = format!("failed module {}", self.serial);
        self.errors.push((name.clone(), msg));
        name
    }

    /// `msg` as the page may see it for a module at `url`: generic for another origin.
    fn shown(&self, url: &str, msg: String) -> String {
        if same_origin(&self.page, url) {
            msg
        } else {
            FAILED_ELSEWHERE.into()
        }
    }
}

/// A specifier as a URL: absolute, or relative with `/`, `./` or `../`. Bare specifiers need an
/// import map, which J2 has not.
fn resolve(base: &str, spec: &str) -> Option<String> {
    let url = if let Ok(u) = url::Url::parse(spec) {
        u
    } else if spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../") {
        url::Url::parse(base).ok()?.join(spec).ok()?
    } else {
        return None;
    };
    // Only what `fetch_script` can fetch (no `data:`, `blob:`, `javascript:`).
    matches!(url.scheme(), "http" | "https" | "file").then(|| url.into())
}

fn log(cx: &mut HostCx, message: String) {
    (cx.log)(LogLine::new(LogLevel::Error, message));
}

/// Sets QuickJS's module loader to this page's map.
pub(super) fn install(page: &Page, cx: &mut HostCx) {
    page.shared.modules.borrow_mut().page = cx.net.page_url().to_owned();
    let opaque = Rc::as_ptr(&page.shared).cast_mut().cast::<c_void>();
    page.engine.context().with(|ctx| {
        // SAFETY: the runtime of this live context; `opaque` is the page's `Shared`, which
        // lives as long as the runtime (the page holds both, the runtime dropped last).
        unsafe {
            let rt = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
            qjs::JS_SetModuleLoaderFunc2(rt, Some(normalize), Some(load), Some(attributes), opaque);
        }
    });
}

/// # Safety
/// Called by QuickJS with its context, NUL-terminated names and the opaque of `install`.
unsafe extern "C" fn normalize(
    ctx: *mut qjs::JSContext,
    base: *const c_char,
    spec: *const c_char,
    opaque: *mut c_void,
) -> *mut c_char {
    // SAFETY: see the function's contract.
    let (shared, base, spec) = unsafe {
        (
            &*opaque.cast::<Shared>(),
            CStr::from_ptr(base).to_string_lossy(),
            CStr::from_ptr(spec).to_string_lossy(),
        )
    };
    let name = shared
        .with_cx(|cx| shared.modules.borrow_mut().normalize(cx, &base, &spec))
        .unwrap_or_else(|| Err("no page".into()));
    match name.and_then(|n| CString::new(n).map_err(|_| "NUL in a specifier".into())) {
        // SAFETY: a live context; QuickJS frees the copy.
        Ok(n) => unsafe { qjs::js_strdup(ctx, n.as_ptr()) },
        Err(msg) => {
            // SAFETY: a live context.
            let c = unsafe { Ctx::from_raw(NonNull::new_unchecked(ctx)) };
            let _ = Exception::throw_type(&c, &msg);
            std::ptr::null_mut()
        }
    }
}

/// Import attributes (`with { type: "json" }`) are refused: J2 loads JavaScript only.
unsafe extern "C" fn attributes(
    ctx: *mut qjs::JSContext,
    _opaque: *mut c_void,
    _attributes: qjs::JSValue,
) -> c_int {
    // SAFETY: a live context.
    let c = unsafe { Ctx::from_raw(NonNull::new_unchecked(ctx)) };
    let _ = Exception::throw_type(&c, "import attributes are not supported");
    -1
}

/// # Safety
/// As `normalize`.
unsafe extern "C" fn load(
    ctx: *mut qjs::JSContext,
    name: *const c_char,
    opaque: *mut c_void,
    _attributes: qjs::JSValue,
) -> *mut qjs::JSModuleDef {
    // SAFETY: see the function's contract.
    let (shared, c, name) = unsafe {
        (
            &*opaque.cast::<Shared>(),
            Ctx::from_raw(NonNull::new_unchecked(ctx)),
            CStr::from_ptr(name).to_string_lossy().into_owned(),
        )
    };
    // An import's compiles must not write under the importer's key (`Lazy::nested`).
    #[cfg(feature = "js-lazy-functions")]
    let m = shared.lazy.nested(|| load_module(&c, shared, &name));
    #[cfg(not(feature = "js-lazy-functions"))]
    let m = load_module(&c, shared, &name);
    if m.is_null() {
        // Only out of memory: a failed resolve can leave dangling links, so the page stops.
        shared.out_of_memory.set(true);
        shared.modules.borrow_mut().broken = true;
    }
    m
}

fn load_module(ctx: &Ctx, shared: &Shared, name: &str) -> *mut qjs::JSModuleDef {
    let stub_url = (shared.modules.borrow().stubs.iter())
        .find(|(n, _)| n == name)
        .map(|(_, u)| u.clone());
    if let Some(url) = stub_url {
        return stub(ctx, shared, name, &url);
    }
    let what = {
        let mut m = shared.modules.borrow_mut();
        if let Some(i) = m.errors.iter().position(|(n, _)| n == name) {
            Err(m.errors.swap_remove(i).1)
        } else if let Some(e) = m.find_mut(name) {
            match std::mem::replace(&mut e.state, State::Compiled) {
                State::Source { text, held, .. } => Ok((text, e.base.clone(), held)),
                State::Failed(msg) => {
                    e.state = State::Failed(msg.clone());
                    Err(msg)
                }
                other => {
                    e.state = other;
                    m.misses += 1;
                    Err("not fetched before its importer was compiled".into())
                }
            }
        } else {
            m.misses += 1;
            Err("not fetched before its importer was compiled".into())
        }
    };
    let (text, base, held) = match what {
        Ok(t) => t,
        Err(msg) => return failed(ctx, shared, name, &msg),
    };
    let outer = {
        let mut m = shared.modules.borrow_mut();
        m.fresh = true;
        if m.compiling > 0 {
            m.nested += 1;
        }
        m.compiling += 1;
        m.compiling == 1
    };
    let t = Instant::now();
    let v = compile_page(ctx, shared, name, &text, qjs::JS_EVAL_TYPE_MODULE);
    // A cycle member compiles inside its root's compile, which counts its time.
    if outer {
        shared.compiled(t.elapsed());
    }
    shared.modules.borrow_mut().compiling -= 1;
    shared.meter.sub(held);
    drop(text);
    let Some(v) = v else {
        let msg = exception_text(ctx);
        if msg.contains("out of memory") {
            shared.out_of_memory.set(true);
        }
        shared.log(LogLevel::Error, format!("js: module {name}: {msg}"));
        // Another origin's code is not the page's to read, even in an error.
        let page = shared.modules.borrow().page.clone();
        let shown = if same_origin(&page, &base) {
            msg
        } else {
            "the module failed to compile".into()
        };
        if let Some(e) = shared.modules.borrow_mut().find_mut(name) {
            e.state = State::Failed(shown.clone());
        }
        return failed(ctx, shared, name, &shown);
    };
    let m = module_def(v);
    set_meta(ctx, m, "url", js_string(ctx, &base));
    m
}

/// A stand-in for an `import()` of a module that is not in yet (the module's comment).
fn stub(ctx: &Ctx, shared: &Shared, name: &str, url: &str) -> *mut qjs::JSModuleDef {
    let Ok((promise, resolve, reject)) = ctx.promise() else {
        return std::ptr::null_mut();
    };
    let Some(v) = compile(ctx, name, STUB, qjs::JS_EVAL_TYPE_MODULE) else {
        return std::ptr::null_mut();
    };
    let m = module_def(v);
    set_meta(ctx, m, "url", js_string(ctx, url));
    set_meta(ctx, m, "ready", Some(promise.into_value()));
    let mut mods = shared.modules.borrow_mut();
    mods.waits.push(Wait {
        url: url.to_owned(),
        resolve: Persistent::save(ctx, resolve),
        reject: Persistent::save(ctx, reject),
    });
    m
}

/// A module, named after `what` and unique, that throws a `TypeError` with `msg`.
fn failed(ctx: &Ctx, shared: &Shared, what: &str, msg: &str) -> *mut qjs::JSModuleDef {
    let name = {
        let mut m = shared.modules.borrow_mut();
        m.serial += 1;
        format!("{what} failed {}", m.serial)
    };
    let Some(v) = compile(ctx, &name, FAILED, qjs::JS_EVAL_TYPE_MODULE) else {
        return std::ptr::null_mut();
    };
    let m = module_def(v);
    set_meta(ctx, m, "error", js_string(ctx, msg));
    m
}

/// A JS string (`None` out of memory: nothing is set).
fn js_string<'js>(ctx: &Ctx<'js>, s: &str) -> Option<Value<'js>> {
    rquickjs::String::from_str(ctx.clone(), s)
        .ok()
        .map(rquickjs::String::into_value)
}

fn set_meta<'js>(ctx: &Ctx<'js>, m: *mut qjs::JSModuleDef, key: &str, value: Option<Value<'js>>) {
    let Some(value) = value else { return };
    // SAFETY: a module of this context; the meta object is returned owned.
    let meta =
        unsafe { Value::from_raw(ctx.clone(), qjs::JS_GetImportMeta(ctx.as_raw().as_ptr(), m)) };
    if let Some(o) = meta.as_object() {
        let _ = o.set(key, value);
    }
}

fn module_def(v: qjs::JSValue) -> *mut qjs::JSModuleDef {
    // SAFETY: a module value from a module compile; QuickJS owns the module.
    unsafe { qjs::JS_VALUE_GET_PTR(v).cast() }
}

/// Whether the page may read what a module from `b` says: the same origin, or `file:` on a
/// `file:` page.
fn same_origin(a: &str, b: &str) -> bool {
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(a), Ok(b)) if a.scheme() == "file" => b.scheme() == "file",
        (Ok(a), Ok(b)) => a.origin() == b.origin() && a.origin().is_tuple(),
        _ => false,
    }
}

/// A response to the host's fetches: a module's or an inserted script's code. Other
/// requests' responses are given back.
pub(super) fn response_or(
    shared: &Shared,
    cx: &mut HostCx,
    id: ReqId,
    result: Result<Response, NetError>,
) -> Option<Result<Response, NetError>> {
    let mut m = shared.modules.borrow_mut();
    if let Some(i) = m
        .entries
        .iter()
        .position(|e| matches!(e.state, State::Fetching(f) if f == id))
    {
        m.inflight -= 1;
        let key = m.entries[i].key.clone();
        match code(result, true) {
            Ok((text, url)) => {
                if !url.is_empty() {
                    m.entries[i].base = url;
                }
                m.arrived(cx, &shared.meter, i, text);
            }
            Err(e) => {
                log(cx, format!("js: module {key} failed: {e}"));
                m.fresh = true;
                m.entries[i].state = State::Failed(m.shown(&key, e));
                m.pump(cx);
            }
        }
        return None;
    }
    let Some(i) = m
        .inserted
        .iter()
        .position(|item| matches!(item, Item::Classic { code: Code::Fetching(f), .. } if *f == id))
    else {
        return Some(result);
    };
    let new = match code(result, false) {
        Ok((text, _)) if shared.meter.fits(text.len()) => {
            shared.meter.add(text.len());
            Code::Ready(text, true)
        }
        Ok(_) => Code::Failed("out of memory".into()),
        Err(e) => Code::Failed(e),
    };
    if let Item::Classic { code: c, name, .. } = &mut m.inserted[i] {
        if let Code::Failed(e) = &new {
            log(cx, format!("script {name} failed: {e}"));
        }
        *c = new;
    }
    m.inflight -= 1;
    m.pump(cx);
    None
}

/// A script response's text and final URL. Module code must be JavaScript when the server
/// says what it is (a JSON or HTML answer is not run); classic code is not checked, as a
/// page's `src` script is not.
fn code(result: Result<Response, NetError>, module: bool) -> Result<(String, String), String> {
    let r = result.map_err(|e| e.to_string())?;
    if r.status >= 400 {
        return Err(format!("HTTP {}", r.status));
    }
    let kind = r
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.to_ascii_lowercase());
    if let Some(k) = kind
        && module
        && !is_javascript(&k)
    {
        return Err(format!("not JavaScript ({k})"));
    }
    Ok((String::from_utf8_lossy(&r.body).into_owned(), r.url))
}

/// The script elements JS inserted in this entry: fetch their code. Each is held by its
/// wrapper until it ran, so its `load` or `error` reaches it even if JS dropped it.
pub(super) fn take_inserted(ctx: &Ctx, shared: &Rc<Shared>) {
    let nodes = shared
        .with_cx(|cx| cx.dom.inserted_scripts())
        .unwrap_or_default();
    for node in nodes {
        let el = bind::wrap_node(ctx, Some(node))
            .ok()
            .map(|v| Persistent::save(ctx, v));
        shared.with_cx(|cx| take_one(shared, cx, node, el));
    }
}

fn take_one(shared: &Shared, cx: &mut HostCx, node: NodeHandle, el: El) {
    let mut m = shared.modules.borrow_mut();
    {
        if m.inserted.len() >= MAX_INSERTED || m.inserted_total >= MAX_INSERTED_TOTAL {
            log(cx, "js: too many inserted scripts; one skipped".into());
            return;
        }
        m.inserted_total += 1;
        let d = &*cx.dom;
        let kind = d.attr(node, "type").map(|t| t.trim().to_ascii_lowercase());
        let module = match kind.as_deref() {
            Some("module") => true,
            None | Some("") => false,
            Some(t) if is_javascript(t) => false,
            Some(_) => return,
        };
        if !module && d.attr(node, "nomodule").is_some() {
            return;
        }
        let src = d.attr(node, "src").filter(|s| !s.trim().is_empty());
        let item = match (src, module) {
            (Some(src), true) => match url::Url::parse(&m.page).and_then(|p| p.join(src.trim())) {
                Ok(url) if m.ensure(url.as_str()) => {
                    let url = String::from(url);
                    m.pump(cx);
                    Item::Module { key: url, node: el }
                }
                _ => Item::Classic {
                    name: src,
                    node: el,
                    script: Some(node),
                    code: Code::Failed("bad URL".into()),
                },
            },
            (Some(src), false) => {
                // Named by its URL: an `import()` in it resolves against that.
                let url = url::Url::parse(&m.page).and_then(|p| p.join(src.trim()));
                let (name, code) = match url {
                    Ok(u) => (String::from(u.clone()), Code::Queued(u.into())),
                    Err(e) => (src, Code::Failed(e.to_string())),
                };
                Item::Classic {
                    name,
                    node: el,
                    script: Some(node),
                    code,
                }
            }
            (None, true) => {
                let text = cx.dom.text(node);
                Item::Module {
                    key: m.add_inline(&shared.meter, cx, text),
                    node: None,
                }
            }
            (None, false) => {
                let text = cx.dom.text(node);
                m.inline += 1;
                Item::Classic {
                    name: format!("inserted script {}", m.inline),
                    node: None,
                    script: Some(node),
                    code: Code::Ready(text, false),
                }
            }
        };
        m.inserted.push(item);
    }
    m.pump(cx);
}

/// The page's scripts as items, in order: modules go into the map. As HTML runs them, the
/// classic scripts come first and the deferred ones after, in order: modules, and classic
/// `src` scripts with `defer`.
pub(super) fn page_items(shared: &Shared, cx: &mut HostCx, scripts: &[PageScript]) {
    let deferred =
        |s: &PageScript| s.module || (s.src.is_some() && cx.dom.attr(s.node, "defer").is_some());
    let mut order: Vec<usize> = (0..scripts.len())
        .filter(|&i| !deferred(&scripts[i]))
        .collect();
    order.extend((0..scripts.len()).filter(|&i| deferred(&scripts[i])));
    let mut m = shared.modules.borrow_mut();
    for n in order {
        let s = &scripts[n];
        let item = if s.module {
            let key = match &s.src {
                Some(url) => {
                    if m.find(url).is_none() {
                        m.entries.push(Entry {
                            key: url.clone(),
                            base: url.clone(),
                            state: State::Queued,
                            generation: 0,
                        });
                        let i = m.entries.len() - 1;
                        m.arrived(cx, &shared.meter, i, s.source.clone());
                    }
                    url.clone()
                }
                None => m.add_inline(&shared.meter, cx, s.source.clone()),
            };
            Item::Module { key, node: None }
        } else {
            Item::Classic {
                name: s
                    .src
                    .clone()
                    .unwrap_or_else(|| format!("inline script {n}")),
                node: None,
                script: Some(s.node),
                code: Code::Ready(s.source.clone(), false),
            }
        };
        m.items.push_back(item);
    }
}

impl Modules {
    /// Whether something can run or compile now (`next_wake`): the board must not sleep.
    pub(crate) fn busy(&self) -> bool {
        self.compilable().is_some()
            || self.items.front().is_some_and(|i| self.ready(i, false))
            || self.inserted.iter().any(|i| self.ready(i, false))
            || (self.fresh
                && (self.waits.iter()).any(|w| !matches!(self.closure(&w.url), Closure::Waiting)))
    }

    /// Whether an item can run: its code is in (a module: its graph, and nothing left for
    /// `precompile`, which `more` says).
    fn ready(&self, item: &Item, more: bool) -> bool {
        match item {
            Item::Classic { code, .. } => !matches!(code, Code::Fetching(_) | Code::Queued(_)),
            Item::Module { key, .. } => !more && !matches!(self.closure(key), Closure::Waiting),
        }
    }

    /// A fetched module whose imports are all compiled: it compiles without the loader
    /// compiling anything else inside it.
    fn compilable(&self) -> Option<String> {
        let compiled = |u: &String| matches!(self.find(u).map(|e| &e.state), Some(State::Compiled));
        self.entries
            .iter()
            .find(|e| match &e.state {
                State::Source { deps, .. } => deps.iter().all(|d| d.as_ref().is_ok_and(compiled)),
                _ => false,
            })
            .map(|e| e.key.clone())
    }
}

impl QuickJsHost {
    /// Runs what is ready: `import()`s whose graph is in, the page's scripts in order (then
    /// `DOMContentLoaded`, and `load` if the core sent it), inserted scripts as they come.
    ///
    /// Fetched modules compile first, one per entry and within `budget_ms` (at least one), so
    /// a large graph compiles over several ticks; what waits for a graph runs once nothing in
    /// it is left to compile that way (a cycle's members compile with their root).
    pub(super) fn run_scripts(&mut self, cx: &mut HostCx, budget_ms: u32) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        page.shared.modules.borrow_mut().pump(cx);
        let more = self.precompile(cx, Duration::from_millis(budget_ms.into()));
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let settle = {
            let m = page.shared.modules.borrow();
            !more
                && m.waits
                    .iter()
                    .any(|w| !matches!(m.closure(&w.url), Closure::Waiting))
                || !m.evaluating.is_empty()
        };
        if settle {
            let end = page.enter(cx, self.options.callback_ms, |ctx, shared| {
                if !more {
                    settle_waits(ctx, shared);
                }
                poll_evaluating(ctx, shared);
                Ok(())
            });
            self.settle(cx, end);
        }
        if !more && let Some(page) = self.page.as_ref() {
            page.shared.modules.borrow_mut().fresh = false;
        }
        // The page's scripts, in order.
        loop {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            let item = {
                let mut m = page.shared.modules.borrow_mut();
                match m.items.front() {
                    Some(i) if m.ready(i, more) => m.items.pop_front(),
                    _ => None,
                }
            };
            let Some(item) = item else { break };
            let end = page.enter(cx, self.options.script_ms, |ctx, shared| {
                run_item(ctx, shared, item)
            });
            self.settle(cx, end);
        }
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let dcl = {
            let m = page.shared.modules.borrow();
            m.items.is_empty() && !m.dcl
        };
        if dcl {
            page.shared.modules.borrow_mut().dcl = true;
            let doc = cx.dom.document();
            let end = page.enter(cx, self.options.callback_ms, |ctx, shared| {
                events::fire(ctx, shared, "DOMContentLoaded", &[doc], true).map(drop)
            });
            self.settle(cx, end);
            let load = self
                .page
                .as_ref()
                .and_then(|p| p.shared.modules.borrow_mut().load.take());
            if let Some((event, path)) = load {
                <Self as embedded_browser::ScriptHost>::dispatch(self, cx, &event, &path);
            }
        }
        // Inserted scripts, as their code comes in.
        loop {
            let Some(page) = self.page.as_mut() else {
                return;
            };
            let item = {
                let mut m = page.shared.modules.borrow_mut();
                let i = (0..m.inserted.len()).find(|&i| m.ready(&m.inserted[i], more));
                i.map(|i| m.inserted.remove(i))
            };
            let Some(item) = item else { break };
            let end = page.enter(cx, self.options.script_ms, |ctx, shared| {
                run_item(ctx, shared, item)
            });
            self.settle(cx, end);
        }
        self.poll_modules(cx);
    }

    /// Reports the module evaluations that ended (top-level `await`, or a callback's work).
    pub(super) fn poll_modules(&mut self, cx: &mut HostCx) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        if page.shared.modules.borrow().evaluating.is_empty() {
            return;
        }
        let end = page.enter(cx, self.options.callback_ms, |ctx, shared| {
            poll_evaluating(ctx, shared);
            Ok(())
        });
        self.settle(cx, end);
    }

    /// Compiles fetched modules whose imports are compiled, each in an entry of its own, while
    /// `budget` lasts (at least one). True if more could compile.
    fn precompile(&mut self, cx: &mut HostCx, budget: Duration) -> bool {
        let start = Instant::now();
        let mut first = true;
        loop {
            let Some(page) = self.page.as_mut() else {
                return false;
            };
            let Some(key) = page.shared.modules.borrow().compilable() else {
                return false;
            };
            if !first && start.elapsed() >= budget {
                return true;
            }
            first = false;
            let end = page.enter(cx, self.options.script_ms, |ctx, shared| {
                load_module(ctx, shared, &key);
                Ok(())
            });
            self.settle(cx, end);
        }
    }

    /// The core's `load` waits for `DOMContentLoaded`, which may wait for module graphs.
    pub(super) fn hold_load(&mut self, event: &DomEvent, path: &[NodeHandle]) -> bool {
        let Some(page) = self.page.as_ref() else {
            return false;
        };
        let mut m = page.shared.modules.borrow_mut();
        if event.kind == EventKind::Load && !m.dcl {
            m.load = Some((event.clone(), path.to_vec()));
            return true;
        }
        false
    }
}

/// Runs one script in the current entry.
fn run_item(ctx: &Ctx, shared: &Rc<Shared>, item: Item) -> rquickjs::Result<()> {
    match item {
        Item::Classic {
            name,
            node,
            script,
            code,
        } => {
            let ok = match code {
                Code::Ready(text, metered) => {
                    let r = super::window::with_script(shared, script, || {
                        eval_script(ctx, shared, &name, &text)
                    });
                    if r.is_err() {
                        report(ctx, shared);
                    }
                    if metered {
                        shared.meter.sub(text.len());
                    }
                    true
                }
                Code::Failed(_) | Code::Fetching(_) | Code::Queued(_) => false,
            };
            if let Some(node) = node {
                fire_at(ctx, shared, node, if ok { "load" } else { "error" })?;
            }
            Ok(())
        }
        Item::Module { key, node } => {
            let closure = shared.modules.borrow().closure(&key);
            if let Closure::Failed(msg) = closure {
                shared.log(LogLevel::Error, format!("js: module {key} not run: {msg}"));
                if let Some(node) = node {
                    fire_at(ctx, shared, node, "error")?;
                }
                return Ok(());
            }
            let page = CString::new(shared.modules.borrow().page.clone()).unwrap_or_default();
            let key_c = CString::new(key).unwrap_or_default();
            // SAFETY: NUL-terminated names; the promise is returned owned.
            let p = unsafe {
                Value::from_raw(
                    ctx.clone(),
                    qjs::JS_LoadModule(ctx.as_raw().as_ptr(), page.as_ptr(), key_c.as_ptr()),
                )
            };
            if p.is_exception() {
                return Err(rquickjs::Error::Exception);
            }
            if let Some(p) = p.into_promise() {
                let saved = Persistent::save(ctx, p);
                shared.modules.borrow_mut().evaluating.push((saved, node));
            }
            Ok(())
        }
    }
}

/// Settles the `import()` stand-ins whose graph is in, or failed.
fn settle_waits(ctx: &Ctx, shared: &Rc<Shared>) {
    let done: Vec<(Wait, Option<String>)> = {
        let mut m = shared.modules.borrow_mut();
        let waits = std::mem::take(&mut m.waits);
        let mut done = Vec::new();
        for w in waits {
            match m.closure(&w.url) {
                Closure::Waiting => m.waits.push(w),
                Closure::Complete => done.push((w, None)),
                Closure::Failed(e) => done.push((w, Some(e))),
            }
        }
        done
    };
    for (w, err) in done {
        let r = match err {
            None => w.resolve.restore(ctx).and_then(|f| f.call::<_, ()>(())),
            Some(e) => {
                let _ = Exception::throw_type(ctx, &format!("failed to fetch module {e}"));
                let e = ctx.catch();
                w.reject.restore(ctx).and_then(|f| f.call::<_, ()>((e,)))
            }
        };
        if r.is_err() {
            report(ctx, shared);
        }
    }
}

/// Reports the module evaluations that ended, and tells their elements.
fn poll_evaluating(ctx: &Ctx, shared: &Rc<Shared>) {
    let all = std::mem::take(&mut shared.modules.borrow_mut().evaluating);
    for (p, node) in all {
        let Ok(promise) = p.clone().restore(ctx) else {
            continue;
        };
        match promise.state() {
            rquickjs::promise::PromiseState::Pending => {
                shared.modules.borrow_mut().evaluating.push((p, node));
                continue;
            }
            rquickjs::promise::PromiseState::Rejected => {
                // Throws the reason, which `report` logs.
                let _ = promise.result::<Value>();
                report(ctx, shared);
            }
            rquickjs::promise::PromiseState::Resolved => {}
        }
        if let Some(node) = node {
            let _ = fire_at(ctx, shared, node, "load");
        }
    }
}

/// `load` or `error` at a script element (not bubbling).
fn fire_at(
    ctx: &Ctx,
    shared: &Rc<Shared>,
    el: Persistent<Value<'static>>,
    kind: &str,
) -> rquickjs::Result<()> {
    let Some(node) = bind::node_handle(&el.restore(ctx)?) else {
        return Ok(());
    };
    let path = shared
        .with_cx(|cx| {
            let mut path = vec![node];
            while let Some(p) = path.last().and_then(|&n| cx.dom.parent(n)) {
                path.push(p);
            }
            path.reverse();
            path
        })
        .unwrap_or_default();
    events::fire(ctx, shared, kind, &path, false).map(drop)
}

/// A JavaScript MIME type (`text/javascript` and its legacy names), by its essence.
pub(crate) fn is_javascript(content_type: &str) -> bool {
    let k = content_type.to_ascii_lowercase();
    k.contains("javascript") || k.contains("ecmascript")
}
