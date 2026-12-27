//! The window's view and the page-level members the failure census found missing
//! (docs/js/web-apis.md): the viewport's geometry (`innerWidth`, `scrollY`, `screen`),
//! `matchMedia` with `change` events and the window's `resize` when the viewport changes,
//! `requestIdleCallback`, a constructible `EventTarget`, and on the document `referrer`,
//! `defaultView` and `visibilityState`, with `ownerDocument` on nodes.
//!
//! The one table of rows ([`MEMBERS`]) stays here; the bodies of the document's and the
//! elements' rows are in `document.rs` and `performance`'s in `perf.rs`.
//!
//! A `MediaQueryList` is a wrapper without a node (as the window's event target), so the
//! DOM's `addEventListener` and `onchange` serve it; its query and last state are its JS data.
//! The page keeps at most [`MAX_WATCHED`] of them for `change` events, the newest first; the
//! list holds them alive, so the cap bounds what it keeps.

use std::rc::Rc;

use embedded_browser::{Dom, DomRect, JsMeter, NodeHandle, NodeKind};
use rquickjs::{Class, Ctx, Exception, Function, Object, Persistent, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::Shared;
use super::bind::{self, If, On, cx, shared, undefined};
pub(crate) use super::document::with_script;
use super::document::{
    base_uri, by_class, by_tag, cookie, create_element_ns, create_html_document, current_script,
    geom, href, implementation, is_equal_node, made_body, made_by_id, made_head, made_title,
    namespace, no_scroll, node_value, offset_parent, owner_document, set_cookie, set_node_value,
    set_title_of_made,
};
use super::events;
use super::node::{self, NodeObj, Wrapper};
pub(crate) use super::perf::perf_now;
use super::perf::{
    clear_marks, clear_measures, entries, entries_by_name, entries_by_type, mark, measure,
};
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
    Member::get(On::WinDocument, c"URL", Read::Js(super::web::href)),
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
        c"getElementsByName",
        1,
        Method::StrToList(super::document::by_name),
    ),
    Member::method(
        On::WinDocument,
        c"getElementsByClassName",
        1,
        Method::StrToList(by_class),
    ),
    // ---- Node ----
    Member::get(On::WinNode, c"baseURI", Read::Js(base_uri)),
    Member::get(On::WinNode, c"nodeName", Read::Str(node_name)),
    Member::call(On::WinNode, c"isEqualNode", 1, is_equal_node),
    Member::get(On::WinNode, c"ownerDocument", Read::Js(owner_document)),
    // React's hydration compares a text's `nodeValue` with its own and commits text by
    // assigning it.
    Member::prop(
        On::WinNode,
        c"nodeValue",
        Read::Js(node_value),
        Write::Js(set_node_value),
    ),
    // ---- anchor: reflected attributes (`<link>`'s are with its `sheet`, in `cssom.rs`) ----
    Member::prop(On::Anchor, c"href", Read::Js(href), Write::Attr("href")),
    Member::reflect(On::Anchor, c"target", "target"),
    Member::reflect(On::Anchor, c"rel", "rel"),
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
        c"localName",
        Read::Str(|d, n| d.tag(n).unwrap_or_default()),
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
    // An empty XML document is an empty `<html>` tree here, as `createHTMLDocument`'s.
    Member::call(On::DomImpl, c"createDocument", 0, create_html_document),
    Member::call(On::DomImpl, c"hasFeature", 0, |c, _, _| {
        Ok(Value::new_bool(c.clone(), true))
    }),
    // A made document's own view (`document::make_document`): its tree's, not the page's.
    Member::get(On::MadeDoc, c"nodeType", Read::Int(|_, _| 9)),
    Member::get(
        On::MadeDoc,
        c"nodeName",
        Read::Str(|_, _| "#document".into()),
    ),
    Member::get(
        On::MadeDoc,
        c"documentElement",
        Read::Node(super::document::root_element),
    ),
    Member::get(On::MadeDoc, c"head", Read::Node(made_head)),
    Member::get(On::MadeDoc, c"body", Read::Node(made_body)),
    Member::prop(
        On::MadeDoc,
        c"title",
        Read::Str(made_title),
        Write::Js(set_title_of_made),
    ),
    Member::method(
        On::MadeDoc,
        c"getElementById",
        1,
        Method::StrToNode(made_by_id),
    ),
    Member::get(
        On::MadeDoc,
        c"URL",
        Read::Js(|c, _| string(c, "about:blank")),
    ),
    Member::get(
        On::MadeDoc,
        c"documentURI",
        Read::Js(|c, _| string(c, "about:blank")),
    ),
    Member::get(
        On::MadeDoc,
        c"readyState",
        Read::Js(|c, _| string(c, "complete")),
    ),
    Member::get(On::MadeDoc, c"defaultView", Read::Js(null)),
    Member::get(On::MadeDoc, c"location", Read::Js(null)),
    Member::get(On::MadeDoc, c"currentScript", Read::Js(null)),
    Member::get(On::MadeDoc, c"activeElement", Read::Js(null)),
    Member::get(On::MadeDoc, c"ownerDocument", Read::Js(null)),
    Member::prop(
        On::MadeDoc,
        c"cookie",
        Read::Js(empty),
        Write::Js(no_scroll),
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
    // ---- `composed` and `composedPath` without the engine's shadow DOM: events never leave a
    // shadow root there, none exists ----
    #[cfg(not(feature = "js-shadow-dom"))]
    Member::get(On::NoShadowEvent, c"composed", Read::Js(no)),
    #[cfg(not(feature = "js-shadow-dom"))]
    Member::call(On::NoShadowEvent, c"composedPath", 0, empty_path),
    // ---- shadow DOM names without the shim: no roots exist, the accessors say so ----
    #[cfg(not(feature = "js-shadow-shim"))]
    Member::get(On::NoShadowEl, c"shadowRoot", Read::Js(null)),
    #[cfg(not(feature = "js-shadow-shim"))]
    Member::get(On::NoShadowEl, c"assignedSlot", Read::Js(null)),
    #[cfg(not(feature = "js-shadow-shim"))]
    Member::get(On::NoShadowText, c"assignedSlot", Read::Js(null)),
    #[cfg(not(feature = "js-shadow-shim"))]
    Member::get(On::NoShadowRoot, c"host", Read::Js(null)),
    #[cfg(not(feature = "js-shadow-shim"))]
    Member::get(On::NoShadowRoot, c"mode", Read::Js(empty)),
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
    #[cfg(not(feature = "js-shadow-dom"))]
    table::install(ctx, &node::proto(ctx, s, If::Event)?, On::NoShadowEvent)?;
    #[cfg(not(feature = "js-shadow-shim"))]
    {
        table::install(ctx, &node::proto(ctx, s, If::Element)?, On::NoShadowEl)?;
        table::install(ctx, &node::proto(ctx, s, If::Text)?, On::NoShadowText)?;
        table::install(ctx, &node::proto(ctx, s, If::ShadowRoot)?, On::NoShadowRoot)?;
    }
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

#[cfg(not(feature = "js-shadow-dom"))]
fn empty_path<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Ok(rquickjs::Array::new(ctx.clone())?.into_value())
}

fn node_name(d: &dyn Dom, n: NodeHandle) -> String {
    match d.kind(n) {
        Some(NodeKind::Element) => d.tag(n).unwrap_or_default().to_ascii_uppercase(),
        Some(NodeKind::Text) => "#text".into(),
        Some(NodeKind::Comment) => "#comment".into(),
        Some(NodeKind::Document) => "#document".into(),
        Some(NodeKind::Fragment) => "#document-fragment".into(),
        _ => String::new(),
    }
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
