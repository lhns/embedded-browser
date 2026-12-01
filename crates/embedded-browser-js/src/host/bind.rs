//! The glue between QuickJS and the core's `Dom` facade: globals, timers, console, and the
//! few DOM members chunk 3's size probe needs (docs/js/j2-design.md, section 8): `innerHTML`
//! get and set, `querySelector`, `addEventListener` with a dispatched event, and some
//! getters. The rest of the DOM is chunk 4 (`js-j2-dom-bindings`), which replaces the strong
//! identity map here with the weak one and its tree anchors (section 3).
//!
//! Wrappers are instances of one class (`Node`) whose prototype is picked by node kind; the
//! class holds the node's handle and its listeners, which it reports to QuickJS's cycle
//! collector. Bindings are plain functions that find the host's state in the runtime's
//! userdata.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use embedded_browser::{DomError, HostCx, LogLevel, NodeHandle, NodeKind};
use rquickjs::class::{JsClass, Trace, Tracer, Writable};
use rquickjs::function::{Args, Opt, Rest, This};
use rquickjs::object::Accessor;
use rquickjs::prelude::Coerced;
use rquickjs::{
    Array, Class, Constructor, Ctx, Exception, Function, JsLifetime, Object, Persistent, Result,
    Value,
};

use super::Shared;

type Wrapper<'js> = Class<'js, NodeObj<'js>>;
type Event<'js> = Class<'js, EventObj<'js>>;

/// The bindings' state outside the JS heap. Everything here roots JS values, so `clear`
/// runs before the context is freed.
#[derive(Default)]
pub(crate) struct DomState {
    /// Handle to wrapper. Strong for now: a wrapper lives as long as the page (chunk 4 makes
    /// this weak, with tree anchors).
    nodes: HashMap<NodeHandle, Persistent<Wrapper<'static>>>,
    element_proto: Option<Persistent<Object<'static>>>,
    document_proto: Option<Persistent<Object<'static>>>,
    /// The window's listeners.
    window: Option<Persistent<Wrapper<'static>>>,
}

impl DomState {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// A node's wrapper, or (with no node) the window's event target.
pub(crate) struct NodeObj<'js> {
    node: Option<NodeHandle>,
    listeners: Vec<(String, Function<'js>)>,
}

// SAFETY: the only lifetime is 'js, and it is replaced as a whole.
unsafe impl<'js> JsLifetime<'js> for NodeObj<'js> {
    type Changed<'to> = NodeObj<'to>;
}

impl<'js> Trace<'js> for NodeObj<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for (_, f) in &self.listeners {
            f.as_value().trace(tracer);
        }
    }
}

impl<'js> JsClass<'js> for NodeObj<'js> {
    const NAME: &'static str = "Node";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// An event in flight.
pub(crate) struct EventObj<'js> {
    kind: String,
    target: Option<Value<'js>>,
    current: Option<Value<'js>>,
    cancelable: bool,
    prevented: bool,
    stopped: bool,
}

// SAFETY: as for NodeObj.
unsafe impl<'js> JsLifetime<'js> for EventObj<'js> {
    type Changed<'to> = EventObj<'to>;
}

impl<'js> Trace<'js> for EventObj<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for v in [&self.target, &self.current].into_iter().flatten() {
            v.trace(tracer);
        }
    }
}

impl<'js> JsClass<'js> for EventObj<'js> {
    const NAME: &'static str = "Event";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// The host's state in the runtime, for the bindings.
struct HostData(Rc<Shared>);

// SAFETY: no JS lifetime inside.
unsafe impl<'js> JsLifetime<'js> for HostData {
    type Changed<'to> = HostData;
}

/// The host's state, from inside a binding.
fn shared(ctx: &Ctx) -> Result<Rc<Shared>> {
    ctx.userdata::<HostData>()
        .map(|d| d.0.clone())
        .ok_or_else(|| Exception::throw_internal(ctx, "no host"))
}

/// `f` with the core's context; a JS error outside an entry (which cannot happen while the
/// host only runs JS inside entries).
fn cx<R>(ctx: &Ctx, s: &Shared, f: impl FnOnce(&mut HostCx) -> R) -> Result<R> {
    s.with_cx(f)
        .ok_or_else(|| Exception::throw_internal(ctx, "no document"))
}

