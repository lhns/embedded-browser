//! `style`, `dataset` and `classList`: small live views over an element's attributes, one per
//! element, made on first use (docs/js/j2-design.md section 3).
//!
//! They are one exotic class: any property name reaches [`View`]'s `get`/`set`, which is what
//! `style.opacity = '0.5'` and `dataset.entity` need. QuickJS ends a lookup at an exotic
//! object, so the views' methods come from a methods object (`bind::Keep`), not a prototype.
//!
//! The same file holds `el.attributes` (a `NamedNodeMap` view), the `Attr` objects and
//! `getComputedStyle`.

use std::cell::{Cell, RefCell};

use embedded_browser::{Dom, DomError, HostCx, JsMeter, NodeHandle, NodeKind, Pseudo, StyleCache};
use rquickjs::atom::Atom;
use rquickjs::class::{ClassKind, JsCell, JsClass, Readable, Trace, Tracer};
use rquickjs::{Class, Constructor, Ctx, Exception, Result, Value};

use super::bind::{self, Keep, shared, undefined};
use super::dom_api::mutate;
use super::events::data;
use super::node::Wrapper;
use super::table::{self, Argv, string, to_string, truthy};
use super::wc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Style,
    Dataset,
    ClassList,
    /// `el.attributes`: a live `NamedNodeMap`.
    Attributes,
    /// `getComputedStyle(el, pseudo)`: read-only, computed on each read.
    Computed,
}

/// What one `getComputedStyle` object costs outside the JS heap (the class cell): counted on
/// the meter while it lives, as there is one per call.
const COMPUTED_BYTES: usize = std::mem::size_of::<View>() + 16;

/// A view of an element's inline style, `data-*` attributes or classes.
pub(crate) struct View<'js> {
    /// Keeps the element's wrapper (and so its tree) alive while the view is.
    el: Wrapper<'js>,
    node: NodeHandle,
    kind: Kind,
    /// `Computed`: the pseudo-element read, and whether the argument named one that is not
    /// modelled (an empty declaration).
    pseudo: Option<Pseudo>,
    empty: bool,
    /// `Computed`: the meter the view's bytes were counted on.
    meter: Option<JsMeter>,
    /// `Computed`: the cascade and names kept for this object, and the bytes of them counted on the
    /// meter (`StyleCache::bytes`).
    cache: RefCell<StyleCache>,
    charged: Cell<usize>,
}

impl Drop for View<'_> {
    fn drop(&mut self) {
        if let Some(m) = &self.meter {
            m.sub(COMPUTED_BYTES);
            m.sub(self.charged.get());
        }
    }
}

// SAFETY: the only lifetime is 'js, and it is replaced as a whole.
unsafe impl<'js> rquickjs::JsLifetime<'js> for View<'js> {
    type Changed<'to> = View<'to>;
}

impl<'js> Trace<'js> for View<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.el.trace(tracer);
    }
}

