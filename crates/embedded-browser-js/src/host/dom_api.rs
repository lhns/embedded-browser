//! The DOM members whose bodies are more than one facade call (docs/js/j2-design.md section 5,
//! phase 1): tree changes, which re-anchor the wrappers they move ([`node::adopt`]) and note
//! the detached roots for the sweep, node creation, and the few members that build JS values.

use std::rc::Rc;

use embedded_browser::{Dom, DomError, NodeHandle, NodeKind};
use rquickjs::{Ctx, Exception, Object, Result, Value};

use super::Shared;
use super::bind::{self, If, cx, dom_error, shared, undefined};
use super::node::{self, Wrapper, note_root, tree_root};
use super::table::{self, Argv, string, to_string};
use super::views;
use super::wc;

type DomResult<T> = std::result::Result<T, DomError>;

/// `this`'s node: `None` for the window's target, a TypeError for a non-wrapper.
fn this_node(this: &Value) -> Result<Option<NodeHandle>> {
    bind::node_of(this)
}

/// The node of a wrapper argument; a TypeError for anything else.
fn arg_node(ctx: &Ctx, v: &Value) -> Result<NodeHandle> {
    Wrapper::from_value(v)
        .ok()
        .and_then(|w| w.borrow().node)
        .ok_or_else(|| Exception::throw_type(ctx, "not a Node"))
}

/// A facade write, retried once after a GC when the page budget refused it (`table.rs`).
/// One instance for every caller.
#[inline(never)]
pub(crate) fn mutate(
    ctx: &Ctx,
    s: &Shared,
    f: &mut dyn FnMut(&mut dyn Dom) -> DomResult<Option<NodeHandle>>,
) -> Result<Option<NodeHandle>> {
    let r = table::retrying(ctx, || cx(ctx, s, |cx| f(&mut *cx.dom)).map(Some))?;
    #[cfg(test)]
    super::check_budget(&s.meter);
    r.unwrap_or(Ok(None)).map_err(|e| dom_error(ctx, e))
}

/// Inserts `node` into `parent` before `before` (at the end for `None`), then re-anchors what
/// moved. A fragment moves its children.
#[inline(never)]
pub(crate) fn insert(
    ctx: &Ctx,
    s: &Rc<Shared>,
    parent: NodeHandle,
    node: NodeHandle,
    before: Option<NodeHandle>,
) -> Result<()> {
    let moved: Vec<(NodeHandle, NodeHandle)> = cx(ctx, s, |cx| {
        let d = &*cx.dom;
        let nodes = match d.kind(node) {
            Some(NodeKind::Fragment) => d.children(node),
            _ => vec![node],
        };
        nodes.into_iter().map(|n| (n, tree_root(d, n))).collect()
    })?;
    // A made document is not a fragment to splice.
    if let Some(w) = node::known(ctx, s, node)
        && node::is_made_document(ctx, s, &w)?
    {
        return Err(dom_error(ctx, DomError::Hierarchy));
    }
    // The destination's anchor, made before the change: failing after it would leave the
    // moved wrappers without one.
    let dest = cx(ctx, s, |cx| tree_root(&*cx.dom, parent))?;
    node::wrap(ctx, s, dest)?;
    let was = wc::before(ctx, s, &mut moved.iter().map(|m| m.0))?;
    mutate(ctx, s, &mut |d| {
        d.insert_before(parent, node, before).map(|_| None)
    })?;
    for &(n, old) in &moved {
        node::adopt(ctx, s, n, old)?;
    }
    wc::after(ctx, s, was, &mut moved.iter().map(|m| m.0))
}

