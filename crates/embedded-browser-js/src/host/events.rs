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
use rquickjs::{
    Array, Atom, Class, Constructor, Ctx, Exception, JsLifetime, Object, Result, Value,
};

use super::Shared;
use super::bind::{self, If, Keep, cx, shared, undefined};
use super::node::{self, Wrapper};
use super::table::{self, Argv, string, to_string, truthy};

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
    /// `SubmitEvent.submitter`: a wrapper, or `None` for `null`.
    submitter: Option<Value<'js>>,
    /// `MouseEvent.button` and the modifier bits (`MODS`).
    button: i32,
    mods: u8,
    /// The shadow DOM part of an event (`js-shadow-dom`).
    #[cfg(feature = "js-shadow-dom")]
    sh: Shadowed<'js>,
}

/// What an event keeps for shadow trees: `composed`, the phase, and the dispatch in progress
/// (its path, root first, and the node of the listener being run).
#[cfg(feature = "js-shadow-dom")]
#[derive(Default)]
struct Shadowed<'js> {
    composed: bool,
    phase: u8,
    /// The path's nodes (shadow roots included) while the event is dispatched.
    path: Vec<NodeHandle>,
    /// The window ends the path.
    window: bool,
    /// The listener's node (`None`: the window), while it runs.
    cur: Option<Option<NodeHandle>>,
    /// Whether the dispatch is in progress.
    active: bool,
    /// The event's `relatedTarget` as dispatched, if it is a node.
    related: Option<Value<'js>>,
    /// The target and `relatedTarget` are cleared when the dispatch ends (they were in a
    /// shadow tree).
    clear: bool,
}

// SAFETY: as for NodeObj.
unsafe impl<'js> JsLifetime<'js> for EventObj<'js> {
    type Changed<'to> = EventObj<'to>;
}

impl<'js> Trace<'js> for EventObj<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.target.trace(tracer);
        self.current.trace(tracer);
        self.submitter.trace(tracer);
        #[cfg(feature = "js-shadow-dom")]
        self.sh.related.trace(tracer);
    }
}

impl<'js> JsClass<'js> for EventObj<'js> {
    const NAME: &'static str = "Event";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// A new event with the prototype `proto`.
pub(crate) fn make<'js>(
    proto: Object<'js>,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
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
        submitter: None,
        button: 0,
        mods: 0,
        #[cfg(feature = "js-shadow-dom")]
        sh: Shadowed::default(),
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
    let proto = node::new_target_proto(ctx, &s, target, If::Event)?;
    let init = args.get(1).into_object();
    let flag = |k: &str| -> Result<bool> {
        Ok(match &init {
            Some(o) => truthy(&table::prop(o, k)?),
            None => false,
        })
    };
    let ev = make(proto, &kind, flag("bubbles")?, flag("cancelable")?)?;
    #[cfg(feature = "js-shadow-dom")]
    {
        ev.borrow_mut().sh.composed = flag("composed")?;
    }
    if let Some(init) = init {
        let keys: Vec<String> = init.keys::<String>().collect::<Result<_>>()?;
        for k in keys {
            // Not the init dictionary's flags, and not what the prototype defines (`type`,
            // `target`...): an own `type` would hide the event's real one.
            let has = proto_has(&ev, &k)?;
            let v = || table::prop(&init, k.as_str());
            match k.as_str() {
                "submitter" if has => ev.borrow_mut().submitter = submitter_of(ctx, v()?)?,
                "button" if has => ev.borrow_mut().button = to_number(&v()?),
                "ctrlKey" | "metaKey" | "shiftKey" | "altKey" if has => {
                    let bit = mod_bit(&k);
                    let on = truthy(&v()?);
                    let mut e = ev.borrow_mut();
                    e.mods = if on { e.mods | bit } else { e.mods & !bit };
                }
                "bubbles" | "cancelable" | "composed" => {}
                _ if has => {}
                _ => table::put(&ev, k.as_str(), v()?)?,
            }
        }
    }
    Ok(ev.into_value())
}