impl<'js> JsClass<'js> for View<'js> {
    const NAME: &'static str = "View";
    const KIND: ClassKind = ClassKind::Exotic;
    type Mutable = Readable;

    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }

    fn exotic_get_property(
        this: &JsCell<'js, Self>,
        ctx: &Ctx<'js>,
        atom: Atom<'js>,
        _receiver: Value<'js>,
    ) -> Result<Value<'js>> {
        let (node, kind) = facts(this);
        if kind == Kind::Computed {
            return computed_get(ctx, this, &atom);
        }
        get(ctx, node, kind, &atom)
    }

    fn exotic_set_property(
        this: &JsCell<'js, Self>,
        ctx: &Ctx<'js>,
        atom: Atom<'js>,
        _receiver: Value<'js>,
        value: Value<'js>,
    ) -> Result<bool> {
        // rquickjs 0.14 takes ownership of `value`, which QuickJS frees again after the call
        // (`JS_SetPropertyInternal2`): one more reference balances that double free. (Not
        // `forget(value.clone())`, which would also keep a reference to the context.)
        // SAFETY: a live value of this context.
        unsafe { rquickjs::qjs::JS_DupValue(ctx.as_raw().as_ptr(), value.as_raw()) };
        let (node, kind) = facts(this);
        if kind == Kind::Computed {
            return Err(read_only(ctx));
        }
        // `length` and the indexes are read-only: false throws in strict code.
        if kind == Kind::Attributes
            && name_of(&atom)?.is_some_and(|n| n == "length" || array_index(&n).is_some())
        {
            return Ok(false);
        }
        reacting(ctx, || set(ctx, node, kind, &atom, value).map(|()| true))
    }

    /// `delete dataset.x` removes `data-x`; `delete style.x` clears the property.
    fn exotic_delete_property(
        this: &JsCell<'js, Self>,
        ctx: &Ctx<'js>,
        atom: Atom<'js>,
    ) -> Result<bool> {
        let (node, kind) = facts(this);
        let Some(name) = name_of(&atom)? else {
            return Ok(true);
        };
        reacting(ctx, || {
            match kind {
                Kind::Computed => return Err(read_only(ctx)),
                Kind::Dataset => {
                    let s = shared(ctx)?;
                    let attr = data_name(&name);
                    let w = wc::watch(ctx, &s, Some(node), &attr)?;
                    bind::dom(ctx, |cx| cx.dom.remove_attr(node, &attr))?;
                    wc::changed(ctx, &s, w)?;
                }
                Kind::Style => style_write(ctx, node, &mut |d| {
                    d.remove_style_property(node, &css_name(&name));
                    Ok(())
                })?,
                // A present item has no deleter: false, a TypeError in strict code.
                Kind::Attributes => {
                    if let Some(i) = array_index(&name)
                        && bind::dom(ctx, |cx| i < cx.dom.attr_count(node))?
                    {
                        return Ok(false);
                    }
                }
                Kind::ClassList => {}
            }
            Ok(true)
        })
    }

    /// `'x' in dataset`: whether `data-x` is there. Nothing is `in` the other views.
    fn exotic_has_property(
        this: &JsCell<'js, Self>,
        ctx: &Ctx<'js>,
        atom: Atom<'js>,
    ) -> Result<bool> {
        let (node, kind) = facts(this);
        if kind == Kind::Attributes {
            return attributes_has(ctx, node, &atom);
        }
        match (kind, name_of(&atom)?) {
            (Kind::Dataset, Some(name)) => {
                let attr = data_name(&name);
                bind::dom(ctx, |cx| cx.dom.attr(node, &attr).is_some())
            }
            (Kind::Computed, Some(name)) => {
                let v = this.borrow();
                // The members of the object and its methods too (`'item' in cs`).
                let own = ["length", "cssText", "parentRule"].contains(&name.as_str());
                let method = match bind::kept(ctx, &*shared(ctx)?, Keep::ComputedMethods)?
                    .and_then(|o| o.into_object())
                {
                    Some(o) => !table::prop(&o, name.as_str())?.is_undefined(),
                    None => false,
                };
                Ok(own || method || computed_has_own(ctx, &v, &name)?)
            }
            _ => Ok(false),
        }
    }
}

fn facts<'js>(this: &JsCell<'js, View<'js>>) -> (NodeHandle, Kind) {
    let v = this.borrow();
    (v.node, v.kind)
}

/// A string key; `None` for a symbol.
fn name_of(atom: &Atom) -> Result<Option<String>> {
    if atom.to_value()?.is_symbol() {
        return Ok(None);
    }
    atom.to_string().map(Some)
}

/// What writing to a computed style throws.
fn read_only(ctx: &Ctx) -> rquickjs::Error {
    Exception::throw_dom(
        ctx,
        "NoModificationAllowedError",
        "computed style is read-only",
    )
}

/// `backgroundColor` as `background-color`, `cssFloat` as `float`, `webkitX` as `-webkit-x`.
pub(crate) fn css_name(name: &str) -> String {
    if name == "cssFloat" {
        return "float".into();
    }
    let mut out = String::with_capacity(name.len() + 4);
    if ["webkit", "moz", "ms"].iter().any(|p| {
        name.starts_with(p) && name[p.len()..].starts_with(|c: char| c.is_ascii_uppercase())
    }) {
        out.push('-');
    }
    dashed(&mut out, name);
    out
}

/// Appends `name` with each capital as a dash and its lowercase (`fooBar` as `foo-bar`).
fn dashed(out: &mut String, name: &str) {
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
}

/// `dataset.fooBar` as `data-foo-bar`.
fn data_name(name: &str) -> String {
    let mut out = String::from("data-");
    dashed(&mut out, name);
    out
}