/// Takes `node` out of its parent; it becomes a detached root.
#[inline(never)]
pub(crate) fn detach(ctx: &Ctx, s: &Rc<Shared>, node: NodeHandle) -> Result<()> {
    let old = cx(ctx, s, |cx| {
        let d = &*cx.dom;
        d.parent(node).map(|_| tree_root(d, node))
    })?;
    let Some(old) = old else {
        return Ok(());
    };
    node::prepare_root(ctx, s, node)?;
    let was = wc::before(ctx, s, &mut std::iter::once(node))?;
    cx(ctx, s, |cx| cx.dom.detach(node))?;
    node::adopt(ctx, s, node, old)?;
    note_root(s, node);
    wc::after(ctx, s, was, &mut std::iter::empty())
}

/// Runs `f`, which replaces `node`'s children inside the core (`innerHTML`, `textContent`),
/// then treats the old children as detached.
fn replace_kids(
    ctx: &Ctx,
    s: &Rc<Shared>,
    node: NodeHandle,
    f: &mut dyn FnMut(&mut dyn Dom) -> DomResult<Option<NodeHandle>>,
) -> Result<()> {
    let (kids, root) = cx(ctx, s, |cx| {
        (cx.dom.children(node), tree_root(&*cx.dom, node))
    })?;
    for &k in &kids {
        node::prepare_root(ctx, s, k)?;
    }
    let was = wc::before(ctx, s, &mut kids.iter().copied())?;
    mutate(ctx, s, f)?;
    for k in kids {
        let gone = cx(ctx, s, |cx| cx.dom.parent(k) != Some(node))?;
        if gone {
            node::adopt(ctx, s, k, root)?;
            note_root(s, k);
        }
    }
    wc::after_children(ctx, s, was, node)
}

/// The arguments of `append` and the like: nodes as they are, anything else as text.
fn nodes_of(ctx: &Ctx, s: &Rc<Shared>, args: &Argv) -> Result<Vec<NodeHandle>> {
    let mut out = Vec::with_capacity(args.len());
    for i in 0..args.len() {
        let v = args.get(i);
        match Wrapper::from_value(&v).ok().and_then(|w| w.borrow().node) {
            Some(n) => out.push(n),
            None => {
                let text = to_string(v)?;
                let n = mutate(ctx, s, &mut |d| d.create_text(&text).map(Some))?;
                if let Some(n) = n {
                    note_root(s, n);
                    out.push(n);
                }
            }
        }
    }
    Ok(out)
}

// ---- Node ----

pub(crate) fn parent_element(d: &dyn Dom, n: NodeHandle) -> Option<NodeHandle> {
    d.parent(n)
        .filter(|&p| d.kind(p) == Some(NodeKind::Element))
}

pub(crate) fn element_children(d: &dyn Dom, n: NodeHandle) -> Vec<NodeHandle> {
    let mut kids = d.children(n);
    kids.retain(|&k| d.kind(k) == Some(NodeKind::Element));
    kids
}

pub(crate) fn element_sibling(d: &dyn Dom, n: NodeHandle, next: bool) -> Option<NodeHandle> {
    let mut at = n;
    loop {
        at = match next {
            true => d.next_sibling(at)?,
            false => d.previous_sibling(at)?,
        };
        if d.kind(at) == Some(NodeKind::Element) {
            return Some(at);
        }
    }
}

pub(crate) fn append_child<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let node = arg_node(ctx, &args.get(0))?;
    if let Some(parent) = this_node(this)? {
        insert(ctx, &s, parent, node, None)?;
    }
    Ok(args.get(0))
}

pub(crate) fn insert_before<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let node = arg_node(ctx, &args.get(0))?;
    let r = args.get(1);
    let before = match r.is_null() || r.is_undefined() {
        true => None,
        false => Some(arg_node(ctx, &r)?),
    };
    if let Some(parent) = this_node(this)? {
        insert(ctx, &s, parent, node, before)?;
    }
    Ok(args.get(0))
}

/// Fails unless `child` is a child of `parent`.
fn child_of(ctx: &Ctx, s: &Shared, parent: NodeHandle, child: NodeHandle) -> Result<()> {
    match cx(ctx, s, |cx| cx.dom.parent(child) == Some(parent))? {
        true => Ok(()),
        false => Err(dom_error(ctx, DomError::NotFound)),
    }
}

