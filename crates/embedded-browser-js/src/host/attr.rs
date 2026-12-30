//! `el.attributes` (the `NamedNodeMap` view) and the `Attr` objects it and `getAttributeNode`
//! make. The view itself is a [`View`] of kind `Attributes`, in `views.rs`; this file holds its
//! reads and methods and the `Attr` class.

use std::cell::{Cell, RefCell};

use embedded_browser::{JsMeter, NodeHandle};
use rquickjs::atom::Atom;
use rquickjs::class::{JsClass, Readable, Trace, Tracer};
use rquickjs::{Class, Constructor, Ctx, Exception, Result, Value};

use super::bind::{self, Keep, shared, undefined};
use super::dom_api::mutate;
use super::node::Wrapper;
use super::table::{Argv, string, to_string};
use super::views::{array_index, kept_object, name_of, view_node};
use super::wc;

/// `attributes[name]`: the items, `length`, the methods (own to their object), then what
/// `Object.prototype` has.
pub(super) fn attributes_get<'js>(
    ctx: &Ctx<'js>,
    node: NodeHandle,
    atom: &Atom<'js>,
) -> Result<Value<'js>> {
    if let Some(name) = name_of(atom)? {
        if let Some(i) = array_index(&name) {
            return match bind::dom(ctx, |cx| cx.dom.attr_at(node, i))? {
                Some((n, v)) => attr_object(ctx, node, &n, &v),
                None => undefined(ctx),
            };
        }
        if name == "length" {
            let n = bind::dom(ctx, |cx| cx.dom.attr_count(node))?;
            return Ok(Value::new_int(ctx.clone(), n as i32));
        }
    }
    for k in [Keep::AttributesMethods, Keep::ObjectProto] {
        if let Some(o) = kept_object(ctx, k)? {
            let f: Value = o.get(atom.clone())?;
            if !f.is_undefined() {
                return Ok(f);
            }
        }
    }
    undefined(ctx)
}

pub(super) fn attributes_has<'js>(
    ctx: &Ctx<'js>,
    node: NodeHandle,
    atom: &Atom<'js>,
) -> Result<bool> {
    if let Some(name) = name_of(atom)? {
        if let Some(i) = array_index(&name) {
            return bind::dom(ctx, |cx| i < cx.dom.attr_count(node));
        }
        if name == "length" {
            return Ok(true);
        }
    }
    for k in [Keep::AttributesMethods, Keep::ObjectProto] {
        if let Some(o) = kept_object(ctx, k)?
            && o.contains_key(atom.clone())?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The namespaced attribute prefixes the facade keeps in qualified names, with their
/// namespaces (the same three `getAttributeNS` maps).
pub(crate) const FOREIGN: [(&str, &str); 3] = [
    ("xlink", "http://www.w3.org/1999/xlink"),
    ("xml", "http://www.w3.org/XML/1998/namespace"),
    ("xmlns", "http://www.w3.org/2000/xmlns/"),
];

/// A qualified attribute name as prefix, namespace and local name.
fn split_name(name: &str) -> (Option<&'static str>, Option<&'static str>, &str) {
    if let Some((p, local)) = name.split_once(':')
        && let Some((p, ns)) = FOREIGN.iter().find(|(f, _)| *f == p)
    {
        return (Some(p), Some(ns), local);
    }
    (None, None, name)
}

/// An `Attr`, new on each read: its element and qualified name are in this host slot, so a
/// copy or a forgery of its properties is not one. Its value is live while the attribute is on
/// the element, and the last one read or written after.
pub(crate) struct AttrNode<'js> {
    /// The element, kept alive while the `Attr` is.
    owner: Wrapper<'js>,
    node: NodeHandle,
    name: String,
    value: RefCell<String>,
    /// The bytes outside the JS heap (this cell and its strings), counted on `meter` while the
    /// `Attr` lives.
    meter: JsMeter,
    charged: Cell<usize>,
}

impl AttrNode<'_> {
    fn bytes(name: &str, value: &str) -> usize {
        std::mem::size_of::<AttrNode>() + name.len() + value.len()
    }

    /// Keeps `v` as the last value, its bytes counted (refused past the meter's room: the
    /// old value stays).
    fn keep_value(&self, v: &str) -> Result<()> {
        if *self.value.borrow() == v {
            return Ok(());
        }
        let (old, new) = (self.charged.get(), Self::bytes(&self.name, v));
        if new > old && !self.meter.fits(new - old) {
            return Err(rquickjs::Error::Allocation);
        }
        self.meter.add(new);
        self.meter.sub(old);
        self.charged.set(new);
        self.value.replace(v.to_owned());
        Ok(())
    }
}

impl Drop for AttrNode<'_> {
    fn drop(&mut self) {
        self.meter.sub(self.charged.get());
    }
}

// SAFETY: the only lifetime is 'js, and it is replaced as a whole.
unsafe impl<'js> rquickjs::JsLifetime<'js> for AttrNode<'js> {
    type Changed<'to> = AttrNode<'to>;
}

