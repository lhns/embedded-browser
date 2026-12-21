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
use rquickjs::{Class, Ctx, Exception, Function, Object, Persistent, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::Shared;
use super::bind::{self, If, On, cx, shared, undefined, wrap};
use super::events;
use super::node::{self, NodeObj, Wrapper};
use super::table::{self, Argv, Member, Method, Read, Stub, Write, string, to_string, truthy};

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
    // The view's numbers are `[Replaceable]`: a page's own `var scrollY` replaces them.
    Member::prop(
        On::WinGlobal,
        c"innerWidth",
        Read::Js(|c, _| view(c, |v| v.width)),
        Write::Replace,
    ),
    Member::prop(
        On::WinGlobal,
        c"innerHeight",
        Read::Js(|c, _| view(c, |v| v.height)),
        Write::Replace,
    ),
    Member::prop(
        On::WinGlobal,
        c"outerWidth",
        Read::Js(|c, _| view(c, |v| v.width)),
        Write::Replace,
    ),
    Member::prop(
        On::WinGlobal,
        c"outerHeight",
        Read::Js(|c, _| view(c, |v| v.height)),
        Write::Replace,
    ),
    Member::prop(
        On::WinGlobal,
        c"scrollX",
        Read::Js(|c, _| view(c, |v| v.x)),
        Write::Replace,
    ),
    Member::prop(
        On::WinGlobal,
        c"scrollY",
        Read::Js(|c, _| view(c, |v| v.y)),
        Write::Replace,
    ),
    Member::prop(
        On::WinGlobal,
        c"pageXOffset",
        Read::Js(|c, _| view(c, |v| v.x)),
        Write::Replace,
    ),
    Member::prop(
        On::WinGlobal,
        c"pageYOffset",
        Read::Js(|c, _| view(c, |v| v.y)),
        Write::Replace,
    ),
    // One device pixel per CSS px (the core's model).
    Member::prop(
        On::WinGlobal,
        c"devicePixelRatio",
        Read::Js(|c, _| Ok(Value::new_int(c.clone(), 1))),
        Write::Replace,
    ),
    // No frames: the window is its own top and parent.
    Member::get(On::WinGlobal, c"top", Read::Js(global)),
    Member::prop(On::WinGlobal, c"parent", Read::Js(global), Write::Replace),
    Member::prop(On::WinGlobal, c"frames", Read::Js(global), Write::Replace),
    Member::get(On::WinGlobal, c"frameElement", Read::Js(null)),
    Member::call(On::WinGlobal, c"matchMedia", 1, match_media),
    Member::prop(
        On::WinGlobal,
        c"origin",
        Read::Url(|u| u.origin().ascii_serialization()),
        Write::Replace,
    ),
    // `window.name`: a plain property, empty at first (no browsing context names here).
    Member::prop(
        On::WinGlobal,
        c"name",
        Read::Js(window_name),
        Write::Js(set_window_name),
    ),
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
    Member::call(On::WinDocument, c"createElementNS", 2, create_element_ns),
    Member::get(
        On::WinDocument,
        c"scripts",
        Read::List(|d, n| by_tag(d, n, "script").unwrap_or_default()),
    ),
    Member::call(On::WinDocument, c"createEvent", 1, events::create_event),
    Member::get(On::WinDocument, c"implementation", Read::Js(implementation)),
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
    Member::get(On::WinNode, c"baseURI", Read::Js(base_uri)),
    Member::call(On::WinNode, c"isEqualNode", 1, is_equal_node),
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
    // CSSOM View's geometry from the last layout (as `getBoundingClientRect`): the border box
    // stands in for the padding and content boxes, the offset parent is the page, and only the
    // root and the body scroll (with the page).
    Member::get(
        On::WinElement,
        c"offsetWidth",
        Read::Js(|c, t| geom(c, t, |_, b, _| b.width)),
    ),
    Member::get(
        On::WinElement,
        c"offsetHeight",
        Read::Js(|c, t| geom(c, t, |_, b, _| b.height)),
    ),
    Member::get(
        On::WinElement,
        c"offsetTop",
        Read::Js(|c, t| geom(c, t, |_, b, _| b.y)),
    ),
    Member::get(
        On::WinElement,
        c"offsetLeft",
        Read::Js(|c, t| geom(c, t, |_, b, _| b.x)),
    ),
    Member::get(On::WinElement, c"offsetParent", Read::Node(offset_parent)),
    Member::get(
        On::WinElement,
        c"clientWidth",
        Read::Js(|c, t| geom(c, t, |r, b, v| if r { v.width } else { b.width })),
    ),
    Member::get(
        On::WinElement,
        c"clientHeight",
        Read::Js(|c, t| geom(c, t, |r, b, v| if r { v.height } else { b.height })),
    ),
    Member::konst(On::WinElement, c"clientTop", 0),
    Member::konst(On::WinElement, c"clientLeft", 0),
    Member::get(
        On::WinElement,
        c"scrollWidth",
        Read::Js(|c, t| {
            geom(
                c,
                t,
                |r, b, v| if r { b.width.max(v.width) } else { b.width },
            )
        }),
    ),
    Member::get(
        On::WinElement,
        c"scrollHeight",
        Read::Js(|c, t| {
            geom(
                c,
                t,
                |r, b, v| if r { b.height.max(v.height) } else { b.height },
            )
        }),
    ),
    Member::prop(
        On::WinElement,
        c"scrollTop",
        Read::Js(|c, t| geom(c, t, |r, _, v| if r { v.y } else { 0.0 })),
        Write::Js(no_scroll),
    ),
    Member::prop(
        On::WinElement,
        c"scrollLeft",
        Read::Js(|c, t| geom(c, t, |r, _, v| if r { v.x } else { 0.0 })),
        Write::Js(no_scroll),
    ),
    Member::get(On::WinElement, c"namespaceURI", Read::Js(namespace)),
    // Elements do not scroll their own content (only the page scrolls): logged stubs.
    Member::method(
        On::WinElement,
        c"scrollTo",
        0,
        Method::Stub("Element.scrollTo", Stub::Undefined),
    ),
    Member::method(
        On::WinElement,
        c"scrollBy",
        0,
        Method::Stub("Element.scrollBy", Stub::Undefined),
    ),
    Member::get(
        On::WinElement,
        c"previousElementSibling",
        Read::Node(|d, n| super::dom_api::element_sibling(d, n, false)),
    ),
    Member::call(
        On::CustomEvent,
        c"initCustomEvent",
        1,
        events::init_custom_event,
    ),
    // ---- DOMImplementation and the documents it makes ----
    Member::call(On::DomImpl, c"createHTMLDocument", 0, create_html_document),
    Member::call(On::DomImpl, c"hasFeature", 0, |c, _, _| {
        Ok(Value::new_bool(c.clone(), true))
    }),
    Member::get(On::MadeDoc, c"documentElement", Read::Node(|_, n| Some(n))),
    Member::get(
        On::MadeDoc,
        c"head",
        Read::Node(|d, n| child_tag(d, n, "head")),
    ),
    Member::get(
        On::MadeDoc,
        c"body",
        Read::Node(|d, n| child_tag(d, n, "body")),
    ),
    // ---- performance: the user timing marks and measures ----
    Member::call(On::Performance, c"mark", 1, mark),
    Member::call(On::Performance, c"measure", 1, measure),
    Member::call(On::Performance, c"getEntries", 0, entries),
    Member::call(On::Performance, c"getEntriesByName", 1, entries_by_name),
    Member::call(On::Performance, c"getEntriesByType", 1, entries_by_type),
    Member::call(On::Performance, c"clearMarks", 0, clear_marks),
    Member::call(On::Performance, c"clearMeasures", 0, clear_measures),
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
    if let Ok(perf) = g.get::<_, Object>("performance") {
        table::install(ctx, &perf, On::Performance)?;
        let now: Value = perf.get("now")?;
        bind::keep(ctx, s, bind::Keep::PerfNow, now);
    }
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

/// `requestIdleCallback(callback)`: a 1 ms timer that calls `callback` with a deadline whose
/// `timeRemaining()` is what is left of a 50 ms idle period (the spec's most), by the host's
/// clock, so a page that replaces `performance.now` cannot move it.
fn request_idle<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let Some(f) = args.function(0)? else {
        return Err(Exception::throw_type(ctx, "not a function"));
    };
    let end = perf_now(ctx)? + 50.0;
    let deadline = Object::new(ctx.clone())?;
    table::put(&deadline, "didTimeout", Value::new_bool(ctx.clone(), false))?;
    let remaining = Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> Result<f64> {
        Ok((end - perf_now(&ctx)?).max(0.0))
    })?;
    table::put(&deadline, "timeRemaining", remaining.into_value())?;
    let entry = rquickjs::Array::new(ctx.clone())?;
    table::put_item(&entry, 0, f.into_value())?;
    table::put_item(&entry, 1, deadline.into_value())?;
    bind::schedule(ctx, &*shared(ctx)?, entry, 1.0, false)
}

