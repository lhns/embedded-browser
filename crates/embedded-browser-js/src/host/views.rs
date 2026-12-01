//! `style`, `dataset` and `classList`: small live views over an element's attributes, one per
//! element, made on first use (docs/js/j2-design.md section 3).
//!
//! They are one exotic class: any property name reaches [`View`]'s `get`/`set`, which is what
//! `style.opacity = '0.5'` and `dataset.entity` need. QuickJS ends a lookup at an exotic
//! object, so the views' methods come from a methods object (`bind::Keep`), not a prototype.

use embedded_browser::{Dom, NodeHandle};
use rquickjs::atom::Atom;
use rquickjs::class::{ClassKind, JsCell, JsClass, Readable, Trace, Tracer};
use rquickjs::{Class, Constructor, Ctx, Exception, Result, Value};

use super::bind::{self, Keep, shared, undefined};
use super::dom_api::mutate;
use super::events::data;
use super::node::Wrapper;
use super::table::{Argv, string, to_string, truthy};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Style,
    Dataset,
    ClassList,
}

/// A view of an element's inline style, `data-*` attributes or classes.
pub(crate) struct View<'js> {
    /// Keeps the element's wrapper (and so its tree) alive while the view is.
    el: Wrapper<'js>,
    node: NodeHandle,
    kind: Kind,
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
        set(ctx, node, kind, &atom, value)?;
        Ok(true)
    }

    fn exotic_delete_property(
        this: &JsCell<'js, Self>,
        ctx: &Ctx<'js>,
        atom: Atom<'js>,
    ) -> Result<bool> {
        let (node, kind) = facts(this);
        if let Some(name) = name_of(&atom)? {
            match kind {
                Kind::Style => {
                    let css = css_name(&name);
                    bind::dom(ctx, |cx| cx.dom.remove_style_property(node, &css))?;
                }
                Kind::Dataset => {
                    let attr = data_name(&name);
                    bind::dom(ctx, |cx| cx.dom.remove_attr(node, &attr))?;
                }
                Kind::ClassList => {}
            }
        }
        Ok(true)
    }

    fn exotic_has_property(
        this: &JsCell<'js, Self>,
        ctx: &Ctx<'js>,
        atom: Atom<'js>,
    ) -> Result<bool> {
        let (node, kind) = facts(this);
        let Some(name) = name_of(&atom)? else {
            return Ok(false);
        };
        Ok(match kind {
            Kind::Dataset => {
                let attr = data_name(&name);
                bind::dom(ctx, |cx| cx.dom.attr(node, &attr).is_some())?
            }
            _ => !get(ctx, node, kind, &atom)?.is_undefined(),
        })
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

/// `backgroundColor` as `background-color`, `cssFloat` as `float`, `webkitX` as `-webkit-x`.
fn css_name(name: &str) -> String {
    if name == "cssFloat" {
        return "float".into();
    }
    let mut out = String::with_capacity(name.len() + 4);
    if ["webkit", "moz", "ms"].iter().any(|p| {
        name.starts_with(p) && name[p.len()..].starts_with(|c: char| c.is_ascii_uppercase())
    }) {
        out.push('-');
    }
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// `dataset.fooBar` as `data-foo-bar`.
fn data_name(name: &str) -> String {
    let mut out = String::from("data-");
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn get<'js>(ctx: &Ctx<'js>, node: NodeHandle, kind: Kind, atom: &Atom<'js>) -> Result<Value<'js>> {
    let Some(name) = name_of(atom)? else {
        return undefined(ctx);
    };
    let methods = match kind {
        Kind::Style => Some(Keep::StyleMethods),
        Kind::ClassList => Some(Keep::ClassListMethods),
        Kind::Dataset => None,
    };
    if let Some(m) = methods
        && let Some(o) = bind::kept(ctx, &*shared(ctx)?, m)?.and_then(|o| o.into_object())
    {
        let f: Value = o.get(name.as_str())?;
        if !f.is_undefined() {
            return Ok(f);
        }
    }
    match kind {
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
    let empty = value.is_null() || value.is_undefined();
    let v = match empty {
        true => String::new(),
        false => to_string(value)?,
    };
    match kind {
        Kind::Style if name == "cssText" => {
            mutate(ctx, &s, &mut |d| {
                d.set_attr(node, "style", &v).map(|_| None)
            })?;
        }
        Kind::Style => {
            let css = css_name(&name);
            bind::dom(ctx, |cx| match v.is_empty() {
                true => cx.dom.remove_style_property(node, &css),
                false => cx.dom.set_style_property(node, &css, &v),
            })?;
        }
        Kind::Dataset => {
            let attr = data_name(&name);
            mutate(ctx, &s, &mut |d| d.set_attr(node, &attr, &v).map(|_| None))?;
        }
        Kind::ClassList if name == "value" => {
            mutate(ctx, &s, &mut |d| {
                d.set_attr(node, "class", &v).map(|_| None)
            })?;
        }
        Kind::ClassList => {}
    }
    Ok(())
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
    };
    let d = data(ctx, &w)?;
    let v: Value = d.get(key)?;
    if !v.is_undefined() {
        return Ok(v);
    }
    let v = Class::instance(
        ctx.clone(),
        View {
            el: w.clone(),
            node,
            kind,
        },
    )?
    .into_value();
    d.set(key, v.clone())?;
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
        mutate(ctx, &s, &mut |d| {
            d.set_attr(n, "style", &text).map(|_| None)
        })?;
    }
    Ok(())
}

pub(crate) fn dataset<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    view(ctx, this, Kind::Dataset)
}

pub(crate) fn class_list<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    view(ctx, this, Kind::ClassList)
}