/// A canonical array index (the string of an integer below 2^32 - 1, no sign, no leading
/// zeros): the only names a `NamedNodeMap` serves as items.
fn array_index(name: &str) -> Option<usize> {
    let ok = !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_digit())
        && (name == "0" || !name.starts_with('0'));
    name.parse::<u32>()
        .ok()
        .filter(|&i| ok && i != u32::MAX)
        .map(|i| i as usize)
}

/// The kept object `k` (`Keep`), if it was made.
fn kept_object<'js>(ctx: &Ctx<'js>, k: Keep) -> Result<Option<rquickjs::Object<'js>>> {
    Ok(bind::kept(ctx, &*shared(ctx)?, k)?.and_then(|o| o.into_object()))
}

/// `attributes[name]`: the items, `length`, the methods (own to their object), then what
/// `Object.prototype` has.
fn attributes_get<'js>(ctx: &Ctx<'js>, node: NodeHandle, atom: &Atom<'js>) -> Result<Value<'js>> {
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

fn attributes_has<'js>(ctx: &Ctx<'js>, node: NodeHandle, atom: &Atom<'js>) -> Result<bool> {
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

fn get<'js>(ctx: &Ctx<'js>, node: NodeHandle, kind: Kind, atom: &Atom<'js>) -> Result<Value<'js>> {
    if kind == Kind::Attributes {
        return attributes_get(ctx, node, atom);
    }
    let Some(name) = name_of(atom)? else {
        return undefined(ctx);
    };
    let methods = match kind {
        Kind::Attributes | Kind::Dataset | Kind::Computed => None,
        Kind::ClassList => Some(Keep::ClassListMethods),
        Kind::Style => Some(Keep::StyleMethods),
    };
    if let Some(m) = methods
        && let Some(o) = bind::kept(ctx, &*shared(ctx)?, m)?.and_then(|o| o.into_object())
    {
        // By atom: a symbol reads as a string name here, and `Symbol.iterator` is a key of
        // the `NamedNodeMap` methods.
        let f: Value = o.get(atom.clone())?;
        if !f.is_undefined() {
            return Ok(f);
        }
    }
    match kind {
        Kind::Computed => undefined(ctx),
        Kind::Style => {
            let text = bind::dom(ctx, |cx| match name.as_str() {
                "cssText" => cx.dom.style_text(node),
                _ => cx
                    .dom
                    .style_property(node, &css_name(&name))
                    .unwrap_or_default(),
            })?;
            string(ctx, &text)
        }
        Kind::Dataset => {
            let attr = data_name(&name);
            match bind::dom(ctx, |cx| cx.dom.attr(node, &attr))? {
                Some(v) => string(ctx, &v),
                None => undefined(ctx),
            }
        }
        Kind::Attributes => undefined(ctx),
        Kind::ClassList => {
            let classes = classes(ctx, node)?;
            match name.as_str() {
                "length" => Ok(Value::new_int(ctx.clone(), classes.len() as i32)),
                "value" => string(ctx, &classes.join(" ")),
                _ => match name.parse::<usize>().ok().and_then(|i| classes.get(i)) {
                    Some(c) => string(ctx, c),
                    None => undefined(ctx),
                },
            }
        }
    }
}

fn set<'js>(
    ctx: &Ctx<'js>,
    node: NodeHandle,
    kind: Kind,
    atom: &Atom<'js>,
    value: Value<'js>,
) -> Result<()> {
    let Some(name) = name_of(atom)? else {
        return Ok(());
    };
    let s = shared(ctx)?;
    let v = table::nullish_string(value)?;
    match kind {
        Kind::Style if name == "cssText" => {
            // The attribute itself: the reaction sees it.
            let w = wc::watch(ctx, &s, Some(node), "style")?;
            mutate(ctx, &s, &mut |d| {
                d.set_attr(node, "style", &v).map(|_| None)
            })?;
            wc::changed(ctx, &s, w)?;
        }
        Kind::Style => {
            let css = css_name(&name);
            style_write(ctx, node, &mut |d| {
                match v.is_empty() {
                    true => d.remove_style_property(node, &css),
                    false => d.set_style_property(node, &css, &v, false),
                }
                Ok(())
            })?;
        }
        Kind::Dataset => {
            let attr = data_name(&name);
            let w = wc::watch(ctx, &s, Some(node), &attr)?;
            mutate(ctx, &s, &mut |d| d.set_attr(node, &attr, &v).map(|_| None))?;
            wc::changed(ctx, &s, w)?;
        }
        Kind::ClassList if name == "value" => {
            let w = wc::watch(ctx, &s, Some(node), "class")?;
            mutate(ctx, &s, &mut |d| {
                d.set_attr(node, "class", &v).map(|_| None)
            })?;
            wc::changed(ctx, &s, w)?;
        }
        Kind::ClassList | Kind::Attributes | Kind::Computed => {}
    }
    Ok(())
}

