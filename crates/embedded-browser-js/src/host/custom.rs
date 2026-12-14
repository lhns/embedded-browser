//! Custom elements and `ElementInternals` (docs/js/j2-design.md section 18; feature
//! `js-custom-elements`).
//!
//! - **The registry** is per page: names, observed attributes and flags in Rust (`Registry`, in
//!   `DomState`), the constructors and callbacks in a JS array kept by the bindings
//!   (`Keep::Defs`). A constructor carries its definition's index in a hidden slot.
//! - **An element's state** (undefined, failed, or custom with its definition) is a field of its
//!   wrapper (`NodeObj::ce`). An upgraded element always has a wrapper, which lives as long as
//!   its node (section 3's anchors).
//! - **Reactions** (`[CEReactions]`): tree and attribute changes queue them in a JS array
//!   (`Keep::CeQueue`); every bound call runs the ones it queued before it returns to JS
//!   (`table.rs`'s trampolines call [`mark`] and [`drain_after`]). A callback's exception is
//!   reported, never thrown into the call that queued it.
//! - **Upgrades** come from `define` (the document's elements of that name, in tree order),
//!   from an insertion into the document, from `cloneNode` and `importNode` (not of a template's
//!   content, which is inert), and from `customElements.upgrade`. `createElement` of a defined
//!   name runs the constructor at once. An upgrade runs the constructor, then
//!   `attributeChangedCallback` for each observed attribute present, then `connectedCallback`.
//! - **`ElementInternals`** keeps the form value, the validity flags and message and the
//!   `states` set (a `Set` with `CustomStateSet`'s prototype). `:state()` does not match yet:
//!   Stylo parses it, but the Blitz fork's matcher answers false (a fork follow-up).

use std::cell::Cell;
use std::rc::Rc;

use embedded_browser::{NodeHandle, NodeKind};
use rquickjs::{Array, Ctx, Error, Exception, Object, Promise, Result, Value, qjs};

use super::Shared;
use super::bind::{self, If, Keep, On, cx, shared, undefined};
use super::dom_api as api;
use super::events;
use super::node::{self, Wrapper, note_root, tree_root};
use super::table::{self, Argv, Member, Read, string, to_string, truthy};

/// An element whose upgrade failed (its constructor threw).
pub(crate) const FAILED: u16 = u16::MAX;

/// The most definitions a page may make.
const MAX_DEFS: usize = 1024;

/// One definition, the Rust side.
pub(crate) struct Def {
    name: String,
    observed: Vec<String>,
    form: bool,
    no_internals: bool,
}

/// The page's definitions (the JS side is `Keep::Defs`, in the same order).
#[derive(Default)]
pub(crate) struct Registry {
    defs: Vec<Def>,
    /// Names and definition indices, sorted by name.
    by_name: Vec<(String, u16)>,
}

impl Drop for Registry {
    fn drop(&mut self) {
        // The page's queue goes with it.
        PENDING.with(|p| p.set(0));
    }
}

thread_local! {
    /// The reaction queue's length (one page runs per thread at a time).
    static PENDING: Cell<usize> = const { Cell::new(0) };
}

// Reaction kinds.
const UPGRADE: i32 = 0;
const CONNECTED: i32 = 1;
const DISCONNECTED: i32 = 2;
const ADOPTED: i32 = 3;
const ATTRIBUTE: i32 = 4;

pub(crate) const MEMBERS: &[Member] = &[
    // ---- customElements ----
    Member::call(On::CeRegistry, c"define", 2, define),
    Member::call(On::CeRegistry, c"get", 1, get),
    Member::call(On::CeRegistry, c"getName", 1, get_name),
    Member::call(On::CeRegistry, c"whenDefined", 1, when_defined),
    Member::call(On::CeRegistry, c"upgrade", 1, upgrade_tree),
    // ---- globals ----
    Member::ctor(On::CeGlobal, c"CustomElementRegistry", 0, illegal),
    Member::ctor(On::CeGlobal, c"ElementInternals", 0, illegal),
    Member::ctor(On::CeGlobal, c"CustomStateSet", 0, illegal),
    // ---- HTMLElement ----
    Member::call(On::CeElement, c"attachInternals", 0, attach_internals),
    // ---- ElementInternals ----
    Member::call(On::Internals, c"setFormValue", 1, set_form_value),
    Member::call(On::Internals, c"setValidity", 0, set_validity),
    Member::call(On::Internals, c"checkValidity", 0, check_validity),
    Member::call(On::Internals, c"reportValidity", 0, check_validity),
    Member::get(On::Internals, c"form", Read::Js(internals_form)),
    Member::get(On::Internals, c"willValidate", Read::Js(will_validate)),
    Member::get(On::Internals, c"validity", Read::Js(validity)),
    Member::get(
        On::Internals,
        c"validationMessage",
        Read::Js(validation_message),
    ),
    Member::get(On::Internals, c"states", Read::Js(states)),
    Member::get(On::Internals, c"shadowRoot", Read::Js(internals_shadow)),
    Member::get(On::Internals, c"labels", Read::Js(labels)),
    // `CustomStateSet`'s writes reach the engine's `:state()`.
    #[cfg(feature = "js-shadow-dom")]
    Member::call(On::CeStates, c"add", 1, states_add),
    #[cfg(feature = "js-shadow-dom")]
    Member::call(On::CeStates, c"delete", 1, states_delete),
    #[cfg(feature = "js-shadow-dom")]
    Member::call(On::CeStates, c"clear", 0, states_clear),
];

