//! The Shadow DOM host shim (docs/js/j2-design.md section 18; feature `js-shadow-shim`), until
//! the engine has Shadow DOM (ADR 0017, proposed).
//!
//! - **A shadow root is a light-DOM container:** `attachShadow` inserts an `eb-shadow-root`
//!   element with an inline `display: contents` as the host's first child, and gives it a
//!   `ShadowRoot` wrapper (`host`, `mode`, `innerHTML`, `getElementById`, `adoptedStyleSheets`,
//!   and the `Node` members). Lit renders into it.
//! - **Sheets:** `CSSStyleSheet` (`replaceSync`, `replace`, `cssRules`, `insertRule`,
//!   `deleteRule`) holds its rules as text. Adopting a sheet into a root puts one document
//!   `<style>` per distinct sheet and host tag in the head, with the rules scoped to that tag
//!   by `scope.rs`; every root of that tag shares it. `document.adoptedStyleSheets` puts one
//!   unscoped `<style>` per sheet. A style leaves the head when no root of its tag adopts the
//!   sheet any more, and `replaceSync` rewrites the styles of a sheet in use.
//! - **The seam the engine replaces:** [`attach_shadow`], [`shadow_root`] and [`shadow_host`]
//!   are the three facade calls ha-real-design.md section 2.3 plans (`attach_shadow(host,
//!   mode)`, `shadow_root(host)`, `shadow_host(root)`), and [`adopt`] is the per-root
//!   `adoptedStyleSheets` hand-over. The bindings above them stay when the engine's version
//!   lands; the container, the rewrite and [`strip`] go.
//!
//! The limits (the light DOM sees the container, slots are not distributed, styles are scoped
//! by tag) are listed in the design doc.

use std::rc::Rc;

use embedded_browser::{NodeHandle, NodeKind};
use rquickjs::{Array, Ctx, Exception, Object, Promise, Result, Value};

use super::Shared;
use super::bind::{self, If, Keep, On, cx, shared, undefined};
use super::dom_api as api;
use super::events;
use super::node::{self, Wrapper, note_root};
use super::scope::{self, ROOT_TAG};
use super::table::{self, Argv, Member, Method, Read, Write, string, to_string};

pub(crate) const MEMBERS: &[Member] = &[
    // ---- HTMLSlotElement: what would be assigned, without distribution ----
    Member::reflect(On::Slot, c"name", "name"),
    Member::call(On::Slot, c"assignedNodes", 0, assigned_nodes),
    Member::call(On::Slot, c"assignedElements", 0, assigned_elements),
    // ---- Element ----
    Member::call(On::ShadowElement, c"attachShadow", 1, attach),
    Member::get(On::ShadowElement, c"shadowRoot", Read::Js(open_root)),
    // ---- ShadowRoot ----
    Member::get(On::ShadowRootR, c"host", Read::Js(host)),
    Member::get(On::ShadowRootR, c"mode", Read::Js(mode)),
    Member::prop(
        On::ShadowRootR,
        c"adoptedStyleSheets",
        Read::Js(adopted),
        Write::Js(set_adopted),
    ),
    Member::prop(
        On::ShadowRootR,
        c"innerHTML",
        Read::Str(|d, n| d.inner_html(n)),
        Write::Js(api::set_inner_html),
    ),
    Member::method(
        On::ShadowRootR,
        c"getElementById",
        1,
        Method::StrToNode(|d, n, id| {
            let id = id.replace('\\', "\\\\").replace('"', "\\\"");
            d.query_selector(n, &format!("[id=\"{id}\"]"))
        }),
    ),
    Member::konst(On::ShadowRootR, c"nodeType", 11),
    Member::get(On::ShadowRootR, c"activeElement", Read::Node(|_, _| None)),
    Member::get(On::ShadowRootR, c"delegatesFocus", Read::Bool(|_, _| false)),
    // ---- Document ----
    Member::prop(
        On::ShadowDoc,
        c"adoptedStyleSheets",
        Read::Js(adopted),
        Write::Js(set_adopted),
    ),
    // ---- CSSStyleSheet ----
    Member::call(On::Sheet, c"replaceSync", 1, replace_sync),
    Member::call(On::Sheet, c"replace", 1, replace),
    Member::get(On::Sheet, c"cssRules", Read::Js(css_rules)),
    Member::call(On::Sheet, c"insertRule", 1, insert_rule),
    Member::call(On::Sheet, c"deleteRule", 1, delete_rule),
    Member::ctor(On::ShadowGlobal, c"CSSStyleSheet", 0, new_sheet),
];