/// A change to the inline style through the property API, run through `mutate` like any attribute
/// write (the style setters cannot report a refused budget, so nothing is retried). The core
/// updates the `style` attribute with a change, so a custom element that observes `style` gets
/// its reaction, but only for a write that changed the declarations.
fn style_write(
    ctx: &Ctx,
    node: NodeHandle,
    f: &mut dyn FnMut(&mut dyn Dom) -> std::result::Result<(), DomError>,
) -> Result<()> {
    let s = shared(ctx)?;
    let w = wc::watch(ctx, &s, Some(node), "style")?;
    mutate(ctx, &s, &mut |d| f(d).map(|()| None))?;
    wc::changed_if_different(ctx, &s, w)
}

/// Runs a write of a view like a bound call: the reactions and the observers' records follow
/// it, as the trampolines do (the exotic hooks bypass them).
fn reacting<'js>(ctx: &Ctx<'js>, f: impl FnOnce() -> Result<bool>) -> Result<bool> {
    let mark = wc::mark();
    let r = f().map(|b| Value::new_bool(ctx.clone(), b));
    wc::reactions(ctx, mark, r).map(|v| v.as_bool().unwrap_or(false))
}

/// The view of `kind` for the element `this`, made on first use and kept on its wrapper.
fn view<'js>(ctx: &Ctx<'js>, this: &Value<'js>, kind: Kind) -> Result<Value<'js>> {
    let w = Wrapper::from_value(this)?;
    let Some(node) = w.borrow().node else {
        return undefined(ctx);
    };
    let key = match kind {
        Kind::Style => "st",
        Kind::Dataset => "ds",
        Kind::ClassList => "cl",
        Kind::Attributes => "at",
        Kind::Computed => unreachable!("computed styles are not kept on the element"),
    };
    let d = data(ctx, &w)?;
    let v = table::prop(&d, key)?;
    if !v.is_undefined() {
        return Ok(v);
    }
    let v = Class::instance(
        ctx.clone(),
        View {
            el: w.clone(),
            node,
            kind,
            pseudo: None,
            empty: false,
            meter: None,
            cache: RefCell::default(),
            charged: Cell::new(0),
        },
    )?
    .into_value();
    table::put(&d, key, v.clone())?;
    Ok(v)
}

pub(crate) fn style<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    view(ctx, this, Kind::Style)
}

/// `el.style = text` sets `cssText`.
pub(crate) fn set_style<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = shared(ctx)?;
    let text = to_string(v)?;
    if let Some(n) = bind::node_of(this)? {
        let w = wc::watch(ctx, &s, Some(n), "style")?;
        mutate(ctx, &s, &mut |d| {
            d.set_attr(n, "style", &text).map(|_| None)
        })?;
        wc::changed(ctx, &s, w)?;
    }
    Ok(())
}

pub(crate) fn dataset<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    view(ctx, this, Kind::Dataset)
}

pub(crate) fn class_list<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    view(ctx, this, Kind::ClassList)
}

pub(crate) fn attributes<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    view(ctx, this, Kind::Attributes)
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

fn attr_object<'js>(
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

/// The node of a view `this`.
fn view_node(this: &Value) -> Result<NodeHandle> {
    Ok(Class::<View>::from_value(this)?.borrow().node)
}

// ---- getComputedStyle ----