/// `Set.prototype.<name>` called on `this`.
#[cfg(feature = "js-shadow-dom")]
fn set_call<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    name: &str,
    args: &[Value<'js>],
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let set = kept_object(ctx, &s, Keep::SetCtor)?;
    let f = table::prop(
        &table::prop(&set, "prototype")?
            .into_object()
            .ok_or(Error::Exception)?,
        name,
    )?;
    table::call_fn(ctx, &f, this, args)
}

/// The element a state set belongs to, and the engine's `:state()` for `name`.
#[cfg(feature = "js-shadow-dom")]
fn state_on<'js>(ctx: &Ctx<'js>, this: &Value<'js>, name: &str, on: bool) -> Result<()> {
    let s = shared(ctx)?;
    let el = match this.as_object() {
        Some(o) => o.get::<_, Value>(slot(ctx, &s)?)?,
        None => Value::new_undefined(ctx.clone()),
    };
    if let Some(n) = bind::node_handle(&el) {
        cx(ctx, &s, |cx| cx.dom.set_custom_state(n, name, on))?;
    }
    Ok(())
}

#[cfg(feature = "js-shadow-dom")]
fn states_add<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let r = set_call(ctx, this, "add", &[string(ctx, &name)?])?;
    state_on(ctx, this, &name, true)?;
    Ok(r)
}

#[cfg(feature = "js-shadow-dom")]
fn states_delete<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let r = set_call(ctx, this, "delete", &[string(ctx, &name)?])?;
    state_on(ctx, this, &name, false)?;
    Ok(r)
}

#[cfg(feature = "js-shadow-dom")]
fn states_clear<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let mut names = Vec::new();
    if let Some(o) = this.as_object() {
        let size = table::prop(o, "size")?.as_int().unwrap_or(0);
        if size > 0 {
            let all = set_call(ctx, this, "values", &[])?;
            // An iterator: spread it through `Array.from`.
            let from: Value = ctx.globals().get::<_, Object>("Array")?.get("from")?;
            let list = table::call_fn(ctx, &from, &undefined(ctx)?, &[all])?;
            if let Some(a) = list.as_array() {
                for i in 0..a.len() {
                    names.push(to_string(table::item(a, i)?)?);
                }
            }
        }
    }
    let r = set_call(ctx, this, "clear", &[])?;
    for n in names {
        state_on(ctx, this, &n, false)?;
    }
    Ok(r)
}

pub(crate) fn install(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    let g = ctx.globals();
    table::install(ctx, &g, On::CeGlobal)?;
    let registry = Object::new(ctx.clone())?;
    table::install(ctx, &registry, On::CeRegistry)?;
    let internals = Object::new(ctx.clone())?;
    table::install(ctx, &internals, On::Internals)?;
    let set: Object = g.get("Set")?;
    let states = Object::new(ctx.clone())?;
    states.set_prototype(Some(&set.get::<_, Object>("prototype")?))?;
    for (name, proto) in [
        ("CustomElementRegistry", &registry),
        ("ElementInternals", &internals),
        ("CustomStateSet", &states),
    ] {
        let ctor: Object = g.get(name)?;
        ctor.set("prototype", proto.clone())?;
        proto.set("constructor", ctor)?;
    }
    let elements = Object::new(ctx.clone())?;
    elements.set_prototype(Some(&registry))?;
    g.set("customElements", elements)?;
    table::install(ctx, &node::proto(ctx, s, If::HTMLElement)?, On::CeElement)?;
    #[cfg(feature = "js-shadow-dom")]
    table::install(ctx, &states, On::CeStates)?;
    for (k, v) in [
        (Keep::Defs, Array::new(ctx.clone())?.into_value()),
        (Keep::CeQueue, Array::new(ctx.clone())?.into_value()),
        (Keep::CeStack, Array::new(ctx.clone())?.into_value()),
        (Keep::WhenDefined, Object::new(ctx.clone())?.into_value()),
        (Keep::SetCtor, set.into_value()),
        (Keep::InternalsProto, internals.into_value()),
        (Keep::StatesProto, states.into_value()),
    ] {
        bind::keep(ctx, s, k, v);
    }
    PENDING.with(|p| p.set(0));
    Ok(())
}

fn illegal<'js>(ctx: &Ctx<'js>, _t: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    Err(Exception::throw_type(ctx, "Illegal constructor"))
}

// ---- helpers ----

fn kept_object<'js>(ctx: &Ctx<'js>, s: &Shared, k: Keep) -> Result<Object<'js>> {
    bind::kept(ctx, s, k)?
        .and_then(|v| v.into_object())
        .ok_or_else(|| Exception::throw_internal(ctx, "no registry"))
}

fn kept_array<'js>(ctx: &Ctx<'js>, s: &Shared, k: Keep) -> Result<Array<'js>> {
    kept_object(ctx, s, k)?
        .into_array()
        .ok_or_else(|| Exception::throw_internal(ctx, "no registry"))
}

/// Whether the page has any definition (no walks without one).
pub(crate) fn active(s: &Shared) -> bool {
    !s.dom.borrow().custom.borrow().defs.is_empty()
}

/// The definition of `name`.
fn by_name(s: &Shared, name: &str) -> Option<u16> {
    let st = s.dom.borrow();
    let r = st.custom.borrow();
    r.by_name
        .binary_search_by(|(n, _)| n.as_str().cmp(name))
        .ok()
        .map(|i| r.by_name[i].1)
}

/// The JS side of definition `i`.
fn def_obj<'js>(ctx: &Ctx<'js>, s: &Shared, i: u16) -> Result<Object<'js>> {
    table::item(&kept_array(ctx, s, Keep::Defs)?, i as usize)?
        .into_object()
        .ok_or_else(|| Exception::throw_internal(ctx, "no definition"))
}

