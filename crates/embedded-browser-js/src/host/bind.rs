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

use std::any::Any;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use embedded_browser::{DomError, HostCx, LogLevel, NodeHandle, NodeKind};
use rquickjs::class::{JsClass, Trace, Tracer, Writable};
use rquickjs::function::{Args, This};
use rquickjs::prelude::Coerced;
use rquickjs::{
    Array, Class, Constructor, Ctx, Exception, Function, JsLifetime, Object, Persistent, Result,
    Value,
};

use super::Shared;
use super::table::{Argv, Member, Members, Table, string, to_string};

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

/// Where a member is defined. Each object's rows are contiguous in [`Bind::MEMBERS`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum On {
    Global,
    Console,
    Node,
    Element,
    Document,
    Event,
}

/// The bound members (docs/js/j2-design.md, section 12: the binding pattern).
pub(crate) struct Bind;

impl Members for Bind {
    type On = On;
    const MEMBERS: &'static [Member<On>] = &[
        // ---- window ----
        Member::get(On::Global, c"document", document),
        Member::call(On::Global, c"addEventListener", 2, window_add_listener),
        Member::call(On::Global, c"setTimeout", 1, set_timeout),
        Member::call(On::Global, c"setInterval", 1, set_interval),
        Member::call(On::Global, c"clearTimeout", 0, clear_timer),
        Member::call(On::Global, c"clearInterval", 0, clear_timer),
        // ---- console ----
        Member::call(On::Console, c"log", 0, console_info),
        Member::call(On::Console, c"info", 0, console_info),
        Member::call(On::Console, c"debug", 0, console_debug),
        Member::call(On::Console, c"warn", 0, console_warn),
        Member::call(On::Console, c"error", 0, console_error),
        // ---- Node ----
        Member::get(On::Node, c"nodeType", node_type),
        Member::get(On::Node, c"parentNode", parent_node),
        Member::get(On::Node, c"textContent", text_content),
        Member::call(On::Node, c"querySelector", 1, query_selector),
        Member::call(On::Node, c"addEventListener", 2, add_listener),
        // ---- Element ----
        Member::get(On::Element, c"tagName", tag_name),
        Member::reflect(On::Element, c"id", "id"),
        Member::get_set(On::Element, c"innerHTML", inner_html, set_inner_html),
        // ---- Document ----
        Member::get(On::Document, c"body", body),
        // ---- Event ----
        Member::get(On::Event, c"type", event_type),
        Member::get(On::Event, c"target", event_target),
        Member::get(On::Event, c"currentTarget", event_current),
        Member::get(On::Event, c"defaultPrevented", event_prevented),
        Member::call(On::Event, c"preventDefault", 0, prevent_default),
        Member::call(On::Event, c"stopPropagation", 0, stop_propagation),
    ];

    fn reflect_get<'js>(ctx: &Ctx<'js>, this: &Value<'js>, attr: &str) -> Result<Value<'js>> {
        let v = match node_of(this)? {
            Some(n) => dom(ctx, |cx| cx.dom.attr(n, attr))?,
            None => None,
        };
        string(ctx, v.as_deref().unwrap_or(""))
    }

    fn reflect_set<'js>(
        ctx: &Ctx<'js>,
        this: &Value<'js>,
        attr: &str,
        v: Value<'js>,
    ) -> Result<()> {
        let v = to_string(v)?;
        if let Some(n) = node_of(this)? {
            dom(ctx, |cx| cx.dom.set_attr(n, attr, &v))?.map_err(|e| dom_error(ctx, e))?;
        }
        Ok(())
    }

    fn keep_panic(ctx: &Ctx, panic: Box<dyn Any + Send>) {
        if let Ok(s) = shared(ctx) {
            s.panic.set(Some(panic));
        }
    }
}

static TABLE: Table<{ Bind::MEMBERS.len() }> = Table::new::<Bind>();