/// `f` with the core's context, from inside a binding.
fn dom<R>(ctx: &Ctx, f: impl FnOnce(&mut HostCx) -> R) -> Result<R> {
    cx(ctx, &*shared(ctx)?, f)
}

/// The JS exception for a facade error.
fn dom_error(ctx: &Ctx, e: DomError) -> rquickjs::Error {
    let text = e.to_string();
    match e {
        DomError::HeapExhausted => Exception::throw_range(ctx, &text),
        DomError::Syntax(_) => Exception::throw_dom(ctx, "SyntaxError", &text),
        DomError::Hierarchy => Exception::throw_dom(ctx, "HierarchyRequestError", &text),
        DomError::NotFound => Exception::throw_dom(ctx, "NotFoundError", &text),
        _ => Exception::throw_message(ctx, &text),
    }
}

fn node(this: &Wrapper) -> Option<NodeHandle> {
    this.borrow().node
}

/// The wrapper of `node`, made on first use; `null` for a handle that no longer resolves.
fn wrap<'js>(ctx: &Ctx<'js>, s: &Shared, node: Option<NodeHandle>) -> Result<Value<'js>> {
    let Some(node) = node else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let known = s.dom.borrow().nodes.get(&node).cloned();
    if let Some(w) = known {
        return Ok(w.restore(ctx)?.into_value());
    }
    let Some(kind) = cx(ctx, s, |cx| cx.dom.kind(node))? else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let proto = match kind {
        NodeKind::Element => s.dom.borrow().element_proto.clone(),
        NodeKind::Document => s.dom.borrow().document_proto.clone(),
        _ => None,
    };
    let proto = match proto {
        Some(p) => p.restore(ctx)?,
        None => Class::<NodeObj>::prototype(ctx)?
            .ok_or_else(|| Exception::throw_internal(ctx, "no Node prototype"))?,
    };
    let obj = NodeObj {
        node: Some(node),
        listeners: Vec::new(),
    };
    let w = Class::instance_proto(obj, proto)?;
    s.dom
        .borrow_mut()
        .nodes
        .insert(node, Persistent::save(ctx, w.clone()));
    Ok(w.into_value())
}

/// The wrapper of `node` only if JS has seen the node (no listeners otherwise).
fn existing<'js>(ctx: &Ctx<'js>, s: &Shared, node: NodeHandle) -> Result<Option<Wrapper<'js>>> {
    let w = s.dom.borrow().nodes.get(&node).cloned();
    w.map(|w| w.restore(ctx)).transpose()
}

fn window<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<Wrapper<'js>> {
    let w = s.dom.borrow().window.clone();
    w.ok_or_else(|| Exception::throw_internal(ctx, "no window"))?
        .restore(ctx)
}

