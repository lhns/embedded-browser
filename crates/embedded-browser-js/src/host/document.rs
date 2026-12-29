//! The document's and the elements' extras (docs/js/web-apis.md), as rows of the window's
//! table: `cookie`, `currentScript`, `getElementsByTagName` and `getElementsByClassName`,
//! `implementation` and the documents `createHTMLDocument` makes, `baseURI`, `href`, `nodeValue`,
//! `namespaceURI`, `createElementNS`, `isEqualNode`, and an element's geometry (`offset*`, `client*`,
//! `scroll*`) from the last layout.

use std::rc::Rc;

use embedded_browser::{Dom, DomError, DomRect, NodeHandle, NodeKind};
use rquickjs::{Ctx, Exception, Object, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::Shared;
use super::bind::{self, If, On, shared, wrap};
use super::events;
use super::node::{self, Wrapper};
use super::table::{self, Argv, string, to_string};

// ---- document ----

pub(super) fn current_script<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let node = s.current_script.get();
    wrap(ctx, &s, node)
}

/// The cookies of the document's URL now (after `pushState` too).
pub(super) fn cookie<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let url = super::web::current(ctx)?;
    let c = bind::dom(ctx, |cx| cx.net.cookie(url.as_str()))?;
    string(ctx, &c)
}

pub(super) fn set_cookie<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let line = to_string(v)?;
    let url = super::web::current(ctx)?;
    bind::dom(ctx, |cx| cx.net.set_cookie(url.as_str(), &line))
}

/// `getElementsByTagName(name)`: `*`, or a plain tag name; anything else matches nothing.
/// A static list, as `children` here (not live).
pub(super) fn by_tag(d: &dyn Dom, n: NodeHandle, name: &str) -> Result<Vec<NodeHandle>, DomError> {
    let plain = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    match name == "*" || plain {
        true => d.query_selector_all(n, name),
        false => Ok(Vec::new()),
    }
}

/// `getElementsByName(name)`: elements whose `name` attribute is exactly `name`, in tree order
/// (walked, as a selector would need `name` escaped).
pub(super) fn by_name(d: &dyn Dom, n: NodeHandle, name: &str) -> Result<Vec<NodeHandle>, DomError> {
    let mut out = Vec::new();
    let mut stack: Vec<NodeHandle> = d.first_child(n).into_iter().collect();
    while let Some(c) = stack.pop() {
        if let Some(next) = d.next_sibling(c) {
            stack.push(next);
        }
        if d.kind(c) == Some(NodeKind::Element) && d.attr(c, "name").as_deref() == Some(name) {
            out.push(c);
        }
        if let Some(first) = d.first_child(c) {
            stack.push(first);
        }
    }
    Ok(out)
}

/// `getElementsByClassName(names)`: elements with every class in the space-separated list.
pub(super) fn by_class(
    d: &dyn Dom,
    n: NodeHandle,
    names: &str,
) -> Result<Vec<NodeHandle>, DomError> {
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
pub(super) fn implementation<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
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

/// `createHTMLDocument(title)`.
pub(super) fn create_html_document<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let title = match args.get(0) {
        v if v.is_undefined() => None,
        v => Some(to_string(v)?),
    };
    make_document(ctx, &s, title.as_deref(), None)
}

/// A made document (`createHTMLDocument`, `DOMParser`): a detached root over an `<html>` with
/// its head and body, in the page's arena. The root is a fragment node whose wrapper has
/// `Document`'s members scoped to its tree; what is parsed or created in it never loads, runs
/// or styles anything until it moves into the page (the page's connect does the rest). `markup`
/// is parsed with `<html>` as the context, which places head and body content.
pub(super) fn make_document<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    title: Option<&str>,
    markup: Option<&str>,
) -> Result<Value<'js>> {
    let root = super::dom_api::mutate(ctx, s, &mut |d| {
        let root = d.create_fragment()?;
        let built = (|| {
            let html = d.create_element("html")?;
            d.insert_before(root, html, None)?;
            if let Some(m) = markup {
                d.set_inner_html(html, m)?;
            }
            for tag in ["head", "body"] {
                if child_tag(d, html, tag).is_none() {
                    let el = d.create_element(tag)?;
                    let first = d.first_child(html).filter(|_| tag == "head");
                    d.insert_before(html, el, first)?;
                }
            }
            if let Some(attrs) = markup.and_then(html_start_tag) {
                copy_attrs(d, html, attrs)?;
            }
            if let Some(t) = title.filter(|_| markup.is_none()) {
                set_made_title(d, root, t)?;
            }
            Ok(())
        })();
        if let Err(e) = built {
            d.release(root);
            return Err(e);
        }
        Ok(Some(root))
    })?;
    let root = root.ok_or_else(|| Exception::throw_internal(ctx, "no document"))?;
    node::note_root(s, root);
    let proto = node::proto(ctx, s, If::MadeDocument)?;
    Ok(node::wrapper(ctx, s, root, None, proto, false)?.into_value())
}