/// The definition whose constructor is `ctor`.
fn by_ctor<'js>(ctx: &Ctx<'js>, s: &Shared, ctor: &Value<'js>) -> Result<Option<u16>> {
    let defs = kept_array(ctx, s, Keep::Defs)?;
    // The hidden slot first; a subclass of a defined class inherits it, so it is checked.
    if let Some(o) = ctor.as_object() {
        let slot = slot(ctx, s)?;
        if let Some(i) = o.get::<_, Value>(slot)?.as_int()
            && let Some(d) = table::item(&defs, i as usize)?.as_object()
            && table::prop(d, "c")? == *ctor
        {
            return Ok(Some(i as u16));
        }
    }
    // A constructor without the slot (frozen when it was defined).
    for i in 0..defs.len() {
        if let Some(d) = table::item(&defs, i)?.as_object()
            && table::prop(d, "c")? == *ctor
        {
            return Ok(Some(i as u16));
        }
    }
    Ok(None)
}

/// `f` of definition `i`'s Rust side; `None` if there is no such definition.
fn with_def<R>(s: &Shared, i: u16, f: impl FnOnce(&Def) -> R) -> Option<R> {
    let st = s.dom.borrow();
    let r = st.custom.borrow();
    r.defs.get(i as usize).map(f)
}

/// Cuts array `a` to `n` items.
fn truncate(a: &Array, n: usize) -> Result<()> {
    // `length` is the array's own: setting it is the array's own behaviour, not a setter's.
    a.as_object()
        .set("length", Value::new_int(a.ctx().clone(), n as i32))
}

fn slot<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<Value<'js>> {
    bind::kept(ctx, s, Keep::Slot)?.ok_or_else(|| Exception::throw_internal(ctx, "no slot"))
}

/// `new f()`.
#[inline(never)]
fn construct<'js>(ctx: &Ctx<'js>, f: &Value<'js>) -> Result<Value<'js>> {
    // SAFETY: a live value of this context; the result is owned by Value.
    let v = unsafe {
        let r = qjs::JS_CallConstructor(ctx.as_raw().as_ptr(), f.as_raw(), 0, std::ptr::null_mut());
        Value::from_raw(ctx.clone(), r)
    };
    match v.is_exception() {
        true => Err(Error::Exception),
        false => Ok(v),
    }
}

fn state(w: &Wrapper) -> u16 {
    w.borrow().ce.get()
}

/// The definition of a custom element (or of one being constructed: its name's).
fn def_of(ctx: &Ctx, s: &Shared, w: &Wrapper) -> Result<Option<u16>> {
    match state(w) {
        0 | FAILED => {
            let Some(n) = w.borrow().node else {
                return Ok(None);
            };
            let tag = cx(ctx, s, |cx| cx.dom.tag(n))?;
            Ok(tag.and_then(|t| by_name(s, &t)))
        }
        c => Ok(Some(c - 1)),
    }
}

/// Whether `name` is a valid custom element name (HTML, "valid custom element name"; the
/// non-ASCII ranges are taken as allowed).
fn valid_name(name: &str) -> bool {
    const RESERVED: [&str; 8] = [
        "annotation-xml",
        "color-profile",
        "font-face",
        "font-face-src",
        "font-face-uri",
        "font-face-format",
        "font-face-name",
        "missing-glyph",
    ];
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.contains('-')
        && name.chars().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, '-' | '.' | '_')
                || !c.is_ascii()
        })
        && !RESERVED.contains(&name)
}

// ---- reactions ----

/// The queue's length when a bound call starts.
pub(crate) fn mark() -> usize {
    PENDING.with(Cell::get)
}

/// Runs the reactions queued since `mark`, keeping the call's pending exception.
pub(crate) fn drain_after<'js>(
    ctx: &Ctx<'js>,
    mark: usize,
    r: Result<Value<'js>>,
) -> Result<Value<'js>> {
    if PENDING.with(Cell::get) <= mark {
        return r;
    }
    match r {
        Err(Error::Exception) => {
            let e = ctx.catch();
            drain(ctx, mark);
            Err(ctx.throw(e))
        }
        r => {
            drain(ctx, mark);
            r
        }
    }
}

#[inline(never)]
fn drain(ctx: &Ctx, mark: usize) {
    let Ok(s) = shared(ctx) else {
        PENDING.with(|p| p.set(mark));
        return;
    };
    let Ok(q) = kept_array(ctx, &s, Keep::CeQueue) else {
        PENDING.with(|p| p.set(mark));
        return;
    };
    // Callbacks queue more at the end: they run in this loop. Nested calls drain their own and
    // cut the queue back to their mark, which is past `i`.
    let mut i = mark;
    while i < q.len() {
        let e = table::item(&q, i);
        i += 1;
        let ok = match e.map(|e| e.into_array()) {
            Ok(Some(e)) => run(ctx, &s, &e),
            _ => Ok(()),
        };
        if ok.is_err() {
            super::report(ctx, &s);
            // Past the deadline or out of memory every further reaction would fail at once.
            if stopping(&s) {
                break;
            }
        }
    }
    let _ = truncate(&q, mark);
    PENDING.with(|p| p.set(mark));
}

/// Whether the entry is out of time or memory.
fn stopping(s: &Shared) -> bool {
    s.past_deadline() || s.out_of_memory.get()
}

/// Queues `[w, kind, args...]`.
fn enqueue<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    w: &Wrapper<'js>,
    kind: i32,
    args: &[Value<'js>],
) -> Result<()> {
    let q = kept_array(ctx, s, Keep::CeQueue)?;
    let e = Array::new(ctx.clone())?;
    table::put_item(&e, 0, w.clone().into_value())?;
    table::put_item(&e, 1, Value::new_int(ctx.clone(), kind))?;
    for (i, a) in args.iter().enumerate() {
        table::put_item(&e, i + 2, a.clone())?;
    }
    let n = q.len();
    table::put_item(&q, n, e.into_value())?;
    PENDING.with(|p| p.set(n + 1));
    Ok(())
}