/// The modifier bits of `EventObj::mods`.
fn mod_bit(key: &str) -> u8 {
    match key {
        "ctrlKey" => 1,
        "metaKey" => 2,
        "shiftKey" => 4,
        _ => 8,
    }
}

fn to_number(v: &Value) -> i32 {
    v.as_int()
        .or_else(|| v.as_float().map(|f| f as i32))
        .unwrap_or(0)
}

/// `MouseEvent.button`.
pub(crate) fn mouse_button<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_int(ctx.clone(), event(this)?.borrow().button))
}

fn modifier<'js>(ctx: &Ctx<'js>, this: &Value<'js>, key: &str) -> Result<Value<'js>> {
    let on = event(this)?.borrow().mods & mod_bit(key) != 0;
    Ok(Value::new_bool(ctx.clone(), on))
}

pub(crate) fn ctrl_key<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    modifier(ctx, this, "ctrlKey")
}

pub(crate) fn meta_key<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    modifier(ctx, this, "metaKey")
}

pub(crate) fn shift_key<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    modifier(ctx, this, "shiftKey")
}

pub(crate) fn alt_key<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    modifier(ctx, this, "altKey")
}

/// `event.cancelBubble`: whether propagation was stopped.
pub(crate) fn cancel_bubble<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(ctx.clone(), event(this)?.borrow().stopped))
}

/// `event.cancelBubble = true` stops propagation; false does nothing.
pub(crate) fn set_cancel_bubble<'js>(
    _ctx: &Ctx<'js>,
    this: &Value<'js>,
    v: Value<'js>,
) -> Result<()> {
    if truthy(&v) {
        event(this)?.borrow_mut().stopped = true;
    }
    Ok(())
}

/// Fires a bubbling, cancelable `click` (a `MouseEvent`) at `node`. Returns whether it was
/// prevented.
pub(crate) fn fire_click<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, node: NodeHandle) -> Result<bool> {
    let ev = make(node::proto(ctx, s, If::MouseEvent)?, "click", true, true)?;
    #[cfg(feature = "js-shadow-dom")]
    {
        ev.borrow_mut().sh.composed = true;
    }
    let path = path_of(ctx, s, node, true)?;
    let chain = targets(ctx, s, &path, "click")?;
    dispatch(ctx, s, &ev, &path, &chain)
}

/// `SubmitEventInit.submitter`: `null`, `undefined` or an element (anything else is a
/// `TypeError`, as for an `HTMLElement?`).
fn submitter_of<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<Option<Value<'js>>> {
    if v.is_null() || v.is_undefined() {
        return Ok(None);
    }
    let element = matches!(bind::node_of(&v), Ok(Some(n))
        if bind::on_node(ctx, &v, |d, _| d.tag(n).is_some())? == Some(true));
    if element {
        Ok(Some(v))
    } else {
        Err(Exception::throw_type(
            ctx,
            "SubmitEvent: submitter is not an HTMLElement",
        ))
    }
}

/// `SubmitEvent.prototype.submitter`.
pub(crate) fn submit_submitter<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let v = event(this)?.borrow().submitter.clone();
    Ok(v.unwrap_or_else(|| Value::new_null(ctx.clone())))
}

/// Fires `submit` (a `SubmitEvent`, bubbling, cancelable, not composed) at `form`, with
/// `submitter` (`null` or a wrapper). Returns whether it was prevented.
pub(crate) fn fire_submit<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    form: NodeHandle,
    submitter: Value<'js>,
) -> Result<bool> {
    let ev = make(node::proto(ctx, s, If::SubmitEvent)?, "submit", true, true)?;
    ev.borrow_mut().submitter = (!submitter.is_null()).then_some(submitter);
    let path = path_of(ctx, s, form, composed(&ev))?;
    let chain = targets(ctx, s, &path, "submit")?;
    dispatch(ctx, s, &ev, &path, &chain)
}