/// Defines the globals: `window`, `document`, timers, `console` and the probe's members.
pub(crate) fn install(ctx: &Ctx, shared: &Rc<Shared>) -> Result<()> {
    if ctx.store_userdata(HostData(shared.clone())).is_err() {
        return Err(Exception::throw_internal(ctx, "host data"));
    }
    let g = ctx.globals();
    g.set("window", g.clone())?;
    g.set("self", g.clone())?;
    TABLE.install::<Bind>(ctx, &g, |on| on == On::Global)?;

    let console = Object::new(ctx.clone())?;
    TABLE.install::<Bind>(ctx, &console, |on| on == On::Console)?;
    g.set("console", console)?;

    let node_proto = Class::<NodeObj>::prototype(ctx)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Node prototype"))?;
    TABLE.install::<Bind>(ctx, &node_proto, |on| on == On::Node)?;
    let element_proto = Object::new(ctx.clone())?;
    element_proto.set_prototype(Some(&node_proto))?;
    TABLE.install::<Bind>(ctx, &element_proto, |on| on == On::Element)?;
    let document_proto = Object::new(ctx.clone())?;
    document_proto.set_prototype(Some(&node_proto))?;
    TABLE.install::<Bind>(ctx, &document_proto, |on| on == On::Document)?;

    let event_proto = Class::<EventObj>::prototype(ctx)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Event prototype"))?;
    TABLE.install::<Bind>(ctx, &event_proto, |on| on == On::Event)?;

    let win = Class::instance(
        ctx.clone(),
        NodeObj {
            node: None,
            listeners: Vec::new(),
        },
    )?;
    let mut dom = shared.dom.borrow_mut();
    dom.element_proto = Some(Persistent::save(ctx, element_proto));
    dom.document_proto = Some(Persistent::save(ctx, document_proto));
    dom.window = Some(Persistent::save(ctx, win));
    Ok(())
}

/// The node of a wrapper `this`; a TypeError for anything else.
fn node_of(this: &Value) -> Result<Option<NodeHandle>> {
    Ok(Wrapper::from_value(this)?.borrow().node)
}

fn int<'js>(ctx: &Ctx<'js>, n: i32) -> Result<Value<'js>> {
    Ok(Value::new_int(ctx.clone(), n))
}

fn undefined<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    Ok(Value::new_undefined(ctx.clone()))
}

// ---- Node ----

fn node_type<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let kind = match node_of(this)? {
        Some(n) => dom(ctx, |cx| cx.dom.kind(n))?,
        None => None,
    };
    int(
        ctx,
        match kind {
            Some(NodeKind::Element) => 1,
            Some(NodeKind::Text) => 3,
            Some(NodeKind::Comment) => 8,
            Some(NodeKind::Document) => 9,
            Some(NodeKind::Fragment) => 11,
            _ => 0,
        },
    )
}

fn parent_node<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let parent = match node_of(this)? {
        Some(n) => cx(ctx, &s, |cx| cx.dom.parent(n))?,
        None => None,
    };
    wrap(ctx, &s, parent)
}

fn text_content<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let text = match node_of(this)? {
        Some(n) => dom(ctx, |cx| cx.dom.text(n))?,
        None => String::new(),
    };
    string(ctx, &text)
}

fn query_selector<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let selector = args.string(0)?;
    let s = shared(ctx)?;
    let found = match node_of(this)? {
        Some(n) => {
            cx(ctx, &s, |cx| cx.dom.query_selector(n, &selector))?.map_err(|e| dom_error(ctx, e))?
        }
        None => None,
    };
    wrap(ctx, &s, found)
}

/// Adds a listener to a wrapper (or the window's target), once per type and function.
fn listen<'js>(ctx: &Ctx<'js>, target: &Wrapper<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let kind = args.string(0)?;
    if let Some(f) = args.function(1)? {
        let mut obj = target.borrow_mut();
        if !obj.listeners.iter().any(|(k, g)| *k == kind && *g == f) {
            obj.listeners.push((kind, f));
        }
    }
    undefined(ctx)
}