fn run<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, e: &Array<'js>) -> Result<()> {
    let w = Wrapper::from_value(&table::item(e, 0)?)?;
    let kind = table::item(e, 1)?.as_int().unwrap_or(-1);
    let arg = |i| table::item(e, i);
    match kind {
        UPGRADE => upgrade(ctx, s, &w, arg(2)?.as_int().unwrap_or(0) as u16),
        CONNECTED => callback(ctx, s, &w, "cc", &[]),
        DISCONNECTED => callback(ctx, s, &w, "dc", &[]),
        ADOPTED => {
            let doc = bind::wrap(ctx, s, Some(cx(ctx, s, |cx| cx.dom.document())?))?;
            callback(ctx, s, &w, "ac", &[doc.clone(), doc])
        }
        ATTRIBUTE => {
            let null = Value::new_null(ctx.clone());
            callback(ctx, s, &w, "ab", &[arg(2)?, arg(3)?, arg(4)?, null])
        }
        _ => Ok(()),
    }
}

/// Calls the custom element `w`'s callback `key` (of its definition), if it has one.
fn callback<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    w: &Wrapper<'js>,
    key: &str,
    args: &[Value<'js>],
) -> Result<()> {
    let st = state(w);
    if st == 0 || st == FAILED {
        return Ok(());
    }
    let f = table::prop(&def_obj(ctx, s, st - 1)?, key)?;
    if !f.is_function() {
        return Ok(());
    }
    table::call_fn(ctx, &f, &w.clone().into_value(), args).map(drop)
}

/// The engine's `:defined` for an element that has a definition now (custom names start
/// undefined there).
#[inline(always)]
#[allow(unused_variables)]
fn defined(ctx: &Ctx, s: &Shared, n: NodeHandle) {
    #[cfg(feature = "js-shadow-dom")]
    let _ = cx(ctx, s, |cx| cx.dom.set_defined(n, true));
}

/// Upgrades `w` to definition `def`: the constructor, then `attributeChangedCallback` for
/// each observed attribute it has, then `connectedCallback` if it is in the document.
fn upgrade<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, w: &Wrapper<'js>, def: u16) -> Result<()> {
    if state(w) != 0 {
        return Ok(());
    }
    let Some(n) = w.borrow().node else {
        return Ok(());
    };
    w.borrow().ce.set(FAILED);
    let ctor = table::prop(&def_obj(ctx, s, def)?, "c")?;
    let stack = kept_array(ctx, s, Keep::CeStack)?;
    let entry = Array::new(ctx.clone())?;
    table::put_item(&entry, 0, Value::new_int(ctx.clone(), def as i32))?;
    table::put_item(&entry, 1, w.clone().into_value())?;
    let depth = stack.len();
    table::put_item(&stack, depth, entry.into_value())?;
    let r = construct(ctx, &ctor);
    truncate(&stack, depth)?;
    let v = r?;
    if v != w.clone().into_value() {
        return Err(Exception::throw_type(
            ctx,
            "the custom element constructor did not return the element",
        ));
    }
    w.borrow().ce.set(def + 1);
    defined(ctx, s, n);
    let observed = with_def(s, def, |d| d.observed.clone()).unwrap_or_default();
    let (attrs, connected) = cx(ctx, s, |cx| (cx.dom.attrs(n), cx.dom.is_connected(n)))?;
    for (name, value) in attrs {
        if observed.contains(&name) {
            let args = [
                string(ctx, &name)?,
                Value::new_null(ctx.clone()),
                string(ctx, &value)?,
                Value::new_null(ctx.clone()),
            ];
            if callback(ctx, s, w, "ab", &args).is_err() {
                super::report(ctx, s);
                if stopping(s) {
                    return Ok(());
                }
            }
        }
    }
    if connected {
        callback(ctx, s, w, "cc", &[])?;
    }
    Ok(())
}

/// Queues an upgrade of `n` if its name is defined and it is not custom yet.
fn try_upgrade(ctx: &Ctx, s: &Rc<Shared>, n: NodeHandle, tag: &str) -> Result<()> {
    let Some(def) = by_name(s, tag) else {
        return Ok(());
    };
    let Some(w) = node::wrap(ctx, s, n)? else {
        return Ok(());
    };
    if state(&w) == 0 {
        enqueue(
            ctx,
            s,
            &w,
            UPGRADE,
            &[Value::new_int(ctx.clone(), def as i32)],
        )?;
    }
    Ok(())
}

/// The elements of `root`'s subtree with a name that could be defined, in tree order.
fn elements(ctx: &Ctx, s: &Shared, root: NodeHandle) -> Result<Vec<(NodeHandle, String)>> {
    cx(ctx, s, |cx| {
        let d = &*cx.dom;
        node::subtree(d, root)
            .into_iter()
            .filter(|&n| d.kind(n) == Some(NodeKind::Element))
            .filter_map(|n| d.tag(n).filter(|t| t.contains('-')).map(|t| (n, t)))
            .collect()
    })
}

/// Queues `connectedCallback` for the custom elements of `root`'s subtree and upgrades for the
/// defined ones that are not custom yet.
fn connect_tree(ctx: &Ctx, s: &Rc<Shared>, root: NodeHandle) -> Result<()> {
    for (n, tag) in elements(ctx, s, root)? {
        match node::known(ctx, s, n) {
            Some(w) if state(&w) != 0 => {
                if state(&w) != FAILED {
                    enqueue(ctx, s, &w, CONNECTED, &[])?;
                }
            }
            _ => try_upgrade(ctx, s, n, &tag)?,
        }
    }
    Ok(())
}

