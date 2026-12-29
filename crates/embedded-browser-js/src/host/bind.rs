//! The glue between QuickJS and the core's `Dom` facade: the registration lists ([`MEMBERS`],
//! [`IFACES`]), the globals, timers and console, and the helpers member bodies share
//! (docs/js/j2-design.md, sections 3, 5 and 12).
//!
//! Members are rows of [`MEMBERS`], served by the trampolines in `table.rs` (the binding
//! pattern, docs/js/j2-design.md section 12): facade rows are plain functions over `Dom`, `Js`
//! rows are bodies that find the host's state in the runtime's userdata. The DOM bodies live in
//! `dom_api.rs`, events in `events.rs`, wrappers and anchors in `node.rs`, the style, dataset
//! and class-list views in `views.rs`, the stub-and-log table in `stubs.rs`.

use std::any::Any;
use std::ffi::c_int;
use std::rc::Rc;
use std::time::Instant;

use embedded_browser::{Dom, DomError, HostCx, NodeHandle, NodeKind};
use rquickjs::{
    Array, Class, Ctx, Exception, Function, JsLifetime, Object, Persistent, Result, Value,
};

use super::Shared;
use super::dom_api as api;
use super::events as ev;
use super::form;
use super::node::{self, NodeObj, Wrapper};
use super::stubs;
use super::table::{self, Iface, Member, Method, Read, Stub, Write};
pub(crate) use super::timers::{call_timer, clear_timer, request_frame, schedule};
use super::timers::{set_interval, set_timeout};
use super::views;
use super::web::{self, console_debug, console_error, console_info, console_warn};

pub(crate) use super::node::DomState;

/// The host's state in the runtime, for the bindings.
struct HostData(Rc<Shared>);

// SAFETY: no JS lifetime inside.
unsafe impl<'js> JsLifetime<'js> for HostData {
    type Changed<'to> = HostData;
}

/// The host's state, from inside a binding.
pub(crate) fn shared(ctx: &Ctx) -> Result<Rc<Shared>> {
    ctx.userdata::<HostData>()
        .map(|d| d.0.clone())
        .ok_or_else(|| Exception::throw_internal(ctx, "no host"))
}

/// `f` with the core's context; a JS error outside an entry (which cannot happen while the
/// host only runs JS inside entries).
pub(crate) fn cx<R>(ctx: &Ctx, s: &Shared, f: impl FnOnce(&mut HostCx) -> R) -> Result<R> {
    s.with_cx(f)
        .ok_or_else(|| Exception::throw_internal(ctx, "no document"))
}

/// `f` with the core's context, from inside a binding.
pub(crate) fn dom<R>(ctx: &Ctx, f: impl FnOnce(&mut HostCx) -> R) -> Result<R> {
    cx(ctx, &*shared(ctx)?, f)
}

/// The JS exception for a facade error.
pub(crate) fn dom_error(ctx: &Ctx, e: DomError) -> rquickjs::Error {
    let text = e.to_string();
    match e {
        DomError::HeapExhausted => Exception::throw_range(ctx, &text),
        DomError::Syntax(_) => Exception::throw_dom(ctx, "SyntaxError", &text),
        DomError::Hierarchy => Exception::throw_dom(ctx, "HierarchyRequestError", &text),
        DomError::NotFound => Exception::throw_dom(ctx, "NotFoundError", &text),
        DomError::Cssom(name) => Exception::throw_dom(ctx, name, &text),
        _ => Exception::throw_message(ctx, &text),
    }
}

/// The wrapper of `node`, made on first use; `null` for a handle that no longer resolves.
pub(crate) fn wrap<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    node: Option<NodeHandle>,
) -> Result<Value<'js>> {
    match node.map(|n| node::wrap(ctx, s, n)).transpose()?.flatten() {
        Some(w) => Ok(w.into_value()),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

/// The window's event target (its listeners and handlers; `this` for them is the global).
pub(crate) fn window<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<Wrapper<'js>> {
    let w = s.dom.borrow().window.borrow().clone();
    w.ok_or_else(|| Exception::throw_internal(ctx, "no window"))?
        .restore(ctx)
}

/// Values the bindings keep, by index into `DomState::kept`.
#[derive(Clone, Copy)]
pub(crate) enum Keep {
    /// The page's original `Function`, which compiles inline handlers.
    Function,
    /// `Promise.prototype.then` and `Function.prototype.bind` as installed: the streams call
    /// these, not whatever the page left on the prototypes (`net/readable.rs`).
    PromiseThen,
    FnBind,
    /// The page's original `Proxy`, for the stub.
    Proxy,
    /// The stub's handler.
    StubTraps,
    /// The stub, made on first use.
    Stub,
    ClassListMethods,
    AttributesMethods,
    /// The prototype of `Attr` objects (`views::AttrNode`).
    AttrProto,
    /// `navigator.languages`, made on first use: one frozen list.
    Languages,
    /// `Object.prototype`, for the names a `NamedNodeMap` inherits.
    ObjectProto,
    StyleMethods,
    ComputedMethods,
    /// The `location` object.
    Location,
    /// The performance timeline's marks and measures (`perf.rs`).
    PerfEntries,
    /// `window.name` once set.
    WindowName,
    /// The engine's own `performance.now`, which the page cannot replace.
    PerfNow,
    /// `Reflect.get`, for the form's trap.
    ReflectGet,
    // The web-component features (`wc.rs`).
    /// The hidden-state symbol of their plain objects.
    #[cfg(any(
        feature = "js-custom-elements",
        feature = "js-dom-traversal",
        feature = "js-shadow-shim"
    ))]
    Slot,
    /// The definitions' constructors and callbacks.
    #[cfg(feature = "js-custom-elements")]
    Defs,
    /// The prototypes of the `Intl` constructors (`intl.rs`), in its `CLASSES` order.
    #[cfg(feature = "js-intl")]
    IntlDtf,
    #[cfg(feature = "js-intl")]
    IntlNf,
    #[cfg(feature = "js-intl")]
    IntlPr,
    #[cfg(feature = "js-intl")]
    IntlRtf,
    #[cfg(feature = "js-intl")]
    IntlLf,
    #[cfg(feature = "js-intl")]
    IntlDn,
    #[cfg(feature = "js-intl")]
    IntlDur,
    #[cfg(feature = "js-intl")]
    IntlCollator,
    #[cfg(feature = "js-intl")]
    IntlLocale,
    /// `Number.prototype.valueOf` and `BigInt.prototype.valueOf`, for `toLocaleString`.
    #[cfg(feature = "js-intl")]
    IntlNumValueOf,
    #[cfg(feature = "js-intl")]
    IntlBigValueOf,
    /// The reaction queue.
    #[cfg(feature = "js-custom-elements")]
    CeQueue,
    /// The elements being upgraded.
    #[cfg(feature = "js-custom-elements")]
    CeStack,
    /// `whenDefined`'s promises, by name.
    #[cfg(feature = "js-custom-elements")]
    WhenDefined,
    #[cfg(feature = "js-custom-elements")]
    SetCtor,
    #[cfg(feature = "js-custom-elements")]
    InternalsProto,
    #[cfg(feature = "js-custom-elements")]
    StatesProto,
    #[cfg(feature = "js-dom-traversal")]
    WalkerProto,
    /// Set once a shadow root exists on the page.
    #[cfg(all(feature = "js-shadow-shim", not(feature = "js-shadow-dom")))]
    ShadowAny,
    /// The page's original `queueMicrotask`, which `slotchange` and the mutation records are
    /// delivered from.
    QueueMicrotask,
    /// The shim's document styles by scoped text.
    #[cfg(all(feature = "js-shadow-shim", not(feature = "js-shadow-dom")))]
    Styles,
}