/// Whether `k` is found on the event's prototype chain (a member the host defines there).
fn proto_has(ev: &Event, k: &str) -> Result<bool> {
    match ev.get_prototype() {
        Some(p) => p.contains_key(k),
        None => Ok(false),
    }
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
        Some(d) => Ok(table::prop(&d, "l")?.into_array()),
        None => Ok(None),
    }
}

/// `capture` and `once` from `addEventListener`'s third argument.
fn options(v: &Value) -> Result<(bool, bool)> {
    match v.as_object() {
        Some(o) => Ok((
            truthy(&table::prop(o, "capture")?),
            truthy(&table::prop(o, "once")?),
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
    #[cfg(feature = "js-shadow-dom")]
    if kind == "slotchange" {
        super::shadow::watch_slots(ctx, &s);
    }
    let t = target_of(ctx, &s, this)?;
    listen(ctx, &t.holder, &kind, f, capture, once)?;
    undefined(ctx)
}

/// Adds a listener to a target's list, unless the same one is there.
pub(crate) fn listen<'js>(
    ctx: &Ctx<'js>,
    holder: &Wrapper<'js>,
    kind: &str,
    f: Value<'js>,
    capture: bool,
    once: bool,
) -> Result<()> {
    let d = data(ctx, holder)?;
    let list = match table::prop(&d, "l")?.into_array() {
        Some(l) => l,
        None => {
            let l = Array::new(ctx.clone())?;
            table::put(&d, "l", l.clone().into_value())?;
            l
        }
    };
    if find(&list, kind, &f, capture)?.is_some() {
        return Ok(());
    }
    let e = Array::new(ctx.clone())?;
    // The type as its atom's string: every listener of one type shares it, and usually the
    // page's own literal too.
    let kind_str = Atom::from_str(ctx.clone(), kind)?.to_js_string()?;
    table::put_item(&e, 0, kind_str.into_value())?;
    table::put_item(&e, 1, f)?;
    table::put_item(&e, 2, Value::new_bool(ctx.clone(), capture))?;
    table::put_item(&e, 3, Value::new_bool(ctx.clone(), once))?;
    table::put_item(&e, 4, Value::new_bool(ctx.clone(), false))?;
    table::put_item(&list, list.len(), e.into_value())?;
    Ok(())
}

/// Removes a non-capture listener from a target's list.
pub(crate) fn unlisten<'js>(
    ctx: &Ctx<'js>,
    holder: &Wrapper<'js>,
    kind: &str,
    f: &Value<'js>,
) -> Result<()> {
    if let Some(list) = listeners(holder)?
        && let Some(i) = find(&list, kind, f, false)?
    {
        unlist(ctx, holder, &list, i)?;
    }
    Ok(())
}

/// Whether a target has a listener or a handler property for `kind`.
pub(crate) fn has_listener(holder: &Wrapper, kind: &str) -> bool {
    let Some(d) = holder.borrow().data.clone() else {
        return false;
    };
    if table::prop(&d, &format!("on{kind}")).is_ok_and(|f| f.is_function()) {
        return true;
    }
    let Ok(Some(list)) = listeners(holder) else {
        return false;
    };
    (0..list.len()).any(|i| {
        entry(&list, i)
            .and_then(|e| table::item(&e, 0))
            .and_then(to_string)
            .is_ok_and(|k| k == kind)
    })
}

/// Delivers `ev` to one target that is not a node (the window, a `MediaQueryList`).
pub(crate) fn deliver<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    ev: &Event<'js>,
    holder: Wrapper<'js>,
    this: Value<'js>,
) -> Result<bool> {
    dispatch(ctx, s, ev, &[], &[Target { holder, this }])
}