/// The custom elements of `root`'s subtree, in tree order.
fn customs<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, root: NodeHandle) -> Result<Vec<Wrapper<'js>>> {
    let nodes = cx(ctx, s, |cx| node::subtree(&*cx.dom, root))?;
    Ok(nodes
        .into_iter()
        .filter_map(|n| node::known(ctx, s, n))
        .filter(|w| !matches!(state(w), 0 | FAILED))
        .collect())
}

// ---- the hooks (`wc.rs`) ----

/// A node about to move: whether it was connected, and the custom elements of its subtree
/// then (in tree order).
pub(crate) struct Moved<'js> {
    node: NodeHandle,
    was: bool,
    custom: Vec<Wrapper<'js>>,
}

pub(crate) fn before<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    nodes: &mut dyn Iterator<Item = NodeHandle>,
) -> Result<Vec<Moved<'js>>> {
    if !active(s) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for node in nodes {
        let was = cx(ctx, s, |cx| cx.dom.is_connected(node))?;
        let custom = match was {
            true => customs(ctx, s, node)?,
            false => Vec::new(),
        };
        out.push(Moved { node, was, custom });
    }
    Ok(out)
}

pub(crate) fn after<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    before: Vec<Moved<'js>>,
    added: &[NodeHandle],
) -> Result<()> {
    if !active(s) {
        return Ok(());
    }
    // A move is a removal, then an insertion.
    for m in before {
        let left = cx(ctx, s, |cx| !cx.dom.is_connected(m.node))?;
        if m.was && (left || added.contains(&m.node)) {
            for w in &m.custom {
                enqueue(ctx, s, w, DISCONNECTED, &[])?;
            }
        }
    }
    for &n in added {
        if cx(ctx, s, |cx| cx.dom.is_connected(n))? {
            connect_tree(ctx, s, n)?;
        }
    }
    Ok(())
}

/// Whether `node` is in an inert tree: a template's content, a `DOMParser` document, or a
/// clone of one (their elements are not upgraded until they are adopted or inserted).
fn inert(ctx: &Ctx, s: &Rc<Shared>, node: NodeHandle) -> Result<bool> {
    let root = cx(ctx, s, |cx| tree_root(&*cx.dom, node))?;
    let Some(w) = node::known(ctx, s, root) else {
        return Ok(false);
    };
    let data = w.borrow().data.clone();
    if let Some(d) = data
        && (d.contains_key("tpl")? || d.contains_key("inert")?)
    {
        return Ok(true);
    }
    let parsed = node::proto(ctx, s, If::ParsedDocument)?;
    let v = w.into_value();
    Ok(v.as_object().and_then(|o| o.get_prototype()) == Some(parsed))
}

pub(crate) fn cloned(
    ctx: &Ctx,
    s: &Rc<Shared>,
    src: NodeHandle,
    new: NodeHandle,
    import: bool,
) -> Result<()> {
    if !import && inert(ctx, s, src)? {
        if let Some(w) = node::wrap(ctx, s, new)? {
            table::put(
                &events::data(ctx, &w)?,
                "inert",
                Value::new_bool(ctx.clone(), true),
            )?;
        }
        return Ok(());
    }
    if !active(s) {
        return Ok(());
    }
    for (n, tag) in elements(ctx, s, new)? {
        try_upgrade(ctx, s, n, &tag)?;
    }
    Ok(())
}

/// `document.adoptNode`: `adoptedCallback` for the custom elements of a subtree that came from
/// another (inert) document.
#[cfg(feature = "js-dom-traversal")]
pub(crate) fn adopted(ctx: &Ctx, s: &Rc<Shared>, node: NodeHandle, from_inert: bool) -> Result<()> {
    if from_inert && active(s) {
        for w in customs(ctx, s, node)? {
            enqueue(ctx, s, &w, ADOPTED, &[])?;
        }
    }
    Ok(())
}

#[cfg(feature = "js-dom-traversal")]
pub(crate) fn is_inert(ctx: &Ctx, s: &Rc<Shared>, node: NodeHandle) -> Result<bool> {
    inert(ctx, s, node)
}

pub(crate) fn construct_defined<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    tag: &str,
) -> Result<Option<Value<'js>>> {
    let Some(def) = by_name(s, tag) else {
        return Ok(None);
    };
    let ctor = table::prop(&def_obj(ctx, s, def)?, "c")?;
    match construct(ctx, &ctor) {
        Ok(v) => {
            let ok = match Wrapper::from_value(&v).ok().and_then(|w| w.borrow().node) {
                Some(n) => cx(ctx, s, |cx| {
                    let d = &*cx.dom;
                    d.tag(n).as_deref() == Some(tag) && d.parent(n).is_none()
                })?,
                None => false,
            };
            match ok {
                true => Ok(Some(v)),
                false => Err(Exception::throw_dom(
                    ctx,
                    "NotSupportedError",
                    "the custom element constructor did not make a new element of its name",
                )),
            }
        }
        // As the spec: the exception is reported and a plain element made.
        Err(_) => {
            super::report(ctx, s);
            Ok(None)
        }
    }
}

/// An attribute write on an element that observes it: the element and the old value.
pub(crate) struct AttrNote {
    node: NodeHandle,
    name: String,
    old: Option<String>,
}

pub(crate) fn watch(
    ctx: &Ctx,
    s: &Rc<Shared>,
    n: NodeHandle,
    name: &str,
) -> Result<Option<AttrNote>> {
    if !active(s) {
        return Ok(None);
    }
    let Some(w) = node::known(ctx, s, n) else {
        return Ok(None);
    };
    let st = state(&w);
    if st == 0 || st == FAILED {
        return Ok(None);
    }
    let observed = with_def(s, st - 1, |d| d.observed.iter().any(|o| o == name)).unwrap_or(false);
    if !observed {
        return Ok(None);
    }
    let old = cx(ctx, s, |cx| cx.dom.attr(n, name))?;
    Ok(Some(AttrNote {
        node: n,
        name: name.to_owned(),
        old,
    }))
}