pub(crate) fn install(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    table::install(ctx, &node::proto(ctx, s, If::Element)?, On::ShadowElement)?;
    table::install(ctx, &node::proto(ctx, s, If::ShadowRoot)?, On::ShadowRootR)?;
    table::install(ctx, &node::proto(ctx, s, If::Document)?, On::ShadowDoc)?;
    let g = ctx.globals();
    table::install(ctx, &g, On::ShadowGlobal)?;
    let proto = Object::new(ctx.clone())?;
    table::install(ctx, &proto, On::Sheet)?;
    let ctor: Object = g.get("CSSStyleSheet")?;
    ctor.set("prototype", proto.clone())?;
    proto.set("constructor", ctor)?;
    bind::keep(ctx, s, Keep::SheetProto, proto.into_value());
    Ok(())
}

fn slot<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<Value<'js>> {
    bind::kept(ctx, s, Keep::Slot)?.ok_or_else(|| Exception::throw_internal(ctx, "no slot"))
}

fn this_wrapper<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Wrapper<'js>> {
    Wrapper::from_value(this).map_err(|_| Exception::throw_type(ctx, "Illegal invocation"))
}

// ---- the seam (the engine's facade calls later) ----

/// `attach_shadow(host, mode)`: a container as the host's first child, wrapped as a
/// `ShadowRoot`.
pub(crate) fn attach_shadow<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    host: &Wrapper<'js>,
    open: bool,
) -> Result<Wrapper<'js>> {
    let Some(h) = host.borrow().node else {
        return Err(Exception::throw_type(ctx, "not an element"));
    };
    let n = api::mutate(ctx, s, &mut |d| d.create_element(ROOT_TAG).map(Some))?
        .ok_or_else(|| Exception::throw_internal(ctx, "no root"))?;
    note_root(s, n);
    cx(ctx, s, |cx| {
        cx.dom.set_style_property(n, "display", "contents")
    })?;
    let root = node::wrapper(ctx, s, n, None, node::proto(ctx, s, If::ShadowRoot)?, false)?;
    let data = events::data(ctx, &root)?;
    table::put(&data, "host", host.clone().into_value())?;
    table::put(
        &data,
        "mode",
        string(ctx, if open { "open" } else { "closed" })?,
    )?;
    let first = cx(ctx, s, |cx| cx.dom.first_child(h))?;
    api::insert(ctx, s, h, n, first)?;
    table::put(&events::data(ctx, host)?, "sr", root.clone().into_value())?;
    if bind::kept(ctx, s, Keep::ShadowAny)?.is_none() {
        bind::keep(ctx, s, Keep::ShadowAny, Value::new_bool(ctx.clone(), true));
    }
    Ok(root)
}

/// `shadow_root(host)`, whatever its mode.
pub(crate) fn shadow_root<'js>(host: &Wrapper<'js>) -> Result<Option<Wrapper<'js>>> {
    let d = host.borrow().data.clone();
    match d {
        Some(d) => Ok(Wrapper::from_value(&table::prop(&d, "sr")?).ok()),
        None => Ok(None),
    }
}

/// `shadow_host(root)`.
pub(crate) fn shadow_host<'js>(root: &Wrapper<'js>) -> Result<Option<Wrapper<'js>>> {
    let d = root.borrow().data.clone();
    match d {
        Some(d) => Ok(Wrapper::from_value(&table::prop(&d, "host")?).ok()),
        None => Ok(None),
    }
}

