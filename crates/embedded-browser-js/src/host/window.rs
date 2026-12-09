//! The window's view and the page-level members the failure census found missing
//! (docs/js/web-apis.md): the viewport's geometry (`innerWidth`, `scrollY`, `screen`),
//! `matchMedia` with `change` events and the window's `resize` when the viewport changes,
//! `requestIdleCallback`, a constructible `EventTarget`, and on the document `cookie`,
//! `currentScript`, `referrer`, `defaultView`, `visibilityState`, `getElementsByTagName` and
//! `getElementsByClassName`, with `ownerDocument` on nodes.
//!
//! A `MediaQueryList` is a wrapper without a node (as the window's event target), so the
//! DOM's `addEventListener` and `onchange` serve it; its query and last state are its JS data.
//! The page keeps at most [`MAX_WATCHED`] of them for `change` events, the newest first; the
//! list holds them alive, so the cap bounds what it keeps.

use std::rc::Rc;

use embedded_browser::{Dom, DomError, DomRect, JsMeter, NodeHandle, NodeKind};
use rquickjs::{Class, Ctx, Exception, Object, Persistent, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::Shared;
use super::bind::{self, If, On, cx, shared, undefined, wrap};
use super::events;
use super::node::{self, NodeObj, Wrapper};
use super::table::{self, Argv, Member, Method, Read, Write, string, to_string, truthy};

/// `MediaQueryList`s the page keeps for `change` events.
pub(crate) const MAX_WATCHED: usize = 32;

/// What the window watches for changes: the viewport's last size and the lists.
#[derive(Default)]
pub(crate) struct Watch {
    size: Option<(f32, f32)>,
    lists: Vec<Persistent<Value<'static>>>,
}

/// What one kept list costs outside the JS heap, on the JS meter.
const LIST_BYTES: usize = std::mem::size_of::<Persistent<Value<'static>>>();

impl Watch {
    /// Drops the lists (the page's reset); their bytes leave the meter.
    pub(crate) fn clear(&mut self, meter: &JsMeter) {
        meter.sub(self.lists.len() * LIST_BYTES);
        *self = Self::default();
    }
}

pub(crate) const MEMBERS: &[Member] = &[
    // ---- window ----
    Member::get(
        On::WinGlobal,
        c"innerWidth",
        Read::Js(|c, _| view(c, |v| v.width)),
    ),
    Member::get(
        On::WinGlobal,
        c"innerHeight",
        Read::Js(|c, _| view(c, |v| v.height)),
    ),
    Member::get(
        On::WinGlobal,
        c"outerWidth",
        Read::Js(|c, _| view(c, |v| v.width)),
    ),
    Member::get(
        On::WinGlobal,
        c"outerHeight",
        Read::Js(|c, _| view(c, |v| v.height)),
    ),
    Member::get(On::WinGlobal, c"scrollX", Read::Js(|c, _| view(c, |v| v.x))),
    Member::get(On::WinGlobal, c"scrollY", Read::Js(|c, _| view(c, |v| v.y))),
    Member::get(
        On::WinGlobal,
        c"pageXOffset",
        Read::Js(|c, _| view(c, |v| v.x)),
    ),
    Member::get(
        On::WinGlobal,
        c"pageYOffset",
        Read::Js(|c, _| view(c, |v| v.y)),
    ),
    // One device pixel per CSS px (the core's model).
    Member::konst(On::WinGlobal, c"devicePixelRatio", 1),
    // No frames: the window is its own top and parent.
    Member::get(On::WinGlobal, c"top", Read::Js(global)),
    Member::get(On::WinGlobal, c"parent", Read::Js(global)),
    Member::get(On::WinGlobal, c"frames", Read::Js(global)),
    Member::get(On::WinGlobal, c"frameElement", Read::Js(null)),
    Member::call(On::WinGlobal, c"matchMedia", 1, match_media),
    Member::call(On::WinGlobal, c"requestIdleCallback", 1, request_idle),
    Member::call(On::WinGlobal, c"cancelIdleCallback", 1, bind::clear_timer),
    // ---- screen: the panel is the screen ----
    Member::get(On::Screen, c"width", Read::Js(|c, _| view(c, |v| v.width))),
    Member::get(
        On::Screen,
        c"height",
        Read::Js(|c, _| view(c, |v| v.height)),
    ),
    Member::get(
        On::Screen,
        c"availWidth",
        Read::Js(|c, _| view(c, |v| v.width)),
    ),
    Member::get(
        On::Screen,
        c"availHeight",
        Read::Js(|c, _| view(c, |v| v.height)),
    ),
    Member::konst(On::Screen, c"colorDepth", 24),
    Member::konst(On::Screen, c"pixelDepth", 24),
    // ---- MediaQueryList ----
    Member::get(On::MediaList, c"media", Read::Js(list_media)),
    Member::get(On::MediaList, c"matches", Read::Js(list_matches)),
    Member::prop(
        On::MediaList,
        c"onchange",
        Read::Handler("change"),
        Write::Handler("change"),
    ),
    Member::call(On::MediaList, c"addListener", 1, add_listener),
    Member::call(On::MediaList, c"removeListener", 1, remove_listener),
    // ---- Document ----
    Member::get(On::WinDocument, c"currentScript", Read::Js(current_script)),
    Member::prop(
        On::WinDocument,
        c"cookie",
        Read::Js(cookie),
        Write::Js(set_cookie),
    ),
    // Navigations do not record where they came from.
    Member::get(On::WinDocument, c"referrer", Read::Js(empty)),
    Member::get(On::WinDocument, c"defaultView", Read::Js(global)),
    Member::get(On::WinDocument, c"visibilityState", Read::Js(visible)),
    Member::get(On::WinDocument, c"hidden", Read::Js(no)),
    Member::method(
        On::WinDocument,
        c"getElementsByTagName",
        1,
        Method::StrToList(by_tag),
    ),
    Member::method(
        On::WinDocument,
        c"getElementsByClassName",
        1,
        Method::StrToList(by_class),
    ),
    // ---- Node ----
    Member::get(
        On::WinNode,
        c"ownerDocument",
        Read::Node(|d, n| (d.kind(n) != Some(NodeKind::Document)).then(|| d.document())),
    ),
    // ---- Element ----
    Member::method(
        On::WinElement,
        c"getElementsByTagName",
        1,
        Method::StrToList(by_tag),
    ),
    Member::method(
        On::WinElement,
        c"getElementsByClassName",
        1,
        Method::StrToList(by_class),
    ),
    Member::get(
        On::WinElement,
        c"previousElementSibling",
        Read::Node(|d, n| super::dom_api::element_sibling(d, n, false)),
    ),
    // ---- CharacterData (ChildNode's element siblings) ----
    Member::get(
        On::WinCharData,
        c"nextElementSibling",
        Read::Node(|d, n| super::dom_api::element_sibling(d, n, true)),
    ),
    Member::get(
        On::WinCharData,
        c"previousElementSibling",
        Read::Node(|d, n| super::dom_api::element_sibling(d, n, false)),
    ),
];

/// Installs the rows, `screen` and the `MediaQueryList` prototype.
pub(crate) fn install(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    let g = ctx.globals();
    table::install(ctx, &g, On::WinGlobal)?;
    table::install(ctx, &node::proto(ctx, s, If::Document)?, On::WinDocument)?;
    table::install(ctx, &node::proto(ctx, s, If::Node)?, On::WinNode)?;
    table::install(ctx, &node::proto(ctx, s, If::Element)?, On::WinElement)?;
    table::install(
        ctx,
        &node::proto(ctx, s, If::CharacterData)?,
        On::WinCharData,
    )?;
    let screen = Object::new(ctx.clone())?;
    table::install(ctx, &screen, On::Screen)?;
    g.set("screen", screen)?;
    let lists = node::proto(ctx, s, If::MediaQueryList)?;
    table::install(ctx, &lists, On::MediaList)?;
    Ok(())
}

// ---- window ----

/// A number of the viewport; 0 without one.
fn view<'js>(ctx: &Ctx<'js>, f: fn(&DomRect) -> f32) -> Result<Value<'js>> {
    let v = bind::dom(ctx, |cx| cx.dom.viewport())?.unwrap_or_default();
    Ok(Value::new_number(ctx.clone(), f64::from(f(&v))))
}