pub(crate) fn remove_child<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let child = arg_node(ctx, &args.get(0))?;
    if let Some(parent) = this_node(this)? {
        child_of(ctx, &s, parent, child)?;
        detach(ctx, &s, child)?;
    }
    Ok(args.get(0))
}

pub(crate) fn replace_child<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let new = arg_node(ctx, &args.get(0))?;
    let old = arg_node(ctx, &args.get(1))?;
    if let Some(parent) = this_node(this)? {
        child_of(ctx, &s, parent, old)?;
        if new != old {
            insert(ctx, &s, parent, new, Some(old))?;
            detach(ctx, &s, old)?;
        }
    }
    Ok(args.get(1))
}

pub(crate) fn clone_node<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let deep = table::truthy(&args.get(0));
    let Some(n) = this_node(this)? else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let new = mutate(ctx, &s, &mut |d| d.clone_node(n, deep).map(Some))?;
    let v = created(ctx, &s, new)?;
    wc::cloned(ctx, &s, n, new, false)?;
    Ok(v)
}

/// A node JS made: noted for the sweep, and its wrapper.
pub(crate) fn created<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    node: Option<NodeHandle>,
) -> Result<Value<'js>> {
    if let Some(n) = node {
        note_root(s, n);
    }
    bind::wrap(ctx, s, node)
}

pub(crate) fn root_node<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    #[cfg(feature = "js-shadow-shim")]
    if let Some(r) = super::shadow::root_node(ctx, this, _args)? {
        return Ok(r);
    }
    let root = bind::on_node(ctx, this, |d, n| node::local_root(d, n))?;
    bind::wrap_node(ctx, root)
}

pub(crate) fn is_same_node<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Ok(Value::new_bool(ctx.clone(), *this == args.get(0)))
}

pub(crate) fn contains<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let other = Wrapper::from_value(&args.get(0))
        .ok()
        .and_then(|w| w.borrow().node);
    let yes = match (this_node(this)?, other) {
        (Some(n), Some(mut o)) => bind::dom(ctx, |cx| {
            loop {
                if o == n {
                    break true;
                }
                match cx.dom.parent(o) {
                    Some(p) => o = p,
                    None => break false,
                }
            }
        })?,
        _ => false,
    };
    Ok(Value::new_bool(ctx.clone(), yes))
}

pub(crate) fn append<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    if let Some(parent) = this_node(this)? {
        for n in nodes_of(ctx, &s, args)? {
            insert(ctx, &s, parent, n, None)?;
        }
    }
    undefined(ctx)
}

pub(crate) fn prepend<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    if let Some(parent) = this_node(this)? {
        let first = cx(ctx, &s, |cx| cx.dom.first_child(parent))?;
        for n in nodes_of(ctx, &s, args)? {
            insert(ctx, &s, parent, n, first.filter(|&f| f != n))?;
        }
    }
    undefined(ctx)
}

pub(crate) fn replace_children<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    if let Some(parent) = this_node(this)? {
        let nodes = nodes_of(ctx, &s, args)?;
        let kids = cx(ctx, &s, |cx| cx.dom.children(parent))?;
        for k in kids {
            detach(ctx, &s, k)?;
        }
        for n in nodes {
            insert(ctx, &s, parent, n, None)?;
        }
    }
    undefined(ctx)
}

pub(crate) fn remove<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    if let Some(n) = this_node(this)? {
        detach(ctx, &s, n)?;
    }
    undefined(ctx)
}