impl<'js> Trace<'js> for AttrNode<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.owner.trace(tracer);
    }
}

impl<'js> JsClass<'js> for AttrNode<'js> {
    const NAME: &'static str = "Attr";
    type Mutable = Readable;

    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

pub(super) fn attr_object<'js>(
    ctx: &Ctx<'js>,
    owner: NodeHandle,
    name: &str,
    value: &str,
) -> Result<Value<'js>> {
    let proto = kept_object(ctx, Keep::AttrProto)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no Attr prototype"))?;
    let meter = shared(ctx)?.meter.clone();
    let bytes = AttrNode::bytes(name, value);
    if !meter.fits(bytes) {
        return Err(rquickjs::Error::Allocation);
    }
    // The owner's wrapper first: if making it fails, nothing is charged yet (the charge is
    // returned by `Drop`, which only an `AttrNode` that exists runs).
    let owner_wrapper = Wrapper::from_value(&bind::wrap_node(ctx, Some(owner))?)?;
    meter.add(bytes);
    let attr = AttrNode {
        owner: owner_wrapper,
        node: owner,
        name: name.to_owned(),
        value: RefCell::new(value.to_owned()),
        meter,
        charged: Cell::new(bytes),
    };
    Ok(Class::instance_proto(attr, proto)?.into_value())
}

/// The owner and qualified name of an `Attr` this host made; `None` for anything else.
pub(crate) fn attr_target(v: &Value) -> Option<(NodeHandle, String)> {
    let a = Class::<AttrNode>::from_value(v).ok()?;
    let a = a.borrow();
    Some((a.node, a.name.clone()))
}

fn illegal(ctx: &Ctx) -> rquickjs::Error {
    Exception::throw_type(ctx, "Illegal invocation")
}

fn attr_of<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Class<'js, AttrNode<'js>>> {
    Class::<AttrNode>::from_value(this).map_err(|_| illegal(ctx))
}

fn optional<'js>(ctx: &Ctx<'js>, v: Option<&str>) -> Result<Value<'js>> {
    match v {
        Some(v) => string(ctx, v),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

pub(crate) fn attr_name<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, &attr_of(ctx, this)?.borrow().name)
}

pub(crate) fn attr_local_name<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, split_name(&attr_of(ctx, this)?.borrow().name).2)
}

pub(crate) fn attr_prefix<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    optional(ctx, split_name(&attr_of(ctx, this)?.borrow().name).0)
}

pub(crate) fn attr_namespace<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    optional(ctx, split_name(&attr_of(ctx, this)?.borrow().name).1)
}

pub(crate) fn attr_specified<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    attr_of(ctx, this)?;
    Ok(Value::new_bool(ctx.clone(), true))
}

pub(crate) fn attr_owner<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    Ok(attr_of(ctx, this)?.borrow().owner.clone().into_value())
}

/// `attr.value`: the attribute's value while it is on its element, else the last one read
/// or written.
pub(crate) fn attr_value<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let a = attr_of(ctx, this)?;
    let a = a.borrow();
    if let Some(v) = bind::dom(ctx, |cx| cx.dom.attr(a.node, &a.name))? {
        a.keep_value(&v)?;
        return string(ctx, &v);
    }
    string(ctx, &a.value.borrow())
}

/// `attr.value = v`: writes the attribute too while it is on its element.
pub(crate) fn set_attr_value<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let a = attr_of(ctx, this)?;
    let (owner, name) = {
        let a = a.borrow();
        (a.node, a.name.clone())
    };
    let text = to_string(v)?;
    a.borrow().keep_value(&text)?;
    if bind::dom(ctx, |cx| cx.dom.attr(owner, &name).is_some())? {
        let s = shared(ctx)?;
        let w = wc::watch(ctx, &s, Some(owner), &name)?;
        mutate(ctx, &s, &mut |d| {
            d.set_attr(owner, &name, &text).map(|_| None)
        })?;
        wc::changed(ctx, &s, w)?;
    }
    Ok(())
}

// ---- NamedNodeMap methods ----

pub(crate) fn attrs_item<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let node = view_node(this)?;
    // WebIDL: the index is required, an `unsigned long`.
    let Some(i) = args.unsigned_long(0)? else {
        return Err(Exception::throw_type(
            ctx,
            "1 argument required, but only 0 present",
        ));
    };
    match bind::dom(ctx, |cx| cx.dom.attr_at(node, i as usize))? {
        Some((n, v)) => attr_object(ctx, node, &n, &v),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

pub(crate) fn attrs_get_named_item<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let node = view_node(this)?;
    let name = args.string(0)?;
    let found = bind::dom(ctx, |cx| {
        let name = super::document::attr_key(&*cx.dom, node, &name);
        cx.dom.attr(node, &name).map(|v| (name, v))
    })?;
    match found {
        Some((name, v)) => attr_object(ctx, node, &name, &v),
        None => Ok(Value::new_null(ctx.clone())),
    }
}