pub(crate) fn kept<'js>(ctx: &Ctx<'js>, s: &Shared, k: Keep) -> Result<Option<Value<'js>>> {
    let v = s
        .dom
        .borrow()
        .kept
        .borrow()
        .get(k as usize)
        .cloned()
        .flatten();
    v.map(|v| v.restore(ctx)).transpose()
}

pub(crate) fn keep<'js>(ctx: &Ctx<'js>, s: &Shared, k: Keep, v: Value<'js>) {
    let p = Persistent::save(ctx, v);
    let st = s.dom.borrow();
    let mut kept = st.kept.borrow_mut();
    if kept.len() <= k as usize {
        kept.resize(k as usize + 1, None);
    }
    let old = kept[k as usize].replace(p);
    drop(kept);
    drop(st);
    drop(old);
}

/// Where a member is defined. Each object's rows are contiguous in [`MEMBERS`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum On {
    Global,
    Console,
    Node,
    Element,
    Document,
    Event,
    EventTarget,
    Handlers,
    SubmitEvent,
    File,
    #[cfg(not(feature = "js-shadow-dom"))]
    NoShadowEvent,
    #[cfg(not(feature = "js-shadow-shim"))]
    NoShadowEl,
    #[cfg(not(feature = "js-shadow-shim"))]
    NoShadowText,
    #[cfg(not(feature = "js-shadow-shim"))]
    NoShadowRoot,
    MouseEvent,
    NodeList,
    HTMLElement,
    Control,
    Input,
    Form,
    Template,
    Dialog,
    Table,
    /// The attributes an `<img>`'s image selection reads, which lazy loaders set.
    Image,
    /// The attributes a `<picture>`'s `<source>` is chosen by.
    Source,
    /// `src` and `type` of a script element, which chunk loaders set before inserting it.
    #[cfg(feature = "js-modules")]
    Script,
    CharData,
    DOMParser,
    StubTraps,
    ClassListMethods,
    AttributesMethods,
    AttrProto,
    StyleMethods,
    ComputedMethods,
    // The network objects (`net.rs`).
    Net,
    Target,
    NetEvent,
    Pairs,
    Params,
    Url,
    Signal,
    Controller,
    Xhr,
    XhrK,
    Request,
    Response,
    Es,
    EsK,
    Ws,
    WsK,
    Stream,
    Reader,
    Ctl,
    Iter,
    /// `Node.TEXT_NODE` and the other node types.
    NodeK,
    // Phase 3 (`web.rs`).
    SelectEl,
    OptionEl,
    Location,
    History,
    Storage,
    Navigator,
    Crypto,
    Css,
    XPath,
    FormTraps,
    WebGlobal,
    // The window's view and the page-level members (`window.rs`).
    WinGlobal,
    Screen,
    MediaList,
    WinDocument,
    WinNode,
    WinElement,
    WinCharData,
    MadeDoc,
    DomImpl,
    CustomEvent,
    Performance,
    // The layout observers (`observe.rs`).
    IntersectionObs,
    ResizeObs,
    IntersectionEntry,
    MutationObs,
    // `encoding.rs`.
    TextEncoder,
    TextDecoder,
    // CSSOM (`cssom.rs`).
    StyleEl,
    LinkEl,
    /// `href`, `target` and `rel` of `<a>` (`window.rs`).
    Anchor,
    CssDoc,
    SheetM,
    SheetListM,
    RuleListM,
    MediaM,
    RuleM,
    GroupM,
    StyleRuleM,
    CondM,
    ImportM,
    FontFaceM,
    KeyframesM,
    KeyframeM,
    DeclM,
    CssTraps,
    // The web-component features (`wc.rs`).
    #[cfg(feature = "js-custom-elements")]
    CeRegistry,
    #[cfg(feature = "js-custom-elements")]
    CeGlobal,
    #[cfg(feature = "js-custom-elements")]
    CeElement,
    #[cfg(feature = "js-custom-elements")]
    Internals,
    #[cfg(feature = "js-dom-traversal")]
    TravDocument,
    #[cfg(feature = "js-dom-traversal")]
    TravElement,
    #[cfg(feature = "js-dom-traversal")]
    TravNode,
    #[cfg(feature = "js-dom-traversal")]
    TravGlobal,
    #[cfg(feature = "js-dom-traversal")]
    Walker,
    #[cfg(feature = "js-dom-traversal")]
    NodeFilterK,
    #[cfg(feature = "js-shadow-shim")]
    ShadowElement,
    #[cfg(feature = "js-shadow-shim")]
    ShadowRootR,
    #[cfg(feature = "js-shadow-shim")]
    ShadowDoc,
    /// `replaceSync` and `replace` of a constructed sheet.
    #[cfg(feature = "js-shadow-shim")]
    Sheet,
    /// `Event.composed`, `eventPhase` and `composedPath`.
    #[cfg(feature = "js-shadow-dom")]
    ShadowEvent,
    /// `Text.assignedSlot`.
    #[cfg(feature = "js-shadow-shim")]
    ShadowText,
    /// `CustomStateSet`'s writes.
    #[cfg(feature = "js-shadow-dom")]
    CeStates,
    // The native `Intl` (`intl.rs`).
    #[cfg(feature = "js-intl")]
    IntlNs,
    /// `supportedLocalesOf`, on each constructor.
    #[cfg(feature = "js-intl")]
    IntlStatic,
    /// `resolvedOptions`, on each prototype but `Locale`'s.
    #[cfg(feature = "js-intl")]
    IntlResolved,
    #[cfg(feature = "js-intl")]
    IntlDtf,
    #[cfg(feature = "js-intl")]
    IntlNf,
    #[cfg(feature = "js-intl")]
    IntlPr,
    #[cfg(feature = "js-intl")]
    IntlRtf,
    #[cfg(feature = "js-intl")]
    IntlLf,
    #[cfg(feature = "js-intl")]
    IntlDn,
    #[cfg(feature = "js-intl")]
    IntlDur,
    #[cfg(feature = "js-intl")]
    IntlCollator,
    #[cfg(feature = "js-intl")]
    IntlLocale,
    /// `toLocale*String` and `localeCompare` on the built-in prototypes.
    #[cfg(feature = "js-intl")]
    IntlDate,
    #[cfg(feature = "js-intl")]
    IntlNumber,
    #[cfg(feature = "js-intl")]
    IntlBigInt,
    #[cfg(feature = "js-intl")]
    IntlString,
    #[cfg(feature = "js-shadow-shim")]
    Slot,
}

impl On {
    /// Whether the object's members are enumerable: the DOM's are, the built-ins' are not.
    pub(crate) const fn enumerable(self) -> bool {
        #[cfg(feature = "js-intl")]
        if matches!(
            self,
            On::IntlNs
                | On::IntlStatic
                | On::IntlResolved
                | On::IntlDtf
                | On::IntlNf
                | On::IntlPr
                | On::IntlRtf
                | On::IntlLf
                | On::IntlDn
                | On::IntlDur
                | On::IntlCollator
                | On::IntlLocale
                | On::IntlDate
                | On::IntlNumber
                | On::IntlBigInt
                | On::IntlString
        ) {
            return false;
        }
        true
    }
}