/// `getComputedStyle(el, pseudo)`: a new live read-only declaration of the element's resolved
/// values (`computed.rs` in the core), computed at each read. `pseudo` may be `::before` or
/// `::after` (one or two colons); any other gives an empty declaration.
pub(crate) fn computed_style<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let bad = || Exception::throw_type(ctx, "parameter 1 is not of type 'Element'");
    let el = Wrapper::from_value(&args.get(0)).map_err(|_| bad())?;
    let Some(node) = el.borrow().node else {
        return Err(bad());
    };
    if bind::dom(ctx, |cx| cx.dom.kind(node))? != Some(NodeKind::Element) {
        return Err(bad());
    }
    let p = args.get(1);
    let (pseudo, empty) = match p.is_null() || p.is_undefined() {
        true => (None, false),
        false => match to_string(p)?.to_ascii_lowercase().as_str() {
            "" => (None, false),
            ":before" | "::before" => (Some(Pseudo::Before), false),
            ":after" | "::after" => (Some(Pseudo::After), false),
            _ => (None, true),
        },
    };
    let s = shared(ctx)?;
    if !s.meter.fits(COMPUTED_BYTES) {
        return Err(rquickjs::Error::Allocation);
    }
    s.meter.add(COMPUTED_BYTES);
    let view = View {
        el,
        node,
        kind: Kind::Computed,
        pseudo,
        empty,
        meter: Some(s.meter.clone()),
        cache: RefCell::default(),
        charged: Cell::new(0),
    };
    Ok(Class::instance(ctx.clone(), view)?.into_value())
}

/// Runs `f` on the core with the view's cascade cache, then counts the cache's bytes on the
/// meter (or drops it for want of room) and releases them when it was emptied.
fn with_style<R>(
    ctx: &Ctx,
    v: &View,
    f: impl FnOnce(&mut HostCx, &mut StyleCache) -> R,
) -> Result<R> {
    let mut cache = v.cache.borrow_mut();
    let r = bind::dom(ctx, |cx| f(cx, &mut cache))?;
    if let Some(m) = &v.meter {
        let (want, had) = (cache.bytes(), v.charged.get());
        if want > had && !m.fits(want - had) {
            // No room for what the cache holds: drop it, the next read makes it again.
            cache.clear();
        }
        let now = cache.bytes();
        match now.cmp(&had) {
            std::cmp::Ordering::Greater => m.add(now - had),
            std::cmp::Ordering::Less => m.sub(had - now),
            std::cmp::Ordering::Equal => {}
        }
        v.charged.set(now);
    }
    Ok(r)
}

/// The resolved value of `name`: `None` when it is no property (no such member).
fn computed_lookup(ctx: &Ctx, v: &View, name: &str) -> Result<Option<String>> {
    if v.empty {
        let known = bind::dom(ctx, |cx| cx.dom.is_css_property(name))?;
        return Ok(known.then(String::new));
    }
    let (node, pseudo) = (v.node, v.pseudo);
    with_style(ctx, v, |cx, c| cx.dom.computed_value(node, pseudo, name, c))
}

/// A property name as `getComputedStyle`'s members spell it: a custom property exactly as
/// written, any other camelCase or dashed.
fn computed_css_name(name: &str) -> String {
    match name.starts_with("--") {
        true => name.to_owned(),
        false => css_name(name),
    }
}

/// Whether the declaration has the member itself (what `hasOwnProperty` says): an index below
/// `length`, a property, a custom property that has a value.
fn computed_has_own(ctx: &Ctx, v: &View, name: &str) -> Result<bool> {
    if let Ok(i) = name.parse::<usize>() {
        return Ok(!computed_item(ctx, v, i)?.is_undefined());
    }
    Ok(match computed_lookup(ctx, v, &computed_css_name(name))? {
        Some(value) => !name.starts_with("--") || !value.is_empty(),
        None => false,
    })
}