fn global<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(ctx.globals().into_value())
}

fn null<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_null(ctx.clone()))
}

fn empty<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, "")
}

fn visible<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, "visible")
}

fn no<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_bool(ctx.clone(), false))
}

/// `requestIdleCallback(callback)`: at the next tick with no timer due before it, with a
/// deadline whose `timeRemaining()` is what is left of a 50 ms idle period (the spec's most).
fn request_idle<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let Some(f) = args.function(0)? else {
        return Err(Exception::throw_type(ctx, "not a function"));
    };
    let deadline: Object = ctx.eval(
        "(() => { const end = performance.now() + 50; \
         return { didTimeout: false, timeRemaining: () => Math.max(0, end - performance.now()) }; })()",
    )?;
    let entry = rquickjs::Array::new(ctx.clone())?;
    entry.set(0, f)?;
    entry.set(1, deadline)?;
    bind::schedule(ctx, &*shared(ctx)?, entry, 1.0, false)
}

/// `new EventTarget()`, and `super()` of a class that extends it: a target without a node.
pub(crate) fn new_target<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let proto = match target.as_object().map(|t| table::prop(t, "prototype")) {
        Some(Ok(p)) if p.is_object() => p.into_object(),
        _ => None,
    };
    let proto = match proto {
        Some(p) => p,
        None => node::proto(ctx, &s, If::EventTarget)?,
    };
    Ok(Class::instance_proto(NodeObj::window(), proto)?.into_value())
}

