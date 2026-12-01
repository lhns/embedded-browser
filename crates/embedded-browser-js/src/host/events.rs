//! Events (docs/js/j2-design.md section 5, phase 1 events): `EventTarget` on nodes and the
//! window, `Event` and its subclasses, capture, target and bubble phases, handler properties
//! and inline `on*` attributes compiled with their element's scope.
//!
//! Listeners live on the target's wrapper as JS data (`NodeObj::data`, key `l`: an array of
//! `[type, listener, capture, once, removed]`), so QuickJS's cycle collector sees them. A target
//! that is not a node (the window here; XHR and sockets later) is a `NodeObj` without a node,
//! and [`dispatch`] takes any list of [`Target`]s.

use std::rc::Rc;

use embedded_browser::{DomEvent, EventKind, NodeHandle};
use rquickjs::class::{JsClass, Trace, Tracer, Writable};
use rquickjs::{Array, Class, Constructor, Ctx, Exception, JsLifetime, Object, Result, Value};

use super::Shared;
use super::bind::{self, If, Keep, cx, shared, undefined};
use super::node::{self, Wrapper};
use super::table::{self, Argv, string, truthy};

pub(crate) type Event<'js> = Class<'js, EventObj<'js>>;

/// An event.
pub(crate) struct EventObj<'js> {
    pub(crate) kind: String,
    target: Option<Value<'js>>,
    current: Option<Value<'js>>,
    bubbles: bool,
    cancelable: bool,
    pub(crate) prevented: bool,
    stopped: bool,
    immediate: bool,
    phase: u8,
    trusted: bool,
    time: f64,
}

// SAFETY: as for NodeObj.
unsafe impl<'js> JsLifetime<'js> for EventObj<'js> {
    type Changed<'to> = EventObj<'to>;
}

impl<'js> Trace<'js> for EventObj<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.target.trace(tracer);
        self.current.trace(tracer);
    }
}

impl<'js> JsClass<'js> for EventObj<'js> {
    const NAME: &'static str = "Event";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// A new event with the prototype of interface `iface`.
pub(crate) fn make<'js>(
    s: &Shared,
    proto: Object<'js>,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
    trusted: bool,
) -> Result<Event<'js>> {
    let obj = EventObj {
        kind: kind.to_owned(),
        target: None,
        current: None,
        bubbles,
        cancelable,
        prevented: false,
        stopped: false,
        immediate: false,
        phase: 0,
        trusted,
        time: s.now.get() as f64,
    };
    Class::instance_proto(obj, proto)
}

/// `new Event(type, init)` and its subclasses: `bubbles` and `cancelable` from `init`, and its
/// other fields (`detail`, `data`, `key`, `clientX`...) as the event's own properties.
pub(crate) fn new_event<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let kind = args.string(0)?;
    let proto = match target.as_object().map(|t| t.get::<_, Value>("prototype")) {
        Some(Ok(p)) if p.is_object() => p.into_object(),
        _ => None,
    };
    let proto = match proto {
        Some(p) => p,
        None => node::proto(ctx, &s, If::Event)?,
    };
    let init = args.get(1).into_object();
    let flag = |k: &str| -> Result<bool> {
        Ok(match &init {
            Some(o) => truthy(&o.get::<_, Value>(k)?),
            None => false,
        })
    };
    let ev = make(
        &s,
        proto,
        &kind,
        flag("bubbles")?,
        flag("cancelable")?,
        false,
    )?;
    if let Some(init) = init {
        let keys: Vec<String> = init.keys::<String>().collect::<Result<_>>()?;
        for k in keys {
            if !matches!(k.as_str(), "bubbles" | "cancelable" | "composed") {
                ev.set(k.as_str(), init.get::<_, Value>(k.as_str())?)?;
            }
        }
    }
    Ok(ev.into_value())
}

fn event<'js>(this: &Value<'js>) -> Result<Event<'js>> {
    Event::from_value(this)
}

pub(crate) fn event_type<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, &event(this)?.borrow().kind)
}

pub(crate) fn event_target<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let t = event(this)?.borrow().target.clone();
    Ok(t.unwrap_or_else(|| Value::new_null(ctx.clone())))
}

pub(crate) fn event_current<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let t = event(this)?.borrow().current.clone();
    Ok(t.unwrap_or_else(|| Value::new_null(ctx.clone())))
}