/// `new EventTarget()`, and `super()` of a class that extends it: a target without a node.
pub(crate) fn new_target<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let proto = node::new_target_proto(ctx, &s, target, If::EventTarget)?;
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

/// The cookies of the document's URL now (after `pushState` too).
fn cookie<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let url = super::web::current(ctx)?;
    let c = bind::dom(ctx, |cx| cx.net.cookie(url.as_str()))?;
    string(ctx, &c)
}

fn set_cookie<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let line = to_string(v)?;
    let url = super::web::current(ctx)?;
    bind::dom(ctx, |cx| cx.net.set_cookie(url.as_str(), &line))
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

// ---- document.implementation ----

/// `document.implementation`, made on first use and kept on the document's wrapper.
fn implementation<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let w = Wrapper::from_value(this).map_err(|_| Exception::throw_type(ctx, "not a Document"))?;
    let data = events::data(ctx, &w)?;
    let v = table::prop(&data, "impl")?;
    if v.is_object() {
        return Ok(v);
    }
    let o = Object::new(ctx.clone())?;
    table::install(ctx, &o, On::DomImpl)?;
    table::put(&data, "impl", o.clone().into_value())?;
    Ok(o.into_value())
}

/// `createHTMLDocument(title)`: a detached `<html>` with a head (and its title) and a body. The
/// DOM has one document, so this is an element tree whose wrapper has `Document`'s members;
/// what it makes (`createElement`) belongs to the page's document.
fn create_html_document<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let title = match args.get(0) {
        v if v.is_undefined() => None,
        v => Some(to_string(v)?),
    };
    let html = super::dom_api::mutate(ctx, &s, &mut |d| {
        let html = d.create_element("html")?;
        let head = d.create_element("head")?;
        let body = d.create_element("body")?;
        d.insert_before(html, head, None)?;
        d.insert_before(html, body, None)?;
        if let Some(t) = &title {
            let el = d.create_element("title")?;
            let text = d.create_text(t)?;
            d.insert_before(el, text, None)?;
            d.insert_before(head, el, None)?;
        }
        Ok(Some(html))
    })?;
    let html = html.ok_or_else(|| Exception::throw_internal(ctx, "no document"))?;
    node::note_root(&s, html);
    let proto = node::proto(ctx, &s, If::MadeDocument)?;
    Ok(node::wrapper(ctx, &s, html, None, proto, false)?.into_value())
}

