//! Tree walking and node import (docs/js/j2-design.md section 18; feature `js-dom-traversal`):
//! `document.createTreeWalker` and `NodeFilter`, `importNode` and `adoptNode`, and the element
//! members template code walks with (`getAttributeNames`, `hasAttributes`, `toggleAttribute`,
//! `localName`, `nodeName`).
//!
//! A walker keeps its root and current node as wrappers (JS values in a hidden slot), never as
//! handles across turns, so the sweep cannot free what it points to. Its steps follow DOM's
//! algorithms over the facade's reads; a node gets a wrapper only when a JS filter sees it or a
//! step returns it. `nextNode` from a current node outside the root climbs until it runs out
//! of parents, as browsers do (Lit sets `currentNode` to a fragment of a walker over the
//! document).

use std::rc::Rc;

use embedded_browser::{NodeHandle, NodeKind};
use rquickjs::{Ctx, Exception, Object, Result, Value};

use super::Shared;
use super::bind::{self, Keep, On, cx, shared, undefined};
use super::dom_api as api;
use super::node;
use super::table::{self, Argv, Member, Read, Write, string, truthy};
use super::wc;

const ACCEPT: i32 = 1;
const REJECT: i32 = 2;
const SKIP: i32 = 3;

pub(crate) const MEMBERS: &[Member] = &[
    // ---- Document ----
    Member::call(On::TravDocument, c"createTreeWalker", 1, create_walker),
    Member::call(On::TravDocument, c"importNode", 1, import_node),
    Member::call(On::TravDocument, c"adoptNode", 1, adopt_node),
    // ---- Element ----
    Member::get(
        On::TravElement,
        c"localName",
        Read::Str(|d, n| d.tag(n).unwrap_or_default()),
    ),
    Member::call(On::TravElement, c"getAttributeNames", 0, attribute_names),
    Member::call(On::TravElement, c"hasAttributes", 0, has_attributes),
    Member::call(On::TravElement, c"toggleAttribute", 1, toggle_attribute),
    // ---- Node ----
    Member::get(On::TravNode, c"nodeName", Read::Str(node_name)),
    // ---- TreeWalker ----
    Member::get(On::Walker, c"root", Read::Js(walker_root)),
    Member::get(On::Walker, c"whatToShow", Read::Js(walker_show)),
    Member::get(On::Walker, c"filter", Read::Js(walker_filter)),
    Member::prop(
        On::Walker,
        c"currentNode",
        Read::Js(walker_current),
        Write::Js(set_walker_current),
    ),
    Member::call(On::Walker, c"parentNode", 0, parent_node),
    Member::call(On::Walker, c"firstChild", 0, first_child),
    Member::call(On::Walker, c"lastChild", 0, last_child),
    Member::call(On::Walker, c"previousSibling", 0, previous_sibling),
    Member::call(On::Walker, c"nextSibling", 0, next_sibling),
    Member::call(On::Walker, c"previousNode", 0, previous_node),
    Member::call(On::Walker, c"nextNode", 0, next_node),
    // ---- globals ----
    Member::ctor(On::TravGlobal, c"TreeWalker", 0, illegal),
    // ---- NodeFilter ----
    Member::konst(On::NodeFilterK, c"FILTER_ACCEPT", ACCEPT),
    Member::konst(On::NodeFilterK, c"FILTER_REJECT", REJECT),
    Member::konst(On::NodeFilterK, c"FILTER_SKIP", SKIP),
    Member::get(On::NodeFilterK, c"SHOW_ALL", Read::Js(show_all)),
    Member::konst(On::NodeFilterK, c"SHOW_ELEMENT", 0x1),
    Member::konst(On::NodeFilterK, c"SHOW_ATTRIBUTE", 0x2),
    Member::konst(On::NodeFilterK, c"SHOW_TEXT", 0x4),
    Member::konst(On::NodeFilterK, c"SHOW_CDATA_SECTION", 0x8),
    Member::konst(On::NodeFilterK, c"SHOW_PROCESSING_INSTRUCTION", 0x40),
    Member::konst(On::NodeFilterK, c"SHOW_COMMENT", 0x80),
    Member::konst(On::NodeFilterK, c"SHOW_DOCUMENT", 0x100),
    Member::konst(On::NodeFilterK, c"SHOW_DOCUMENT_TYPE", 0x200),
    Member::konst(On::NodeFilterK, c"SHOW_DOCUMENT_FRAGMENT", 0x400),
];