pub(crate) fn event_prevented<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(
        ctx.clone(),
        event(this)?.borrow().prevented,
    ))
}

pub(crate) fn event_bubbles<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(ctx.clone(), event(this)?.borrow().bubbles))
}

pub(crate) fn event_cancelable<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(
        ctx.clone(),
        event(this)?.borrow().cancelable,
    ))
}

pub(crate) fn event_phase<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_int(
        ctx.clone(),
        event(this)?.borrow().phase.into(),
    ))
}

pub(crate) fn event_trusted<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(ctx.clone(), event(this)?.borrow().trusted))
}

pub(crate) fn event_time<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_float(ctx.clone(), event(this)?.borrow().time))
}

pub(crate) fn prevent_default<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let ev = event(this)?;
    let mut e = ev.borrow_mut();
    e.prevented |= e.cancelable;
    drop(e);
    undefined(ctx)
}

pub(crate) fn stop_propagation<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    event(this)?.borrow_mut().stopped = true;
    undefined(ctx)
}

pub(crate) fn stop_immediate<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let ev = event(this)?;
    let mut e = ev.borrow_mut();
    e.stopped = true;
    e.immediate = true;
    drop(e);
    undefined(ctx)
}

// ---- targets and listeners ----

/// Where an event is delivered: the wrapper that holds the listeners and the value listeners
/// see as `this` and `currentTarget` (the global object for the window).
pub(crate) struct Target<'js> {
    pub(crate) holder: Wrapper<'js>,
    pub(crate) this: Value<'js>,
}

/// The target `this` stands for: a node's wrapper, or the window for anything else (the
/// global object, or `undefined` in a bare call).
fn target_of<'js>(ctx: &Ctx<'js>, s: &Shared, this: &Value<'js>) -> Result<Target<'js>> {
    match Wrapper::from_value(this) {
        Ok(w) => Ok(Target {
            holder: w,
            this: this.clone(),
        }),
        Err(_) => Ok(Target {
            holder: bind::window(ctx, s)?,
            this: ctx.globals().into_value(),
        }),
    }
}

/// A wrapper's JS data, made on first use.
pub(crate) fn data<'js>(ctx: &Ctx<'js>, w: &Wrapper<'js>) -> Result<Object<'js>> {
    if let Some(d) = w.borrow().data.clone() {
        return Ok(d);
    }
    let d = Object::new(ctx.clone())?;
    d.set_prototype(None)?;
    w.borrow_mut().data = Some(d.clone());
    Ok(d)
}

/// The listener list of a target, if it has one.
fn listeners<'js>(w: &Wrapper<'js>) -> Result<Option<Array<'js>>> {
    let d = w.borrow().data.clone();
    match d {
        Some(d) => Ok(d.get::<_, Value>("l")?.into_array()),
        None => Ok(None),
    }
}

/// `capture` and `once` from `addEventListener`'s third argument.
fn options(v: &Value) -> Result<(bool, bool)> {
    match v.as_object() {
        Some(o) => Ok((
            truthy(&o.get::<_, Value>("capture")?),
            truthy(&o.get::<_, Value>("once")?),
        )),
        None => Ok((truthy(v), false)),
    }
}

pub(crate) fn add_listener<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let kind = args.string(0)?;
    let f = args.get(1);
    if f.is_null() || f.is_undefined() {
        return undefined(ctx);
    }
    if !f.is_object() {
        return Err(Exception::throw_type(ctx, "not a listener"));
    }
    let (capture, once) = options(&args.get(2))?;
    let t = target_of(ctx, &s, this)?;
    let d = data(ctx, &t.holder)?;
    let list = match d.get::<_, Value>("l")?.into_array() {
        Some(l) => l,
        None => {
            let l = Array::new(ctx.clone())?;
            d.set("l", l.clone())?;
            l
        }
    };
    if find(&list, &kind, &f, capture)?.is_some() {
        return undefined(ctx);
    }
    let e = Array::new(ctx.clone())?;
    e.set(0, string(ctx, &kind)?)?;
    e.set(1, f)?;
    e.set(2, capture)?;
    e.set(3, once)?;
    e.set(4, false)?;
    list.set(list.len(), e)?;
    undefined(ctx)
}