pub(crate) fn changed(ctx: &Ctx, s: &Rc<Shared>, note: AttrNote) -> Result<()> {
    let Some(w) = node::known(ctx, s, note.node) else {
        return Ok(());
    };
    let new = cx(ctx, s, |cx| cx.dom.attr(note.node, &note.name))?;
    // Removing an attribute that was not there changes nothing.
    if note.old.is_none() && new.is_none() {
        return Ok(());
    }
    let opt = |v: Option<String>| match v {
        Some(v) => string(ctx, &v),
        None => Ok(Value::new_null(ctx.clone())),
    };
    let args = [string(ctx, &note.name)?, opt(note.old)?, opt(new)?];
    enqueue(ctx, s, &w, ATTRIBUTE, &args)
}

// ---- HTMLElement's constructor ----

/// `HTMLElement`'s constructor, through `super()` of a defined class: the element being
/// upgraded, or a new element of the definition's name.
pub(crate) fn html_element<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(def) = by_ctor(ctx, &s, target)? else {
        return Err(Exception::throw_type(ctx, "Illegal constructor"));
    };
    let proto = match target.as_object().map(|t| table::prop(t, "prototype")) {
        Some(Ok(p)) if p.is_object() => p.into_object(),
        _ => None,
    };
    let proto = match proto {
        Some(p) => p,
        None => node::proto(ctx, &s, If::HTMLElement)?,
    };
    // The element being upgraded: the last entry of this definition on the stack.
    let stack = kept_array(ctx, &s, Keep::CeStack)?;
    for i in (0..stack.len()).rev() {
        let Some(e) = table::item(&stack, i)?.into_array() else {
            continue;
        };
        if table::item(&e, 0)?.as_int() != Some(def as i32) {
            continue;
        }
        let w = table::item(&e, 1)?;
        if w.is_null() {
            return Err(Exception::throw_type(
                ctx,
                "the element was already constructed",
            ));
        }
        table::put_item(&e, 1, Value::new_null(ctx.clone()))?;
        if let Some(o) = w.as_object() {
            o.set_prototype(Some(&proto))?;
        }
        return Ok(w);
    }
    let Some(name) = with_def(&s, def, |d| d.name.clone()) else {
        return Err(Exception::throw_type(ctx, "Illegal constructor"));
    };
    let n = api::mutate(ctx, &s, &mut |d| d.create_element(&name).map(Some))?
        .ok_or_else(|| Exception::throw_internal(ctx, "no element"))?;
    note_root(&s, n);
    let w = node::wrapper(ctx, &s, n, None, proto, false)?;
    w.borrow().ce.set(def + 1);
    defined(ctx, &s, n);
    Ok(w.into_value())
}

// ---- customElements ----

fn define<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let name = args.string(0)?;
    let ctor = args.get(1);
    if !ctor.as_function().is_some_and(|f| f.is_constructor()) {
        return Err(Exception::throw_type(ctx, "not a constructor"));
    }
    if !valid_name(&name) {
        return Err(Exception::throw_dom(
            ctx,
            "SyntaxError",
            "not a valid custom element name",
        ));
    }
    if by_name(&s, &name).is_some() {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "the name is already defined",
        ));
    }
    if by_ctor(ctx, &s, &ctor)?.is_some() {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "the constructor is already defined",
        ));
    }
    let options = args.get(2);
    if let Some(o) = options.as_object()
        && !table::prop(o, "extends")?.is_undefined()
    {
        super::stubs::log_once(&s, "customized built-in elements (is=)");
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "customized built-in elements are not supported",
        ));
    }
    let c = ctor
        .as_object()
        .cloned()
        .ok_or_else(|| Exception::throw_type(ctx, "not a constructor"))?;
    let proto = table::prop(&c, "prototype")?;
    let Some(proto) = proto.as_object() else {
        return Err(Exception::throw_type(ctx, "the prototype is not an object"));
    };
    let d = Object::new(ctx.clone())?;
    table::put(&d, "c", ctor.clone())?;
    let mut callbacks: Vec<(&str, &str)> = vec![
        ("cc", "connectedCallback"),
        ("dc", "disconnectedCallback"),
        ("ac", "adoptedCallback"),
        ("ab", "attributeChangedCallback"),
    ];
    let form = truthy(&table::prop(&c, "formAssociated")?);
    if form {
        callbacks.extend([
            ("fa", "formAssociatedCallback"),
            ("fr", "formResetCallback"),
            ("fd", "formDisabledCallback"),
            ("fs", "formStateRestoreCallback"),
        ]);
    }
    for (key, prop) in callbacks {
        let f = table::prop(proto, prop)?;
        match (f.is_function(), f.is_undefined()) {
            (true, _) => table::put(&d, key, f)?,
            (false, true) => {}
            (false, false) => {
                return Err(Exception::throw_type(ctx, "a callback is not a function"));
            }
        }
    }
    let mut observed = Vec::new();
    if d.contains_key("ab")? {
        observed = strings(ctx, &table::prop(&c, "observedAttributes")?)?;
    }
    let no_internals = strings(ctx, &table::prop(&c, "disabledFeatures")?)?
        .iter()
        .any(|f| f == "internals");
    // The getters above ran page code, which may have defined this name or constructor: check
    // again, then register with no page code in between.
    if by_name(&s, &name).is_some() || by_ctor(ctx, &s, &ctor)?.is_some() {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "the name or constructor is already defined",
        ));
    }
    let defs = kept_array(ctx, &s, Keep::Defs)?;
    if defs.len() >= MAX_DEFS {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "too many custom element definitions",
        ));
    }
    let index = defs.len();
    table::put_item(&defs, index, d.into_value())?;
    {
        let st = s.dom.borrow();
        let mut r = st.custom.borrow_mut();
        r.defs.push(Def {
            name: name.clone(),
            observed,
            form,
            no_internals,
        });
        let at = r
            .by_name
            .binary_search_by(|(n, _)| n.as_str().cmp(&name))
            .unwrap_or_else(|e| e);
        r.by_name.insert(at, (name.clone(), index as u16));
    }
    // The slot speeds up finding the definition; a frozen constructor goes without it.
    if c.set(slot(ctx, &s)?, index as i32).is_err() {
        let _ = ctx.catch();
    }
    // The document's elements of that name, in tree order (by tag: a name with `.` is no
    // selector).
    let found = cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        node::subtree(d, d.document())
            .into_iter()
            .filter(|&n| d.tag(n).as_deref() == Some(name.as_str()))
            .collect::<Vec<_>>()
    })?;
    for n in found {
        try_upgrade(ctx, &s, n, &name)?;
    }
    let waiting = kept_object(ctx, &s, Keep::WhenDefined)?;
    let w = table::prop(&waiting, &name)?;
    if let Some(e) = w.as_array() {
        let resolve = table::item(e, 1)?;
        waiting.remove(name.as_str())?;
        table::call_fn(ctx, &resolve, &undefined(ctx)?, &[ctor])?;
    }
    undefined(ctx)
}