/// Listener entry `i` of a list.
fn entry<'js>(list: &Array<'js>, i: usize) -> Result<Array<'js>> {
    table::item(list, i)?
        .into_array()
        .ok_or(rquickjs::Error::Exception)
}

/// The index of a live entry for `(kind, f, capture)`.
fn find<'js>(
    list: &Array<'js>,
    kind: &str,
    f: &Value<'js>,
    capture: bool,
) -> Result<Option<usize>> {
    for i in 0..list.len() {
        let e = entry(list, i)?;
        if to_string(table::item(&e, 0)?)? == kind
            && table::item(&e, 1)? == *f
            && truthy(&table::item(&e, 2)?) == capture
            && !truthy(&table::item(&e, 4)?)
        {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

/// Marks entry `i` removed (a dispatch in progress skips it) and takes it out of the list.
fn unlist<'js>(ctx: &Ctx<'js>, w: &Wrapper<'js>, list: &Array<'js>, i: usize) -> Result<()> {
    let e = entry(list, i)?;
    table::put_item(&e, 4, Value::new_bool(ctx.clone(), true))?;
    let rest = Array::new(ctx.clone())?;
    for (n, j) in (0..list.len()).filter(|&j| j != i).enumerate() {
        table::put_item(&rest, n, table::item(list, j)?)?;
    }
    table::put(&data(ctx, w)?, "l", rest.into_value())?;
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
    let (path, chain) = match bind::node_of(this) {
        Ok(Some(n)) => {
            let path = path_of(ctx, &s, n, composed(&ev))?;
            let chain = targets(ctx, &s, &path, &kind)?;
            (path, chain)
        }
        _ => (Vec::new(), vec![target_of(ctx, &s, this)?]),
    };
    {
        let mut e = ev.borrow_mut();
        e.prevented = false;
        e.stopped = false;
        e.immediate = false;
    }
    let prevented = dispatch(ctx, &s, &ev, &path, &chain)?;
    Ok(Value::new_bool(ctx.clone(), !prevented))
}

/// Whether `ev` crosses shadow roots (`composed`).
#[inline(always)]
fn composed(ev: &Event) -> bool {
    #[cfg(feature = "js-shadow-dom")]
    return ev.borrow().sh.composed;
    #[cfg(not(feature = "js-shadow-dom"))]
    {
        let _ = ev;
        true
    }
}

/// The path of an event at `n`, root first: the parents up to the document, or with shadow
/// DOM the composed parents (a slotted node's slot, a shadow root's host; a light child no
/// slot takes goes to its parent). A `composed: false` event stops at the shadow root of its
/// target.
fn path_of(ctx: &Ctx, s: &Rc<Shared>, n: NodeHandle, composed: bool) -> Result<Vec<NodeHandle>> {
    let _ = composed;
    cx(ctx, s, |cx| {
        let d = &mut *cx.dom;
        let mut path = vec![n];
        let mut at = n;
        #[cfg(feature = "js-shadow-dom")]
        let stop = {
            let r = node::local_root(&*d, n);
            (!composed && d.shadow_host(r).is_some()).then_some(r)
        };
        loop {
            #[cfg(feature = "js-shadow-dom")]
            if stop == Some(at) {
                break;
            }
            #[cfg(feature = "js-shadow-dom")]
            let up = d.composed_parent(at).or_else(|| d.parent(at));
            #[cfg(not(feature = "js-shadow-dom"))]
            let up = d.parent(at);
            let Some(p) = up else { break };
            path.push(p);
            at = p;
        }
        path.reverse();
        path
    })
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
        // A path that starts at a shadow root was cut there (`composed: false`): it does not
        // reach the document.
        #[cfg(feature = "js-shadow-dom")]
        let cut = path.first().is_some_and(|&n| d.shadow_host(n).is_some());
        #[cfg(not(feature = "js-shadow-dom"))]
        let cut = false;
        let connected = !cut && path.first().is_some_and(|&n| n == doc || d.is_connected(n));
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

/// Dispatches an event from the core along `path` (root first, shadow roots included);
/// `load` goes to the window only. Returns whether it was prevented.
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
    let ev = make(proto, kind, bubbles, e.cancelable)?;
    // Pointer, mouse, key, focus and input events cross shadow roots; `submit`, `change` and
    // `load` do not.
    #[cfg(feature = "js-shadow-dom")]
    {
        ev.borrow_mut().sh.composed = !matches!(
            e.kind,
            EventKind::Submit | EventKind::Change | EventKind::Load
        );
    }
    if let Some(p) = e.point {
        table::put(&ev, "clientX", Value::new_int(ctx.clone(), p.x))?;
        table::put(&ev, "clientY", Value::new_int(ctx.clone(), p.y))?;
    }
    if let Some(key) = &e.key {
        table::put(&ev, "key", string(ctx, key)?)?;
    }
    if let Some(button) = e.submitter {
        ev.borrow_mut().submitter = Some(bind::wrap_node(ctx, Some(button))?);
    }
    let chain = targets(ctx, s, path, kind)?;
    match path.last() {
        // The core's own `submit` (a tap on a button, Enter): `requestSubmit()` in its handlers
        // does nothing, as for one the page started.
        Some(&form) if e.kind == EventKind::Submit => {
            super::form::while_submitting(s, form, || dispatch(ctx, s, &ev, path, &chain))
        }
        _ => dispatch(ctx, s, &ev, path, &chain),
    }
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
    let ev = make(proto, kind, bubbles, false)?;
    let chain = targets(ctx, s, path, kind)?;
    dispatch(ctx, s, &ev, path, &chain)
}

/// Fires `slotchange` (it bubbles, it is not composed) at `slot`.
#[cfg(feature = "js-shadow-dom")]
pub(crate) fn fire_at(ctx: &Ctx, s: &Rc<Shared>, kind: &str, node: NodeHandle) -> Result<bool> {
    let path = path_of(ctx, s, node, false)?;
    fire(ctx, s, kind, &path, true)
}

/// Delivers `ev` along `chain` (outermost first, the target last): a capture pass (capture
/// listeners; at the target, all of them in registration order), then a bubble pass from the
/// target outwards (the others) that skips what is not a target (a host the event was
/// retargeted to) when the event does not bubble. `path` is the same path as
/// nodes (more than the chain's: only nodes with listeners are in it). Returns whether it was
/// prevented.
pub(crate) fn dispatch<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    ev: &Event<'js>,
    path: &[NodeHandle],
    chain: &[Target<'js>],
) -> Result<bool> {
    let Some(target) = chain.last() else {
        return Ok(false);
    };
    ev.borrow_mut().target = Some(target.this.clone());
    begin(ctx, s, ev, path, chain)?;
    let n = chain.len();
    let mut go = true;
    for i in 0..n {
        go = invoke(ctx, s, ev, chain, i, false)?;
        if !go || ev.borrow().stopped {
            break;
        }
    }
    if go && !ev.borrow().stopped {
        for i in (0..n).rev() {
            if !invoke(ctx, s, ev, chain, i, true)? || ev.borrow().stopped {
                break;
            }
        }
    }
    finish(ev, target);
    let mut e = ev.borrow_mut();
    e.current = None;
    Ok(e.prevented)
}

/// Starts a dispatch: what `composedPath()` and the retargeting need.
#[inline(always)]
#[allow(unused_variables)]
fn begin<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    ev: &Event<'js>,
    path: &[NodeHandle],
    chain: &[Target<'js>],
) -> Result<()> {
    #[cfg(feature = "js-shadow-dom")]
    {
        let origin = chain.last().and_then(|t| t.holder.borrow().node);
        let (clear, related) = match origin {
            Some(o) => {
                let rel = ev
                    .clone()
                    .into_value()
                    .as_object()
                    .and_then(|e| e.get::<_, Value>("relatedTarget").ok())
                    .filter(|v| bind::node_handle(v).is_some());
                let rn = rel.as_ref().and_then(bind::node_handle);
                let shadowed = cx(ctx, s, |cx| {
                    let d = &*cx.dom;
                    [Some(o), rn]
                        .into_iter()
                        .flatten()
                        .any(|n| d.shadow_host(node::local_root(d, n)).is_some())
                })?;
                (shadowed, rel)
            }
            None => (false, None),
        };
        // The document is a target of the chain, though not of the core's path.
        let mut full = path.to_vec();
        if let Some(doc) = cx(ctx, s, |cx| cx.dom.document()).ok()
            && full.first() != Some(&doc)
            && chain.iter().any(|t| t.holder.borrow().node == Some(doc))
        {
            full.insert(0, doc);
        }
        let mut e = ev.borrow_mut();
        e.sh.path = full;
        e.sh.window = chain
            .first()
            .is_some_and(|t| t.holder.borrow().node.is_none());
        e.sh.active = true;
        e.sh.clear = clear;
        e.sh.related = related;
    }
    Ok(())
}

/// Ends a dispatch: no path, no phase, and the targets cleared when they were in a shadow
/// tree.
#[inline(always)]
#[allow(unused_variables)]
fn finish<'js>(ev: &Event<'js>, target: &Target<'js>) {
    #[cfg(feature = "js-shadow-dom")]
    {
        let (clear, related) = {
            let mut e = ev.borrow_mut();
            e.sh.path = Vec::new();
            e.sh.active = false;
            e.sh.cur = None;
            e.sh.phase = 0;
            (e.sh.clear, e.sh.related.take())
        };
        if clear {
            ev.borrow_mut().target = None;
            if let (Some(rel), Some(o)) = (related, ev.clone().into_value().as_object()) {
                let _ = o.set("relatedTarget", Value::new_null(rel.ctx().clone()));
            }
        }
    }
}

/// Sets what the listener of `chain[i]` sees: `target` and `relatedTarget` retargeted against
/// it (DOM standard, "retargeting"). Returns whether it is a target of the event
/// (`AT_TARGET`): the last of the chain, or a host that the retargeted target stands for.
#[inline(always)]
#[allow(unused_variables)]
fn adjust<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    ev: &Event<'js>,
    chain: &[Target<'js>],
    i: usize,
) -> Result<bool> {
    let last = chain.len() - 1;
    #[cfg(feature = "js-shadow-dom")]
    {
        let cur = chain[i].holder.borrow().node;
        ev.borrow_mut().sh.cur = Some(cur);
        let Some(origin) = chain[last].holder.borrow().node else {
            return Ok(i == last);
        };
        let related = ev.borrow().sh.related.clone();
        let rn = related.as_ref().and_then(bind::node_handle);
        let (rt, rr) = cx(ctx, s, |cx| {
            let d = &*cx.dom;
            (retarget(d, origin, cur), rn.map(|r| retarget(d, r, cur)))
        })?;
        let target = match rt == origin {
            true => chain[last].this.clone(),
            false => bind::wrap(ctx, s, Some(rt))?,
        };
        ev.borrow_mut().target = Some(target);
        if let (Some(rr), Some(rel), Some(rn)) = (rr, related, rn) {
            let v = match rr == rn {
                true => rel,
                false => bind::wrap(ctx, s, Some(rr))?,
            };
            if let Some(o) = ev.clone().into_value().as_object() {
                o.set("relatedTarget", v)?;
            }
        }
        Ok(cur == Some(rt))
    }
    #[cfg(not(feature = "js-shadow-dom"))]
    Ok(i == last)
}

/// `t` as seen from `c` (`None`: from the window): while `t`'s root is a shadow root that `c`
/// is not inside of (shadow-including), the host stands for it.
#[cfg(feature = "js-shadow-dom")]
fn retarget(d: &dyn embedded_browser::Dom, mut t: NodeHandle, c: Option<NodeHandle>) -> NodeHandle {
    loop {
        let root = node::local_root(d, t);
        let Some(host) = d.shadow_host(root) else {
            return t;
        };
        if c.is_some_and(|c| inside(d, root, c)) {
            return t;
        }
        t = host;
    }
}

/// Whether the shadow root `root` is a shadow-including ancestor of `c` (or `c`'s own tree).
#[cfg(feature = "js-shadow-dom")]
fn inside(d: &dyn embedded_browser::Dom, root: NodeHandle, c: NodeHandle) -> bool {
    let mut r = node::local_root(d, c);
    loop {
        if r == root {
            return true;
        }
        match d.shadow_host(r) {
            Some(h) => r = node::local_root(d, h),
            None => return false,
        }
    }
}

/// `event.composed`.
#[cfg(feature = "js-shadow-dom")]
pub(crate) fn event_composed<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(
        ctx.clone(),
        event(this)?.borrow().sh.composed,
    ))
}