pub(crate) fn install(ctx: &Ctx, s: &Rc<Shared>) -> Result<()> {
    use super::bind::If;
    let g = ctx.globals();
    table::install(ctx, &node::proto(ctx, s, If::Document)?, On::TravDocument)?;
    table::install(ctx, &node::proto(ctx, s, If::Element)?, On::TravElement)?;
    table::install(ctx, &node::proto(ctx, s, If::Node)?, On::TravNode)?;
    table::install(ctx, &g, On::TravGlobal)?;
    let proto = Object::new(ctx.clone())?;
    table::install(ctx, &proto, On::Walker)?;
    let ctor: Object = g.get("TreeWalker")?;
    ctor.set("prototype", proto.clone())?;
    proto.set("constructor", ctor)?;
    bind::keep(ctx, s, Keep::WalkerProto, proto.into_value());
    let filter = Object::new(ctx.clone())?;
    table::install(ctx, &filter, On::NodeFilterK)?;
    g.set("NodeFilter", filter)?;
    Ok(())
}

fn illegal<'js>(ctx: &Ctx<'js>, _t: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    Err(Exception::throw_type(ctx, "Illegal constructor"))
}

fn show_all<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_number(ctx.clone(), f64::from(u32::MAX)))
}

// ---- Node and Element ----

fn node_name(d: &dyn embedded_browser::Dom, n: NodeHandle) -> String {
    match d.kind(n) {
        Some(NodeKind::Element) => d.tag(n).unwrap_or_default().to_ascii_uppercase(),
        Some(NodeKind::Text) => "#text".into(),
        Some(NodeKind::Comment) => "#comment".into(),
        Some(NodeKind::Document) => "#document".into(),
        Some(NodeKind::Fragment) => "#document-fragment".into(),
        _ => String::new(),
    }
}

fn attribute_names<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _a: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let attrs = bind::on_node(ctx, this, |d, n| d.attrs(n))?.unwrap_or_default();
    let a = rquickjs::Array::new(ctx.clone())?;
    for (i, (name, _)) in attrs.into_iter().enumerate() {
        table::put_item(&a, i, string(ctx, &name)?)?;
    }
    Ok(a.into_value())
}

fn has_attributes<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _a: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let has = bind::on_node(ctx, this, |d, n| !d.attrs(n).is_empty())?.unwrap_or(false);
    Ok(Value::new_bool(ctx.clone(), has))
}

fn toggle_attribute<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let name = args.string(0)?.to_ascii_lowercase();
    let force = match args.len() > 1 && !args.get(1).is_undefined() {
        true => Some(truthy(&args.get(1))),
        false => None,
    };
    let Some(n) = bind::node_of(this)? else {
        return Ok(Value::new_bool(ctx.clone(), false));
    };
    let has = cx(ctx, &s, |cx| cx.dom.attr(n, &name).is_some())?;
    let want = force.unwrap_or(!has);
    if want != has {
        let w = wc::watch(ctx, &s, Some(n), &name)?;
        match want {
            true => {
                api::mutate(ctx, &s, &mut |d| d.set_attr(n, &name, "").map(|_| None))?;
            }
            false => cx(ctx, &s, |cx| cx.dom.remove_attr(n, &name))?,
        }
        wc::changed(ctx, &s, w)?;
    }
    Ok(Value::new_bool(ctx.clone(), want))
}

// ---- Document ----