/// `slot.assignedNodes()` and `assignedElements()`: the host's light children whose `slot`
/// attribute names this slot (none for the default slot; text goes there too), or with
/// `{ flatten: true }` and none, the slot's own children. The shim does not move them: they
/// render after the shadow content (section 18).
fn assigned<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
    elements: bool,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(slot) = bind::node_of(this)? else {
        return bind::wrap_list(ctx, Vec::new());
    };
    let flatten = args
        .get(0)
        .as_object()
        .and_then(|o| o.get::<_, bool>("flatten").ok())
        .unwrap_or(false);
    // The nearest container above the slot, and its host.
    let mut n = cx(ctx, &s, |cx| cx.dom.parent(slot))?;
    let mut host = None;
    while let Some(p) = n {
        if is_root(ctx, &s, p)? {
            host = cx(ctx, &s, |cx| cx.dom.parent(p))?;
            break;
        }
        n = cx(ctx, &s, |cx| cx.dom.parent(p))?;
    }
    let nodes = cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        let name = d.attr(slot, "name").unwrap_or_default();
        let element = |x| d.kind(x) == Some(NodeKind::Element);
        let mut out: Vec<NodeHandle> = match host {
            Some(h) => d
                .children(h)
                .into_iter()
                .filter(|&x| d.tag(x).as_deref() != Some(ROOT_TAG))
                .filter(|&x| match d.kind(x) {
                    Some(NodeKind::Element) => d.attr(x, "slot").unwrap_or_default() == name,
                    Some(NodeKind::Text) => name.is_empty(),
                    _ => false,
                })
                .collect(),
            None => Vec::new(),
        };
        if out.is_empty() && flatten {
            out = d.children(slot);
        }
        if elements {
            out.retain(|&x| element(x));
        }
        out
    })?;
    bind::wrap_list(ctx, nodes)
}

fn assigned_nodes<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    assigned(ctx, this, args, false)
}

fn assigned_elements<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    assigned(ctx, this, args, true)
}

/// Whether `n` is a shadow root.
pub(crate) fn is_root(ctx: &Ctx, s: &Rc<Shared>, n: NodeHandle) -> Result<bool> {
    match node::known(ctx, s, n) {
        Some(w) => Ok(shadow_host(&w)?.is_some()),
        None => Ok(false),
    }
}

/// `host`'s shadow root as a value (`ElementInternals.shadowRoot`: closed ones too).
#[cfg(feature = "js-custom-elements")]
pub(crate) fn root_of<'js>(ctx: &Ctx<'js>, host: &Wrapper<'js>) -> Result<Value<'js>> {
    Ok(match shadow_root(host)? {
        Some(r) => r.into_value(),
        None => Value::new_null(ctx.clone()),
    })
}

/// Takes the containers a deep clone copied out of it: a clone has no shadow root.
pub(crate) fn strip(ctx: &Ctx, s: &Rc<Shared>, new: NodeHandle) -> Result<()> {
    if bind::kept(ctx, s, Keep::ShadowAny)?.is_none() {
        return Ok(());
    }
    let copies: Vec<NodeHandle> = cx(ctx, s, |cx| {
        let d = &*cx.dom;
        node::subtree(d, new)
            .into_iter()
            .filter(|&n| n != new && d.tag(n).as_deref() == Some(ROOT_TAG))
            .collect()
    })?;
    for c in copies {
        api::detach(ctx, s, c)?;
    }
    Ok(())
}

/// `getRootNode()` inside a shadow tree: its root, unless `{ composed: true }`. `None` outside
/// one (the tree's root, as before).
pub(crate) fn root_node<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Option<Value<'js>>> {
    if let Some(o) = args.get(0).as_object()
        && table::truthy(&table::prop(o, "composed")?)
    {
        return Ok(None);
    }
    let s = shared(ctx)?;
    if bind::kept(ctx, &s, Keep::ShadowAny)?.is_none() {
        return Ok(None);
    }
    let Some(n) = bind::node_of(this)? else {
        return Ok(None);
    };
    let roots: Vec<NodeHandle> = cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        let mut out = Vec::new();
        let mut at = Some(n);
        while let Some(x) = at {
            if d.tag(x).as_deref() == Some(ROOT_TAG) {
                out.push(x);
            }
            at = d.parent(x);
        }
        out
    })?;
    for r in roots {
        if is_root(ctx, &s, r)? {
            return Ok(Some(bind::wrap(ctx, &s, Some(r))?));
        }
    }
    Ok(None)
}