/// `before` and `after`: the nodes go before `this`, or before its next sibling that is not
/// one of them.
fn beside<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
    after: bool,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(n) = this_node(this)? else {
        return undefined(ctx);
    };
    let nodes = nodes_of(ctx, &s, args)?;
    let (parent, next) = cx(ctx, &s, |cx| (cx.dom.parent(n), cx.dom.next_sibling(n)))?;
    let Some(parent) = parent else {
        return undefined(ctx);
    };
    let before = match after {
        true => cx(ctx, &s, |cx| {
            let mut at = next;
            while let Some(x) = at.filter(|x| nodes.contains(x)) {
                at = cx.dom.next_sibling(x);
            }
            at
        })?,
        false => Some(n),
    };
    for &m in &nodes {
        if m != n {
            insert(ctx, &s, parent, m, before)?;
        }
    }
    undefined(ctx)
}

pub(crate) fn before<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    beside(ctx, this, args, false)
}

pub(crate) fn after<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    beside(ctx, this, args, true)
}

/// `replaceWith(...nodes)`: the nodes go where `this` was, `this` too if it is one of them;
/// otherwise it leaves.
pub(crate) fn replace_with<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(n) = this_node(this)? else {
        return undefined(ctx);
    };
    // The nodes first: converting them runs page JS (`toString`), which may move `this`.
    let nodes = nodes_of(ctx, &s, args)?;
    let Some(parent) = cx(ctx, &s, |cx| cx.dom.parent(n))? else {
        return undefined(ctx);
    };
    // Checked before `this` leaves: an insert that fails afterwards would lose it.
    let cycle = cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        let mut at = Some(parent);
        while let Some(a) = at {
            if nodes.contains(&a) {
                return true;
            }
            at = d.parent(a);
        }
        false
    })?;
    if cycle {
        return Err(dom_error(ctx, DomError::Hierarchy));
    }
    // The first sibling after `this` that is not moving.
    let before = cx(ctx, &s, |cx| {
        let mut at = cx.dom.next_sibling(n);
        while let Some(x) = at.filter(|x| nodes.contains(x)) {
            at = cx.dom.next_sibling(x);
        }
        at
    })?;
    if !nodes.contains(&n) {
        detach(ctx, &s, n)?;
    }
    for &m in &nodes {
        insert(ctx, &s, parent, m, before)?;
    }
    undefined(ctx)
}

/// `dialog.show()` and `showModal()`: the `open` attribute. No top layer, no modality.
pub(crate) fn dialog_show<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    if let Some(n) = this_node(this)? {
        mutate(ctx, &s, &mut |d| d.set_attr(n, "open", "").map(|_| None))?;
    }
    undefined(ctx)
}

/// `dialog.close()`: removes `open` and fires `close` if it was open.
pub(crate) fn dialog_close<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let Some(n) = this_node(this)? else {
        return undefined(ctx);
    };
    if cx(ctx, &s, |cx| cx.dom.attr(n, "open"))?.is_none() {
        return undefined(ctx);
    }
    mutate(ctx, &s, &mut |d| {
        d.remove_attr(n, "open");
        Ok(None)
    })?;
    super::events::fire(ctx, &s, "close", &[n], false)?;
    undefined(ctx)
}

/// `compareDocumentPosition(other)`: the `Node.DOCUMENT_POSITION_*` bits of `other` relative
/// to `this`. Nodes in different trees are disconnected, ordered by handle.
pub(crate) fn compare_document_position<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let (Some(a), b) = (this_node(this)?, arg_node(ctx, &args.get(0))?) else {
        return Err(Exception::throw_type(ctx, "not a node"));
    };
    let bits = cx(ctx, &s, |cx| position(&*cx.dom, a, b))?;
    Ok(Value::new_int(ctx.clone(), bits))
}