fn computed_get<'js>(
    ctx: &Ctx<'js>,
    this: &JsCell<'js, View<'js>>,
    atom: &Atom<'js>,
) -> Result<Value<'js>> {
    let v = this.borrow();
    // `name_of` cannot tell a symbol (rquickjs reads every atom as a string): a well-known
    // one reads as `Symbol.toPrimitive`, so only property-like names go on.
    let property = |n: &str| {
        n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    let Some(name) = name_of(atom)?.filter(|n| property(n)) else {
        return undefined(ctx);
    };
    // A name that is not a property falls through to the methods and `Object.prototype`
    // (`hasOwnProperty`, `toString`, `constructor`).
    if let Some(o) =
        bind::kept(ctx, &*shared(ctx)?, Keep::ComputedMethods)?.and_then(|o| o.into_object())
    {
        let f = table::prop(&o, name.as_str())?;
        if !f.is_undefined() {
            return Ok(f);
        }
    }
    match name.as_str() {
        "length" => {
            let n = match v.empty {
                true => 0,
                false => {
                    let (node, pseudo) = (v.node, v.pseudo);
                    with_style(ctx, &v, |cx, c| cx.dom.computed_count(node, pseudo, c))?
                }
            };
            Ok(Value::new_int(ctx.clone(), n as i32))
        }
        "cssText" => string(ctx, ""),
        "parentRule" => Ok(Value::new_null(ctx.clone())),
        _ => match name.parse::<usize>() {
            Ok(i) => computed_item(ctx, &v, i),
            Err(_) => match computed_lookup(ctx, &v, &computed_css_name(&name))? {
                Some(value) => string(ctx, &value),
                None => undefined(ctx),
            },
        },
    }
}

/// The `i`th name, or `undefined` past the end.
fn computed_item<'js>(ctx: &Ctx<'js>, v: &View, i: usize) -> Result<Value<'js>> {
    if v.empty {
        return undefined(ctx);
    }
    let (node, pseudo) = (v.node, v.pseudo);
    let name = with_style(ctx, v, |cx, c| cx.dom.computed_name(node, pseudo, i, c))?;
    match name {
        Some(n) => string(ctx, &n),
        None => undefined(ctx),
    }
}

pub(crate) fn computed_get_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let c = Class::<View>::from_value(this)?;
    let v = computed_lookup(ctx, &c.borrow(), &args.string(0)?)?;
    string(ctx, &v.unwrap_or_default())
}

pub(crate) fn computed_has_own_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let c = Class::<View>::from_value(this)?;
    let has = computed_has_own(ctx, &c.borrow(), &args.string(0)?)?;
    Ok(Value::new_bool(ctx.clone(), has))
}

pub(crate) fn computed_item_method<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let c = Class::<View>::from_value(this)?;
    let i = args.unsigned_long(0)?.unwrap_or(0) as usize;
    let v = computed_item(ctx, &c.borrow(), i)?;
    // Past the end the method gives `""` (an indexed read gives `undefined`).
    match v.is_undefined() {
        true => string(ctx, ""),
        false => Ok(v),
    }
}

pub(crate) fn computed_priority<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    string(ctx, "")
}

pub(crate) fn computed_write<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Err(read_only(ctx))
}

pub(crate) fn computed_to_string<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    string(ctx, "[object CSSStyleDeclaration]")
}

// ---- classList methods ----