// ---- Element and ShadowRoot ----

/// Elements that may host a shadow root: custom element names and HTML's list.
fn may_host(tag: &str) -> bool {
    tag.contains('-')
        || matches!(
            tag,
            "article"
                | "aside"
                | "blockquote"
                | "body"
                | "div"
                | "footer"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "main"
                | "nav"
                | "p"
                | "section"
                | "span"
        )
}

fn attach<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let host = this_wrapper(ctx, this)?;
    let mode = match args.get(0).as_object() {
        Some(o) => to_string(table::prop(o, "mode")?)?,
        None => String::new(),
    };
    let open = match mode.as_str() {
        "open" => true,
        "closed" => false,
        _ => return Err(Exception::throw_type(ctx, "attachShadow needs a mode")),
    };
    let tag = bind::on_node(ctx, this, |d, n| d.tag(n))?.flatten();
    if !tag.as_deref().is_some_and(may_host) {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "this element cannot host a shadow root",
        ));
    }
    if shadow_root(&host)?.is_some() {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "the element already has a shadow root",
        ));
    }
    Ok(attach_shadow(ctx, &s, &host, open)?.into_value())
}

fn open_root<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let host = this_wrapper(ctx, this)?;
    let Some(root) = shadow_root(&host)? else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let open = root
        .borrow()
        .data
        .clone()
        .map(|d| table::prop(&d, "mode"))
        .transpose()?
        .and_then(|m| m.as_string().and_then(|m| m.to_string().ok()))
        .is_some_and(|m| m == "open");
    Ok(match open {
        true => root.into_value(),
        false => Value::new_null(ctx.clone()),
    })
}

fn host<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    match shadow_host(&this_wrapper(ctx, this)?)? {
        Some(h) => Ok(h.into_value()),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

fn mode<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let w = this_wrapper(ctx, this)?;
    let d = w.borrow().data.clone();
    match d {
        Some(d) => table::prop(&d, "mode"),
        None => undefined(ctx),
    }
}

// ---- adoptedStyleSheets ----

/// The host tag a root's styles are scoped to; `""` for the document.
fn scope_of(ctx: &Ctx, s: &Rc<Shared>, w: &Wrapper) -> Result<Option<String>> {
    let Some(n) = w.borrow().node else {
        return Ok(None);
    };
    if cx(ctx, s, |cx| cx.dom.kind(n))? == Some(NodeKind::Document) {
        return Ok(Some(String::new()));
    }
    let Some(h) = shadow_host(w)? else {
        return Ok(None);
    };
    let Some(hn) = h.borrow().node else {
        return Ok(None);
    };
    cx(ctx, s, |cx| cx.dom.tag(hn))
}

fn adopted<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let w = this_wrapper(ctx, this)?;
    let list = table::prop(&events::data(ctx, &w)?, "as")?;
    let out = Array::new(ctx.clone())?;
    if let Some(a) = list.as_array() {
        for i in 0..a.len() {
            table::put_item(&out, i, table::item(a, i)?)?;
        }
    }
    Ok(out.into_value())
}

fn set_adopted<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = shared(ctx)?;
    let w = this_wrapper(ctx, this)?;
    let Some(tag) = scope_of(ctx, &s, &w)? else {
        return Ok(());
    };
    let Some(new) = v.as_array() else {
        return Err(Exception::throw_type(
            ctx,
            "adoptedStyleSheets takes an array",
        ));
    };
    let slot = slot(ctx, &s)?;
    let mut sheets = Vec::with_capacity(new.len());
    for i in 0..new.len() {
        let sheet = table::item(new, i)?;
        match sheet.as_object().map(|o| o.get::<_, Value>(slot.clone())) {
            Some(Ok(st)) if st.is_object() => sheets.push(sheet),
            _ => return Err(Exception::throw_type(ctx, "not a CSSStyleSheet")),
        }
    }
    let data = events::data(ctx, &w)?;
    let old = table::prop(&data, "as")?;
    adopt(ctx, &s, &tag, old.as_array(), &sheets)?;
    let keep = Array::new(ctx.clone())?;
    for (i, sh) in sheets.into_iter().enumerate() {
        table::put_item(&keep, i, sh)?;
    }
    table::put(&data, "as", keep.into_value())
}