/// A sequence of strings (`observedAttributes`, `disabledFeatures`); empty for `undefined`.
fn strings<'js>(ctx: &Ctx<'js>, v: &Value<'js>) -> Result<Vec<String>> {
    if v.is_undefined() || v.is_null() {
        return Ok(Vec::new());
    }
    let from: Object = ctx.globals().get("Array")?;
    let from = table::prop(&from, "from")?;
    let a = table::call_fn(ctx, &from, &undefined(ctx)?, std::slice::from_ref(v))?;
    let a = a
        .into_array()
        .ok_or_else(|| Exception::throw_type(ctx, "not a sequence"))?;
    (0..a.len())
        .map(|i| to_string(table::item(&a, i)?))
        .collect()
}

fn get<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    match by_name(&s, &args.string(0)?) {
        Some(i) => table::prop(&def_obj(ctx, &s, i)?, "c"),
        None => undefined(ctx),
    }
}

fn get_name<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    match by_ctor(ctx, &s, &args.get(0))? {
        Some(i) => {
            let name = with_def(&s, i, |d| d.name.clone()).unwrap_or_default();
            string(ctx, &name)
        }
        None => Ok(Value::new_null(ctx.clone())),
    }
}

fn when_defined<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let name = args.string(0)?;
    if !valid_name(&name) {
        let (p, _, reject) = Promise::new(ctx)?;
        let _ = Exception::throw_dom(ctx, "SyntaxError", "not a valid custom element name");
        let e = ctx.catch();
        table::call_fn(ctx, &reject.into_value(), &undefined(ctx)?, &[e])?;
        return Ok(p.into_value());
    }
    if let Some(i) = by_name(&s, &name) {
        let (p, resolve, _) = Promise::new(ctx)?;
        let c = table::prop(&def_obj(ctx, &s, i)?, "c")?;
        table::call_fn(ctx, &resolve.into_value(), &undefined(ctx)?, &[c])?;
        return Ok(p.into_value());
    }
    let waiting = kept_object(ctx, &s, Keep::WhenDefined)?;
    if let Some(e) = table::prop(&waiting, &name)?.as_array() {
        return table::item(e, 0);
    }
    let (p, resolve, _) = Promise::new(ctx)?;
    let e = Array::new(ctx.clone())?;
    table::put_item(&e, 0, p.clone().into_value())?;
    table::put_item(&e, 1, resolve.into_value())?;
    table::put(&waiting, &name, e.into_value())?;
    Ok(p.into_value())
}

fn upgrade_tree<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(root) = bind::node_handle(&args.get(0)) else {
        return Err(Exception::throw_type(ctx, "not a Node"));
    };
    if active(&s) {
        for (n, tag) in elements(ctx, &s, root)? {
            try_upgrade(ctx, &s, n, &tag)?;
        }
    }
    undefined(ctx)
}

// ---- ElementInternals ----

fn attach_internals<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let w = Wrapper::from_value(this)?;
    let not = |m| Err(Exception::throw_dom(ctx, "NotSupportedError", m));
    let Some(def) = def_of(ctx, &s, &w)? else {
        return not("attachInternals needs a custom element");
    };
    if state(&w) == 0 {
        return not("attachInternals before the element is constructed");
    }
    if with_def(&s, def, |d| d.no_internals).unwrap_or(true) {
        return not("internals are disabled for this element");
    }
    let data = events::data(ctx, &w)?;
    if data.contains_key("in")? {
        return not("internals are already attached");
    }
    let o = Object::new(ctx.clone())?;
    o.set_prototype(Some(&kept_object(ctx, &s, Keep::InternalsProto)?))?;
    o.set(slot(ctx, &s)?, w.into_value())?;
    table::put(&data, "in", o.clone().into_value())?;
    Ok(o.into_value())
}