/// The bound members (docs/js/j2-design.md, section 12: the binding pattern). Facade rows
/// are plain functions over [`Dom`]; `Js` rows are the bodies in this crate's modules.
pub(crate) const MEMBERS: &[Member] = &[
    // ---- window ----
    Member::get(On::Global, c"document", Read::Js(document)),
    Member::call(On::Global, c"setTimeout", 1, set_timeout),
    Member::call(On::Global, c"setInterval", 1, set_interval),
    Member::call(On::Global, c"clearTimeout", 0, clear_timer),
    Member::call(On::Global, c"clearInterval", 0, clear_timer),
    Member::call(On::Global, c"getComputedStyle", 1, views::computed_style),
    Member::method(
        On::Global,
        c"scrollTo",
        0,
        Method::Stub("scrollTo", Stub::Undefined),
    ),
    Member::method(
        On::Global,
        c"scrollBy",
        0,
        Method::Stub("scrollBy", Stub::Undefined),
    ),
    // ---- console ----
    Member::call(On::Console, c"log", 0, console_info),
    Member::call(On::Console, c"info", 0, console_info),
    Member::call(On::Console, c"debug", 0, console_debug),
    Member::call(On::Console, c"warn", 0, console_warn),
    Member::call(On::Console, c"error", 0, console_error),
    // ---- Node ----
    Member::get(
        On::Node,
        c"nodeType",
        Read::Int(|d, n| node_type(d.kind(n))),
    ),
    Member::get(On::Node, c"parentNode", Read::Node(|d, n| d.parent(n))),
    Member::prop(
        On::Node,
        c"textContent",
        Read::Str(|d, n| d.text(n)),
        Write::Js(api::set_text),
    ),
    Member::method(
        On::Node,
        c"querySelector",
        1,
        Method::StrToNode(|d, n, s| d.query_selector(n, s)),
    ),
    Member::get(On::Node, c"parentElement", Read::Node(api::parent_element)),
    Member::get(On::Node, c"childNodes", Read::List(|d, n| d.children(n))),
    Member::get(On::Node, c"firstChild", Read::Node(|d, n| d.first_child(n))),
    Member::get(On::Node, c"lastChild", Read::Node(|d, n| d.last_child(n))),
    Member::get(
        On::Node,
        c"nextSibling",
        Read::Node(|d, n| d.next_sibling(n)),
    ),
    Member::get(
        On::Node,
        c"previousSibling",
        Read::Node(|d, n| d.previous_sibling(n)),
    ),
    Member::get(
        On::Node,
        c"isConnected",
        Read::Js(super::document::is_connected),
    ),
    Member::get(On::Node, c"children", Read::List(api::element_children)),
    Member::get(
        On::Node,
        c"firstElementChild",
        Read::Node(|d, n| api::element_children(d, n).first().copied()),
    ),
    Member::method(
        On::Node,
        c"querySelectorAll",
        1,
        Method::StrToList(|d, n, s| d.query_selector_all(n, s)),
    ),
    Member::call(On::Node, c"appendChild", 1, api::append_child),
    Member::call(On::Node, c"insertBefore", 2, api::insert_before),
    Member::call(On::Node, c"removeChild", 1, api::remove_child),
    Member::call(On::Node, c"replaceChild", 2, api::replace_child),
    Member::call(On::Node, c"cloneNode", 0, api::clone_node),
    Member::call(On::Node, c"getRootNode", 0, api::root_node),
    Member::call(On::Node, c"isSameNode", 1, api::is_same_node),
    Member::call(On::Node, c"contains", 1, api::contains),
    Member::call(On::Node, c"append", 0, api::append),
    Member::call(On::Node, c"prepend", 0, api::prepend),
    Member::call(On::Node, c"replaceChildren", 0, api::replace_children),
    Member::call(On::Node, c"remove", 0, api::remove),
    Member::call(On::Node, c"before", 0, api::before),
    Member::call(On::Node, c"after", 0, api::after),
    Member::call(On::Node, c"replaceWith", 0, api::replace_with),
    Member::call(
        On::Node,
        c"compareDocumentPosition",
        1,
        api::compare_document_position,
    ),
    // ---- Node's constants (on the constructor and the prototype) ----
    Member::konst(On::NodeK, c"ELEMENT_NODE", 1),
    Member::konst(On::NodeK, c"TEXT_NODE", 3),
    Member::konst(On::NodeK, c"COMMENT_NODE", 8),
    Member::konst(On::NodeK, c"DOCUMENT_NODE", 9),
    Member::konst(On::NodeK, c"DOCUMENT_FRAGMENT_NODE", 11),
    Member::konst(On::NodeK, c"DOCUMENT_POSITION_DISCONNECTED", 1),
    Member::konst(On::NodeK, c"DOCUMENT_POSITION_PRECEDING", 2),
    Member::konst(On::NodeK, c"DOCUMENT_POSITION_FOLLOWING", 4),
    Member::konst(On::NodeK, c"DOCUMENT_POSITION_CONTAINS", 8),
    Member::konst(On::NodeK, c"DOCUMENT_POSITION_CONTAINED_BY", 16),
    Member::konst(On::NodeK, c"DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32),
    // ---- Element ----
    Member::get(
        On::Element,
        c"tagName",
        Read::Str(|d, n| d.tag(n).unwrap_or_default().to_ascii_uppercase()),
    ),
    Member::reflect(On::Element, c"id", "id"),
    Member::reflect(On::Element, c"lang", "lang"),
    Member::prop(
        On::Element,
        c"innerHTML",
        Read::Js(api::inner_html),
        Write::Js(api::set_inner_html),
    ),
    Member::reflect(On::Element, c"className", "class"),
    Member::get(On::Element, c"classList", Read::Js(views::class_list)),
    Member::get(On::Element, c"attributes", Read::Js(views::attributes)),
    Member::method(
        On::Element,
        c"getAttribute",
        1,
        Method::StrToStr(|d, n, s| d.attr(n, &super::document::attr_key(d, n, s))),
    ),
    Member::call(On::Element, c"setAttribute", 2, api::set_attribute),
    Member::call(On::Element, c"getAttributeNS", 2, api::get_attribute_ns),
    Member::method(
        On::Element,
        c"hasAttribute",
        1,
        Method::StrToBool(|d, n, s| Ok(d.attr(n, &super::document::attr_key(d, n, s)).is_some())),
    ),
    Member::call(On::Element, c"removeAttribute", 1, api::remove_attribute),
    Member::call(
        On::Element,
        c"removeAttributeNode",
        1,
        api::remove_attribute_node,
    ),
    Member::method(
        On::Element,
        c"matches",
        1,
        Method::StrToBool(|d, n, s| d.matches(n, s)),
    ),
    Member::method(
        On::Element,
        c"closest",
        1,
        Method::StrToNode(|d, n, s| d.closest(n, s)),
    ),
    Member::prop(
        On::Element,
        c"outerHTML",
        Read::Str(|d, n| d.outer_html(n)),
        Write::Js(api::set_outer_html),
    ),
    Member::call(
        On::Element,
        c"insertAdjacentHTML",
        2,
        api::insert_adjacent_html,
    ),
    Member::get(
        On::Element,
        c"nextElementSibling",
        Read::Node(|d, n| api::element_sibling(d, n, true)),
    ),
    Member::method(
        On::Element,
        c"animate",
        0,
        Method::Stub("Element.animate", Stub::Deep),
    ),
    Member::method(
        On::Element,
        c"getContext",
        0,
        Method::Stub("getContext", Stub::Deep),
    ),
    // ---- Document ----
    Member::get(On::Document, c"body", Read::Node(|d, _| d.body())),
    Member::get(On::Document, c"head", Read::Node(|d, _| d.head())),
    Member::get(
        On::Document,
        c"documentElement",
        Read::Node(|d, _| d.document_element()),
    ),
    Member::prop(
        On::Document,
        c"title",
        Read::Str(api::title),
        Write::Js(api::set_title),
    ),
    Member::get(
        On::Document,
        c"activeElement",
        Read::Node(|d, _| {
            // Blitz reports the root when nothing has focus.
            let focused = d.focused().filter(|&n| Some(n) != d.document_element());
            // Never a node inside a shadow tree: its outermost host (closed roots too).
            #[cfg(feature = "js-shadow-dom")]
            let focused = focused.and_then(|n| super::shadow::retarget(d, n, None));
            focused.or_else(|| d.body())
        }),
    ),
    Member::get(On::Document, c"readyState", Read::Js(api::ready_state)),
    Member::method(
        On::Document,
        c"getElementById",
        1,
        Method::StrToNode(|d, _, s| Ok(d.element_by_id(s))),
    ),
    Member::call(On::Document, c"createElement", 1, api::create_element),
    Member::call(On::Document, c"createTextNode", 1, api::create_text),
    Member::call(On::Document, c"createComment", 1, api::create_comment),
    Member::call(
        On::Document,
        c"createDocumentFragment",
        0,
        api::create_fragment,
    ),
    Member::get(On::Document, c"location", Read::Js(web::location)),
    Member::call(On::Document, c"evaluate", 1, web::document_evaluate),
    // ---- Event ----
    Member::get(On::Event, c"type", Read::Js(ev::event_type)),
    Member::get(On::Event, c"target", Read::Js(ev::event_target)),
    Member::get(On::Event, c"currentTarget", Read::Js(ev::event_current)),
    Member::get(
        On::Event,
        c"defaultPrevented",
        Read::Js(ev::event_prevented),
    ),
    Member::call(On::Event, c"preventDefault", 0, ev::prevent_default),
    Member::call(On::Event, c"stopPropagation", 0, ev::stop_propagation),
    Member::call(On::Event, c"initEvent", 1, ev::init_event),
    Member::get(On::Event, c"bubbles", Read::Js(ev::event_bubbles)),
    Member::prop(
        On::Event,
        c"cancelBubble",
        Read::Js(ev::cancel_bubble),
        Write::Js(ev::set_cancel_bubble),
    ),
    Member::get(On::Event, c"cancelable", Read::Js(ev::event_cancelable)),
    Member::call(
        On::Event,
        c"stopImmediatePropagation",
        0,
        ev::stop_immediate,
    ),
    Member::get(On::MouseEvent, c"button", Read::Js(ev::mouse_button)),
    Member::get(On::MouseEvent, c"ctrlKey", Read::Js(ev::ctrl_key)),
    Member::get(On::MouseEvent, c"metaKey", Read::Js(ev::meta_key)),
    Member::get(On::MouseEvent, c"shiftKey", Read::Js(ev::shift_key)),
    Member::get(On::MouseEvent, c"altKey", Read::Js(ev::alt_key)),
    Member::get(
        On::SubmitEvent,
        c"submitter",
        Read::Js(ev::submit_submitter),
    ),
    // `File` is an empty stand-in (no content): the name a guard script reads is `""`.
    Member::get(On::File, c"name", Read::Js(|ctx, _| table::string(ctx, ""))),
    Member::get(On::NodeList, c"length", Read::Js(api::list_length)),
    Member::call(On::NodeList, c"item", 1, api::list_item),
    // ---- EventTarget (nodes and the window) ----
    Member::call(On::EventTarget, c"addEventListener", 2, ev::add_listener),
    Member::call(
        On::EventTarget,
        c"removeEventListener",
        2,
        ev::remove_listener,
    ),
    Member::call(On::EventTarget, c"dispatchEvent", 1, ev::dispatch_event),
    // ---- event handler properties (nodes and the window) ----
    Member::prop(
        On::Handlers,
        c"onclick",
        Read::Handler("click"),
        Write::Handler("click"),
    ),
    Member::prop(
        On::Handlers,
        c"onchange",
        Read::Handler("change"),
        Write::Handler("change"),
    ),
    Member::prop(
        On::Handlers,
        c"oninput",
        Read::Handler("input"),
        Write::Handler("input"),
    ),
    Member::prop(
        On::Handlers,
        c"onsubmit",
        Read::Handler("submit"),
        Write::Handler("submit"),
    ),
    Member::prop(
        On::Handlers,
        c"onload",
        Read::Handler("load"),
        Write::Handler("load"),
    ),
    Member::prop(
        On::Handlers,
        c"onerror",
        Read::Handler("error"),
        Write::Handler("error"),
    ),
    // ---- HTMLElement ----
    Member::prop(
        On::HTMLElement,
        c"style",
        Read::Js(views::style),
        Write::Js(views::set_style),
    ),
    Member::get(On::HTMLElement, c"dataset", Read::Js(views::dataset)),
    Member::prop(
        On::HTMLElement,
        c"hidden",
        Read::Flag("hidden"),
        Write::Flag("hidden"),
    ),
    Member::prop(
        On::HTMLElement,
        c"innerText",
        Read::Str(|d, n| d.text(n)),
        Write::Js(api::set_text),
    ),
    Member::call(On::HTMLElement, c"click", 0, form::click),
    Member::call(On::HTMLElement, c"focus", 0, web::focus),
    Member::call(On::HTMLElement, c"blur", 0, web::blur),
    Member::call(
        On::HTMLElement,
        c"getBoundingClientRect",
        0,
        web::bounding_rect,
    ),
    Member::call(On::HTMLElement, c"getClientRects", 0, web::client_rects),
    Member::method(
        On::HTMLElement,
        c"scrollIntoView",
        0,
        Method::Stub("scrollIntoView", Stub::Undefined),
    ),
    // ---- form controls (input, select, textarea, button, option) ----
    Member::reflect(On::Control, c"name", "name"),
    Member::prop(
        On::Control,
        c"type",
        Read::Str(api::control_type),
        Write::Attr("type"),
    ),
    Member::prop(
        On::Control,
        c"required",
        Read::Flag("required"),
        Write::Flag("required"),
    ),
    Member::prop(
        On::Control,
        c"readOnly",
        Read::Flag("readonly"),
        Write::Flag("readonly"),
    ),
    Member::reflect(On::Control, c"placeholder", "placeholder"),
    Member::reflect(On::Control, c"autocomplete", "autocomplete"),
    Member::prop(
        On::Control,
        c"value",
        Read::Str(|d, n| d.value(n).unwrap_or_default()),
        Write::Str(|d, n, s| d.set_value(n, s)),
    ),
    Member::prop(
        On::Control,
        c"disabled",
        Read::Flag("disabled"),
        Write::Flag("disabled"),
    ),
    Member::get(On::Control, c"form", Read::Node(api::form_of)),
    Member::get(
        On::Control,
        c"willValidate",
        Read::Stub("willValidate", Stub::False),
    ),
    Member::get(On::Control, c"validity", Read::Stub("validity", Stub::Deep)),
    Member::get(
        On::Control,
        c"validationMessage",
        Read::Stub("validationMessage", Stub::Empty),
    ),
    Member::method(
        On::Control,
        c"checkValidity",
        0,
        Method::Stub("checkValidity", Stub::True),
    ),
    Member::method(
        On::Control,
        c"reportValidity",
        0,
        Method::Stub("reportValidity", Stub::True),
    ),
    Member::method(
        On::Control,
        c"setCustomValidity",
        1,
        Method::Stub("setCustomValidity", Stub::Undefined),
    ),
    Member::get(
        On::Control,
        c"selectionStart",
        Read::Stub("selectionStart", Stub::Null),
    ),
    Member::get(
        On::Control,
        c"selectionEnd",
        Read::Stub("selectionEnd", Stub::Null),
    ),
    // ---- tag-specific ----
    Member::prop(
        On::Input,
        c"checked",
        Read::Bool(|d, n| d.checked(n).unwrap_or(false)),
        Write::Bool(|d, n, b| d.set_checked(n, b)),
    ),
    Member::get(On::Input, c"files", Read::Stub("files", Stub::Null)),
    Member::get(On::Form, c"elements", Read::Js(api::form_elements)),
    Member::reflect(On::Form, c"name", "name"),
    Member::call(On::Form, c"submit", 0, form::submit),
    Member::call(On::Form, c"requestSubmit", 0, form::request_submit),
    Member::prop(
        On::SelectEl,
        c"value",
        Read::Str(web::select_value),
        Write::Str(web::set_select_value),
    ),
    Member::prop(
        On::SelectEl,
        c"selectedIndex",
        Read::Int(web::selected_index_read),
        Write::Str(web::set_selected_index),
    ),
    Member::get(On::SelectEl, c"options", Read::List(web::select_options)),
    Member::prop(
        On::OptionEl,
        c"value",
        Read::Str(web::option_value),
        Write::Attr("value"),
    ),
    Member::prop(
        On::OptionEl,
        c"selected",
        Read::Bool(web::option_selected),
        Write::Bool(web::set_option_selected),
    ),
    Member::get(
        On::OptionEl,
        c"text",
        Read::Str(|d, n| {
            d.text(n)
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        }),
    ),
    Member::get(On::OptionEl, c"index", Read::Int(web::option_index)),
    Member::get(On::Template, c"content", Read::Js(api::template_content)),
    // ---- dialog: `open` and the methods that set it; no modality, no top layer ----
    Member::prop(On::Dialog, c"open", Read::Flag("open"), Write::Flag("open")),
    Member::call(On::Dialog, c"show", 0, api::dialog_show),
    Member::call(On::Dialog, c"showModal", 0, api::dialog_show),
    Member::call(On::Dialog, c"close", 0, api::dialog_close),
    Member::get(On::Table, c"rows", Read::List(api::table_rows)),
    Member::prop(
        On::Image,
        c"src",
        Read::Js(web::img_src),
        Write::Attr("src"),
    ),
    Member::get(On::Image, c"currentSrc", Read::Js(web::img_current_src)),
    Member::reflect(On::Image, c"srcset", "srcset"),
    Member::reflect(On::Image, c"sizes", "sizes"),
    Member::reflect(On::Source, c"srcset", "srcset"),
    Member::reflect(On::Source, c"sizes", "sizes"),
    Member::reflect(On::Source, c"media", "media"),
    Member::reflect(On::Source, c"type", "type"),
    #[cfg(feature = "js-modules")]
    Member::reflect(On::Script, c"src", "src"),
    #[cfg(feature = "js-modules")]
    Member::reflect(On::Script, c"type", "type"),
    Member::prop(
        On::CharData,
        c"data",
        Read::Str(|d, n| d.text(n)),
        Write::Str(|d, n, s| d.set_text(n, s)),
    ),
    Member::call(On::DOMParser, c"parseFromString", 1, api::parse_from_string),
    // ---- the stub's proxy traps ----
    Member::call(On::StubTraps, c"get", 2, stubs::trap_get),
    Member::call(On::StubTraps, c"apply", 0, stubs::trap_any),
    Member::call(On::StubTraps, c"construct", 0, stubs::trap_any),
    // ---- classList methods ----
    Member::call(On::ClassListMethods, c"add", 0, views::class_add),
    Member::call(On::ClassListMethods, c"remove", 0, views::class_remove),
    Member::call(On::ClassListMethods, c"toggle", 1, views::class_toggle),
    Member::call(On::ClassListMethods, c"contains", 1, views::class_contains),
    // ---- NamedNodeMap methods ----
    Member::call(On::AttributesMethods, c"item", 1, views::attrs_item),
    Member::call(
        On::AttributesMethods,
        c"getNamedItem",
        1,
        views::attrs_get_named_item,
    ),
    // ---- Attr ----
    Member::get(On::AttrProto, c"name", Read::Js(views::attr_name)),
    Member::get(
        On::AttrProto,
        c"localName",
        Read::Js(views::attr_local_name),
    ),
    Member::get(On::AttrProto, c"prefix", Read::Js(views::attr_prefix)),
    Member::get(
        On::AttrProto,
        c"namespaceURI",
        Read::Js(views::attr_namespace),
    ),
    Member::get(On::AttrProto, c"specified", Read::Js(views::attr_specified)),
    Member::get(On::AttrProto, c"ownerElement", Read::Js(views::attr_owner)),
    Member::prop(
        On::AttrProto,
        c"value",
        Read::Js(views::attr_value),
        Write::Js(views::set_attr_value),
    ),
    Member::prop(
        On::AttrProto,
        c"nodeValue",
        Read::Js(views::attr_value),
        Write::Js(views::set_attr_value),
    ),
    // ---- CSSStyleDeclaration methods ----
    Member::call(
        On::StyleMethods,
        c"setProperty",
        2,
        views::style_set_property,
    ),
    Member::call(
        On::StyleMethods,
        c"getPropertyValue",
        1,
        views::style_get_property,
    ),
    Member::call(
        On::StyleMethods,
        c"removeProperty",
        1,
        views::style_remove_property,
    ),
    // ---- getComputedStyle's declaration methods ----
    Member::call(
        On::ComputedMethods,
        c"getPropertyValue",
        1,
        views::computed_get_property,
    ),
    Member::call(On::ComputedMethods, c"item", 1, views::computed_item_method),
    Member::call(
        On::ComputedMethods,
        c"hasOwnProperty",
        1,
        views::computed_has_own_property,
    ),
    Member::call(
        On::ComputedMethods,
        c"getPropertyPriority",
        1,
        views::computed_priority,
    ),
    Member::call(
        On::ComputedMethods,
        c"setProperty",
        2,
        views::computed_write,
    ),
    Member::call(
        On::ComputedMethods,
        c"removeProperty",
        1,
        views::computed_write,
    ),
    Member::call(
        On::ComputedMethods,
        c"toString",
        0,
        views::computed_to_string,
    ),
];

/// The interfaces, in [`If`] order (docs/js/j2-design.md section 3: the prototype chain).
/// Every name a corpus script tests with `instanceof` exists; `Blob`, `File` and `ShadowRoot`
/// are not modelled, so no object is an instance of them.
pub(crate) const IFACES: &[Iface] = &[
    iface(
        c"EventTarget",
        None,
        Some(On::EventTarget),
        Some(super::window::new_target),
    ),
    iface(c"Node", Some(If::EventTarget), Some(On::Node), None),
    iface(c"Element", Some(If::Node), Some(On::Element), None),
    iface(
        c"HTMLElement",
        Some(If::Element),
        Some(On::HTMLElement),
        HTML_ELEMENT_CTOR,
    ),
    // Form controls share their members on a prototype of their own, with no global.
    iface(c"", Some(If::HTMLElement), Some(On::Control), None),
    iface(
        c"HTMLFormElement",
        Some(If::HTMLElement),
        Some(On::Form),
        None,
    ),
    iface(
        c"HTMLInputElement",
        Some(If::Control),
        Some(On::Input),
        None,
    ),
    iface(
        c"HTMLSelectElement",
        Some(If::Control),
        Some(On::SelectEl),
        None,
    ),
    iface(c"HTMLTextAreaElement", Some(If::Control), None, None),
    iface(c"HTMLButtonElement", Some(If::Control), None, None),
    iface(
        c"HTMLOptionElement",
        Some(If::Control),
        Some(On::OptionEl),
        None,
    ),
    iface(
        c"HTMLAnchorElement",
        Some(If::HTMLElement),
        Some(On::Anchor),
        None,
    ),
    iface(c"HTMLIFrameElement", Some(If::HTMLElement), None, None),
    iface(
        c"HTMLLinkElement",
        Some(If::HTMLElement),
        Some(On::LinkEl),
        None,
    ),
    iface(c"HTMLDivElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLSpanElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLParagraphElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLPreElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLHeadingElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLUListElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLOListElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLLIElement", Some(If::HTMLElement), None, None),
    iface(
        c"HTMLStyleElement",
        Some(If::HTMLElement),
        Some(On::StyleEl),
        None,
    ),
    iface(c"HTMLMetaElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLBodyElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLHtmlElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLHeadElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLLabelElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLVideoElement", Some(If::HTMLElement), None, None),
    iface(c"HTMLCanvasElement", Some(If::HTMLElement), None, None),
    iface(
        c"HTMLImageElement",
        Some(If::HTMLElement),
        Some(On::Image),
        None,
    ),
    iface(
        c"HTMLSourceElement",
        Some(If::HTMLElement),
        Some(On::Source),
        None,
    ),
    iface(
        c"HTMLTemplateElement",
        Some(If::HTMLElement),
        Some(On::Template),
        None,
    ),
    iface(
        c"HTMLDialogElement",
        Some(If::HTMLElement),
        Some(On::Dialog),
        None,
    ),
    iface(
        c"HTMLTableElement",
        Some(If::HTMLElement),
        Some(On::Table),
        None,
    ),
    #[cfg(feature = "js-modules")]
    iface(
        c"HTMLScriptElement",
        Some(If::HTMLElement),
        Some(On::Script),
        None,
    ),
    #[cfg(feature = "js-shadow-shim")]
    iface(
        c"HTMLSlotElement",
        Some(If::HTMLElement),
        Some(On::Slot),
        None,
    ),
    iface(c"CharacterData", Some(If::Node), Some(On::CharData), None),
    iface(c"Text", Some(If::CharacterData), None, Some(api::new_text)),
    iface(
        c"Comment",
        Some(If::CharacterData),
        None,
        Some(api::new_comment),
    ),
    iface(c"Document", Some(If::Node), Some(On::Document), None),
    iface(
        c"DocumentFragment",
        Some(If::Node),
        None,
        Some(api::new_fragment),
    ),
    // The documents `createHTMLDocument` and `DOMParser` make: a detached root over an
    // `<html>` tree, with `Document`'s members scoped to it (`window.rs`).
    iface(c"", Some(If::Document), Some(On::MadeDoc), None),
    iface(c"Event", None, Some(On::Event), Some(ev::new_event)),
    iface(
        c"CustomEvent",
        Some(If::Event),
        Some(On::CustomEvent),
        Some(ev::new_event),
    ),
    iface(c"UIEvent", Some(If::Event), None, Some(ev::new_event)),
    iface(
        c"MouseEvent",
        Some(If::UIEvent),
        Some(On::MouseEvent),
        Some(ev::new_event),
    ),
    iface(
        c"PointerEvent",
        Some(If::MouseEvent),
        None,
        Some(ev::new_event),
    ),
    iface(
        c"KeyboardEvent",
        Some(If::UIEvent),
        None,
        Some(ev::new_event),
    ),
    iface(c"FocusEvent", Some(If::UIEvent), None, Some(ev::new_event)),
    iface(c"InputEvent", Some(If::UIEvent), None, Some(ev::new_event)),
    iface(
        c"SubmitEvent",
        Some(If::Event),
        Some(On::SubmitEvent),
        Some(ev::new_event),
    ),
    iface(c"MessageEvent", Some(If::Event), None, Some(ev::new_event)),
    iface(c"ProgressEvent", Some(If::Event), None, Some(ev::new_event)),
    iface(
        c"DOMParser",
        None,
        Some(On::DOMParser),
        Some(api::new_parser),
    ),
    iface(
        c"XPathEvaluator",
        None,
        Some(On::XPath),
        Some(web::new_xpath),
    ),
    iface(c"Blob", None, None, Some(stubs::new_empty)),
    iface(
        c"File",
        Some(If::Blob),
        Some(On::File),
        Some(stubs::new_empty),
    ),
    iface(c"ShadowRoot", Some(If::DocumentFragment), None, None),
    // SVG elements are `HTMLElement`s here; pages test for the name (`instanceof SVGElement`).
    iface(c"SVGElement", Some(If::Element), None, None),
    iface(c"MediaQueryList", Some(If::EventTarget), None, None),
    iface(
        c"IntersectionObserver",
        None,
        Some(On::IntersectionObs),
        Some(super::observe::new_intersection),
    ),
    iface(
        c"ResizeObserver",
        None,
        Some(On::ResizeObs),
        Some(super::observe::new_resize),
    ),
    iface(
        c"IntersectionObserverEntry",
        None,
        Some(On::IntersectionEntry),
        None,
    ),
    iface(c"ResizeObserverEntry", None, None, None),
    iface(
        c"MutationObserver",
        None,
        Some(On::MutationObs),
        Some(super::mutation::new_mutation),
    ),
    iface(c"MutationRecord", None, None, None),
    iface(
        c"TextEncoder",
        None,
        Some(On::TextEncoder),
        Some(super::encoding::new_encoder),
    ),
    iface(
        c"TextDecoder",
        None,
        Some(On::TextDecoder),
        Some(super::encoding::new_decoder),
    ),
    iface(c"CSSStyleSheet", None, Some(On::SheetM), SHEET_CTOR),
    iface(c"StyleSheetList", None, Some(On::SheetListM), None),
    iface(c"CSSRuleList", None, Some(On::RuleListM), None),
    iface(c"MediaList", None, Some(On::MediaM), None),
    iface(c"CSSStyleDeclaration", None, Some(On::DeclM), None),
    iface(c"CSSRule", None, Some(On::RuleM), None),
    iface(
        c"CSSGroupingRule",
        Some(If::CSSRule),
        Some(On::GroupM),
        None,
    ),
    iface(
        c"CSSStyleRule",
        Some(If::CSSGroupingRule),
        Some(On::StyleRuleM),
        None,
    ),
    iface(
        c"CSSConditionRule",
        Some(If::CSSGroupingRule),
        Some(On::CondM),
        None,
    ),
    iface(c"CSSMediaRule", Some(If::CSSConditionRule), None, None),
    iface(c"CSSSupportsRule", Some(If::CSSConditionRule), None, None),
    iface(c"CSSImportRule", Some(If::CSSRule), Some(On::ImportM), None),
    iface(
        c"CSSFontFaceRule",
        Some(If::CSSRule),
        Some(On::FontFaceM),
        None,
    ),
    iface(
        c"CSSKeyframesRule",
        Some(If::CSSRule),
        Some(On::KeyframesM),
        None,
    ),
    iface(
        c"CSSKeyframeRule",
        Some(If::CSSRule),
        Some(On::KeyframeM),
        None,
    ),
    // The lists the host returns are arrays: this is the name and the accessors a page reads
    // off `NodeList.prototype` (`instanceof NodeList` is false for them).
    iface(c"NodeList", None, Some(On::NodeList), None),
];

/// `new CSSStyleSheet()`: a constructed sheet, with the shadow features only.
#[cfg(feature = "js-shadow-shim")]
const SHEET_CTOR: Option<table::Construct> = Some(super::shadow::new_sheet);
#[cfg(not(feature = "js-shadow-shim"))]
const SHEET_CTOR: Option<table::Construct> = None;

/// `HTMLElement`'s constructor: `super()` of a custom element class.
#[cfg(feature = "js-custom-elements")]
const HTML_ELEMENT_CTOR: Option<table::Construct> = Some(super::custom::html_element);
#[cfg(not(feature = "js-custom-elements"))]
const HTML_ELEMENT_CTOR: Option<table::Construct> = None;

const fn iface(
    name: &'static std::ffi::CStr,
    parent: Option<If>,
    rows: Option<On>,
    ctor: Option<table::Construct>,
) -> Iface {
    Iface {
        name,
        parent: match parent {
            Some(p) => Some(p as usize),
            None => None,
        },
        rows,
        ctor,
    }
}

/// An interface: its index in [`IFACES`].
/// Some are only named as a parent in [`IFACES`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(clippy::upper_case_acronyms, dead_code)]
pub(crate) enum If {
    EventTarget,
    Node,
    Element,
    HTMLElement,
    Control,
    HTMLFormElement,
    HTMLInputElement,
    HTMLSelectElement,
    HTMLTextAreaElement,
    HTMLButtonElement,
    HTMLOptionElement,
    HTMLAnchorElement,
    HTMLIFrameElement,
    HTMLLinkElement,
    HTMLDivElement,
    HTMLSpanElement,
    HTMLParagraphElement,
    HTMLPreElement,
    HTMLHeadingElement,
    HTMLUListElement,
    HTMLOListElement,
    HTMLLIElement,
    HTMLStyleElement,
    HTMLMetaElement,
    HTMLBodyElement,
    HTMLHtmlElement,
    HTMLHeadElement,
    HTMLLabelElement,
    HTMLVideoElement,
    HTMLCanvasElement,
    HTMLImageElement,
    HTMLSourceElement,
    HTMLTemplateElement,
    HTMLDialogElement,
    HTMLTableElement,
    #[cfg(feature = "js-modules")]
    HTMLScriptElement,
    #[cfg(feature = "js-shadow-shim")]
    HTMLSlotElement,
    CharacterData,
    Text,
    Comment,
    Document,
    DocumentFragment,
    MadeDocument,
    Event,
    CustomEvent,
    UIEvent,
    MouseEvent,
    PointerEvent,
    KeyboardEvent,
    FocusEvent,
    InputEvent,
    SubmitEvent,
    MessageEvent,
    ProgressEvent,
    DOMParser,
    XPathEvaluator,
    Blob,
    File,
    ShadowRoot,
    SVGElement,
    MediaQueryList,
    IntersectionObserver,
    ResizeObserver,
    IntersectionObserverEntry,
    ResizeObserverEntry,
    MutationObserver,
    MutationRecord,
    TextEncoder,
    TextDecoder,
    CSSStyleSheet,
    StyleSheetList,
    CSSRuleList,
    MediaList,
    CSSStyleDeclaration,
    CSSRule,
    CSSGroupingRule,
    CSSStyleRule,
    CSSConditionRule,
    CSSMediaRule,
    CSSSupportsRule,
    CSSImportRule,
    CSSFontFaceRule,
    CSSKeyframesRule,
    CSSKeyframeRule,
    NodeList,
}

const _: () = assert!(IFACES.len() == If::NodeList as usize + 1);

unsafe extern "C" {
    /// Our QuickJS-ng fork's `Date` zone hook (`quickjs.h`, ADR 0032); rquickjs-sys's
    /// pre-generated bindings predate it.
    fn JS_SetTimezoneOffsetFunc(rt: *mut rquickjs::qjs::JSRuntime, func: Option<TimezoneOffset>);
}

type TimezoneOffset =
    unsafe extern "C" fn(ctx: *mut rquickjs::qjs::JSContext, ms: i64, is_local: bool) -> c_int;

/// `Date`'s local time: UTC minus local time in minutes at `ms` (a UTC time, or with `is_local`
/// a local one), in `Config::time_zone`, the zone `Intl` defaults to (`crate::zone`). The zone
/// is resolved once per name and kept on the page; outside a host call (which runs no page JS)
/// the last one answers, UTC before any.
unsafe extern "C" fn timezone_offset(
    ctx: *mut rquickjs::qjs::JSContext,
    ms: i64,
    is_local: bool,
) -> c_int {
    let Some(raw) = std::ptr::NonNull::new(ctx) else {
        return 0;
    };
    // SAFETY: QuickJS calls this from a `Date` method, on this thread, with its live context.
    let ctx = unsafe { Ctx::from_raw(raw) };
    let Some(s) = ctx.userdata::<HostData>().map(|d| d.0.clone()) else {
        return 0;
    };
    let Ok(mut zone) = s.zone.try_borrow_mut() else {
        return 0;
    };
    s.with_cx(|cx| {
        if zone.as_ref().is_none_or(|z| z.name() != cx.time_zone) {
            *zone = Some(crate::zone::ZoneCache::new(cx.time_zone));
        }
    });
    zone.as_ref().map_or(0, |z| z.minutes_behind(ms, is_local))
}

/// Defines the globals: `window`, `document`, the interfaces, timers, `console`.
pub(crate) fn install(ctx: &Ctx, shared: &Rc<Shared>) -> Result<()> {
    if ctx.store_userdata(HostData(shared.clone())).is_err() {
        return Err(Exception::throw_internal(ctx, "host data"));
    }
    // SAFETY: the context's runtime; the hook is a plain function.
    unsafe {
        JS_SetTimezoneOffsetFunc(
            rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr()),
            Some(timezone_offset),
        );
    }
    let g = ctx.globals();
    // Before any member is installed: the traps of the CSSOM's prototypes see those writes.
    let reflect: Object = g.get("Reflect")?;
    keep(ctx, shared, Keep::ReflectGet, reflect.get("get")?);
    g.set("window", g.clone())?;
    // `Window`, for `x instanceof Window`: true for the global only. Not constructible.
    let window = Function::new(ctx.clone(), |ctx: Ctx<'_>| -> Result<()> {
        Err(Exception::throw_type(&ctx, "Illegal constructor"))
    })?;
    let has_instance: Value = g.get::<_, Object>("Symbol")?.get("hasInstance")?;
    let check = Function::new(ctx.clone(), |v: Value<'_>| {
        v.as_object().is_some_and(|o| *o == v.ctx().globals())
    })?;
    // Defined, not set: `Function.prototype[Symbol.hasInstance]` is read-only.
    window.prop(
        rquickjs::Atom::from_value(ctx.clone(), &has_instance)?,
        rquickjs::object::Property::from(check),
    )?;
    g.set("Window", window)?;
    g.set("self", g.clone())?;
    table::install(ctx, &g, On::Global)?;
    table::install(ctx, &g, On::EventTarget)?;
    table::install(ctx, &g, On::Handlers)?;

    let console = Object::new(ctx.clone())?;
    table::install(ctx, &console, On::Console)?;
    g.set("console", console)?;

    let symbol: Object = g.get("Symbol")?;
    let tag: Value = symbol.get("toStringTag")?;
    let mut protos: Vec<Object> = Vec::with_capacity(IFACES.len());
    let mut css_access = None;
    for (i, row) in IFACES.iter().enumerate() {
        let proto = Object::new(ctx.clone())?;
        if let Some(p) = row.parent {
            if i == If::HTMLFormElement as usize {
                proto.set_prototype(Some(&named_access(ctx, &protos[p])?))?;
            } else {
                proto.set_prototype(Some(&protos[p]))?;
            }
        } else if [If::CSSRuleList, If::StyleSheetList, If::CSSStyleDeclaration]
            .iter()
            .any(|&l| l as usize == i)
        {
            // Indexes and camel-case names no member has reach one trap (`cssom.rs`).
            if css_access.is_none() {
                css_access = Some(super::cssom::access(ctx)?);
            }
            proto.set_prototype(css_access.as_ref())?;
        }
        if let Some(on) = row.rows {
            table::install(ctx, &proto, on)?;
        }
        if !row.name.is_empty() {
            let f = table::constructor(ctx, i, &proto)?;
            let name = row.name.to_str().unwrap_or("");
            g.set(name, f)?;
            // `String(event)` is `[object Event]`, as Tasmota's first request shows.
            proto.set(tag.clone(), name)?;
            if i == If::Node as usize {
                table::install(ctx, &proto, On::NodeK)?;
                table::install(ctx, &g.get::<_, Object>(name)?, On::NodeK)?;
            }
        }
        protos.push(proto);
    }
    table::install(ctx, &protos[If::Node as usize], On::Handlers)?;

    let win = Class::instance(ctx.clone(), NodeObj::window())?;
    for (k, on) in [
        (Keep::StubTraps, On::StubTraps),
        (Keep::ClassListMethods, On::ClassListMethods),
        (Keep::AttributesMethods, On::AttributesMethods),
        (Keep::AttrProto, On::AttrProto),
        (Keep::StyleMethods, On::StyleMethods),
        (Keep::ComputedMethods, On::ComputedMethods),
    ] {
        let o = Object::new(ctx.clone())?;
        table::install(ctx, &o, on)?;
        if matches!(k, Keep::AttributesMethods) {
            // Own properties only: the view falls back to `Object.prototype` itself, after
            // the indexes and `length`.
            o.set_prototype(None)?;
            // An array's iterator reads `length` and the indexes, which the view serves.
            let iterator: Value = ctx.eval("Array.prototype[Symbol.iterator]")?;
            let symbol: Object = g.get("Symbol")?;
            let key: Value = symbol.get("iterator")?;
            let atom = rquickjs::Atom::from_value(ctx.clone(), &key)?;
            o.prop(atom, rquickjs::object::Property::from(iterator))?;
        }
        keep(ctx, shared, k, o.into_value());
    }
    keep(
        ctx,
        shared,
        Keep::ObjectProto,
        g.get::<_, Object>("Object")?.get("prototype")?,
    );
    keep(ctx, shared, Keep::Function, g.get("Function")?);
    let promise: Object = g.get("Promise")?;
    keep(
        ctx,
        shared,
        Keep::PromiseThen,
        promise.get::<_, Object>("prototype")?.get("then")?,
    );
    let function: Object = g.get("Function")?;
    keep(
        ctx,
        shared,
        Keep::FnBind,
        function.get::<_, Object>("prototype")?.get("bind")?,
    );
    keep(ctx, shared, Keep::Proxy, g.get("Proxy")?);
    keep(ctx, shared, Keep::QueueMicrotask, g.get("queueMicrotask")?);

    let protos: Vec<_> = protos
        .into_iter()
        .map(|p| Persistent::save(ctx, p))
        .collect();
    let st = shared.dom.borrow();
    *st.protos.borrow_mut() = protos;
    *st.window.borrow_mut() = Some(Persistent::save(ctx, win));
    drop(st);
    // The network objects (chunk 5), whose events inherit from `Event`.
    super::net::install(ctx, shared)?;
    web::install(ctx, shared)?;
    super::window::install(ctx, shared)?;
    super::cssom::install(ctx, shared)?;
    super::wc::install(ctx, shared)?;
    Ok(())
}