/// The attribute text (after the tag name) of the `<html>` start tag that opens `markup`
/// (after whitespace, a doctype and comments). Parsing into an `<html>` context keeps the
/// attributes of `<head>` and `<body>` but drops `<html>`'s: the parser puts them on its own
/// root, which it discards.
fn html_start_tag(markup: &str) -> Option<&str> {
    let mut rest = markup.trim_start();
    while rest.starts_with("<!") || rest.starts_with("<?") {
        let end = if rest.starts_with("<!--") { "-->" } else { ">" };
        rest = rest[2..].split_once(end)?.1.trim_start();
    }
    let tag = rest.get(..5).filter(|t| t.eq_ignore_ascii_case("<html"))?;
    let after = &rest[tag.len()..];
    if !after.starts_with(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>') {
        return None;
    }
    // The tag ends at the first `>` outside a quoted value.
    let (mut quote, mut after_eq) = (None, false);
    for (i, c) in after.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') if after_eq => quote = Some(c),
            (None, '>') => return Some(after[..i].trim_end_matches('/')),
            _ => {}
        }
        if !c.is_ascii_whitespace() {
            after_eq = c == '=';
        }
    }
    None
}

/// Gives `target` the attributes of the start tag text `attrs`, as the parser reads them (a
/// scratch `<div>` parsed from it); the target's own stay.
fn copy_attrs(d: &mut dyn Dom, target: NodeHandle, attrs: &str) -> Result<(), DomError> {
    let frag = d.parse_fragment(&format!("<div{attrs}>"))?;
    let mut set = Ok(());
    if let Some(div) = d.first_child(frag) {
        for (name, value) in d.attrs(div) {
            if d.attr(target, &name).is_none() {
                set = set.and_then(|_| d.set_attr(target, &name, &value));
            }
        }
    }
    d.release(frag);
    set
}

/// `isConnected`: in the page's document, or in a made document's tree.
pub(super) fn is_connected<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(n) = bind::node_of(this)? else {
        return Ok(Value::new_bool(ctx.clone(), false));
    };
    // In the page: no walk to the root (the common case, read in tight loops).
    let root = bind::cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        (!d.is_connected(n)).then(|| node::tree_root(d, n))
    })?;
    let Some(root) = root else {
        return Ok(Value::new_bool(ctx.clone(), true));
    };
    let made = match node::known(ctx, &s, root) {
        Some(w) => node::is_made_document(ctx, &s, &w)?,
        None => false,
    };
    Ok(Value::new_bool(ctx.clone(), made))
}

/// The `<html>` of a made document.
pub(super) fn root_element(d: &dyn Dom, doc: NodeHandle) -> Option<NodeHandle> {
    d.children(doc)
        .into_iter()
        .find(|&c| d.kind(c) == Some(NodeKind::Element))
}

fn made_part(d: &dyn Dom, doc: NodeHandle, tag: &str) -> Option<NodeHandle> {
    child_tag(d, root_element(d, doc)?, tag)
}

pub(super) fn made_head(d: &dyn Dom, doc: NodeHandle) -> Option<NodeHandle> {
    made_part(d, doc, "head")
}

pub(super) fn made_body(d: &dyn Dom, doc: NodeHandle) -> Option<NodeHandle> {
    made_part(d, doc, "body")
}

/// `title` of a made document: its first `<title>`, whitespace collapsed.
pub(super) fn made_title(d: &dyn Dom, doc: NodeHandle) -> String {
    let t = d.query_selector(doc, "title").ok().flatten();
    let text = t.map(|t| d.text(t)).unwrap_or_default();
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

/// Sets the text of the first `<title>`, making one in the head if there is none.
fn set_made_title(d: &mut dyn Dom, doc: NodeHandle, text: &str) -> Result<(), DomError> {
    let title = match d.query_selector(doc, "title").ok().flatten() {
        Some(t) => t,
        None => {
            let Some(head) = made_head(d, doc) else {
                return Ok(());
            };
            let t = d.create_element("title")?;
            d.insert_before(head, t, None)?;
            t
        }
    };
    d.set_text(title, text)
}

pub(super) fn set_title_of_made<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    v: Value<'js>,
) -> Result<()> {
    let s = shared(ctx)?;
    let text = to_string(v)?;
    let Some(doc) = bind::node_of(this)? else {
        return Ok(());
    };
    // The old title's text node (if any) leaves with `set_text`; the sweep reclaims it.
    super::dom_api::mutate(ctx, &s, &mut |d| {
        set_made_title(d, doc, &text).map(|_| None)
    })?;
    Ok(())
}

/// `getElementById` of a made document: within its own tree.
pub(super) fn made_by_id(
    d: &dyn Dom,
    doc: NodeHandle,
    id: &str,
) -> Result<Option<NodeHandle>, DomError> {
    match id.is_empty() {
        true => Ok(None),
        false => d.query_selector(doc, &format!("#{}", super::web::escape_ident(id))),
    }
}