fn child_tag(d: &dyn Dom, n: NodeHandle, tag: &str) -> Option<NodeHandle> {
    d.children(n)
        .into_iter()
        .find(|&c| d.tag(c).as_deref() == Some(tag))
}

// ---- window.name, baseURI ----

fn window_name<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    match bind::kept(ctx, &*shared(ctx)?, bind::Keep::WindowName)? {
        Some(v) => Ok(v),
        None => string(ctx, ""),
    }
}

fn set_window_name<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let name = string(ctx, &to_string(v)?)?;
    bind::keep(ctx, &*shared(ctx)?, bind::Keep::WindowName, name);
    Ok(())
}

/// `baseURI`: the first `<base href>` against the page's URL, else the page's URL.
fn base_uri<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let url = bind::dom(ctx, |cx| {
        let page = cx.net.page_url().to_owned();
        let d = &*cx.dom;
        let href = d
            .query_selector(d.document(), "base[href]")
            .ok()
            .flatten()
            .and_then(|b| d.attr(b, "href"));
        match (url::Url::parse(&page), href) {
            (Ok(base), Some(h)) => base.join(&h).map(String::from).unwrap_or(page),
            _ => page,
        }
    })?;
    string(ctx, &url)
}

// ---- element geometry ----

/// A number from the element's border box, whether it is the root or the body (which report
/// the viewport and the page's scroll) and the viewport; rounded as the `offset*` and
/// `client*` integers are. 0 without a box.
fn geom<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    f: fn(bool, DomRect, DomRect) -> f32,
) -> Result<Value<'js>> {
    let v = bind::on_node(ctx, this, |d, n| {
        let root = Some(n) == d.document_element() || d.tag(n).as_deref() == Some("body");
        let b = d.border_box(n).unwrap_or_default();
        f(root, b, d.viewport().unwrap_or_default())
    })?
    .unwrap_or(0.0);
    Ok(Value::new_number(ctx.clone(), f64::from(v.round())))
}