/// Defines the globals: `window`, `document`, timers, `console` and the probe's members.
pub(crate) fn install(ctx: &Ctx, shared: &Rc<Shared>) -> Result<()> {
    if ctx.store_userdata(HostData(shared.clone())).is_err() {
        return Err(Exception::throw_internal(ctx, "host data"));
    }
    let g = ctx.globals();
    g.set("window", g.clone())?;
    g.set("self", g.clone())?;

    // ---- Node, Element, Document ----
    let node_proto = Class::<NodeObj>::prototype(ctx)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Node prototype"))?;
    node_proto.prop("nodeType", Accessor::new_get(node_type))?;
    node_proto.prop("parentNode", Accessor::new_get(parent_node))?;
    node_proto.prop("textContent", Accessor::new_get(text_content))?;
    node_proto.set("querySelector", Function::new(ctx.clone(), query_selector)?)?;
    node_proto.set(
        "addEventListener",
        Function::new(ctx.clone(), add_listener)?,
    )?;

    let element_proto = Object::new(ctx.clone())?;
    element_proto.set_prototype(Some(&node_proto))?;
    element_proto.prop("tagName", Accessor::new_get(tag_name))?;
    element_proto.prop("id", Accessor::new_get(element_id))?;
    element_proto.prop("innerHTML", Accessor::new(inner_html, set_inner_html))?;

    let document_proto = Object::new(ctx.clone())?;
    document_proto.set_prototype(Some(&node_proto))?;
    document_proto.prop("body", Accessor::new_get(body))?;

    g.prop("document", Accessor::new_get(document))?;
    let win = Class::instance(
        ctx.clone(),
        NodeObj {
            node: None,
            listeners: Vec::new(),
        },
    )?;
    g.set(
        "addEventListener",
        Function::new(ctx.clone(), window_add_listener)?,
    )?;
    {
        let mut dom = shared.dom.borrow_mut();
        dom.element_proto = Some(Persistent::save(ctx, element_proto));
        dom.document_proto = Some(Persistent::save(ctx, document_proto));
        dom.window = Some(Persistent::save(ctx, win));
    }

    // ---- Event ----
    let event_proto = Class::<EventObj>::prototype(ctx)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Event prototype"))?;
    event_proto.prop("type", Accessor::new_get(event_type))?;
    event_proto.prop("target", Accessor::new_get(event_target))?;
    event_proto.prop("currentTarget", Accessor::new_get(event_current))?;
    event_proto.prop("defaultPrevented", Accessor::new_get(event_prevented))?;
    event_proto.set(
        "preventDefault",
        Function::new(ctx.clone(), prevent_default)?,
    )?;
    event_proto.set(
        "stopPropagation",
        Function::new(ctx.clone(), stop_propagation)?,
    )?;

    // ---- timers ----
    g.set("setTimeout", Function::new(ctx.clone(), set_timeout)?)?;
    g.set("setInterval", Function::new(ctx.clone(), set_interval)?)?;
    g.set("clearTimeout", Function::new(ctx.clone(), clear_timer)?)?;
    g.set("clearInterval", Function::new(ctx.clone(), clear_timer)?)?;

    // ---- console ----
    let console = Object::new(ctx.clone())?;
    console.set("log", Function::new(ctx.clone(), console_info)?)?;
    console.set("info", Function::new(ctx.clone(), console_info)?)?;
    console.set("debug", Function::new(ctx.clone(), console_debug)?)?;
    console.set("warn", Function::new(ctx.clone(), console_warn)?)?;
    console.set("error", Function::new(ctx.clone(), console_error)?)?;
    g.set("console", console)?;
    Ok(())
}

// ---- Node ----

fn node_type<'js>(ctx: Ctx<'js>, this: This<Wrapper<'js>>) -> Result<u8> {
    let kind = match node(&this.0) {
        Some(n) => dom(&ctx, |cx| cx.dom.kind(n))?,
        None => None,
    };
    Ok(match kind {
        Some(NodeKind::Element) => 1,
        Some(NodeKind::Text) => 3,
        Some(NodeKind::Comment) => 8,
        Some(NodeKind::Document) => 9,
        Some(NodeKind::Fragment) => 11,
        _ => 0,
    })
}

fn parent_node<'js>(ctx: Ctx<'js>, this: This<Wrapper<'js>>) -> Result<Value<'js>> {
    let s = shared(&ctx)?;
    let parent = match node(&this.0) {
        Some(n) => cx(&ctx, &s, |cx| cx.dom.parent(n))?,
        None => None,
    };
    wrap(&ctx, &s, parent)
}

fn text_content<'js>(ctx: Ctx<'js>, this: This<Wrapper<'js>>) -> Result<String> {
    match node(&this.0) {
        Some(n) => dom(&ctx, |cx| cx.dom.text(n)),
        None => Ok(String::new()),
    }
}

fn query_selector<'js>(
    ctx: Ctx<'js>,
    this: This<Wrapper<'js>>,
    selector: Coerced<String>,
) -> Result<Value<'js>> {
    let s = shared(&ctx)?;
    let found = match node(&this.0) {
        Some(n) => cx(&ctx, &s, |cx| cx.dom.query_selector(n, &selector.0))?
            .map_err(|e| dom_error(&ctx, e))?,
        None => None,
    };
    wrap(&ctx, &s, found)
}

fn add_listener<'js>(
    this: This<Wrapper<'js>>,
    kind: Coerced<String>,
    f: Opt<Function<'js>>,
) -> Result<()> {
    let Some(f) = f.0 else { return Ok(()) };
    let mut obj = this.0.borrow_mut();
    if !obj.listeners.iter().any(|(k, g)| *k == kind.0 && *g == f) {
        obj.listeners.push((kind.0, f));
    }
    Ok(())
}

fn window_add_listener<'js>(
    ctx: Ctx<'js>,
    kind: Coerced<String>,
    f: Opt<Function<'js>>,
) -> Result<()> {
    let w = window(&ctx, &*shared(&ctx)?)?;
    add_listener(This(w), kind, f)
}