/// `event.eventPhase`: 0 outside a dispatch, then 1 capturing, 2 at target, 3 bubbling.
#[cfg(feature = "js-shadow-dom")]
pub(crate) fn event_phase<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_int(
        ctx.clone(),
        i32::from(event(this)?.borrow().sh.phase),
    ))
}

/// `event.composedPath()`: the path from the target outwards as the listener being run sees
/// it, without nodes in closed shadow trees it is outside of; empty outside a dispatch.
#[cfg(feature = "js-shadow-dom")]
pub(crate) fn composed_path<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let ev = event(this)?;
    let (path, window, cur, active) = {
        let e = ev.borrow();
        (
            e.sh.path.clone(),
            e.sh.window,
            e.sh.cur.flatten(),
            e.sh.active,
        )
    };
    let out = Array::new(ctx.clone())?;
    if !active {
        return Ok(out.into_value());
    }
    // Which of the path's shadow roots are closed (the wrapper holds the mode).
    let roots: Vec<NodeHandle> = cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        path.iter()
            .copied()
            .filter(|&n| d.shadow_host(n).is_some())
            .collect()
    })?;
    let mut closed = Vec::new();
    for r in roots {
        if let Some(w) = node::known(ctx, &s, r)
            && let Some(data) = w.borrow().data.clone()
            && to_string(table::prop(&data, "mode")?)? == "closed"
        {
            closed.push(r);
        }
    }
    let seen: Vec<NodeHandle> = cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        let visible = |n: NodeHandle| {
            let mut r = node::local_root(d, n);
            while let Some(h) = d.shadow_host(r) {
                if closed.contains(&r) && !cur.is_some_and(|c| inside(d, r, c)) {
                    return false;
                }
                r = node::local_root(d, h);
            }
            true
        };
        path.iter().rev().copied().filter(|&n| visible(n)).collect()
    })?;
    let mut i = 0;
    for n in seen {
        if let Some(w) = node::wrap(ctx, &s, n)? {
            table::put_item(&out, i, w.into_value())?;
            i += 1;
        }
    }
    if window {
        table::put_item(&out, i, ctx.globals().into_value())?;
    }
    Ok(out.into_value())
}