fn arg_node(ctx: &Ctx, v: &Value) -> Result<NodeHandle> {
    bind::node_handle(v).ok_or_else(|| Exception::throw_type(ctx, "not a Node"))
}

/// Refuses a document, and a shim shadow root (a container element underneath).
fn importable(ctx: &Ctx, s: &Rc<Shared>, n: NodeHandle) -> Result<()> {
    let made = match node::known(ctx, s, n) {
        Some(w) => node::is_made_document(ctx, s, &w)?,
        None => false,
    };
    if made || cx(ctx, s, |cx| cx.dom.kind(n))? == Some(NodeKind::Document) {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "a document cannot be imported",
        ));
    }
    #[cfg(feature = "js-shadow-shim")]
    if super::shadow::is_root(ctx, s, n)? {
        return Err(Exception::throw_dom(
            ctx,
            "NotSupportedError",
            "a shadow root cannot be imported",
        ));
    }
    Ok(())
}

fn import_node<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let n = arg_node(ctx, &args.get(0))?;
    importable(ctx, &s, n)?;
    let deep = truthy(&args.get(1));
    let new = api::mutate(ctx, &s, &mut |d| d.clone_node(n, deep).map(Some))?;
    if let Some(c) = new {
        node::note_root(&s, c);
    }
    let v = bind::wrap(ctx, &s, new)?;
    wc::cloned(ctx, &s, n, new, true)?;
    Ok(v)
}

fn adopt_node<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let n = arg_node(ctx, &args.get(0))?;
    importable(ctx, &s, n)?;
    #[cfg(feature = "js-custom-elements")]
    let inert = super::custom::is_inert(ctx, &s, n)?;
    api::detach(ctx, &s, n)?;
    #[cfg(feature = "js-custom-elements")]
    super::custom::adopted(ctx, &s, n, inert)?;
    Ok(args.get(0))
}

fn create_walker<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let root = args.get(0);
    arg_node(ctx, &root)?;
    let show = match args.number(1)? {
        Some(n) if !args.get(1).is_undefined() => (n as i64) as u32,
        _ => u32::MAX,
    };
    let filter = match args.get(2) {
        f if f.is_undefined() => Value::new_null(ctx.clone()),
        f => f,
    };
    let st = Object::new(ctx.clone())?;
    table::put(&st, "r", root.clone())?;
    table::put(&st, "c", root)?;
    table::put(&st, "w", Value::new_number(ctx.clone(), f64::from(show)))?;
    table::put(&st, "f", filter)?;
    let o = Object::new(ctx.clone())?;
    let proto = bind::kept(ctx, &s, Keep::WalkerProto)?
        .and_then(|p| p.into_object())
        .ok_or_else(|| Exception::throw_internal(ctx, "no TreeWalker"))?;
    o.set_prototype(Some(&proto))?;
    o.set(slot(ctx, &s)?, st)?;
    Ok(o.into_value())
}

fn slot<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<Value<'js>> {
    bind::kept(ctx, s, Keep::Slot)?.ok_or_else(|| Exception::throw_internal(ctx, "no slot"))
}

// ---- TreeWalker ----

/// A walker's state: its root and current node (handles for this call only), the hidden
/// object that keeps them, and what it shows.
struct Walk<'js> {
    s: Rc<Shared>,
    st: Object<'js>,
    root: NodeHandle,
    show: u32,
    filter: Value<'js>,
}

fn walk<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Walk<'js>> {
    let s = shared(ctx)?;
    let st = match this.as_object() {
        Some(o) => o.get::<_, Value>(slot(ctx, &s)?)?.into_object(),
        None => None,
    };
    let st = st.ok_or_else(|| Exception::throw_type(ctx, "Illegal invocation"))?;
    let root = arg_node(ctx, &table::prop(&st, "r")?)?;
    let show = table::prop(&st, "w")?.as_number().unwrap_or(0.0) as u32;
    let filter = table::prop(&st, "f")?;
    Ok(Walk {
        s,
        st,
        root,
        show,
        filter,
    })
}