/// `ownerDocument`: the made document whose tree holds the node, else the page's document.
/// A node made by a made document's `createElement` reports the page's until it is inserted;
/// one taken out of its tree reports the page's too.
pub(super) fn owner_document<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(n) = bind::node_of(this)? else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let (root, kind, doc) = bind::cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        (node::local_root(d, n), d.kind(n), d.document())
    })?;
    if kind == Some(NodeKind::Document) {
        return Ok(Value::new_null(ctx.clone()));
    }
    if let Some(w) = node::known(ctx, &s, root)
        && node::is_made_document(ctx, &s, &w)?
    {
        return Ok(match root == n {
            true => Value::new_null(ctx.clone()),
            false => w.into_value(),
        });
    }
    wrap(ctx, &s, Some(doc))
}

pub(super) fn child_tag(d: &dyn Dom, n: NodeHandle, tag: &str) -> Option<NodeHandle> {
    d.children(n)
        .into_iter()
        .find(|&c| d.tag(c).as_deref() == Some(tag))
}

/// `baseURI`: the first `<base href>` against the page's URL, else the page's URL.
pub(super) fn base_uri<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, &document_base(ctx)?)
}

/// The document's base URL: the first `<base href>` against the page's URL.
fn document_base(ctx: &Ctx) -> Result<String> {
    bind::dom(ctx, |cx| {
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
    })
}

/// `href` of `<a>` and `<link>`: the attribute resolved against the document's base URL; as
/// written when it does not parse, `""` when absent.
pub(super) fn href<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let Some(raw) = bind::on_node(ctx, this, |d, n| d.attr(n, "href"))?.flatten() else {
        return string(ctx, "");
    };
    let joined = url::Url::parse(&document_base(ctx)?)
        .and_then(|b| b.join(raw.trim()))
        .map(String::from);
    string(ctx, joined.as_deref().unwrap_or(&raw))
}

/// `nodeValue`: the data of a text or comment, `null` for any other node.
pub(super) fn node_value<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let data = bind::on_node(ctx, this, |d, n| {
        matches!(d.kind(n), Some(NodeKind::Text | NodeKind::Comment)).then(|| d.text(n))
    })?
    .flatten();
    match data {
        Some(t) => string(ctx, &t),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

/// Setting `nodeValue` sets a text's or comment's data (`null` as `""`) and does nothing on
/// other nodes.
pub(super) fn set_node_value<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = if v.is_null() {
        String::new()
    } else {
        to_string(v)?
    };
    let r = table::retrying(ctx, || {
        bind::on_node_mut(ctx, this, |d, n| match d.kind(n) {
            Some(NodeKind::Text | NodeKind::Comment) => d.set_text(n, &s),
            _ => Ok(()),
        })
    })?;
    r.transpose().map_err(|e| bind::dom_error(ctx, e)).map(drop)
}

// ---- element geometry ----

/// A number from the element's border box, whether it is the root or the body (which report
/// the viewport and the page's scroll) and the viewport; rounded as the `offset*` and
/// `client*` integers are. 0 without a box.
pub(super) fn geom<'js>(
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
pub(super) fn offset_parent(d: &dyn Dom, n: NodeHandle) -> Option<NodeHandle> {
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
pub(super) fn no_scroll<'js>(_ctx: &Ctx<'js>, _this: &Value<'js>, _v: Value<'js>) -> Result<()> {
    Ok(())
}

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MATH_NS: &str = "http://www.w3.org/1998/Math/MathML";

/// The namespace of an element: SVG inside `<svg>`, MathML inside `<math>` (up to a
/// `foreignObject`), else HTML. The DOM keeps no namespace, so it is the HTML parser's rule.
fn ns_of(d: &dyn Dom, n: NodeHandle) -> &'static str {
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
}

/// Whether `n` is an HTML element (attribute names are case-insensitive there only).
pub(super) fn is_html(d: &dyn Dom, n: NodeHandle) -> bool {
    ns_of(d, n) == HTML_NS
}

/// An attribute name as the DOM keeps it: lower case on HTML elements, as given on SVG and
/// MathML ones (`viewBox`).
pub(super) fn attr_key(d: &dyn Dom, n: NodeHandle, name: &str) -> String {
    match is_html(d, n) {
        true => name.to_ascii_lowercase(),
        false => name.to_owned(),
    }
}

/// `namespaceURI`.
pub(super) fn namespace<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let ns = bind::on_node(ctx, this, ns_of)?;
    match ns {
        Some(ns) => string(ctx, ns),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

/// `createElementNS(ns, name)`: the DOM keeps one kind of element, so the local name, in
/// lower case for HTML; the namespace shows through `namespaceURI` by where it is put.
pub(super) fn create_element_ns<'js>(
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
pub(super) fn is_equal_node<'js>(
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
