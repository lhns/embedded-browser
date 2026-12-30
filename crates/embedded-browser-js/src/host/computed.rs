//! `getComputedStyle`: the read-only declaration of an element's resolved values. It is a
//! [`View`] of kind `Computed` (`views.rs`), not a class of its own, so JS sees the same
//! `View` object as for `style`; this file holds its constructor, reads and methods.

use std::cell::{Cell, RefCell};

use embedded_browser::{HostCx, NodeKind, Pseudo, StyleCache};
use rquickjs::atom::Atom;
use rquickjs::class::JsCell;
use rquickjs::{Class, Ctx, Exception, Result, Value};

use super::bind::{self, Keep, shared, undefined};
use super::node::Wrapper;
use super::table::{self, Argv, string, to_string};
use super::views::{Kind, View, css_name, name_of, read_only};

/// What one `getComputedStyle` object costs outside the JS heap (the class cell): counted on
/// the meter while it lives, as there is one per call.
pub(super) const COMPUTED_BYTES: usize = std::mem::size_of::<View>() + 16;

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
pub(super) fn computed_has_own(ctx: &Ctx, v: &View, name: &str) -> Result<bool> {
    if let Ok(i) = name.parse::<usize>() {
        return Ok(!computed_item(ctx, v, i)?.is_undefined());
    }
    Ok(match computed_lookup(ctx, v, &computed_css_name(name))? {
        Some(value) => !name.starts_with("--") || !value.is_empty(),
        None => false,
    })
}

pub(super) fn computed_get<'js>(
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