/// The body, for any element below it (positions are the page's); `null` for the root and
/// the body.
fn offset_parent(d: &dyn Dom, n: NodeHandle) -> Option<NodeHandle> {
    let body = d.query_selector(d.document(), "body").ok().flatten()?;
    let mut p = d.parent(n);
    while let Some(x) = p {
        if x == body {
            return Some(body);
        }
        p = d.parent(x);
    }
    None
}

/// Setting an element's scroll offset: elements do not scroll here.
fn no_scroll<'js>(_ctx: &Ctx<'js>, _this: &Value<'js>, _v: Value<'js>) -> Result<()> {
    Ok(())
}

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MATH_NS: &str = "http://www.w3.org/1998/Math/MathML";

/// `namespaceURI`: SVG inside `<svg>`, MathML inside `<math>` (up to a `foreignObject`), else
/// HTML. The DOM keeps no namespace, so it is the HTML parser's rule.
fn namespace<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let ns = bind::on_node(ctx, this, |d, n| {
        let mut x = Some(n);
        while let Some(e) = x {
            match d.tag(e).as_deref() {
                Some("svg") => return SVG_NS,
                Some("math") => return MATH_NS,
                Some("foreignobject") | Some("foreignObject") if e != n => return HTML_NS,
                _ => {}
            }
            x = d.parent(e);
        }
        HTML_NS
    })?;
    match ns {
        Some(ns) => string(ctx, ns),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

/// `createElementNS(ns, name)`: the DOM keeps one kind of element, so the local name, in
/// lower case for HTML; the namespace shows through `namespaceURI` by where it is put.
fn create_element_ns<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let ns = args.get(0);
    let name = args.string(1)?;
    let local = name.rsplit(':').next().unwrap_or(&name).to_owned();
    let html = ns.is_null() || ns.is_undefined() || to_string(ns)? == HTML_NS;
    let local = if html {
        local.to_ascii_lowercase()
    } else {
        local
    };
    let s = shared(ctx)?;
    if html && let Some(v) = super::wc::construct(ctx, &s, &local)? {
        return Ok(v);
    }
    let n = super::dom_api::mutate(ctx, &s, &mut |d| d.create_element(&local).map(Some))?;
    super::dom_api::created(ctx, &s, n)
}

/// `isEqualNode(other)`: the same kind, name, attributes (in any order) and text, and equal
/// children in order.
fn is_equal_node<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let other = args.get(0);
    let Some(b) = Wrapper::from_value(&other)
        .ok()
        .and_then(|w| w.borrow().node)
    else {
        return Ok(Value::new_bool(ctx.clone(), false));
    };
    let eq = bind::on_node(ctx, this, |d, a| equal(d, a, b))?.unwrap_or(false);
    Ok(Value::new_bool(ctx.clone(), eq))
}