// ---- Element ----

fn tag_name<'js>(ctx: Ctx<'js>, this: This<Wrapper<'js>>) -> Result<String> {
    let tag = match node(&this.0) {
        Some(n) => dom(&ctx, |cx| cx.dom.tag(n))?,
        None => None,
    };
    Ok(tag.unwrap_or_default().to_ascii_uppercase())
}

fn element_id<'js>(ctx: Ctx<'js>, this: This<Wrapper<'js>>) -> Result<String> {
    let id = match node(&this.0) {
        Some(n) => dom(&ctx, |cx| cx.dom.attr(n, "id"))?,
        None => None,
    };
    Ok(id.unwrap_or_default())
}

fn inner_html<'js>(ctx: Ctx<'js>, this: This<Wrapper<'js>>) -> Result<String> {
    match node(&this.0) {
        Some(n) => dom(&ctx, |cx| cx.dom.inner_html(n)),
        None => Ok(String::new()),
    }
}

fn set_inner_html<'js>(
    ctx: Ctx<'js>,
    this: This<Wrapper<'js>>,
    html: Coerced<String>,
) -> Result<()> {
    if let Some(n) = node(&this.0) {
        dom(&ctx, |cx| cx.dom.set_inner_html(n, &html.0))?.map_err(|e| dom_error(&ctx, e))?;
    }
    Ok(())
}

// ---- Document ----

fn body<'js>(ctx: Ctx<'js>, _this: This<Value<'js>>) -> Result<Value<'js>> {
    let s = shared(&ctx)?;
    let body = cx(&ctx, &s, |cx| cx.dom.body())?;
    wrap(&ctx, &s, body)
}

fn document(ctx: Ctx<'_>) -> Result<Value<'_>> {
    let s = shared(&ctx)?;
    let doc = cx(&ctx, &s, |cx| cx.dom.document())?;
    wrap(&ctx, &s, Some(doc))
}

// ---- Event ----

fn event_type<'js>(this: This<Event<'js>>) -> String {
    this.0.borrow().kind.clone()
}

fn event_target<'js>(ctx: Ctx<'js>, this: This<Event<'js>>) -> Value<'js> {
    let t = this.0.borrow().target.clone();
    t.unwrap_or_else(|| Value::new_null(ctx))
}

fn event_current<'js>(ctx: Ctx<'js>, this: This<Event<'js>>) -> Value<'js> {
    let t = this.0.borrow().current.clone();
    t.unwrap_or_else(|| Value::new_null(ctx))
}

fn event_prevented<'js>(this: This<Event<'js>>) -> bool {
    this.0.borrow().prevented
}

fn prevent_default<'js>(this: This<Event<'js>>) {
    let mut e = this.0.borrow_mut();
    e.prevented |= e.cancelable;
}

fn stop_propagation<'js>(this: This<Event<'js>>) {
    this.0.borrow_mut().stopped = true;
}

// ---- timers ----

fn set_timeout<'js>(
    ctx: Ctx<'js>,
    callback: Value<'js>,
    delay: Opt<Coerced<f64>>,
    args: Rest<Value<'js>>,
) -> Result<u32> {
    add_timer(&ctx, callback, delay, args, false)
}

fn set_interval<'js>(
    ctx: Ctx<'js>,
    callback: Value<'js>,
    delay: Opt<Coerced<f64>>,
    args: Rest<Value<'js>>,
) -> Result<u32> {
    add_timer(&ctx, callback, delay, args, true)
}

fn clear_timer(ctx: Ctx<'_>, id: Opt<Coerced<f64>>) -> Result<()> {
    if let Some(id) = id.0 {
        shared(&ctx)?.timers.borrow_mut().clear(id.0 as u32);
    }
    Ok(())
}

