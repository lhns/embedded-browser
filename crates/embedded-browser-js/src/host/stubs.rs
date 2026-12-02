//! The stub-and-log table (docs/js/j2-design.md section 5): known but unmodelled APIs exist,
//! do nothing, and log their first use per page.
//!
//! The stub is one proxy over a constructible native function: calling it, constructing it or
//! reading any member of it gives the stub again, so `new MutationObserver(cb).observe(el)`
//! runs. A symbol key or `then` reads as `undefined`, so `instanceof` and `await` behave.

use rquickjs::{Ctx, Exception, Object, Result, Value, qjs};

use super::Shared;
use super::bind::{self, If, Keep, shared, undefined};
use super::table::{self, Argv, Stub, string};
use super::views;

/// Logs `name`'s first use on this page.
pub(crate) fn log_once(s: &Shared, name: &'static str) {
    let first = {
        let st = s.dom.borrow();
        let mut logged = st.logged.borrow_mut();
        let first = !logged.contains(&name);
        if first {
            logged.push(name);
        }
        first
    };
    if first {
        s.log(
            embedded_browser::LogLevel::Warn,
            format!("js: {name} is not supported (stub)"),
        );
    }
}

/// A stub member's value, logged at its first use.
pub(crate) fn value<'js>(ctx: &Ctx<'js>, name: &'static str, stub: Stub) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    log_once(&s, name);
    Ok(match stub {
        Stub::Deep => return deep(ctx, &s),
        Stub::False => Value::new_bool(ctx.clone(), false),
        Stub::True => Value::new_bool(ctx.clone(), true),
        Stub::Null => Value::new_null(ctx.clone()),
        Stub::Empty => string(ctx, "")?,
        Stub::Undefined => Value::new_undefined(ctx.clone()),
    })
}

/// The stub, made on first use.
fn deep<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<Value<'js>> {
    if let Some(v) = bind::kept(ctx, s, Keep::Stub)? {
        return Ok(v);
    }
    let handler = bind::kept(ctx, s, Keep::StubTraps)?
        .ok_or_else(|| Exception::throw_internal(ctx, "no stub traps"))?;
    let target = table::constructor(ctx, If::Blob as usize, &Object::new(ctx.clone())?)?;
    // SAFETY: live values of this context; the result is owned by the returned Value.
    let v = unsafe {
        let raw = qjs::JS_NewProxy(ctx.as_raw().as_ptr(), target.as_raw(), handler.as_raw());
        Value::from_raw(ctx.clone(), raw)
    };
    if v.is_exception() {
        return Err(rquickjs::Error::Exception);
    }
    bind::keep(ctx, s, Keep::Stub, v.clone());
    Ok(v)
}

/// The proxy's `get` trap.
pub(crate) fn trap_get<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let key = args.get(1);
    if key.is_symbol()
        || key
            .as_string()
            .is_some_and(|k| k.to_string().is_ok_and(|k| k == "then"))
    {
        return undefined(ctx);
    }
    deep(ctx, &*shared(ctx)?)
}

/// The proxy's `apply` and `construct` traps.
pub(crate) fn trap_any<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    deep(ctx, &*shared(ctx)?)
}

/// `matchMedia(query)`: never matches; its listener methods are the stub's.
pub(crate) fn match_media<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    log_once(&s, "matchMedia");
    let stub = deep(ctx, &s)?;
    let o = Object::new(ctx.clone())?;
    o.set_prototype(stub.as_object())?;
    table::put(&o, "matches", Value::new_bool(ctx.clone(), false))?;
    table::put(
        &o,
        "media",
        string(ctx, &args.string(0).unwrap_or_default())?,
    )?;
    Ok(o.into_value())
}

/// `getComputedStyle(el)`: the element's inline style only.
pub(crate) fn computed_style<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    log_once(&s, "getComputedStyle");
    views::style(ctx, &args.get(0))
}

/// `new Blob()`, `new File()`: an empty object of the interface, which nothing reads.
pub(crate) fn new_empty<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    log_once(&s, "Blob");
    let o = Object::new(ctx.clone())?;
    if let Some(Ok(p)) = target.as_object().map(|t| table::prop(t, "prototype"))
        && let Some(p) = p.as_object()
    {
        o.set_prototype(Some(p))?;
    }
    Ok(o.into_value())
}
