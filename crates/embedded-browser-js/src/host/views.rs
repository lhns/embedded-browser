//! `style`, `dataset` and `classList`: small live views over an element's attributes, one per
//! element, made on first use (docs/js/j2-design.md section 3).
//!
//! They are one exotic class: any property name reaches [`View`]'s `get`/`set`, which is what
//! `style.opacity = '0.5'` and `dataset.entity` need. QuickJS ends a lookup at an exotic
//! object, so the views' methods come from a methods object (`bind::Keep`), not a prototype.
//!
//! `el.attributes` (a `NamedNodeMap` view) and `getComputedStyle` are views of their own
//! kinds too: their reads and methods are in `attr.rs` and `computed.rs`.

use std::cell::{Cell, RefCell};

use embedded_browser::{Dom, DomError, JsMeter, NodeHandle, Pseudo, StyleCache};
use rquickjs::atom::Atom;
use rquickjs::class::{ClassKind, JsCell, JsClass, Readable, Trace, Tracer};
use rquickjs::{Class, Constructor, Ctx, Exception, Result, Value};

use super::attr::{attributes_get, attributes_has};
use super::bind::{self, Keep, shared, undefined};
use super::computed::{COMPUTED_BYTES, computed_get, computed_has_own};
use super::dom_api::mutate;
use super::events::data;
use super::node::Wrapper;
use super::table::{self, Argv, string, to_string, truthy};
use super::wc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Style,
    Dataset,
    ClassList,
    /// `el.attributes`: a live `NamedNodeMap`.
    Attributes,
    /// `getComputedStyle(el, pseudo)`: read-only, computed on each read.
    Computed,
}

/// A view of an element's inline style, `data-*` attributes or classes.
pub(crate) struct View<'js> {
    /// Keeps the element's wrapper (and so its tree) alive while the view is.
    pub(super) el: Wrapper<'js>,
    pub(super) node: NodeHandle,
    pub(super) kind: Kind,
    /// `Computed`: the pseudo-element read, and whether the argument named one that is not
    /// modelled (an empty declaration).
    pub(super) pseudo: Option<Pseudo>,
    pub(super) empty: bool,
    /// `Computed`: the meter the view's bytes were counted on.
    pub(super) meter: Option<JsMeter>,
    /// `Computed`: the cascade and names kept for this object, and the bytes of them counted on the
    /// meter (`StyleCache::bytes`).
    pub(super) cache: RefCell<StyleCache>,
    pub(super) charged: Cell<usize>,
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
pub(super) fn name_of(atom: &Atom) -> Result<Option<String>> {
    if atom.to_value()?.is_symbol() {
        return Ok(None);
    }
    atom.to_string().map(Some)
}

/// What writing to a computed style throws.
pub(super) fn read_only(ctx: &Ctx) -> rquickjs::Error {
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
pub(super) fn array_index(name: &str) -> Option<usize> {
    let ok = !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_digit())
        && (name == "0" || !name.starts_with('0'));
    name.parse::<u32>()
        .ok()
        .filter(|&i| ok && i != u32::MAX)
        .map(|i| i as usize)
}

/// The kept object `k` (`Keep`), if it was made.
pub(super) fn kept_object<'js>(ctx: &Ctx<'js>, k: Keep) -> Result<Option<rquickjs::Object<'js>>> {
    Ok(bind::kept(ctx, &*shared(ctx)?, k)?.and_then(|o| o.into_object()))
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

/// The node of a view `this`.
pub(super) fn view_node(this: &Value) -> Result<NodeHandle> {
    Ok(Class::<View>::from_value(this)?.borrow().node)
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