/// The prototype above `HTMLFormElement.prototype`: a proxy over an empty object that inherits
/// from `base`, whose `get` trap answers `form.fieldName` for a name no member has
/// (`web::form_trap_get`). Being a plain prototype, it leaves `instanceof` alone.
fn named_access<'js>(ctx: &Ctx<'js>, base: &Object<'js>) -> Result<Object<'js>> {
    let target = Object::new(ctx.clone())?;
    target.set_prototype(Some(base))?;
    let traps = Object::new(ctx.clone())?;
    table::install(ctx, &traps, On::FormTraps)?;
    // SAFETY: live values of this context; the result is owned by the returned Value.
    let v = unsafe {
        let raw =
            rquickjs::qjs::JS_NewProxy(ctx.as_raw().as_ptr(), target.as_raw(), traps.as_raw());
        Value::from_raw(ctx.clone(), raw)
    };
    v.into_object()
        .ok_or_else(|| Exception::throw_internal(ctx, "form proxy"))
}

// ---- what the table's facade rows use ----

/// `f` over the facade and `this`'s node; `None` for a wrapper without a node (the window's
/// target), a TypeError when `this` is no wrapper. (A dead handle reaches `f`, and the facade
/// answers as for a missing node.)
pub(crate) fn on_node<R>(
    ctx: &Ctx,
    this: &Value,
    f: impl FnOnce(&dyn Dom, NodeHandle) -> R,
) -> Result<Option<R>> {
    on_node_mut(ctx, this, |d, n| f(d, n))
}