/// A root's (or the document's, `tag` empty) sheets change from `old` to `new`.
pub(crate) fn adopt<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    tag: &str,
    old: Option<&Array<'js>>,
    new: &[Value<'js>],
) -> Result<()> {
    for sheet in new {
        uses(ctx, s, sheet, tag, true)?;
    }
    if let Some(old) = old {
        for i in 0..old.len() {
            uses(ctx, s, &table::item(old, i)?, tag, false)?;
        }
    }
    Ok(())
}

/// A sheet's hidden state: `r` its rules, `u` its styles in use by tag (`[count, <style>]`).
fn sheet_state<'js>(ctx: &Ctx<'js>, s: &Shared, sheet: &Value<'js>) -> Result<Object<'js>> {
    let slot = slot(ctx, s)?;
    sheet
        .as_object()
        .map(|o| o.get::<_, Value>(slot))
        .transpose()?
        .and_then(|v| v.into_object())
        .ok_or_else(|| Exception::throw_type(ctx, "not a CSSStyleSheet"))
}

/// The CSS of a sheet's rules for `tag`.
fn css_for(st: &Object, tag: &str) -> Result<String> {
    let rules = table::prop(st, "r")?;
    let mut text = String::new();
    if let Some(r) = rules.as_array() {
        for i in 0..r.len() {
            text.push_str(&to_string(table::item(r, i)?)?);
            text.push('\n');
        }
    }
    Ok(scope::scope(&text, tag))
}

/// The most `<style>` elements the shim keeps in the head; past it, sheets with new text are
/// not applied (logged once).
const MAX_STYLES: usize = 256;

/// The most text one sheet holds (`replaceSync`, `insertRule` past it: `RangeError`).
const MAX_SHEET_BYTES: usize = 256 << 10;

/// The shim's styles by scoped text (`Keep::Styles`): key to `[count, <style> or null]`. Roots
/// whose sheets scope to the same text share one style, so a component that makes a sheet per
/// instance still adds one style.
fn styles<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<Object<'js>> {
    if let Some(o) = bind::kept(ctx, s, Keep::Styles)?.and_then(|v| v.into_object()) {
        return Ok(o);
    }
    let o = Object::new(ctx.clone())?;
    o.set_prototype(None)?;
    bind::keep(ctx, s, Keep::Styles, o.clone().into_value());
    Ok(o)
}

/// The shim's distinct styles and the bytes of their keys (measurement).
#[cfg(not(target_os = "espidf"))]
pub(crate) fn census(ctx: &Ctx, s: &Shared) -> Result<(usize, usize)> {
    let Some(all) = bind::kept(ctx, s, Keep::Styles)?.and_then(|v| v.into_object()) else {
        return Ok((0, 0));
    };
    let mut c = (0, 0);
    for k in all.keys::<String>() {
        c.0 += 1;
        c.1 += k?.len();
    }
    Ok(c)
}

/// One more use of the style with text `css` (its key is the text).
fn acquire<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, css: &str) -> Result<()> {
    let all = styles(ctx, s)?;
    if let Some(e) = table::prop(&all, css)?.as_array() {
        let n = table::item(e, 0)?.as_int().unwrap_or(0);
        return table::put_item(e, 0, Value::new_int(ctx.clone(), n + 1));
    }
    let style = match all.keys::<String>().count() < MAX_STYLES {
        true => {
            let n = api::mutate(ctx, s, &mut |d| d.create_element("style").map(Some))?
                .ok_or_else(|| Exception::throw_internal(ctx, "no style"))?;
            note_root(s, n);
            let w = bind::wrap(ctx, s, Some(n))?;
            api::set_text(ctx, &w, string(ctx, css)?)?;
            let head = cx(ctx, s, |cx| {
                cx.dom.head().or_else(|| cx.dom.document_element())
            })?
            .ok_or_else(|| Exception::throw_internal(ctx, "no head"))?;
            api::insert(ctx, s, head, n, None)?;
            w
        }
        false => {
            super::stubs::log_once(s, "more than 256 distinct adopted style sheets");
            Value::new_null(ctx.clone())
        }
    };
    let e = Array::new(ctx.clone())?;
    table::put_item(&e, 0, Value::new_int(ctx.clone(), 1))?;
    table::put_item(&e, 1, style)?;
    table::put(&all, css, e.into_value())
}