fn position(d: &dyn Dom, a: NodeHandle, b: NodeHandle) -> i32 {
    const PRECEDING: i32 = 2;
    const FOLLOWING: i32 = 4;
    if a == b {
        return 0;
    }
    // Root first.
    let chain = |mut n: NodeHandle| {
        let mut out = vec![n];
        while let Some(p) = d.parent(n) {
            out.push(p);
            n = p;
        }
        out.reverse();
        out
    };
    let (ca, cb) = (chain(a), chain(b));
    if ca[0] != cb[0] {
        let order = if a.idx < b.idx { FOLLOWING } else { PRECEDING };
        return 1 | 32 | order;
    }
    let common = ca.iter().zip(&cb).take_while(|(x, y)| x == y).count();
    if common == ca.len() {
        return 16 | FOLLOWING; // b is inside a
    }
    if common == cb.len() {
        return 8 | PRECEDING; // a is inside b
    }
    // The children of the common ancestor on each path: is b's after a's?
    let (xa, xb) = (ca[common], cb[common]);
    let mut n = d.next_sibling(xa);
    while let Some(x) = n {
        if x == xb {
            return FOLLOWING;
        }
        n = d.next_sibling(x);
    }
    PRECEDING
}

/// `textContent` and `innerText` setters.
pub(crate) fn set_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = shared(ctx)?;
    let text = match v.is_null() {
        true => String::new(),
        false => to_string(v)?,
    };
    let Some(n) = this_node(this)? else {
        return Ok(());
    };
    replace_kids(ctx, &s, n, &mut |d| d.set_text(n, &text).map(|_| None))
}

// ---- Element ----

pub(crate) fn set_inner_html<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = shared(ctx)?;
    let html = to_string(v)?;
    let Some(n) = this_node(this)? else {
        return Ok(());
    };
    // A template's markup goes to its content: parsed in the template's context (so table
    // rows stay), then moved there.
    let content = cx(ctx, &s, |cx| match cx.dom.tag(n).as_deref() {
        Some("template") => cx.dom.template_content(n),
        _ => None,
    })?;
    if let Some(c) = content {
        // The parse comes first: a write it refuses leaves the old content.
        // The template itself changes nothing an observer sees: its content is detached.
        return replace_kids(ctx, &s, c, &mut |d| {
            super::mutation::unrecorded(d, |d| {
                d.set_inner_html(n, &html)?;
                for k in d.children(c) {
                    d.detach(k);
                }
                for k in d.children(n) {
                    d.insert_before(c, k, None)?;
                }
                Ok(None)
            })
        });
    }
    replace_kids(ctx, &s, n, &mut |d| {
        d.set_inner_html(n, &html).map(|_| None)
    })
}

/// `innerHTML`: a template's is its content's.
pub(crate) fn inner_html<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let html = bind::on_node_mut(ctx, this, |d, n| {
        let content = match d.tag(n).as_deref() {
            Some("template") => d.template_content(n),
            _ => None,
        };
        d.inner_html(content.unwrap_or(n))
    })?;
    string(ctx, &html.unwrap_or_default())
}

pub(crate) fn set_outer_html<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = shared(ctx)?;
    let html = to_string(v)?;
    let Some(n) = this_node(this)? else {
        return Ok(());
    };
    let Some(parent) = cx(ctx, &s, |cx| cx.dom.parent(n))? else {
        return Ok(());
    };
    let frag = parse(ctx, &s, &html)?;
    insert(ctx, &s, parent, frag, Some(n))?;
    detach(ctx, &s, n)?;
    cx(ctx, &s, |cx| cx.dom.release(frag))?;
    Ok(())
}

/// `html` parsed into a new fragment.
fn parse(ctx: &Ctx, s: &Shared, html: &str) -> Result<NodeHandle> {
    let f = mutate(ctx, s, &mut |d| d.parse_fragment(html).map(Some))?;
    let f = f.ok_or_else(|| Exception::throw_internal(ctx, "no fragment"))?;
    note_root(s, f);
    Ok(f)
}