/// [`on_node`] for writes.
pub(crate) fn on_node_mut<R>(
    ctx: &Ctx,
    this: &Value,
    f: impl FnOnce(&mut dyn Dom, NodeHandle) -> R,
) -> Result<Option<R>> {
    let (mut f, mut out) = (Some(f), None);
    visit(ctx, this, &mut |d, n| out = f.take().map(|f| f(d, n)))?;
    Ok(out)
}

/// The shared part of [`on_node_mut`], kept out of line so that each member's code is only
/// its own facade call.
#[inline(never)]
fn visit(ctx: &Ctx, this: &Value, f: &mut dyn FnMut(&mut dyn Dom, NodeHandle)) -> Result<()> {
    if let Some(n) = node_of(this)? {
        dom(ctx, |cx| f(&mut *cx.dom, n))?;
    }
    Ok(())
}

/// The wrapper of `node`, or `null`.
pub(crate) fn wrap_node<'js>(ctx: &Ctx<'js>, node: Option<NodeHandle>) -> Result<Value<'js>> {
    wrap(ctx, &shared(ctx)?, node)
}

/// The wrappers of `nodes`, as an array (a static list).
#[inline(never)]
pub(crate) fn wrap_list<'js>(ctx: &Ctx<'js>, nodes: Vec<NodeHandle>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let a = Array::new(ctx.clone())?;
    let mut i = 0;
    for n in nodes {
        let w = wrap(ctx, &s, Some(n))?;
        if !w.is_null() {
            table::put_item(&a, i, w)?;
            i += 1;
        }
    }
    Ok(a.into_value())
}