/// Pairs of nodes still to compare sit on an explicit stack: the tree's depth is the page's.
fn equal(d: &dyn Dom, a: NodeHandle, b: NodeHandle) -> bool {
    let mut todo = vec![(a, b)];
    while let Some((a, b)) = todo.pop() {
        if a == b {
            continue;
        }
        if d.kind(a) != d.kind(b) || d.tag(a) != d.tag(b) {
            return false;
        }
        match d.kind(a) {
            Some(NodeKind::Text) | Some(NodeKind::Comment) => {
                if d.text(a) != d.text(b) {
                    return false;
                }
                continue;
            }
            _ => {}
        }
        let (mut x, mut y) = (d.attrs(a), d.attrs(b));
        x.sort();
        y.sort();
        if x != y {
            return false;
        }
        let (ca, cb) = (d.children(a), d.children(b));
        if ca.len() != cb.len() {
            return false;
        }
        todo.extend(ca.into_iter().zip(cb));
    }
    true
}

// ---- performance ----

/// The `PerformanceTiming` names `measure` takes for a mark.
const NAVIGATION_TIMING: &[&str] = &[
    "navigationStart",
    "fetchStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

/// The most marks and measures a page keeps; past it the oldest go.
const MAX_PERF_ENTRIES: u32 = 256;

/// The timeline, made on first use.
fn timeline<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<rquickjs::Array<'js>> {
    if let Some(a) = bind::kept(ctx, s, bind::Keep::PerfEntries)?.and_then(|v| v.into_array()) {
        return Ok(a);
    }
    let a = rquickjs::Array::new(ctx.clone())?;
    bind::keep(ctx, s, bind::Keep::PerfEntries, a.clone().into_value());
    Ok(a)
}

/// The time origin's clock: the engine's `performance.now` as it was at install.
pub(crate) fn perf_now(ctx: &Ctx) -> Result<f64> {
    let now = bind::kept(ctx, &*shared(ctx)?, bind::Keep::PerfNow)?;
    match now.as_ref().and_then(|v| v.as_function()) {
        Some(f) => f.call(()),
        None => Ok(0.0),
    }
}

/// Adds `{name, entryType, startTime, duration, detail}` to the timeline and returns it.
fn add_entry<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    kind: &str,
    start: f64,
    duration: f64,
    detail: Value<'js>,
) -> Result<Value<'js>> {
    let e = Object::new(ctx.clone())?;
    table::put(&e, "name", string(ctx, name)?)?;
    table::put(&e, "entryType", string(ctx, kind)?)?;
    table::put(&e, "startTime", Value::new_float(ctx.clone(), start))?;
    table::put(&e, "duration", Value::new_float(ctx.clone(), duration))?;
    let detail = match detail.is_undefined() {
        true => Value::new_null(ctx.clone()),
        false => detail,
    };
    table::put(&e, "detail", detail)?;
    let s = shared(ctx)?;
    let mut list = timeline(ctx, &s)?;
    if list.len() as u32 >= MAX_PERF_ENTRIES {
        // The oldest goes: a new list of the rest (no page code runs, as `shift` might).
        let rest = rquickjs::Array::new(ctx.clone())?;
        for i in 1..list.len() {
            table::put_item(&rest, i - 1, table::item(&list, i)?)?;
        }
        bind::keep(ctx, &s, bind::Keep::PerfEntries, rest.clone().into_value());
        list = rest;
    }
    table::put_item(&list, list.len(), e.clone().into_value())?;
    Ok(e.into_value())
}

/// `mark(name, {startTime, detail})`.
fn mark<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let opts = args.get(1).into_object();
    let opt = |k: &str| match &opts {
        Some(o) => table::prop(o, k),
        None => Ok(Value::new_undefined(ctx.clone())),
    };
    let start = match opt("startTime")?.as_number() {
        Some(t) => t,
        None => perf_now(ctx)?,
    };
    add_entry(ctx, &name, "mark", start, 0.0, opt("detail")?)
}