// ---- matchMedia ----

/// `matchMedia(query)`: a `MediaQueryList` evaluated as `@media` would be.
fn match_media<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let query = args.string(0)?;
    let matches = evaluate(ctx, &s, &query)?;
    let proto = node::proto(ctx, &s, If::MediaQueryList)?;
    let list = Class::instance_proto(NodeObj::window(), proto)?;
    let data = events::data(ctx, &list)?;
    table::put(&data, "m", string(ctx, &query)?)?;
    table::put(&data, "v", Value::new_bool(ctx.clone(), matches))?;
    let v = list.into_value();
    watch(ctx, &s, &v)?;
    Ok(v)
}

fn evaluate(ctx: &Ctx, s: &Shared, query: &str) -> Result<bool> {
    Ok(cx(ctx, s, |cx| cx.dom.media_matches(query))?.unwrap_or(false))
}

fn list_wrapper<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Wrapper<'js>> {
    Wrapper::from_value(this).map_err(|_| Exception::throw_type(ctx, "not a MediaQueryList"))
}

/// The list's data (its query `m` and last state `v`); a TypeError for anything else.
fn list_data<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Object<'js>> {
    events::data(ctx, &list_wrapper(ctx, this)?)
}

fn list_media<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&list_data(ctx, this)?, "m")
}

fn list_matches<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let query = to_string(list_media(ctx, this)?)?;
    let m = evaluate(ctx, &*shared(ctx)?, &query)?;
    Ok(Value::new_bool(ctx.clone(), m))
}

/// The legacy `addListener(f)`: `addEventListener('change', f)`.
fn add_listener<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let f = args.get(0);
    if f.is_object() {
        events::listen(ctx, &list_wrapper(ctx, this)?, "change", f, false, false)?;
    }
    undefined(ctx)
}

fn remove_listener<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    events::unlisten(ctx, &list_wrapper(ctx, this)?, "change", &args.get(0))?;
    undefined(ctx)
}