/// Keeps a binding's panic until the entry is back in Rust.
pub(crate) fn keep_panic(ctx: &Ctx, panic: Box<dyn Any + Send>) {
    if let Ok(s) = shared(ctx) {
        s.panic.set(Some(panic));
    }
}

/// The node of `v` if it is a node wrapper (a `FormData` of a form).
pub(crate) fn node_handle(v: &Value) -> Option<NodeHandle> {
    Wrapper::from_value(v).ok()?.borrow().node
}

/// The node of a wrapper `this`; a TypeError for anything else.
pub(crate) fn node_of(this: &Value) -> Result<Option<NodeHandle>> {
    Ok(Wrapper::from_value(this)?.borrow().node)
}

pub(crate) fn undefined<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    Ok(Value::new_undefined(ctx.clone()))
}

/// Sweeps from inside a binding (after a collection there).
pub(crate) fn sweep_now(ctx: &Ctx) {
    if let Ok(s) = shared(ctx) {
        s.with_cx(|cx| node::sweep(&s, &mut *cx.dom));
    }
}

// ---- Node ----

fn node_type(kind: Option<NodeKind>) -> i32 {
    match kind {
        Some(NodeKind::Element) => 1,
        Some(NodeKind::Text) => 3,
        Some(NodeKind::Comment) => 8,
        Some(NodeKind::Document) => 9,
        Some(NodeKind::Fragment) => 11,
        _ => 0,
    }
}

// ---- Document ----

fn document<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let doc = cx(ctx, &s, |cx| cx.dom.document())?;
    wrap(ctx, &s, Some(doc))
}

impl Shared {
    /// Whether the current entry's time is up (everything further would be interrupted).
    pub(crate) fn past_deadline(&self) -> bool {
        self.deadline.get().is_some_and(|d| Instant::now() > d)
    }
}