/// The time of a mark by name (its latest), or a number as is.
fn mark_time(ctx: &Ctx, v: &Value) -> Result<Option<f64>> {
    if v.is_undefined() {
        return Ok(None);
    }
    if let Some(t) = v.as_number() {
        return Ok(Some(t));
    }
    let name = to_string(v.clone())?;
    // A Navigation Timing name: the time origin stands in for all of them.
    if NAVIGATION_TIMING.contains(&name.as_str()) {
        return Ok(Some(0.0));
    }
    let list = timeline(ctx, &*shared(ctx)?)?;
    for i in (0..list.len()).rev() {
        let e: Object = list.get(i)?;
        if to_string(table::prop(&e, "entryType")?)? == "mark"
            && to_string(table::prop(&e, "name")?)? == name
        {
            return Ok(table::prop(&e, "startTime")?.as_number());
        }
    }
    Err(Exception::throw_syntax(
        ctx,
        &format!("measure: no mark named '{name}'"),
    ))
}

/// `measure(name, start, end)` and `measure(name, {start, end, duration, detail})`: from the
/// start mark (or 0) to the end mark (or now).
fn measure<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let first = args.get(1);
    let (start, end, detail) = match first.as_object().filter(|_| !first.is_string()) {
        Some(o) => {
            let start = mark_time(ctx, &table::prop(o, "start")?)?;
            let duration = table::prop(o, "duration")?.as_number();
            let end = match (mark_time(ctx, &table::prop(o, "end")?)?, start, duration) {
                (Some(e), _, _) => Some(e),
                (None, Some(s), Some(d)) => Some(s + d),
                _ => None,
            };
            (start, end, table::prop(o, "detail")?)
        }
        None => (
            mark_time(ctx, &first)?,
            mark_time(ctx, &args.get(2))?,
            Value::new_undefined(ctx.clone()),
        ),
    };
    let start = start.unwrap_or(0.0);
    let end = match end {
        Some(e) => e,
        None => perf_now(ctx)?,
    };
    add_entry(ctx, &name, "measure", start, end - start, detail)
}

/// The timeline's entries that `keep` accepts (name, type), as a new array.
fn filtered<'js>(ctx: &Ctx<'js>, keep: impl Fn(&str, &str) -> bool) -> Result<Value<'js>> {
    let list = timeline(ctx, &*shared(ctx)?)?;
    let out = rquickjs::Array::new(ctx.clone())?;
    for i in 0..list.len() {
        let e: Object = list.get(i)?;
        let name = to_string(table::prop(&e, "name")?)?;
        let kind = to_string(table::prop(&e, "entryType")?)?;
        if keep(&name, &kind) {
            table::put_item(&out, out.len(), e.into_value())?;
        }
    }
    Ok(out.into_value())
}

fn entries<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, _args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    filtered(ctx, |_, _| true)
}

fn entries_by_name<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let kind = match args.get(1) {
        v if v.is_undefined() => None,
        v => Some(to_string(v)?),
    };
    filtered(ctx, |n, k| {
        n == name && kind.as_deref().is_none_or(|t| t == k)
    })
}

fn entries_by_type<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let kind = args.string(0)?;
    filtered(ctx, |_, k| k == kind)
}

/// Drops the entries of `kind` (named `name`, or all).
fn clear<'js>(ctx: &Ctx<'js>, kind: &str, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let name = match args.get(0) {
        v if v.is_undefined() => None,
        v => Some(to_string(v)?),
    };
    let kept = filtered(ctx, |n, k| {
        k != kind || name.as_deref().is_some_and(|x| x != n)
    })?;
    bind::keep(ctx, &*shared(ctx)?, bind::Keep::PerfEntries, kept);
    undefined(ctx)
}

fn clear_marks<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    clear(ctx, "mark", args)
}

fn clear_measures<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    clear(ctx, "measure", args)
}