fn add_listener<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    listen(ctx, &Wrapper::from_value(this)?, args)
}

fn window_add_listener<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    listen(ctx, &window(ctx, &*shared(ctx)?)?, args)
}

// ---- Element ----

fn tag_name<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let tag = match node_of(this)? {
        Some(n) => dom(ctx, |cx| cx.dom.tag(n))?,
        None => None,
    };
    string(ctx, &tag.unwrap_or_default().to_ascii_uppercase())
}

fn inner_html<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let html = match node_of(this)? {
        Some(n) => dom(ctx, |cx| cx.dom.inner_html(n))?,
        None => String::new(),
    };
    string(ctx, &html)
}

fn set_inner_html<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let html = to_string(v)?;
    if let Some(n) = node_of(this)? {
        dom(ctx, |cx| cx.dom.set_inner_html(n, &html))?.map_err(|e| dom_error(ctx, e))?;
    }
    Ok(())
}

// ---- Document ----

fn body<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let body = cx(ctx, &s, |cx| cx.dom.body())?;
    wrap(ctx, &s, body)
}

fn document<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let doc = cx(ctx, &s, |cx| cx.dom.document())?;
    wrap(ctx, &s, Some(doc))
}

// ---- Event ----

fn event_type<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, &Event::from_value(this)?.borrow().kind)
}

fn event_target<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let t = Event::from_value(this)?.borrow().target.clone();
    Ok(t.unwrap_or_else(|| Value::new_null(ctx.clone())))
}

fn event_current<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let t = Event::from_value(this)?.borrow().current.clone();
    Ok(t.unwrap_or_else(|| Value::new_null(ctx.clone())))
}

fn event_prevented<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let prevented = Event::from_value(this)?.borrow().prevented;
    Ok(Value::new_bool(ctx.clone(), prevented))
}

fn prevent_default<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let ev = Event::from_value(this)?;
    let mut e = ev.borrow_mut();
    e.prevented |= e.cancelable;
    undefined(ctx)
}

fn stop_propagation<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Event::from_value(this)?.borrow_mut().stopped = true;
    undefined(ctx)
}

// ---- timers ----

fn set_timeout<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    add_timer(ctx, args, false)
}

fn set_interval<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    add_timer(ctx, args, true)
}

fn clear_timer<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    if let Some(id) = args.number(0)? {
        shared(ctx)?.timers.borrow_mut().clear(id as u32);
    }
    undefined(ctx)
}

fn add_timer<'js>(ctx: &Ctx<'js>, args: &Argv<'_, 'js>, repeat: bool) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let callback = args.get(0);
    let Some(f) = callback.as_function() else {
        s.log(
            LogLevel::Warn,
            "js: a timer with a string instead of a function is not supported".into(),
        );
        return int(ctx, 0);
    };
    let entry = Array::new(ctx.clone())?;
    entry.set(0, f.clone())?;
    for i in 2..args.len() {
        entry.set(i - 1, args.get(i))?;
    }
    let delay = args.number(1)?.unwrap_or(0.0);
    let id = s.timers.borrow_mut().add(
        s.now.get(),
        delay,
        repeat,
        s.nesting.get(),
        Persistent::save(ctx, entry),
    );
    let id = id.unwrap_or_else(|| {
        s.log(
            LogLevel::Warn,
            format!("js: timer refused: {} already", super::timers::MAX_TIMERS),
        );
        0
    });
    Ok(Value::new_number(ctx.clone(), id.into()))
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

fn console<'js>(ctx: &Ctx<'js>, level: LogLevel, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let text: Vec<String> = (0..args.len()).map(|i| to_text(&args.get(i))).collect();
    shared(ctx)?.log(level, text.join(" "));
    undefined(ctx)
}

fn console_info<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Info, args)
}

fn console_debug<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Debug, args)
}

fn console_warn<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Warn, args)
}

fn console_error<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    console(ctx, LogLevel::Error, args)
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