/// The node of a view `this`.
fn view_node(this: &Value) -> Result<NodeHandle> {
    Ok(Class::<View>::from_value(this)?.borrow().node)
}

// ---- style methods ----

pub(crate) fn set_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let name = args.string(0)?;
    let v = args.get(1);
    let v = match v.is_null() || v.is_undefined() {
        true => String::new(),
        false => to_string(v)?,
    };
    bind::dom(ctx, |cx| match v.is_empty() {
        true => cx.dom.remove_style_property(n, &name),
        false => cx.dom.set_style_property(n, &name, &v),
    })?;
    undefined(ctx)
}

pub(crate) fn get_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let name = args.string(0)?;
    let v = bind::dom(ctx, |cx| cx.dom.style_property(n, &name))?;
    string(ctx, v.as_deref().unwrap_or(""))
}

pub(crate) fn remove_property<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let name = args.string(0)?;
    let old = bind::dom(ctx, |cx| {
        let old = cx.dom.style_property(n, &name);
        cx.dom.remove_style_property(n, &name);
        old
    })?;
    string(ctx, old.as_deref().unwrap_or(""))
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

fn write_classes(ctx: &Ctx, node: NodeHandle, classes: &[String]) -> Result<()> {
    let s = shared(ctx)?;
    let v = classes.join(" ");
    mutate(ctx, &s, &mut |d: &mut dyn Dom| {
        d.set_attr(node, "class", &v).map(|_| None)
    })?;
    Ok(())
}

/// A class token argument: a SyntaxError when empty, InvalidCharacterError with whitespace.
fn token(ctx: &Ctx, args: &Argv, i: usize) -> Result<String> {
    let t = args.string(i)?;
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
    Ok(t)
}

pub(crate) fn class_add<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let mut cl = classes(ctx, n)?;
    for i in 0..args.len() {
        let t = token(ctx, args, i)?;
        if !cl.contains(&t) {
            cl.push(t);
        }
    }
    write_classes(ctx, n, &cl)?;
    undefined(ctx)
}

pub(crate) fn class_remove<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let mut cl = classes(ctx, n)?;
    for i in 0..args.len() {
        let t = token(ctx, args, i)?;
        cl.retain(|c| *c != t);
    }
    if bind::dom(ctx, |cx| cx.dom.attr(n, "class").is_some())? {
        write_classes(ctx, n, &cl)?;
    }
    undefined(ctx)
}

pub(crate) fn class_toggle<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let t = token(ctx, args, 0)?;
    let mut cl = classes(ctx, n)?;
    let has = cl.contains(&t);
    let want = match args.len() > 1 && !args.get(1).is_undefined() {
        true => truthy(&args.get(1)),
        false => !has,
    };
    if want != has {
        match want {
            true => cl.push(t),
            false => cl.retain(|c| *c != t),
        }
        write_classes(ctx, n, &cl)?;
    }
    Ok(Value::new_bool(ctx.clone(), want))
}

pub(crate) fn class_contains<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let t = args.string(0)?;
    Ok(Value::new_bool(ctx.clone(), classes(ctx, n)?.contains(&t)))
}

pub(crate) fn class_replace<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let (old, new) = (token(ctx, args, 0)?, token(ctx, args, 1)?);
    let mut cl = classes(ctx, n)?;
    let Some(i) = cl.iter().position(|c| *c == old) else {
        return Ok(Value::new_bool(ctx.clone(), false));
    };
    cl[i] = new.clone();
    let mut seen = Vec::new();
    cl.retain(|c| {
        let keep = !seen.contains(c);
        seen.push(c.clone());
        keep
    });
    write_classes(ctx, n, &cl)?;
    Ok(Value::new_bool(ctx.clone(), true))
}

pub(crate) fn class_item<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let n = view_node(this)?;
    let i = args.number(0)?.unwrap_or(0.0);
    let cl = classes(ctx, n)?;
    match (i >= 0.0).then(|| cl.get(i as usize)).flatten() {
        Some(c) => string(ctx, c),
        None => Ok(Value::new_null(ctx.clone())),
    }
}