/// The index of a live entry for `(kind, f, capture)`.
fn find<'js>(
    list: &Array<'js>,
    kind: &str,
    f: &Value<'js>,
    capture: bool,
) -> Result<Option<usize>> {
    for i in 0..list.len() {
        let e: Array = list.get(i)?;
        if e.get::<String>(0)? == kind
            && e.get::<Value>(1)? == *f
            && e.get::<bool>(2)? == capture
            && !e.get::<bool>(4)?
        {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

/// Marks entry `i` removed (a dispatch in progress skips it) and takes it out of the list.
fn unlist<'js>(ctx: &Ctx<'js>, w: &Wrapper<'js>, list: &Array<'js>, i: usize) -> Result<()> {
    let e: Array = list.get(i)?;
    e.set(4, true)?;
    let rest = Array::new(ctx.clone())?;
    let mut n = 0;
    for j in (0..list.len()).filter(|&j| j != i) {
        rest.set(n, list.get::<Value>(j)?)?;
        n += 1;
    }
    data(ctx, w)?.set("l", rest)?;
    Ok(())
}

pub(crate) fn remove_listener<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let kind = args.string(0)?;
    let f = args.get(1);
    let (capture, _) = options(&args.get(2))?;
    let t = target_of(ctx, &s, this)?;
    if let Some(list) = listeners(&t.holder)?
        && let Some(i) = find(&list, &kind, &f, capture)?
    {
        unlist(ctx, &t.holder, &list, i)?;
    }
    undefined(ctx)
}

pub(crate) fn dispatch_event<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let v = args.get(0);
    let ev = Event::from_value(&v).map_err(|_| Exception::throw_type(ctx, "not an Event"))?;
    let kind = ev.borrow().kind.clone();
    let chain = match bind::node_of(this) {
        Ok(Some(n)) => {
            let path = cx(ctx, &s, |cx| {
                let mut path = vec![n];
                let mut at = n;
                while let Some(p) = cx.dom.parent(at) {
                    path.push(p);
                    at = p;
                }
                path.reverse();
                path
            })?;
            targets(ctx, &s, &path, &kind)?
        }
        _ => vec![target_of(ctx, &s, this)?],
    };
    {
        let mut e = ev.borrow_mut();
        e.prevented = false;
        e.stopped = false;
        e.immediate = false;
        e.trusted = false;
    }
    let prevented = dispatch(ctx, &s, &ev, &chain)?;
    Ok(Value::new_bool(ctx.clone(), !prevented))
}

/// The targets along `path` (root first, the target last): the window and the document when
/// the path is in the document, then the nodes that have listeners (a wrapper) or an inline
/// handler for `kind`. The target itself always gets its wrapper.
fn targets<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    path: &[NodeHandle],
    kind: &str,
) -> Result<Vec<Target<'js>>> {
    let attr = format!("on{kind}");
    let (nodes, connected) = cx(ctx, s, |cx| {
        let d = &*cx.dom;
        let doc = d.document();
        let connected = path.first().is_some_and(|&n| n == doc || d.is_connected(n));
        let mut nodes: Vec<(NodeHandle, bool)> = Vec::with_capacity(path.len() + 1);
        if connected && path.first() != Some(&doc) {
            nodes.push((doc, false));
        }
        nodes.extend(path.iter().map(|&n| (n, d.attr(n, &attr).is_some())));
        (nodes, connected)
    })?;
    let mut out = Vec::with_capacity(nodes.len() + 1);
    if connected || path.is_empty() {
        out.push(Target {
            holder: bind::window(ctx, s)?,
            this: ctx.globals().into_value(),
        });
    }
    let last = nodes.len().saturating_sub(1);
    for (i, (n, inline)) in nodes.into_iter().enumerate() {
        let w = match i == last || inline {
            true => node::wrap(ctx, s, n)?,
            false => node::known(ctx, s, n),
        };
        if let Some(w) = w {
            out.push(Target {
                this: w.clone().into_value(),
                holder: w,
            });
        }
    }
    Ok(out)
}