impl<'js> Walk<'js> {
    fn current(&self, ctx: &Ctx<'js>) -> Result<NodeHandle> {
        arg_node(ctx, &table::prop(&self.st, "c")?)
    }

    /// Makes `n` current and returns its wrapper.
    fn set(&self, ctx: &Ctx<'js>, n: NodeHandle) -> Result<Value<'js>> {
        let w = bind::wrap(ctx, &self.s, Some(n))?;
        if !w.is_null() {
            table::put(&self.st, "c", w.clone())?;
        }
        Ok(w)
    }

    fn read<R>(&self, ctx: &Ctx, f: impl FnOnce(&dyn embedded_browser::Dom) -> R) -> Result<R> {
        cx(ctx, &self.s, |cx| f(&*cx.dom))
    }

    /// DOM's "filter": `whatToShow`, then the filter function.
    fn accept(&self, ctx: &Ctx<'js>, n: NodeHandle) -> Result<i32> {
        let bit = match self.read(ctx, |d| d.kind(n))? {
            Some(NodeKind::Element) => 0x1,
            Some(NodeKind::Text) => 0x4,
            Some(NodeKind::Comment) => 0x80,
            Some(NodeKind::Document) => 0x100,
            Some(NodeKind::Fragment) => 0x400,
            _ => 0,
        };
        if self.show & bit == 0 {
            return Ok(SKIP);
        }
        if self.filter.is_null() {
            return Ok(ACCEPT);
        }
        let node = bind::wrap(ctx, &self.s, Some(n))?;
        let r = match self.filter.is_function() {
            true => table::call_fn(ctx, &self.filter, &undefined(ctx)?, &[node])?,
            false => {
                let f = self
                    .filter
                    .as_object()
                    .map(|o| table::prop(o, "acceptNode"));
                match f {
                    Some(Ok(f)) if f.is_function() => {
                        table::call_fn(ctx, &f, &self.filter, &[node])?
                    }
                    _ => return Err(Exception::throw_type(ctx, "the filter has no acceptNode")),
                }
            }
        };
        Ok(r.as_number().unwrap_or(0.0) as i32)
    }
}

fn walker_root<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&walk(ctx, this)?.st, "r")
}

fn walker_show<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&walk(ctx, this)?.st, "w")
}

fn walker_filter<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&walk(ctx, this)?.st, "f")
}

fn walker_current<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    table::prop(&walk(ctx, this)?.st, "c")
}

fn set_walker_current<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let w = walk(ctx, this)?;
    arg_node(ctx, &v)?;
    table::put(&w.st, "c", v)
}

fn null<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    Ok(Value::new_null(ctx.clone()))
}

fn parent_node<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let w = walk(ctx, this)?;
    let mut node = Some(w.current(ctx)?);
    while let Some(n) = node.filter(|&n| n != w.root) {
        node = w.read(ctx, |d| d.parent(n))?;
        if let Some(p) = node
            && w.accept(ctx, p)? == ACCEPT
        {
            return w.set(ctx, p);
        }
    }
    null(ctx)
}

/// DOM's "traverse children": the first (or last) child that is accepted, looking into
/// skipped ones.
fn children<'js>(ctx: &Ctx<'js>, this: &Value<'js>, first: bool) -> Result<Value<'js>> {
    let w = walk(ctx, this)?;
    let current = w.current(ctx)?;
    let edge = |d: &dyn embedded_browser::Dom, n| match first {
        true => d.first_child(n),
        false => d.last_child(n),
    };
    let step = |d: &dyn embedded_browser::Dom, n| match first {
        true => d.next_sibling(n),
        false => d.previous_sibling(n),
    };
    let mut node = w.read(ctx, |d| edge(d, current))?;
    'outer: while let Some(n) = node {
        let r = w.accept(ctx, n)?;
        if r == ACCEPT {
            return w.set(ctx, n);
        }
        if r == SKIP
            && let Some(c) = w.read(ctx, |d| edge(d, n))?
        {
            node = Some(c);
            continue;
        }
        let mut at = n;
        loop {
            if let Some(sib) = w.read(ctx, |d| step(d, at))? {
                node = Some(sib);
                continue 'outer;
            }
            match w.read(ctx, |d| d.parent(at))? {
                Some(p) if p != w.root && p != current => at = p,
                _ => return null(ctx),
            }
        }
    }
    null(ctx)
}

