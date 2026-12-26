//! `performance` (docs/js/web-apis.md): the user timing marks and measures, kept as a timeline
//! on the page, and the host's own clock for the time origin ([`perf_now`]).

use rquickjs::{Ctx, Exception, Object, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::Shared;
use super::bind::{self, shared, undefined};
use super::table::{self, Argv, string, to_string};

// ---- performance ----

/// The `PerformanceTiming` names `measure` takes for a mark.
const NAVIGATION_TIMING: &[&str] = &[
    "navigationStart",
    "fetchStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

/// The most marks and measures a page keeps; past it the oldest go.
const MAX_PERF_ENTRIES: u32 = 256;

/// The timeline, made on first use.
fn timeline<'js>(ctx: &Ctx<'js>, s: &Shared) -> Result<rquickjs::Array<'js>> {
    if let Some(a) = bind::kept(ctx, s, bind::Keep::PerfEntries)?.and_then(|v| v.into_array()) {
        return Ok(a);
    }
    let a = rquickjs::Array::new(ctx.clone())?;
    bind::keep(ctx, s, bind::Keep::PerfEntries, a.clone().into_value());
    Ok(a)
}

/// The time origin's clock: the engine's `performance.now` as it was at install.
pub(crate) fn perf_now(ctx: &Ctx) -> Result<f64> {
    let now = bind::kept(ctx, &*shared(ctx)?, bind::Keep::PerfNow)?;
    match now.as_ref().and_then(|v| v.as_function()) {
        Some(f) => f.call(()),
        None => Ok(0.0),
    }
}

/// Adds `{name, entryType, startTime, duration, detail}` to the timeline and returns it.
fn add_entry<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    kind: &str,
    start: f64,
    duration: f64,
    detail: Value<'js>,
) -> Result<Value<'js>> {
    let e = Object::new(ctx.clone())?;
    table::put(&e, "name", string(ctx, name)?)?;
    table::put(&e, "entryType", string(ctx, kind)?)?;
    table::put(&e, "startTime", Value::new_float(ctx.clone(), start))?;
    table::put(&e, "duration", Value::new_float(ctx.clone(), duration))?;
    let detail = match detail.is_undefined() {
        true => Value::new_null(ctx.clone()),
        false => detail,
    };
    table::put(&e, "detail", detail)?;
    let s = shared(ctx)?;
    let mut list = timeline(ctx, &s)?;
    if list.len() as u32 >= MAX_PERF_ENTRIES {
        // The oldest goes: a new list of the rest (no page code runs, as `shift` might).
        let rest = rquickjs::Array::new(ctx.clone())?;
        for i in 1..list.len() {
            table::put_item(&rest, i - 1, table::item(&list, i)?)?;
        }
        bind::keep(ctx, &s, bind::Keep::PerfEntries, rest.clone().into_value());
        list = rest;
    }
    table::put_item(&list, list.len(), e.clone().into_value())?;
    Ok(e.into_value())
}

/// `mark(name, {startTime, detail})`.
pub(super) fn mark<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let opts = args.get(1).into_object();
    let opt = |k: &str| match &opts {
        Some(o) => table::prop(o, k),
        None => Ok(Value::new_undefined(ctx.clone())),
    };
    let start = match opt("startTime")?.as_number() {
        Some(t) => t,
        None => perf_now(ctx)?,
    };
    add_entry(ctx, &name, "mark", start, 0.0, opt("detail")?)
}

/// The time of a mark by name (its latest), or a number as is.
fn mark_time(ctx: &Ctx, v: &Value) -> Result<Option<f64>> {
    if v.is_undefined() {
        return Ok(None);
    }
    if let Some(t) = v.as_number() {
        return Ok(Some(t));
    }
    let name = to_string(v.clone())?;
    // A Navigation Timing name: the time origin stands in for all of them.
    if NAVIGATION_TIMING.contains(&name.as_str()) {
        return Ok(Some(0.0));
    }
    let list = timeline(ctx, &*shared(ctx)?)?;
    for i in (0..list.len()).rev() {
        let e: Object = list.get(i)?;
        if to_string(table::prop(&e, "entryType")?)? == "mark"
            && to_string(table::prop(&e, "name")?)? == name
        {
            return Ok(table::prop(&e, "startTime")?.as_number());
        }
    }
    Err(Exception::throw_syntax(
        ctx,
        &format!("measure: no mark named '{name}'"),
    ))
}

/// `measure(name, start, end)` and `measure(name, {start, end, duration, detail})`: from the
/// start mark (or 0) to the end mark (or now).
pub(super) fn measure<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let first = args.get(1);
    let (start, end, detail) = match first.as_object().filter(|_| !first.is_string()) {
        Some(o) => {
            let start = mark_time(ctx, &table::prop(o, "start")?)?;
            let duration = table::prop(o, "duration")?.as_number();
            let end = match (mark_time(ctx, &table::prop(o, "end")?)?, start, duration) {
                (Some(e), _, _) => Some(e),
                (None, Some(s), Some(d)) => Some(s + d),
                _ => None,
            };
            (start, end, table::prop(o, "detail")?)
        }
        None => (
            mark_time(ctx, &first)?,
            mark_time(ctx, &args.get(2))?,
            Value::new_undefined(ctx.clone()),
        ),
    };
    let start = start.unwrap_or(0.0);
    let end = match end {
        Some(e) => e,
        None => perf_now(ctx)?,
    };
    add_entry(ctx, &name, "measure", start, end - start, detail)
}

/// The timeline's entries that `keep` accepts (name, type), as a new array.
fn filtered<'js>(ctx: &Ctx<'js>, keep: impl Fn(&str, &str) -> bool) -> Result<Value<'js>> {
    let list = timeline(ctx, &*shared(ctx)?)?;
    let out = rquickjs::Array::new(ctx.clone())?;
    for i in 0..list.len() {
        let e: Object = list.get(i)?;
        let name = to_string(table::prop(&e, "name")?)?;
        let kind = to_string(table::prop(&e, "entryType")?)?;
        if keep(&name, &kind) {
            table::put_item(&out, out.len(), e.into_value())?;
        }
    }
    Ok(out.into_value())
}

pub(super) fn entries<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    filtered(ctx, |_, _| true)
}

pub(super) fn entries_by_name<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let name = args.string(0)?;
    let kind = match args.get(1) {
        v if v.is_undefined() => None,
        v => Some(to_string(v)?),
    };
    filtered(ctx, |n, k| {
        n == name && kind.as_deref().is_none_or(|t| t == k)
    })
}

pub(super) fn entries_by_type<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let kind = args.string(0)?;
    filtered(ctx, |_, k| k == kind)
}

/// Drops the entries of `kind` (named `name`, or all).
fn clear<'js>(ctx: &Ctx<'js>, kind: &str, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let name = match args.get(0) {
        v if v.is_undefined() => None,
        v => Some(to_string(v)?),
    };
    let kept = filtered(ctx, |n, k| {
        k != kind || name.as_deref().is_some_and(|x| x != n)
    })?;
    bind::keep(ctx, &*shared(ctx)?, bind::Keep::PerfEntries, kept);
    undefined(ctx)
}

pub(super) fn clear_marks<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    clear(ctx, "mark", args)
}

pub(super) fn clear_measures<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    clear(ctx, "measure", args)
}