pub(crate) fn insert_adjacent_html<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let pos = args.string(0)?.to_ascii_lowercase();
    let html = args.string(1)?;
    let Some(n) = this_node(this)? else {
        return undefined(ctx);
    };
    let (parent, first, next) = cx(ctx, &s, |cx| {
        let d = &*cx.dom;
        (d.parent(n), d.first_child(n), d.next_sibling(n))
    })?;
    let (into, before) = match pos.as_str() {
        "beforebegin" => (parent, Some(n)),
        "afterbegin" => (Some(n), first),
        "beforeend" => (Some(n), None),
        "afterend" => (parent, next),
        _ => return Err(Exception::throw_dom(ctx, "SyntaxError", "invalid position")),
    };
    let Some(into) = into else {
        return undefined(ctx);
    };
    let frag = parse(ctx, &s, &html)?;
    insert(ctx, &s, into, frag, before)?;
    cx(ctx, &s, |cx| cx.dom.release(frag))?;
    undefined(ctx)
}

pub(crate) fn set_attribute<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let name = args.string(0)?;
    let value = args.string(1)?;
    if let Some(n) = this_node(this)? {
        let name = cx(ctx, &s, |cx| super::document::attr_key(&*cx.dom, n, &name))?;
        let w = wc::watch(ctx, &s, Some(n), &name)?;
        mutate(ctx, &s, &mut |d| d.set_attr(n, &name, &value).map(|_| None))?;
        wc::changed(ctx, &s, w)?;
    }
    undefined(ctx)
}

pub(crate) fn remove_attribute<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let name =
        bind::on_node(ctx, this, |d, n| super::document::attr_key(d, n, &name))?.unwrap_or(name);
    remove_watched(ctx, this, &name)?;
    undefined(ctx)
}

/// Removes attribute `name` (as stored) of the element `this`, with its custom-element reaction.
fn remove_watched(ctx: &Ctx, this: &Value, name: &str) -> Result<()> {
    let w = wc::watch_this(ctx, this, name)?;
    bind::on_node_mut(ctx, this, |d, n| d.remove_attr(n, name))?;
    wc::changed_this(ctx, w)
}

/// `removeAttributeNode(attr)`: removes the attribute `attr` stands for, by its qualified name
/// (`xlink:href` is not `href`). Not an `Attr` of ours is a `TypeError`; one of another element,
/// or one already gone, `NotFoundError`.
pub(crate) fn remove_attribute_node<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let attr = args.get(0);
    let Some((owner, name)) = views::attr_target(&attr) else {
        return Err(Exception::throw_type(
            ctx,
            "parameter 1 is not of type 'Attr'",
        ));
    };
    let mine = bind::node_of(this)? == Some(owner);
    let has = mine && bind::on_node(ctx, this, |d, n| d.attr(n, &name).is_some())? == Some(true);
    if !has {
        return Err(Exception::throw_dom(
            ctx,
            "NotFoundError",
            "the attribute is not on this element",
        ));
    }
    remove_watched(ctx, this, &name)?;
    Ok(attr)
}

// ---- Document ----

pub(crate) fn title(d: &dyn Dom, _n: NodeHandle) -> String {
    let t = d.query_selector(d.document(), "title").ok().flatten();
    let text = t.map(|t| d.text(t)).unwrap_or_default();
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn set_title<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = shared(ctx)?;
    let text = to_string(v)?;
    let t = cx(ctx, &s, |cx| {
        cx.dom
            .query_selector(cx.dom.document(), "title")
            .ok()
            .flatten()
    })?;
    match t {
        Some(t) => replace_kids(ctx, &s, t, &mut |d| d.set_text(t, &text).map(|_| None)),
        None => Ok(()),
    }
}

pub(crate) fn ready_state<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let state = match s.dom.borrow().ready.get() {
        0 => "loading",
        1 => "interactive",
        _ => "complete",
    };
    string(ctx, state)
}