fn classes(ctx: &Ctx, node: NodeHandle) -> Result<Vec<String>> {
    let v = bind::dom(ctx, |cx| cx.dom.attr(node, "class"))?;
    let mut out: Vec<String> = Vec::new();
    for c in v.as_deref().unwrap_or("").split_ascii_whitespace() {
        if !out.iter().any(|o| o == c) {
            out.push(c.to_owned());
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Remove,
    Toggle,
    Contains,
}

/// The classList methods' one body: the tokens, the class list, what changes, the result.
#[inline(never)]
fn class_op<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
    op: Op,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let count = match op {
        Op::Add | Op::Remove => args.len(),
        _ => 1,
    };
    let mut tokens = Vec::with_capacity(count);
    for i in 0..count {
        let t = args.string(i)?;
        if op != Op::Contains {
            if t.is_empty() {
                return Err(Exception::throw_dom(ctx, "SyntaxError", "empty token"));
            }
            if t.contains(|c: char| c.is_ascii_whitespace()) {
                return Err(Exception::throw_dom(
                    ctx,
                    "InvalidCharacterError",
                    "token with whitespace",
                ));
            }
        }
        tokens.push(t);
    }
    let mut cl = classes(ctx, n)?;
    let before = cl.len();
    let mut result = true;
    match op {
        Op::Contains => return Ok(Value::new_bool(ctx.clone(), cl.contains(&tokens[0]))),
        Op::Add => {
            for t in tokens {
                if !cl.contains(&t) {
                    cl.push(t);
                }
            }
        }
        Op::Remove => cl.retain(|c| !tokens.contains(c)),
        Op::Toggle => {
            let has = cl.contains(&tokens[0]);
            result = match args.len() > 1 && !args.get(1).is_undefined() {
                true => truthy(&args.get(1)),
                false => !has,
            };
            match (result, has) {
                (true, false) => cl.push(tokens.swap_remove(0)),
                (false, true) => cl.retain(|c| *c != tokens[0]),
                _ => {}
            }
        }
    }
    // DOM "update steps" (run by `add` and `remove` even when nothing changed, and by a
    // `toggle` that changed the set): nothing is written when the element has no `class`
    // attribute and the set is empty; otherwise the attribute becomes the serialised set.
    let rewrite = cl.len() != before
        || (matches!(op, Op::Add | Op::Remove)
            && bind::dom(ctx, |cx| cx.dom.attr(n, "class").is_some())?);
    if rewrite {
        let s = shared(ctx)?;
        let v = cl.join(" ");
        let w = wc::watch(ctx, &s, Some(n), "class")?;
        mutate(ctx, &s, &mut |d: &mut dyn Dom| {
            d.set_attr(n, "class", &v).map(|_| None)
        })?;
        wc::changed(ctx, &s, w)?;
    }
    match op {
        Op::Toggle => Ok(Value::new_bool(ctx.clone(), result)),
        _ => undefined(ctx),
    }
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

// ---- CSSStyleDeclaration methods ----

/// The longest property name and value `setProperty` takes; longer ones are ignored.
const MAX_STYLE_NAME: usize = 64;
const MAX_STYLE_VALUE: usize = 8 << 10;

/// A property name for `setProperty` and `removeProperty`: a custom property (`--x`) as given,
/// any other lowercased, so only identifier characters get through (no `;`, `{` or `:` to
/// start another declaration); `None` for anything else.
fn style_name(name: &str) -> Option<String> {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || name.len() > MAX_STYLE_NAME || !name.chars().all(ident) {
        return None;
    }
    match name.starts_with("--") {
        true => (name.len() > 2).then(|| name.to_owned()),
        false => Some(name.to_ascii_lowercase()),
    }
}

/// `style.setProperty(name, value)`: the CSS name as given (custom properties included); an
/// empty value removes it. The priority is `""` or `"important"` (any case); another is ignored.
pub(crate) fn style_set_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let node = view_node(this)?;
    let name = args.string(0)?;
    let v = table::nullish_string(args.get(1))?;
    let Some(name) = style_name(&name) else {
        return undefined(ctx);
    };
    if v.len() > MAX_STYLE_VALUE {
        return undefined(ctx);
    }
    let priority = table::nullish_string(args.get(2))?;
    let important = match priority.to_ascii_lowercase().as_str() {
        "" => false,
        "important" => true,
        _ => return undefined(ctx),
    };
    style_write(ctx, node, &mut |d| {
        match v.is_empty() {
            true => d.remove_style_property(node, &name),
            false => d.set_style_property(node, &name, &v, important),
        }
        Ok(())
    })?;
    undefined(ctx)
}

pub(crate) fn style_get_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let node = view_node(this)?;
    // A custom property is looked up as written: a declaration may name one that `setProperty`
    // would refuse (`style="--café:1"`), and reading it must still work.
    let raw = args.string(0)?;
    let name = match raw.starts_with("--") {
        true => raw,
        false => match style_name(&raw) {
            Some(n) => n,
            None => return string(ctx, ""),
        },
    };
    let v = bind::dom(ctx, |cx| {
        cx.dom.style_property(node, &name).unwrap_or_default()
    })?;
    string(ctx, &v)
}

/// `style.removeProperty(name)`: returns the old value.
pub(crate) fn style_remove_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let node = view_node(this)?;
    let Some(name) = style_name(&args.string(0)?) else {
        return string(ctx, "");
    };
    let mut old = String::new();
    style_write(ctx, node, &mut |d| {
        old = d.style_property(node, &name).unwrap_or_default();
        d.remove_style_property(node, &name);
        Ok(())
    })?;
    string(ctx, &old)
}

pub(crate) fn class_add<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    class_op(ctx, this, args, Op::Add)
}

pub(crate) fn class_remove<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    class_op(ctx, this, args, Op::Remove)
}

pub(crate) fn class_toggle<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    class_op(ctx, this, args, Op::Toggle)
}

pub(crate) fn class_contains<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    class_op(ctx, this, args, Op::Contains)
}