/// Runs the handler and listeners of `chain[i]` for the capture pass or the bubble pass.
/// Returns false when the entry is out of time.
fn invoke<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    ev: &Event<'js>,
    chain: &[Target<'js>],
    i: usize,
    bubble: bool,
) -> Result<bool> {
    let t = &chain[i];
    // The target itself runs all its listeners at once, in registration order (the capture
    // pass); the bubble pass skips it.
    let target = i + 1 == chain.len();
    if target && bubble {
        return Ok(true);
    }
    let kind = ev.borrow().kind.clone();
    let entries: Vec<Array> = match listeners(&t.holder)? {
        Some(list) => {
            let mut v = Vec::new();
            for i in 0..list.len() {
                let e = entry(&list, i)?;
                let capture = truthy(&table::item(&e, 2)?);
                if to_string(table::item(&e, 0)?)? == kind && (target || capture != bubble) {
                    v.push(e);
                }
            }
            v
        }
        None => Vec::new(),
    };
    let handler = match target || bubble {
        false => None,
        true => handler_fn(ctx, s, t, &kind)?,
    };
    if entries.is_empty() && handler.is_none() {
        return Ok(true);
    }
    let at_target = adjust(ctx, s, ev, chain, i)?;
    if bubble && !at_target && !ev.borrow().bubbles {
        return Ok(true);
    }
    {
        let mut e = ev.borrow_mut();
        e.current = Some(t.this.clone());
        #[cfg(feature = "js-shadow-dom")]
        {
            e.sh.phase = match (at_target, bubble) {
                (true, _) => 2,
                (false, false) => 1,
                (false, true) => 3,
            };
        }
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
        if truthy(&table::item(&e, 4)?) {
            continue;
        }
        let f = table::item(&e, 1)?;
        if truthy(&table::item(&e, 3)?)
            && let Some(list) = listeners(&t.holder)?
            && let Some(i) = find(&list, &kind, &f, truthy(&table::item(&e, 2)?))?
        {
            unlist(ctx, &t.holder, &list, i)?;
        }
        let r = match f.is_function() {
            true => table::call_fn(ctx, &f, &t.this, &arg),
            false => match f.as_object().map(|o| table::prop(o, "handleEvent")) {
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
        let f = table::prop(d, key.as_str())?;
        return Ok(f.is_function().then_some(f));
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
    if let Some(c) = table::prop(&d, key.as_str())?.into_array()
        && to_string(table::item(&c, 0)?)? == src
    {
        return Ok(Some(table::item(&c, 1)?));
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
    table::put_item(&c, 0, string(ctx, src)?)?;
    table::put_item(&c, 1, f.clone())?;
    table::put(&d, key.as_str(), c.into_value())?;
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
    #[cfg(feature = "js-shadow-dom")]
    if kind == "slotchange" {
        super::shadow::watch_slots(ctx, &s);
    }
    let t = target_of(ctx, &s, this)?;
    let v = match v.is_object() {
        true => v,
        false => Value::new_null(ctx.clone()),
    };
    table::put(&data(ctx, &t.holder)?, format!("on{kind}").as_str(), v)
}

/// The legacy `initEvent(type, bubbles, cancelable)`: ignored while the event is dispatched.
pub(crate) fn init_event<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let ev = event(this)?;
    if ev.borrow().current.is_some() {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let kind = args.string(0)?;
    let mut e = ev.borrow_mut();
    e.kind = kind;
    e.bubbles = truthy(&args.get(1));
    e.cancelable = truthy(&args.get(2));
    e.prevented = false;
    e.stopped = false;
    e.immediate = false;
    Ok(Value::new_undefined(ctx.clone()))
}

/// The legacy `initCustomEvent(type, bubbles, cancelable, detail)`.
pub(crate) fn init_custom_event<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    init_event(ctx, this, args)?;
    let ev = event(this)?;
    table::put(&ev, "detail", args.get(3))?;
    Ok(Value::new_undefined(ctx.clone()))
}

/// `document.createEvent(interface)`: an uninitialised event of `Event` or `CustomEvent`
/// (the legacy names `Events`, `HTMLEvents`, `UIEvents` and the rest give an `Event`).
pub(crate) fn create_event<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let i = match args.string(0)?.to_ascii_lowercase().as_str() {
        "customevent" => If::CustomEvent,
        _ => If::Event,
    };
    Ok(make(node::proto(ctx, &s, i)?, "", false, false)?.into_value())
}