pub(crate) fn create_element<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let tag = args.string(0)?.to_ascii_lowercase();
    // A made document has no custom element registry.
    let made = Wrapper::from_value(this)
        .map(|w| node::is_made_document(ctx, &s, &w))
        .unwrap_or(Ok(false))?;
    if !made && let Some(v) = wc::construct(ctx, &s, &tag)? {
        return Ok(v);
    }
    let n = mutate(ctx, &s, &mut |d| d.create_element(&tag).map(Some))?;
    created(ctx, &s, n)
}

pub(crate) fn create_text<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let text = args.string(0)?;
    let n = mutate(ctx, &s, &mut |d| d.create_text(&text).map(Some))?;
    created(ctx, &s, n)
}

pub(crate) fn create_comment<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let text = args.string(0)?;
    let n = mutate(ctx, &s, &mut |d| d.create_comment(&text).map(Some))?;
    created(ctx, &s, n)
}

pub(crate) fn create_fragment<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let n = mutate(ctx, &s, &mut |d| d.create_fragment().map(Some))?;
    created(ctx, &s, n)
}

/// The data argument of `new Text(data)` and `new Comment(data)`: empty when left out.
fn data_arg(args: &Argv) -> Result<String> {
    match args.get(0) {
        v if v.is_undefined() => Ok(String::new()),
        v => to_string(v),
    }
}

/// `new Text(data)`: as `document.createTextNode(data)`.
pub(crate) fn new_text<'js>(
    ctx: &Ctx<'js>,
    _target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let text = data_arg(args)?;
    let n = mutate(ctx, &s, &mut |d| d.create_text(&text).map(Some))?;
    created(ctx, &s, n)
}

/// `new Comment(data)`: as `document.createComment(data)`.
pub(crate) fn new_comment<'js>(
    ctx: &Ctx<'js>,
    _target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let text = data_arg(args)?;
    let n = mutate(ctx, &s, &mut |d| d.create_comment(&text).map(Some))?;
    created(ctx, &s, n)
}

/// `new DocumentFragment()`.
pub(crate) fn new_fragment<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    create_fragment(ctx, target, args)
}

/// `new DOMParser()`.
pub(crate) fn new_parser<'js>(
    ctx: &Ctx<'js>,
    _target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let o = Object::new(ctx.clone())?;
    o.set_prototype(Some(&node::proto(ctx, &s, If::DOMParser)?))?;
    Ok(o.into_value())
}

/// `DOMParser.parseFromString(markup, "text/html")`: a made document (`document::make_document`)
/// with the markup parsed as a whole document. Other types (XML, SVG) are parsed as HTML, with
/// a warning the first time.
pub(crate) fn parse_from_string<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let html = args.string(0)?;
    // The host has no XML parser: other types are parsed as HTML.
    if args.string(1).ok().as_deref() != Some("text/html") {
        super::stubs::log_once(&s, "DOMParser types other than text/html (parsed as HTML)");
    }
    super::document::make_document(ctx, &s, None, Some(&html))
}

// ---- form controls and tag-specific members ----

pub(crate) fn control_type(d: &dyn Dom, n: NodeHandle) -> String {
    if let Some(t) = d.attr(n, "type").filter(|t| !t.is_empty()) {
        return t.to_ascii_lowercase();
    }
    match d.tag(n).as_deref() {
        Some("button") => "submit",
        Some("select") => "select-one",
        Some("textarea") => "textarea",
        Some("input") => "text",
        _ => "",
    }
    .into()
}

pub(crate) fn form_of(d: &dyn Dom, n: NodeHandle) -> Option<NodeHandle> {
    if let Some(id) = d.attr(n, "form") {
        return d
            .element_by_id(&id)
            .filter(|&f| d.tag(f).as_deref() == Some("form"));
    }
    d.closest(n, "form").ok().flatten()
}