/// The event name and interface of a core event.
fn core_event(kind: EventKind) -> Option<(&'static str, If, bool)> {
    Some(match kind {
        EventKind::PointerDown => ("pointerdown", If::PointerEvent, true),
        EventKind::PointerUp => ("pointerup", If::PointerEvent, true),
        EventKind::PointerCancel => ("pointercancel", If::PointerEvent, true),
        EventKind::Click => ("click", If::MouseEvent, true),
        EventKind::KeyDown => ("keydown", If::KeyboardEvent, true),
        EventKind::Input => ("input", If::InputEvent, true),
        EventKind::Focus => ("focus", If::FocusEvent, false),
        EventKind::Blur => ("blur", If::FocusEvent, false),
        EventKind::Submit => ("submit", If::SubmitEvent, true),
        EventKind::Change => ("change", If::Event, true),
        EventKind::Load => ("load", If::Event, false),
        _ => return None,
    })
}

/// Dispatches an event from the core along `path` (root first); `load` goes to the window
/// only. Returns whether it was prevented.
pub(crate) fn from_core(
    ctx: &Ctx,
    s: &Rc<Shared>,
    e: &DomEvent,
    path: &[NodeHandle],
) -> Result<bool> {
    let Some((kind, iface, bubbles)) = core_event(e.kind) else {
        return Ok(false);
    };
    let path = if e.kind == EventKind::Load {
        &[][..]
    } else {
        path
    };
    let proto = node::proto(ctx, s, iface)?;
    let ev = make(s, proto, kind, bubbles, e.cancelable, true)?;
    if let Some(p) = e.point {
        ev.set("clientX", p.x)?;
        ev.set("clientY", p.y)?;
        ev.set("button", 0)?;
    }
    if let Some(key) = &e.key {
        ev.set("key", string(ctx, key)?)?;
    }
    let chain = targets(ctx, s, path, kind)?;
    dispatch(ctx, s, &ev, &chain)
}

/// Fires a plain event (`DOMContentLoaded`) along `path`.
pub(crate) fn fire(
    ctx: &Ctx,
    s: &Rc<Shared>,
    kind: &str,
    path: &[NodeHandle],
    bubbles: bool,
) -> Result<bool> {
    let proto = node::proto(ctx, s, If::Event)?;
    let ev = make(s, proto, kind, bubbles, false, true)?;
    let chain = targets(ctx, s, path, kind)?;
    dispatch(ctx, s, &ev, &chain)
}

/// Delivers `ev` along `chain` (outermost first, the target last): capture, target, then
/// bubble when the event bubbles. Returns whether it was prevented.
pub(crate) fn dispatch<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    ev: &Event<'js>,
    chain: &[Target<'js>],
) -> Result<bool> {
    let Some(target) = chain.last() else {
        return Ok(false);
    };
    ev.borrow_mut().target = Some(target.this.clone());
    let n = chain.len();
    let mut go = true;
    for (i, t) in chain.iter().enumerate() {
        go = invoke(ctx, s, ev, t, if i + 1 == n { 2 } else { 1 })?;
        if !go || ev.borrow().stopped {
            break;
        }
    }
    if go && ev.borrow().bubbles && !ev.borrow().stopped {
        for t in chain[..n - 1].iter().rev() {
            if !invoke(ctx, s, ev, t, 3)? || ev.borrow().stopped {
                break;
            }
        }
    }
    let mut e = ev.borrow_mut();
    e.current = None;
    e.phase = 0;
    Ok(e.prevented)
}