/// Keeps `list` for `change` events: the newest first, past the cap those without a listener
/// go first, then the oldest.
fn watch<'js>(ctx: &Ctx<'js>, s: &Shared, list: &Value<'js>) -> Result<()> {
    let mut w = s.watch.borrow_mut();
    if w.lists.len() >= MAX_WATCHED {
        let idle = w
            .lists
            .iter()
            .position(|l| l.clone().restore(ctx).is_ok_and(|l| !listened(&l)));
        w.lists.remove(idle.unwrap_or(0));
        s.meter.sub(LIST_BYTES);
    }
    w.lists.push(Persistent::save(ctx, list.clone()));
    s.meter.add(LIST_BYTES);
    Ok(())
}

/// Whether a list has a `change` listener or handler.
fn listened(list: &Value) -> bool {
    Wrapper::from_value(list).is_ok_and(|w| events::has_listener(&w, "change"))
}

/// Whether the viewport's size changed since the last look (not at the first). Once per
/// tick, outside JS: only a change enters JS ([`fire_changes`]).
pub(crate) fn resized(s: &Shared, d: &dyn Dom) -> bool {
    let size = d.viewport().map(|v| (v.width, v.height));
    let mut w = s.watch.borrow_mut();
    let first = w.size.is_none();
    let changed = size != w.size;
    w.size = size;
    changed && !first
}

/// After a resize: `resize` at the window, then `change` at each kept list whose state
/// changed.
pub(crate) fn fire_changes(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    let lists = s.watch.borrow().lists.clone();
    let window = bind::window(ctx, s)?;
    let ev = events::make(node::proto(ctx, s, If::Event)?, "resize", false, false)?;
    events::deliver(ctx, s, &ev, window, ctx.globals().into_value())?;
    for list in lists {
        let list = list.restore(ctx)?;
        let data = list_data(ctx, &list)?;
        let query = to_string(table::prop(&data, "m")?)?;
        let now = evaluate(ctx, s, &query)?;
        if now == truthy(&table::prop(&data, "v")?) {
            continue;
        }
        table::put(&data, "v", Value::new_bool(ctx.clone(), now))?;
        let ev = events::make(node::proto(ctx, s, If::Event)?, "change", false, false)?;
        table::put(&ev, "matches", Value::new_bool(ctx.clone(), now))?;
        table::put(&ev, "media", string(ctx, &query)?)?;
        let holder = Wrapper::from_value(&list)?;
        events::deliver(ctx, s, &ev, holder, list)?;
    }
    Ok(())
}

// ---- document ----

fn current_script<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let node = s.current_script.get();
    wrap(ctx, &s, node)
}

fn cookie<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let c = bind::dom(ctx, |cx| cx.net.cookie())?;
    string(ctx, &c)
}

fn set_cookie<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let line = to_string(v)?;
    bind::dom(ctx, |cx| cx.net.set_cookie(&line))
}

/// `getElementsByTagName(name)`: `*`, or a plain tag name; anything else matches nothing.
/// A static list, as `children` here (not live).
fn by_tag(d: &dyn Dom, n: NodeHandle, name: &str) -> Result<Vec<NodeHandle>, DomError> {
    let plain = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    match name == "*" || plain {
        true => d.query_selector_all(n, name),
        false => Ok(Vec::new()),
    }
}

/// `getElementsByClassName(names)`: elements with every class in the space-separated list.
fn by_class(d: &dyn Dom, n: NodeHandle, names: &str) -> Result<Vec<NodeHandle>, DomError> {
    let selector: String = names
        .split_ascii_whitespace()
        .map(|c| format!(".{}", super::web::escape_ident(c)))
        .collect();
    match selector.is_empty() {
        true => Ok(Vec::new()),
        false => d.query_selector_all(n, &selector),
    }
}

/// Runs `f` with `node` as `document.currentScript`, then the one before.
pub(crate) fn with_script<R>(s: &Shared, node: Option<NodeHandle>, f: impl FnOnce() -> R) -> R {
    let before = s.current_script.replace(node);
    let r = f();
    s.current_script.set(before);
    r
}