pub(crate) fn form_elements<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let nodes = bind::on_node(ctx, this, |d, n| {
        let all = d
            .query_selector_all(n, "input,select,textarea,button,fieldset,output,object")
            .unwrap_or_default();
        let named: Vec<Option<String>> = all
            .iter()
            .map(|&e| d.attr(e, "name").or_else(|| d.attr(e, "id")))
            .collect();
        (all, named)
    })?;
    let Some((all, named)) = nodes else {
        return bind::wrap_list(ctx, Vec::new());
    };
    let list = bind::wrap_list(ctx, all.clone())?;
    if let Some(a) = list.as_object() {
        for (n, name) in all.into_iter().zip(named) {
            if let Some(name) = name.filter(|k| !k.is_empty() && k.parse::<u32>().is_err())
                && !a.contains_key(name.as_str())?
            {
                table::put(a, name.as_str(), bind::wrap(ctx, &s, Some(n))?)?;
            }
        }
    }
    Ok(list)
}

/// A template's content. Its wrapper keeps the template's wrapper (JS data, traced): the core
/// frees the content with its template, so the sweep must not free a template whose content
/// JS still reaches.
pub(crate) fn template_content<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let content = bind::on_node_mut(ctx, this, |d, n| d.template_content(n))?.flatten();
    let Some(w) = content
        .map(|c| node::wrap(ctx, &s, c))
        .transpose()?
        .flatten()
    else {
        return Ok(Value::new_null(ctx.clone()));
    };
    table::put(&super::events::data(ctx, &w)?, "tpl", this.clone())?;
    Ok(w.into_value())
}

pub(crate) fn table_rows(d: &dyn Dom, n: NodeHandle) -> Vec<NodeHandle> {
    let mut rows = Vec::new();
    for c in d.children(n) {
        match d.tag(c).as_deref() {
            Some("tr") => rows.push(c),
            Some("thead" | "tbody" | "tfoot") => rows.extend(
                d.children(c)
                    .into_iter()
                    .filter(|&r| d.tag(r).as_deref() == Some("tr")),
            ),
            _ => {}
        }
    }
    rows
}

/// `NodeList.prototype.length`, on the arrays the host returns for node lists.
pub(crate) fn list_length<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    match this.as_array() {
        Some(a) => Ok(Value::new_int(ctx.clone(), a.len() as i32)),
        None => Err(Exception::throw_type(ctx, "Illegal invocation")),
    }
}

/// `NodeList.prototype.item(i)`: the node, or `null` out of range.
pub(crate) fn list_item<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let Some(a) = this.as_array() else {
        return Err(Exception::throw_type(ctx, "Illegal invocation"));
    };
    let i = args.unsigned_long(0)?.unwrap_or(0) as usize;
    if i < a.len() {
        return table::item(a, i);
    }
    Ok(Value::new_null(ctx.clone()))
}

/// `el.getAttributeNS(ns, name)`: the attribute by its local name, with the prefix the
/// namespace has in markup (`xlink:href`); the DOM keeps attributes by their qualified name.
pub(crate) fn get_attribute_ns<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let ns = args.get(0);
    let ns = if ns.is_null() || ns.is_undefined() {
        String::new()
    } else {
        table::to_string(ns)?
    };
    // Matched exactly: the name is not lowercased, unlike getAttribute's on HTML elements.
    let local = args.string(1)?;
    // No namespace: the plain name. A namespace the facade keeps no attributes in: none.
    let prefix = match views::FOREIGN.iter().find(|(_, u)| *u == ns) {
        Some((p, _)) => format!("{p}:"),
        None if ns.is_empty() => String::new(),
        None => return Ok(Value::new_null(ctx.clone())),
    };
    // A qualified name is not a local name.
    if local.contains(':') {
        return Ok(Value::new_null(ctx.clone()));
    }
    let v = bind::on_node(ctx, this, |d, n| d.attr(n, &format!("{prefix}{local}")))?.flatten();
    match v {
        Some(v) => table::string(ctx, &v),
        None => Ok(Value::new_null(ctx.clone())),
    }
}