/// Runs `t`'s handler and listeners for `phase` (1 capture, 2 target, 3 bubble). Returns false
/// when the entry is out of time.
fn invoke<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    ev: &Event<'js>,
    t: &Target<'js>,
    phase: u8,
) -> Result<bool> {
    let kind = ev.borrow().kind.clone();
    let entries: Vec<Array> = match listeners(&t.holder)? {
        Some(list) => {
            let mut v = Vec::new();
            for i in 0..list.len() {
                let e: Array = list.get(i)?;
                let capture = e.get::<bool>(2)?;
                if e.get::<String>(0)? == kind && (phase == 2 || capture == (phase == 1)) {
                    v.push(e);
                }
            }
            v
        }
        None => Vec::new(),
    };
    let handler = match phase {
        1 => None,
        _ => handler_fn(ctx, s, t, &kind)?,
    };
    if entries.is_empty() && handler.is_none() {
        return Ok(true);
    }
    {
        let mut e = ev.borrow_mut();
        e.current = Some(t.this.clone());
        e.phase = phase;
    }
    let arg = [ev.clone().into_value()];
    if let Some(h) = handler {
        match table::call_fn(ctx, &h, &t.this, &arg) {
            Ok(r) if r.as_bool() == Some(false) => {
                let mut e = ev.borrow_mut();
                e.prevented |= e.cancelable;
            }
            Ok(_) => {}
            Err(_) => {
                super::report(ctx, s);
                if s.past_deadline() {
                    return Ok(false);
                }
            }
        }
    }
    for e in entries {
        if ev.borrow().immediate {
            break;
        }
        if e.get::<bool>(4)? {
            continue;
        }
        let f: Value = e.get(1)?;
        if e.get::<bool>(3)?
            && let Some(list) = listeners(&t.holder)?
            && let Some(i) = find(&list, &kind, &f, e.get::<bool>(2)?)?
        {
            unlist(ctx, &t.holder, &list, i)?;
        }
        let r = match f.is_function() {
            true => table::call_fn(ctx, &f, &t.this, &arg),
            false => match f.as_object().map(|o| o.get::<_, Value>("handleEvent")) {
                Some(Ok(h)) if h.is_function() => table::call_fn(ctx, &h, &f, &arg),
                _ => Ok(Value::new_undefined(ctx.clone())),
            },
        };
        if r.is_err() {
            super::report(ctx, s);
            if s.past_deadline() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

// ---- handler properties and inline handlers ----

/// The handler of `t` for `kind`: the property if one was set, else the compiled `on<kind>`
/// attribute (the body's `onload` for the window's `load`).
fn handler_fn<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    t: &Target<'js>,
    kind: &str,
) -> Result<Option<Value<'js>>> {
    let key = format!("on{kind}");
    let d = t.holder.borrow().data.clone();
    if let Some(d) = &d
        && d.contains_key(key.as_str())?
    {
        let f: Value = d.get(key.as_str())?;
        return Ok(f.is_object().then_some(f));
    }
    let node = t.holder.borrow().node;
    let src = cx(ctx, s, |cx| {
        let d = &*cx.dom;
        match node {
            Some(n) => d.attr(n, &key),
            None if kind == "load" => d.body().and_then(|b| d.attr(b, &key)),
            None => None,
        }
    })?;
    let Some(src) = src else {
        return Ok(None);
    };
    inline(ctx, s, &t.holder, kind, &src)
}

/// An inline handler compiled with its scope, `function (event) { with (document)
/// with (this.form || {}) with (this) { ... } }`, cached on the wrapper until the attribute
/// changes. A syntax error is logged and leaves no handler.
fn inline<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    w: &Wrapper<'js>,
    kind: &str,
    src: &str,
) -> Result<Option<Value<'js>>> {
    let d = data(ctx, w)?;
    let key = format!("@{kind}");
    if let Some(c) = d.get::<_, Value>(key.as_str())?.into_array()
        && c.get::<String>(0)? == src
    {
        return Ok(Some(c.get(1)?));
    }
    let Some(ctor) = bind::kept(ctx, s, Keep::Function)? else {
        return Ok(None);
    };
    let body = format!("with(document)with(this.form||{{}})with(this){{\n{src}\n}}");
    let args = [string(ctx, "event")?, string(ctx, &body)?];
    let undefined = Value::new_undefined(ctx.clone());
    let f = match table::call_fn(ctx, &ctor, &undefined, &args) {
        Ok(f) => f,
        Err(_) => {
            super::report(ctx, s);
            return Ok(None);
        }
    };
    let c = Array::new(ctx.clone())?;
    c.set(0, string(ctx, src)?)?;
    c.set(1, f.clone())?;
    d.set(key.as_str(), c)?;
    Ok(Some(f))
}

/// `el.onclick` and the like.
pub(crate) fn handler<'js>(ctx: &Ctx<'js>, this: &Value<'js>, kind: &str) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let t = target_of(ctx, &s, this)?;
    Ok(handler_fn(ctx, &s, &t, kind)?.unwrap_or_else(|| Value::new_null(ctx.clone())))
}

/// `el.onclick = f`: a function or object is the handler, anything else clears it (the
/// attribute's handler too).
pub(crate) fn set_handler<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    kind: &str,
    v: Value<'js>,
) -> Result<()> {
    let s = shared(ctx)?;
    let t = target_of(ctx, &s, this)?;
    let v = match v.is_object() {
        true => v,
        false => Value::new_null(ctx.clone()),
    };
    data(ctx, &t.holder)?.set(format!("on{kind}").as_str(), v)
}