fn add_timer<'js>(
    ctx: &Ctx<'js>,
    callback: Value<'js>,
    delay: Opt<Coerced<f64>>,
    args: Rest<Value<'js>>,
    repeat: bool,
) -> Result<u32> {
    let s = shared(ctx)?;
    let Some(f) = callback.as_function() else {
        s.log(
            LogLevel::Warn,
            "js: a timer with a string instead of a function is not supported".into(),
        );
        return Ok(0);
    };
    let entry = Array::new(ctx.clone())?;
    entry.set(0, f.clone())?;
    for (i, a) in args.0.into_iter().enumerate() {
        entry.set(i + 1, a)?;
    }
    let delay = delay.0.map_or(0.0, |d| d.0);
    let id = s.timers.borrow_mut().add(
        s.now.get(),
        delay,
        repeat,
        s.nesting.get(),
        Persistent::save(ctx, entry),
    );
    Ok(id.unwrap_or_else(|| {
        s.log(
            LogLevel::Warn,
            format!("js: timer refused: {} already", super::timers::MAX_TIMERS),
        );
        0
    }))
}

/// Runs a timer's `[callback, ...arguments]` with the window as `this`.
pub(crate) fn call_timer(ctx: &Ctx, entry: Persistent<Array<'static>>) -> Result<()> {
    let entry = entry.restore(ctx)?;
    let f: Function = entry.get(0)?;
    let mut args = Args::new(ctx.clone(), entry.len().saturating_sub(1));
    args.this(ctx.globals())?;
    for i in 1..entry.len() {
        args.push_arg(entry.get::<Value>(i)?)?;
    }
    f.call_arg::<Value>(args).map(drop)
}

// ---- console ----

fn console(ctx: &Ctx, level: LogLevel, args: Rest<Value>) -> Result<()> {
    let text: Vec<String> = args.0.iter().map(to_text).collect();
    shared(ctx)?.log(level, text.join(" "));
    Ok(())
}

fn console_info<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>) -> Result<()> {
    console(&ctx, LogLevel::Info, args)
}

fn console_debug<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>) -> Result<()> {
    console(&ctx, LogLevel::Debug, args)
}

fn console_warn<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>) -> Result<()> {
    console(&ctx, LogLevel::Warn, args)
}

fn console_error<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>) -> Result<()> {
    console(&ctx, LogLevel::Error, args)
}

/// A console argument as text.
fn to_text(v: &Value) -> String {
    if let Some(s) = v.as_string() {
        return s.to_string().unwrap_or_default();
    }
    match v.get::<Coerced<String>>() {
        Ok(s) => s.0,
        Err(_) => format!("[{}]", v.type_name()),
    }
}

// ---- events ----

/// Fires `kind` along `path` (root first; the last node is the target), then at the window
/// if it bubbles (or when the path is empty). Target and bubble phases only for now.
/// Returns whether a listener prevented the default action.
pub(crate) fn fire(
    ctx: &Ctx,
    s: &Rc<Shared>,
    kind: &str,
    path: &[NodeHandle],
    bubbles: bool,
    cancelable: bool,
) -> Result<bool> {
    let target = match path.last() {
        Some(&t) => wrap(ctx, s, Some(t))?,
        None => window(ctx, s)?.into_value(),
    };
    let ev = Class::instance(
        ctx.clone(),
        EventObj {
            kind: kind.to_owned(),
            target: Some(target),
            current: None,
            cancelable,
            prevented: false,
            stopped: false,
        },
    )?;
    let mut order: Vec<Wrapper> = Vec::new();
    for (i, &n) in path.iter().rev().enumerate() {
        if i > 0 && !bubbles {
            break;
        }
        order.extend(existing(ctx, s, n)?);
    }
    if bubbles || path.is_empty() {
        order.push(window(ctx, s)?);
    }
    for at in order {
        let listeners: Vec<Function> = at
            .borrow()
            .listeners
            .iter()
            .filter(|(k, _)| k == kind)
            .map(|(_, f)| f.clone())
            .collect();
        if listeners.is_empty() {
            continue;
        }
        ev.borrow_mut().current = Some(at.clone().into_value());
        for f in listeners {
            if f.call::<_, Value>((This(at.clone()), ev.clone())).is_err() {
                super::report(ctx, s);
                if s.past_deadline() {
                    return Ok(ev.borrow().prevented);
                }
            }
        }
        if ev.borrow().stopped {
            break;
        }
    }
    let mut e = ev.borrow_mut();
    e.current = None;
    Ok(e.prevented)
}

impl Shared {
    /// Whether the current entry's time is up (everything further would be interrupted).
    pub(crate) fn past_deadline(&self) -> bool {
        self.deadline.get().is_some_and(|d| Instant::now() > d)
    }
}