fn first_child<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    children(ctx, this, true)
}

fn last_child<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    children(ctx, this, false)
}

/// DOM's "traverse siblings".
fn siblings<'js>(ctx: &Ctx<'js>, this: &Value<'js>, next: bool) -> Result<Value<'js>> {
    let w = walk(ctx, this)?;
    let mut node = w.current(ctx)?;
    if node == w.root {
        return null(ctx);
    }
    let step = |d: &dyn embedded_browser::Dom, n| match next {
        true => d.next_sibling(n),
        false => d.previous_sibling(n),
    };
    let edge = |d: &dyn embedded_browser::Dom, n| match next {
        true => d.first_child(n),
        false => d.last_child(n),
    };
    loop {
        let mut sib = w.read(ctx, |d| step(d, node))?;
        while let Some(x) = sib {
            node = x;
            let r = w.accept(ctx, x)?;
            if r == ACCEPT {
                return w.set(ctx, x);
            }
            sib = w.read(ctx, |d| edge(d, x))?;
            if r == REJECT || sib.is_none() {
                sib = w.read(ctx, |d| step(d, x))?;
            }
        }
        match w.read(ctx, |d| d.parent(node))? {
            Some(p) if p != w.root => node = p,
            _ => return null(ctx),
        }
        if w.accept(ctx, node)? == ACCEPT {
            return null(ctx);
        }
    }
}

fn next_sibling<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    siblings(ctx, this, true)
}

fn previous_sibling<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _a: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    siblings(ctx, this, false)
}

fn previous_node<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let w = walk(ctx, this)?;
    let mut node = w.current(ctx)?;
    while node != w.root {
        let mut sib = w.read(ctx, |d| d.previous_sibling(node))?;
        while let Some(x) = sib {
            node = x;
            let mut r = w.accept(ctx, node)?;
            while r != REJECT
                && let Some(c) = w.read(ctx, |d| d.last_child(node))?
            {
                node = c;
                r = w.accept(ctx, node)?;
            }
            if r == ACCEPT {
                return w.set(ctx, node);
            }
            sib = w.read(ctx, |d| d.previous_sibling(node))?;
        }
        let Some(p) = w.read(ctx, |d| d.parent(node))?.filter(|_| node != w.root) else {
            return null(ctx);
        };
        node = p;
        if w.accept(ctx, node)? == ACCEPT {
            return w.set(ctx, node);
        }
    }
    null(ctx)
}

fn next_node<'js>(ctx: &Ctx<'js>, this: &Value<'js>, _a: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let w = walk(ctx, this)?;
    let mut node = w.current(ctx)?;
    let mut r = ACCEPT;
    loop {
        while r != REJECT
            && let Some(c) = w.read(ctx, |d| d.first_child(node))?
        {
            node = c;
            r = w.accept(ctx, node)?;
            if r == ACCEPT {
                return w.set(ctx, node);
            }
        }
        // The next node that is not a descendant, stopping at the root; a current node outside
        // the root climbs until it has no parent.
        let mut at = Some(node);
        let mut next = None;
        while let Some(t) = at {
            if t == w.root {
                return null(ctx);
            }
            if let Some(sib) = w.read(ctx, |d| d.next_sibling(t))? {
                next = Some(sib);
                break;
            }
            at = w.read(ctx, |d| d.parent(t))?;
        }
        let Some(n) = next else {
            return null(ctx);
        };
        node = n;
        r = w.accept(ctx, node)?;
        if r == ACCEPT {
            return w.set(ctx, node);
        }
    }
}