/// One less use of the style with key `css`; the last takes it out of the head.
fn release<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, css: &str) -> Result<()> {
    let all = styles(ctx, s)?;
    let Some(e) = table::prop(&all, css)?.into_array() else {
        return Ok(());
    };
    let n = table::item(&e, 0)?.as_int().unwrap_or(0) - 1;
    if n > 0 {
        return table::put_item(&e, 0, Value::new_int(ctx.clone(), n));
    }
    if let Some(style) = bind::node_handle(&table::item(&e, 1)?) {
        api::detach(ctx, s, style)?;
    }
    all.remove(css)?;
    Ok(())
}

/// Counts one more (or one less) use of `sheet` by roots of `tag`. A sheet keeps, per tag, its
/// count and the key of the style it uses (`u`).
fn uses<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    sheet: &Value<'js>,
    tag: &str,
    add: bool,
) -> Result<()> {
    let st = sheet_state(ctx, s, sheet)?;
    let u = table::prop(&st, "u")?
        .into_object()
        .ok_or_else(|| Exception::throw_internal(ctx, "no sheet uses"))?;
    let key = if tag.is_empty() { "#document" } else { tag };
    let e = table::prop(&u, key)?;
    match (e.as_array(), add) {
        (Some(e), true) => {
            let n = table::item(e, 0)?.as_int().unwrap_or(0);
            table::put_item(e, 0, Value::new_int(ctx.clone(), n + 1))?;
        }
        (None, true) => {
            let css = css_for(&st, tag)?;
            acquire(ctx, s, &css)?;
            let e = Array::new(ctx.clone())?;
            table::put_item(&e, 0, Value::new_int(ctx.clone(), 1))?;
            table::put_item(&e, 1, string(ctx, &css)?)?;
            table::put(&u, key, e.into_value())?;
        }
        (Some(e), false) => {
            let n = table::item(e, 0)?.as_int().unwrap_or(0) - 1;
            if n > 0 {
                table::put_item(e, 0, Value::new_int(ctx.clone(), n))?;
            } else {
                let css = to_string(table::item(e, 1)?)?;
                u.remove(key)?;
                release(ctx, s, &css)?;
            }
        }
        (None, false) => {}
    }
    Ok(())
}

/// Moves every use of a sheet to the styles of its new rules.
fn refresh<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, st: &Object<'js>) -> Result<()> {
    let Some(u) = table::prop(st, "u")?.into_object() else {
        return Ok(());
    };
    let keys: Vec<String> = u.keys::<String>().collect::<Result<_>>()?;
    for key in keys {
        let Some(e) = table::prop(&u, &key)?.into_array() else {
            continue;
        };
        let tag = if key == "#document" { "" } else { key.as_str() };
        let old = to_string(table::item(&e, 1)?)?;
        let css = css_for(st, tag)?;
        if css != old {
            acquire(ctx, s, &css)?;
            table::put_item(&e, 1, string(ctx, &css)?)?;
            release(ctx, s, &old)?;
        }
    }
    Ok(())
}

/// Whether a rule is an `@import` (any case), which constructed sheets ignore.
fn is_import(rule: &str) -> bool {
    rule.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("@import"))
}

/// Refuses a sheet's text past [`MAX_SHEET_BYTES`].
fn bounded(ctx: &Ctx, len: usize) -> Result<()> {
    match len > MAX_SHEET_BYTES {
        true => Err(Exception::throw_range(ctx, "style sheet too large")),
        false => Ok(()),
    }
}

// ---- CSSStyleSheet ----