/// The element of internals `this`, its JS data and whether it is form-associated.
fn element_of<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<(Wrapper<'js>, Object<'js>, bool)> {
    let s = shared(ctx)?;
    let el = match this.as_object() {
        Some(o) => o.get::<_, Value>(slot(ctx, &s)?)?,
        None => Value::new_undefined(ctx.clone()),
    };
    let w =
        Wrapper::from_value(&el).map_err(|_| Exception::throw_type(ctx, "Illegal invocation"))?;
    let form = match def_of(ctx, &s, &w)? {
        Some(d) => with_def(&s, d, |d| d.form).unwrap_or(false),
        None => false,
    };
    let data = events::data(ctx, &w)?;
    Ok((w, data, form))
}

/// The form-associated element of internals `this`; a NotSupportedError otherwise.
fn form_element<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<(Wrapper<'js>, Object<'js>)> {
    let (w, data, form) = element_of(ctx, this)?;
    match form {
        true => Ok((w, data)),
        false => Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "not a form-associated custom element",
        )),
    }
}

fn set_form_value<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (_, data) = form_element(ctx, this)?;
    let value = args.get(0);
    let st = match args.len() > 1 {
        true => args.get(1),
        false => value.clone(),
    };
    table::put(&data, "fv", value)?;
    table::put(&data, "fs", st)?;
    undefined(ctx)
}

/// `ValidityState`'s flags, in bit order.
const FLAGS: [&str; 10] = [
    "valueMissing",
    "typeMismatch",
    "patternMismatch",
    "tooLong",
    "tooShort",
    "rangeUnderflow",
    "rangeOverflow",
    "stepMismatch",
    "badInput",
    "customError",
];

fn set_validity<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (_, data) = form_element(ctx, this)?;
    let mut bits = 0;
    if let Some(flags) = args.get(0).as_object() {
        for (i, f) in FLAGS.iter().enumerate() {
            if truthy(&table::prop(flags, f)?) {
                bits |= 1 << i;
            }
        }
    }
    let message = match args.get(1) {
        m if m.is_undefined() => String::new(),
        m => to_string(m)?,
    };
    if bits != 0 && message.is_empty() {
        return Err(Exception::throw_type(
            ctx,
            "setValidity needs a message for a flag",
        ));
    }
    table::put(&data, "vf", Value::new_int(ctx.clone(), bits))?;
    let message = if bits == 0 { String::new() } else { message };
    table::put(&data, "vm", string(ctx, &message)?)?;
    undefined(ctx)
}

fn flags(data: &Object) -> Result<i32> {
    Ok(table::prop(data, "vf")?.as_int().unwrap_or(0))
}

/// `willValidate`: a form-associated element that is not disabled or read-only.
fn validates(ctx: &Ctx, w: &Wrapper) -> Result<bool> {
    let r = bind::on_node(ctx, &w.clone().into_value(), |d, n| {
        d.attr(n, "disabled").is_none() && d.attr(n, "readonly").is_none()
    })?;
    Ok(r.unwrap_or(false))
}

fn will_validate<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (w, _) = form_element(ctx, this)?;
    Ok(Value::new_bool(ctx.clone(), validates(ctx, &w)?))
}

fn validity<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (_, data) = form_element(ctx, this)?;
    let bits = flags(&data)?;
    let o = Object::new(ctx.clone())?;
    for (i, f) in FLAGS.iter().enumerate() {
        table::put(&o, f, Value::new_bool(ctx.clone(), bits & (1 << i) != 0))?;
    }
    table::put(&o, "valid", Value::new_bool(ctx.clone(), bits == 0))?;
    Ok(o.into_value())
}

fn validation_message<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (w, data) = form_element(ctx, this)?;
    if !validates(ctx, &w)? {
        return string(ctx, "");
    }
    let m = table::prop(&data, "vm")?;
    match m.is_undefined() {
        true => string(ctx, ""),
        false => Ok(m),
    }
}

/// `checkValidity` and `reportValidity`: false, after an `invalid` event at the element,
/// when it validates and a flag is set.
fn check_validity<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (w, data) = form_element(ctx, this)?;
    let invalid = validates(ctx, &w)? && flags(&data)? != 0;
    if invalid && let Some(n) = w.borrow().node {
        let s = shared(ctx)?;
        events::fire(ctx, &s, "invalid", &[n], false)?;
    }
    Ok(Value::new_bool(ctx.clone(), !invalid))
}

fn internals_form<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (w, _) = form_element(ctx, this)?;
    let f = bind::on_node(ctx, &w.into_value(), api::form_of)?.flatten();
    bind::wrap_node(ctx, f)
}

/// `states`: a `Set` with `CustomStateSet`'s prototype, made on first use.
fn states<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (_w, data, _) = element_of(ctx, this)?;
    // Not "st": the element's data object also keeps its `style` view under that key.
    let v = table::prop(&data, "ss")?;
    if !v.is_undefined() {
        return Ok(v);
    }
    let s = shared(ctx)?;
    let set = bind::kept(ctx, &s, Keep::SetCtor)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Set"))?;
    let v = construct(ctx, &set)?;
    if let Some(o) = v.as_object() {
        o.set_prototype(Some(&kept_object(ctx, &s, Keep::StatesProto)?))?;
        // The engine's `:state()` follows the set: it knows its element.
        #[cfg(feature = "js-shadow-dom")]
        o.set(slot(ctx, &s)?, _w.clone())?;
    }
    table::put(&data, "ss", v.clone())?;
    Ok(v)
}

fn internals_shadow<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (w, _, _) = element_of(ctx, this)?;
    #[cfg(feature = "js-shadow-shim")]
    let root = super::shadow::root_of(ctx, &w);
    #[cfg(not(feature = "js-shadow-shim"))]
    let root = {
        drop(w);
        Ok(Value::new_null(ctx.clone()))
    };
    root
}

fn labels<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    form_element(ctx, this)?;
    Ok(Array::new(ctx.clone())?.into_value())
}