fn new_sheet<'js>(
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
        None => bind::kept(ctx, &s, Keep::SheetProto)?
            .and_then(|p| p.into_object())
            .ok_or_else(|| Exception::throw_internal(ctx, "no CSSStyleSheet"))?,
    };
    let st = Object::new(ctx.clone())?;
    table::put(&st, "r", Array::new(ctx.clone())?.into_value())?;
    table::put(&st, "u", Object::new(ctx.clone())?.into_value())?;
    let o = Object::new(ctx.clone())?;
    o.set_prototype(Some(&proto))?;
    o.set(slot(ctx, &s)?, st)?;
    Ok(o.into_value())
}

/// Sets a sheet's rules from `text` (`@import` is ignored, as in constructed sheets).
fn set_rules<'js>(ctx: &Ctx<'js>, this: &Value<'js>, text: &str) -> Result<()> {
    let s = shared(ctx)?;
    bounded(ctx, text.len())?;
    let st = sheet_state(ctx, &s, this)?;
    let rules = Array::new(ctx.clone())?;
    let mut i = 0;
    for r in scope::rules(text) {
        if !is_import(&r) {
            table::put_item(&rules, i, string(ctx, &r)?)?;
            i += 1;
        }
    }
    table::put(&st, "r", rules.into_value())?;
    refresh(ctx, &s, &st)
}

fn replace_sync<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    set_rules(ctx, this, &args.string(0)?)?;
    undefined(ctx)
}

fn replace<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    set_rules(ctx, this, &args.string(0)?)?;
    let (p, resolve, _) = Promise::new(ctx)?;
    table::call_fn(
        ctx,
        &resolve.into_value(),
        &undefined(ctx)?,
        std::slice::from_ref(this),
    )?;
    Ok(p.into_value())
}

/// `cssRules`: a static list of `{ cssText }`.
fn css_rules<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let st = sheet_state(ctx, &s, this)?;
    let out = Array::new(ctx.clone())?;
    if let Some(r) = table::prop(&st, "r")?.as_array() {
        for i in 0..r.len() {
            let o = Object::new(ctx.clone())?;
            table::put(&o, "cssText", table::item(r, i)?)?;
            table::put_item(&out, i, o.into_value())?;
        }
    }
    Ok(out.into_value())
}

fn rule_list<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<(Object<'js>, Vec<Value<'js>>)> {
    let s = shared(ctx)?;
    let st = sheet_state(ctx, &s, this)?;
    let mut v = Vec::new();
    if let Some(r) = table::prop(&st, "r")?.as_array() {
        for i in 0..r.len() {
            v.push(table::item(r, i)?);
        }
    }
    Ok((st, v))
}

fn store_rules<'js>(ctx: &Ctx<'js>, st: &Object<'js>, v: Vec<Value<'js>>) -> Result<()> {
    let a = Array::new(ctx.clone())?;
    for (i, r) in v.into_iter().enumerate() {
        table::put_item(&a, i, r)?;
    }
    table::put(st, "r", a.into_value())?;
    refresh(ctx, &shared(ctx)?, st)
}

fn insert_rule<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let rule = args.string(0)?;
    if is_import(rule.trim_start()) {
        return Err(Exception::throw_dom(
            ctx,
            "SyntaxError",
            "@import is not allowed in a constructed sheet",
        ));
    }
    let (st, mut v) = rule_list(ctx, this)?;
    let total: usize = rule.len()
        + v.iter()
            .map(|r| {
                r.as_string()
                    .map_or(0, |s| s.to_string().map_or(0, |s| s.len()))
            })
            .sum::<usize>();
    bounded(ctx, total)?;
    let at = args.number(1)?.unwrap_or(0.0) as usize;
    if at > v.len() {
        return Err(Exception::throw_dom(
            ctx,
            "IndexSizeError",
            "index out of range",
        ));
    }
    v.insert(at, string(ctx, rule.trim())?);
    store_rules(ctx, &st, v)?;
    Ok(Value::new_int(ctx.clone(), at as i32))
}

fn delete_rule<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let (st, mut v) = rule_list(ctx, this)?;
    let at = args.number(0)?.unwrap_or(f64::NAN);
    if !(at >= 0.0 && (at as usize) < v.len()) {
        return Err(Exception::throw_dom(
            ctx,
            "IndexSizeError",
            "index out of range",
        ));
    }
    v.remove(at as usize);
    store_rules(ctx, &st, v)?;
    undefined(ctx)
}
