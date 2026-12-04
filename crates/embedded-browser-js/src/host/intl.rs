//! The native English `Intl` (ADR 0021, feature `js-intl`): the global `Intl` with its nine
//! constructors, and `toLocaleString` and `localeCompare` on the built-in prototypes, all over
//! the pure core in `src/intl/`.
//!
//! Table rows (docs/js/j2-design.md section 12) serve every method; the instances are one
//! rquickjs class, [`Inst`], holding the core's formatter. The core reads the options bag
//! through [`OptionsSource`], which [`Opts`] implements over the JS object (lazily, in the
//! order the core asks, which is the spec's). A getter's exception is kept in [`Opts`] and
//! rethrown as it was.
//!
//! Members are lazy rows, so what a page without `Intl` use pays is the install: the namespace,
//! nine constructors and prototypes, and the accessors' getter functions.

use std::cell::RefCell;
use std::ffi::c_int;

use rquickjs::class::{JsClass, Trace, Tracer, Writable};
use rquickjs::convert::Coerced;
use rquickjs::object::Property;
use rquickjs::{
    Array, Class, Constructor, Ctx, Error, Exception, JsLifetime, Object, Result, Value, qjs,
};

use super::Shared;
use super::bind::{Keep, On, dom, keep, kept, shared};
use super::table::{
    self, Argv, Member, Read, borrowed, call_fn, prop, put, put_item, string, trampoline, truthy,
};
use crate::intl::collator::Collator;
use crate::intl::date::{DateTimeFormat, LocaleStringKind};
use crate::intl::display::DisplayNames;
use crate::intl::duration::DurationFormat;
use crate::intl::list::ListFormat;
use crate::intl::locale::{self, Locale};
use crate::intl::number::{NumberFormat, NumberInput};
use crate::intl::plural::PluralRules;
use crate::intl::relative::RelativeTimeFormat;
use crate::intl::{
    self as core, BoolOrStr, IntlError, OptionsSource, Part, ResolvedValue, get_enum,
};

// ---- instances ----

/// The core's formatter behind an `Intl` object.
enum Kind {
    Dtf(Box<DateTimeFormat>),
    Nf(Box<NumberFormat>),
    Pr(Box<PluralRules>),
    Rtf(Box<RelativeTimeFormat>),
    Lf(Box<ListFormat>),
    Dn(Box<DisplayNames>),
    Dur(Box<DurationFormat>),
    Col(Box<Collator>),
    Loc(Box<Locale>),
}

/// Which constructor an instance is of; the index into [`CLASSES`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Dtf,
    Nf,
    Pr,
    Rtf,
    Lf,
    Dn,
    Dur,
    Col,
    Loc,
}

impl Kind {
    fn tag(&self) -> Tag {
        match self {
            Kind::Dtf(_) => Tag::Dtf,
            Kind::Nf(_) => Tag::Nf,
            Kind::Pr(_) => Tag::Pr,
            Kind::Rtf(_) => Tag::Rtf,
            Kind::Lf(_) => Tag::Lf,
            Kind::Dn(_) => Tag::Dn,
            Kind::Dur(_) => Tag::Dur,
            Kind::Col(_) => Tag::Col,
            Kind::Loc(_) => Tag::Loc,
        }
    }
}

/// An `Intl` object: the formatter and, for `format` and `compare`, the bound function the
/// getter made (cached, so `fmt.format === fmt.format`).
pub(crate) struct Inst<'js> {
    kind: Kind,
    bound: Option<Value<'js>>,
}

// SAFETY: the only lifetime is 'js, and it is replaced as a whole.
unsafe impl<'js> JsLifetime<'js> for Inst<'js> {
    type Changed<'to> = Inst<'to>;
}

impl<'js> Trace<'js> for Inst<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.bound.iter().for_each(|v| v.trace(tracer));
    }
}

impl<'js> JsClass<'js> for Inst<'js> {
    const NAME: &'static str = "IntlObject";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

fn illegal(ctx: &Ctx) -> Error {
    Exception::throw_type(ctx, "Illegal invocation")
}

/// `this` as an `Intl` object of the given constructor, or a TypeError.
fn expect<'js>(ctx: &Ctx<'js>, this: &Value<'js>, tag: Tag) -> Result<Class<'js, Inst<'js>>> {
    let cell = Class::<Inst>::from_value(this).map_err(|_| illegal(ctx))?;
    if cell.borrow().kind.tag() != tag {
        return Err(illegal(ctx));
    }
    Ok(cell)
}

/// Borrows the formatter of `cell` as the variant, to the end of the caller's block: never
/// call into JS inside it.
macro_rules! formatter {
    ($ctx:expr, $cell:expr, $var:ident($x:ident)) => {
        let __b = $cell.borrow();
        let Kind::$var($x) = &__b.kind else {
            return Err(illegal($ctx));
        };
    };
}

fn make<'js>(ctx: &Ctx<'js>, kind: Kind) -> Result<Value<'js>> {
    let class = &CLASSES[kind.tag() as usize];
    let proto = kept(ctx, &*shared(ctx)?, class.keep)?
        .and_then(Value::into_object)
        .ok_or_else(|| Exception::throw_internal(ctx, "Intl prototype"))?;
    Ok(Class::instance_proto(Inst { kind, bound: None }, proto)?.into_value())
}

fn throw(ctx: &Ctx, e: IntlError) -> Error {
    match e {
        IntlError::Range(m) => Exception::throw_range(ctx, &m),
        IntlError::Type(m) => Exception::throw_type(ctx, &m),
    }
}

/// The core's result, with a spec error thrown as the JS error.
fn core_ok<T>(ctx: &Ctx, r: core::Result<T>) -> Result<T> {
    r.map_err(|e| throw(ctx, e))
}

// ---- options and arguments ----

/// The options bag of a constructor or `toLocale*String`.
struct Opts<'js> {
    ctx: Ctx<'js>,
    obj: Option<Object<'js>>,
    /// The exception a getter or conversion threw; the core's error is then a placeholder.
    thrown: RefCell<Option<Error>>,
}

impl<'js> Opts<'js> {
    /// `undefined` is empty, `null` a TypeError, a primitive an object without properties.
    fn new(ctx: &Ctx<'js>, v: Value<'js>) -> Result<Self> {
        if v.is_null() {
            return Err(Exception::throw_type(
                ctx,
                "Options must be an object or undefined",
            ));
        }
        Ok(Self {
            ctx: ctx.clone(),
            obj: v.into_object(),
            thrown: RefCell::new(None),
        })
    }

    fn fail(&self, e: Error) -> IntlError {
        // The exception stays pending in the context; keep it apart from later calls.
        let e = match e {
            Error::Exception => self.ctx.throw(self.ctx.catch()),
            e => e,
        };
        *self.thrown.borrow_mut() = Some(e);
        IntlError::type_error("exception in options")
    }

    fn value(&self, name: &str) -> core::Result<Option<Value<'js>>> {
        let Some(o) = &self.obj else { return Ok(None) };
        match prop(o, name) {
            Ok(v) if v.is_undefined() => Ok(None),
            Ok(v) => Ok(Some(v)),
            Err(e) => Err(self.fail(e)),
        }
    }

    /// The core's result, or the exception a getter threw.
    fn done<T>(&self, r: core::Result<T>) -> Result<T> {
        if let Some(e) = self.thrown.borrow_mut().take() {
            return Err(e);
        }
        core_ok(&self.ctx, r)
    }
}

impl OptionsSource for Opts<'_> {
    fn get_string(&self, name: &str) -> core::Result<Option<String>> {
        match self.value(name)? {
            None => Ok(None),
            Some(v) => to_str(&self.ctx, v).map(Some).map_err(|e| self.fail(e)),
        }
    }

    fn get_bool(&self, name: &str) -> core::Result<Option<bool>> {
        Ok(self.value(name)?.map(|v| truthy(&v)))
    }

    fn get_number(&self, name: &str) -> core::Result<Option<f64>> {
        match self.value(name)? {
            None => Ok(None),
            Some(v) => to_number(&self.ctx, v).map(Some).map_err(|e| self.fail(e)),
        }
    }

    fn get_bool_or_string(&self, name: &str) -> core::Result<Option<BoolOrStr>> {
        let Some(v) = self.value(name)? else {
            return Ok(None);
        };
        if v.as_bool() == Some(true) {
            return Ok(Some(BoolOrStr::Bool(true)));
        }
        if !truthy(&v) {
            return Ok(Some(BoolOrStr::Bool(false)));
        }
        to_str(&self.ctx, v)
            .map(|s| Some(BoolOrStr::Str(s)))
            .map_err(|e| self.fail(e))
    }
}

/// `ToString` (a Symbol is a TypeError).
fn to_str<'js>(_ctx: &Ctx<'js>, v: Value<'js>) -> Result<String> {
    to_string_lossy(v)
}

/// `ToString` as Rust text for every string the bindings read. A lone surrogate becomes U+FFFD
/// (as in V8's collation and number parsing), where `rquickjs`'s own conversion throws:
/// QuickJS hands it out as an unpaired 3-byte sequence that UTF-8 rejects.
fn to_string_lossy(v: Value) -> Result<String> {
    let s = v.get::<Coerced<rquickjs::String>>()?.0;
    let ctx = s.as_value().ctx().clone();
    let mut len = 0usize;
    // SAFETY: a live context and string; the C string is freed right after the copy.
    unsafe {
        let ptr = qjs::JS_ToCStringLen(ctx.as_raw().as_ptr(), &mut len, s.as_value().as_raw());
        if ptr.is_null() {
            return Err(Error::Unknown);
        }
        let out = wtf8_lossy(std::slice::from_raw_parts(ptr.cast::<u8>(), len));
        qjs::JS_FreeCString(ctx.as_raw().as_ptr(), ptr);
        Ok(out)
    }
}

/// UTF-8 with unpaired surrogates (`ED A0..BF xx`) as text: each is one U+FFFD.
fn wtf8_lossy(mut b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    loop {
        let e = match std::str::from_utf8(b) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => e,
        };
        let (ok, rest) = b.split_at(e.valid_up_to());
        out.push_str(std::str::from_utf8(ok).unwrap_or_default());
        out.push('\u{FFFD}');
        let surrogate =
            rest.len() >= 3 && rest[0] == 0xED && rest[1] >= 0xA0 && rest[2] & 0xC0 == 0x80;
        let skip = if surrogate {
            3
        } else {
            e.error_len().unwrap_or(rest.len())
        };
        b = &rest[skip..];
    }
}

/// `ToPrimitive(v, number)`.
fn to_primitive<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<Value<'js>> {
    let Some(o) = v.as_object() else {
        return Ok(v);
    };
    let hook: Value = o.get(rquickjs::Symbol::to_primitive(ctx.clone()))?;
    if hook.is_function() {
        let r = call_fn(ctx, &hook, &v, &[string(ctx, "number")?])?;
        if r.is_object() {
            return Err(Exception::throw_type(
                ctx,
                "Cannot convert object to primitive value",
            ));
        }
        return Ok(r);
    }
    for name in ["valueOf", "toString"] {
        let f: Value = prop(o, name)?;
        if f.is_function() {
            let r = call_fn(ctx, &f, &v, &[])?;
            if !r.is_object() {
                return Ok(r);
            }
        }
    }
    Err(Exception::throw_type(
        ctx,
        "Cannot convert object to primitive value",
    ))
}

/// `ToNumber`: a BigInt or Symbol is a TypeError.
fn to_number<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<f64> {
    let v = to_primitive(ctx, v)?;
    if v.is_big_int() || v.is_symbol() {
        return Err(Exception::throw_type(
            ctx,
            "Cannot convert a BigInt or Symbol value to a number",
        ));
    }
    v.get::<Coerced<f64>>().map(|n| n.0)
}

/// `ToIntlMathematicalValue` (a number, an exact BigInt, or an exact decimal string).
fn number_input<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<NumberInput> {
    let v = to_primitive(ctx, v)?;
    if v.is_big_int() {
        return Ok(NumberInput::BigInt(to_string_lossy(v)?));
    }
    if v.is_string() {
        return Ok(NumberInput::String(to_string_lossy(v)?));
    }
    to_number(ctx, v).map(NumberInput::Number)
}

/// The tag of an `Intl.Locale` instance.
fn locale_tag(v: &Value) -> Option<String> {
    let cell = Class::<Inst>::from_value(v).ok()?;
    match &cell.borrow().kind {
        Kind::Loc(l) => Some(l.to_string()),
        _ => None,
    }
}

/// The `locales` argument: `undefined` is empty, a string or Locale is one tag, an array-like
/// is its strings and Locales (TypeError for anything else in it).
fn locales<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<Vec<String>> {
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    if v.is_string() {
        return Ok(vec![to_string_lossy(v)?]);
    }
    if v.is_null() {
        return Err(Exception::throw_type(
            ctx,
            "Incorrect locale information provided",
        ));
    }
    if let Some(t) = locale_tag(&v) {
        return Ok(vec![t]);
    }
    let Some(o) = v.as_object() else {
        // A number or boolean: an object without a length.
        return Ok(Vec::new());
    };
    let len = prop(o, "length")?.get::<Coerced<f64>>()?.0;
    let len = if len.is_nan() {
        0.0
    } else {
        len.clamp(0.0, 4_294_967_295.0)
    } as u32;
    // The scan below cannot be interrupted: a length like 4e9 would spin for minutes.
    if len as usize > MAX_LOCALES {
        return Err(Exception::throw_range(
            ctx,
            &format!("Too many locales (at most {MAX_LOCALES})"),
        ));
    }
    let mut out = Vec::new();
    for i in 0..len {
        if !o.contains_key(i)? {
            continue;
        }
        let e: Value = o.get(i)?;
        if e.is_string() {
            out.push(to_string_lossy(e)?);
        } else if e.is_object() {
            match locale_tag(&e) {
                Some(t) => out.push(t),
                None => out.push(to_string_lossy(e)?),
            }
        } else {
            return Err(Exception::throw_type(
                ctx,
                "Incorrect locale information provided",
            ));
        }
    }
    Ok(out)
}

/// The longest `locales` array-like read (V8 has no limit, but a page does not name more).
const MAX_LOCALES: usize = 1000;

/// The most items of a `ListFormat` list.
const MAX_LIST_ITEMS: usize = 100_000;

/// `Config::time_zone`: the default zone of date formats.
fn default_zone(ctx: &Ctx) -> Result<String> {
    dom(ctx, |cx| cx.time_zone.to_owned())
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

/// A date argument: `undefined` is now, anything else `ToNumber`.
fn date_arg<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<f64> {
    if v.is_undefined() {
        Ok(now_ms())
    } else {
        to_number(ctx, v)
    }
}

/// An argument that must not be `undefined` (`formatRange`).
fn required_date<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<f64> {
    if v.is_undefined() {
        return Err(Exception::throw_type(
            ctx,
            "startDate or endDate is undefined",
        ));
    }
    to_number(ctx, v)
}

/// The strings of an iterable (`ListFormat`), one at a time (a TypeError for a non-string
/// item, a RangeError past [`MAX_LIST_ITEMS`]): the formatter keeps no list.
struct Items<'js> {
    ctx: Ctx<'js>,
    src: ItemSource<'js>,
    count: usize,
}

enum ItemSource<'js> {
    Done,
    /// A string iterates its code points: the text and the offset of the next.
    Text(String, usize),
    Iter {
        it: Value<'js>,
        next: Value<'js>,
    },
}

impl<'js> Items<'js> {
    fn new(ctx: &Ctx<'js>, v: Value<'js>) -> Result<Self> {
        let not_iterable = || Exception::throw_type(ctx, "list is not iterable");
        let src = if v.is_undefined() {
            ItemSource::Done
        } else if v.is_string() {
            ItemSource::Text(to_string_lossy(v)?, 0)
        } else {
            let o = v.as_object().ok_or_else(not_iterable)?;
            let method: Value = o.get(rquickjs::Symbol::iterator(ctx.clone()))?;
            if !method.is_function() {
                return Err(not_iterable());
            }
            let it = call_fn(ctx, &method, &v, &[])?;
            let it_obj = it.clone().into_object().ok_or_else(not_iterable)?;
            let next: Value = prop(&it_obj, "next")?;
            ItemSource::Iter { it, next }
        };
        Ok(Self {
            ctx: ctx.clone(),
            src,
            count: 0,
        })
    }

    fn next(&mut self) -> Result<Option<String>> {
        let ctx = &self.ctx;
        let item = match &mut self.src {
            ItemSource::Done => return Ok(None),
            ItemSource::Text(s, at) => {
                let Some(c) = s[*at..].chars().next() else {
                    return Ok(None);
                };
                *at += c.len_utf8();
                c.to_string()
            }
            ItemSource::Iter { it, next } => {
                let step = call_fn(ctx, next, it, &[])?;
                let step = step
                    .into_object()
                    .ok_or_else(|| Exception::throw_type(ctx, "list is not iterable"))?;
                if truthy(&prop(&step, "done")?) {
                    return Ok(None);
                }
                let value = prop(&step, "value")?;
                if !value.is_string() {
                    return Err(Exception::throw_type(
                        ctx,
                        "Iterable yielded a non-String value",
                    ));
                }
                to_string_lossy(value)?
            }
        };
        self.count += 1;
        if self.count > MAX_LIST_ITEMS {
            return Err(Exception::throw_range(
                ctx,
                &format!("Too many list items (at most {MAX_LIST_ITEMS})"),
            ));
        }
        Ok(Some(item))
    }
}

/// The `ListFormat` of `this`, copied out: the items' iterator runs script, which must not
/// find the instance borrowed.
fn list_format<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<ListFormat> {
    let cell = expect(ctx, this, Tag::Lf)?;
    match &cell.borrow().kind {
        Kind::Lf(f) => Ok((**f).clone()),
        _ => Err(illegal(ctx)),
    }
}

// ---- results ----

fn parts_array<'js>(ctx: &Ctx<'js>, parts: &[Part]) -> Result<Value<'js>> {
    let a = Array::new(ctx.clone())?;
    for (i, p) in parts.iter().enumerate() {
        let o = Object::new(ctx.clone())?;
        put(&o, "type", string(ctx, p.kind)?)?;
        put(&o, "value", string(ctx, &p.value)?)?;
        if let Some(u) = p.unit {
            put(&o, "unit", string(ctx, u)?)?;
        }
        if let Some(s) = p.source {
            put(&o, "source", string(ctx, s)?)?;
        }
        put_item(&a, i, o.into_value())?;
    }
    Ok(a.into_value())
}

fn strings_array<'js, S: AsRef<str>>(ctx: &Ctx<'js>, items: &[S]) -> Result<Value<'js>> {
    let a = Array::new(ctx.clone())?;
    for (i, s) in items.iter().enumerate() {
        put_item(&a, i, string(ctx, s.as_ref())?)?;
    }
    Ok(a.into_value())
}

fn resolved_object<'js>(
    ctx: &Ctx<'js>,
    r: Vec<(&'static str, ResolvedValue)>,
) -> Result<Value<'js>> {
    let o = Object::new(ctx.clone())?;
    for (k, v) in r {
        let v = match v {
            ResolvedValue::Str(s) => string(ctx, &s)?,
            ResolvedValue::Bool(b) => Value::new_bool(ctx.clone(), b),
            ResolvedValue::Int(i) => Value::new_float(ctx.clone(), i as f64),
            ResolvedValue::Strs(v) => strings_array(ctx, &v)?,
        };
        put(&o, k, v)?;
    }
    Ok(o.into_value())
}

fn opt_string<'js>(ctx: &Ctx<'js>, s: Option<impl AsRef<str>>) -> Result<Value<'js>> {
    match s {
        Some(s) => string(ctx, s.as_ref()),
        None => Ok(Value::new_undefined(ctx.clone())),
    }
}

// ---- Intl itself ----

fn get_canonical_locales<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let l = locales(ctx, args.get(0))?;
    strings_array(ctx, &core_ok(ctx, locale::canonicalize_list(&l))?)
}

fn supported_values_of<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let key = to_str(ctx, args.get(0))?;
    strings_array(ctx, &core_ok(ctx, core::supported_values_of(&key))?)
}

/// `Intl.X.supportedLocalesOf(locales, options)`: every well-formed tag (ADR 0021).
fn supported_locales_of<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let l = locales(ctx, args.get(0))?;
    let o = Opts::new(ctx, args.get(1))?;
    let r = get_enum(&o, "localeMatcher", &["lookup", "best fit"])
        .and_then(|_| locale::canonicalize_list(&l));
    strings_array(ctx, &o.done(r)?)
}

fn resolved_options<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = Class::<Inst>::from_value(this).map_err(|_| illegal(ctx))?;
    let r = match &cell.borrow().kind {
        Kind::Dtf(f) => f.resolved(),
        Kind::Nf(f) => f.resolved(),
        Kind::Pr(f) => f.resolved(),
        Kind::Rtf(f) => f.resolved(),
        Kind::Lf(f) => f.resolved(),
        Kind::Dn(f) => f.resolved(),
        Kind::Dur(f) => f.resolved(),
        Kind::Col(f) => f.resolved(),
        Kind::Loc(_) => return Err(illegal(ctx)),
    };
    resolved_object(ctx, r)
}

// ---- constructors ----

/// `new X(locales, options)` for the constructors that take both, made by `new`.
macro_rules! constructor {
    ($name:ident, |$ctx:ident, $l:ident, $o:ident| $make:expr) => {
        fn $name<'js>(
            $ctx: &Ctx<'js>,
            _this: &Value<'js>,
            args: &Argv<'_, 'js>,
        ) -> Result<Value<'js>> {
            let $l = locales($ctx, args.get(0))?;
            let $o = Opts::new($ctx, args.get(1))?;
            let r = $make;
            make($ctx, $o.done(r)?)
        }
    };
}

constructor!(new_dtf, |ctx, l, o| {
    let zone = default_zone(ctx)?;
    DateTimeFormat::new(&l, &o, &zone).map(|f| Kind::Dtf(Box::new(f)))
});
constructor!(new_nf, |_ctx, l, o| NumberFormat::new(&l, &o)
    .map(|f| Kind::Nf(Box::new(f))));
constructor!(new_pr, |_ctx, l, o| PluralRules::new(&l, &o)
    .map(|f| Kind::Pr(Box::new(f))));
constructor!(new_rtf, |_ctx, l, o| {
    RelativeTimeFormat::new(&l, &o).map(|f| Kind::Rtf(Box::new(f)))
});
constructor!(new_lf, |_ctx, l, o| ListFormat::new(&l, &o)
    .map(|f| Kind::Lf(Box::new(f))));
constructor!(new_dur, |_ctx, l, o| DurationFormat::new(&l, &o)
    .map(|f| Kind::Dur(Box::new(f))));
constructor!(new_col, |_ctx, l, o| Collator::new(&l, &o)
    .map(|f| Kind::Col(Box::new(f))));

fn new_dn<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let l = locales(ctx, args.get(0))?;
    let options = args.get(1);
    if options.is_undefined() {
        return Err(Exception::throw_type(
            ctx,
            "Required option type is missing.",
        ));
    }
    let o = Opts::new(ctx, options)?;
    let r = DisplayNames::new(&l, &o);
    make(ctx, Kind::Dn(Box::new(o.done(r)?)))
}

fn new_locale<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let tag = args.get(0);
    let tag = if let Some(t) = locale_tag(&tag) {
        t
    } else if tag.is_string() || tag.is_object() {
        to_str(ctx, tag)?
    } else {
        return Err(Exception::throw_type(
            ctx,
            "First argument to Intl.Locale constructor can't be empty or missing",
        ));
    };
    let o = Opts::new(ctx, args.get(1))?;
    let r = Locale::new(&tag, &o);
    make(ctx, Kind::Loc(Box::new(o.done(r)?)))
}

// ---- DateTimeFormat ----

fn dtf_format_impl<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Dtf)?;
    let ms = date_arg(ctx, args.get(0))?;
    formatter!(ctx, cell, Dtf(f));
    string(ctx, &core_ok(ctx, f.format(ms))?)
}

fn dtf_format_to_parts<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Dtf)?;
    let ms = date_arg(ctx, args.get(0))?;
    formatter!(ctx, cell, Dtf(f));
    parts_array(ctx, &core_ok(ctx, f.format_to_parts(ms))?)
}

fn dtf_range<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<(Class<'js, Inst<'js>>, f64, f64)> {
    let cell = expect(ctx, this, Tag::Dtf)?;
    let (a, b) = (args.get(0), args.get(1));
    if a.is_undefined() || b.is_undefined() {
        return Err(Exception::throw_type(
            ctx,
            "startDate or endDate is undefined",
        ));
    }
    let a = required_date(ctx, a)?;
    let b = required_date(ctx, b)?;
    Ok((cell, a, b))
}

fn dtf_format_range<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (cell, a, b) = dtf_range(ctx, this, args)?;
    formatter!(ctx, cell, Dtf(f));
    string(ctx, &core_ok(ctx, f.format_range(a, b))?)
}

fn dtf_format_range_to_parts<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (cell, a, b) = dtf_range(ctx, this, args)?;
    formatter!(ctx, cell, Dtf(f));
    parts_array(ctx, &core_ok(ctx, f.format_range_to_parts(a, b))?)
}

// ---- NumberFormat ----

fn nf_format_impl<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Nf)?;
    let x = number_input(ctx, args.get(0))?;
    formatter!(ctx, cell, Nf(f));
    string(ctx, &f.format(&x))
}

fn nf_format_to_parts<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Nf)?;
    let x = number_input(ctx, args.get(0))?;
    formatter!(ctx, cell, Nf(f));
    parts_array(ctx, &f.format_to_parts(&x))
}

fn nf_range<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<(Class<'js, Inst<'js>>, NumberInput, NumberInput)> {
    let cell = expect(ctx, this, Tag::Nf)?;
    let (a, b) = (args.get(0), args.get(1));
    if a.is_undefined() || b.is_undefined() {
        return Err(Exception::throw_type(ctx, "start or end is undefined"));
    }
    Ok((cell, number_input(ctx, a)?, number_input(ctx, b)?))
}

fn nf_format_range<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (cell, a, b) = nf_range(ctx, this, args)?;
    formatter!(ctx, cell, Nf(f));
    string(ctx, &core_ok(ctx, f.format_range(&a, &b))?)
}

fn nf_format_range_to_parts<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (cell, a, b) = nf_range(ctx, this, args)?;
    formatter!(ctx, cell, Nf(f));
    parts_array(ctx, &core_ok(ctx, f.format_range_to_parts(&a, &b))?)
}

// ---- PluralRules, RelativeTimeFormat, ListFormat, DisplayNames, DurationFormat ----

fn pr_select<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Pr)?;
    let n = to_number(ctx, args.get(0))?;
    formatter!(ctx, cell, Pr(f));
    string(ctx, f.select(n))
}

fn pr_select_range<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Pr)?;
    let (a, b) = (args.get(0), args.get(1));
    if a.is_undefined() || b.is_undefined() {
        return Err(Exception::throw_type(ctx, "start or end is undefined"));
    }
    let (a, b) = (to_number(ctx, a)?, to_number(ctx, b)?);
    formatter!(ctx, cell, Pr(f));
    string(ctx, core_ok(ctx, f.select_range(a, b))?)
}

fn rtf_args<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<(Class<'js, Inst<'js>>, f64, String)> {
    let cell = expect(ctx, this, Tag::Rtf)?;
    let v = to_number(ctx, args.get(0))?;
    let unit = to_str(ctx, args.get(1))?;
    Ok((cell, v, unit))
}

fn rtf_format<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let (cell, v, unit) = rtf_args(ctx, this, args)?;
    formatter!(ctx, cell, Rtf(f));
    string(ctx, &core_ok(ctx, f.format(v, &unit))?)
}

fn rtf_format_to_parts<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (cell, v, unit) = rtf_args(ctx, this, args)?;
    formatter!(ctx, cell, Rtf(f));
    parts_array(ctx, &core_ok(ctx, f.format_to_parts(v, &unit))?)
}

fn lf_format<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let f = list_format(ctx, this)?;
    let mut items = Items::new(ctx, args.get(0))?;
    string(ctx, &f.format_with(|| items.next())?)
}

fn lf_format_to_parts<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let f = list_format(ctx, this)?;
    let mut items = Items::new(ctx, args.get(0))?;
    parts_array(ctx, &f.format_to_parts_with(|| items.next())?)
}

fn dn_of<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Dn)?;
    let code = to_str(ctx, args.get(0))?;
    formatter!(ctx, cell, Dn(f));
    opt_string(ctx, core_ok(ctx, f.of(&code))?)
}

/// The duration's ten fields, `ToNumber` each (`undefined` is absent).
fn duration_record<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<[Option<f64>; 10]> {
    const FIELDS: [&str; 10] = [
        "years",
        "months",
        "weeks",
        "days",
        "hours",
        "minutes",
        "seconds",
        "milliseconds",
        "microseconds",
        "nanoseconds",
    ];
    let Some(o) = v.as_object() else {
        return Err(Exception::throw_type(
            ctx,
            "Invalid duration: not an object",
        ));
    };
    let mut rec = [None; 10];
    for (slot, name) in rec.iter_mut().zip(FIELDS) {
        let x = prop(o, name)?;
        if !x.is_undefined() {
            *slot = Some(to_number(ctx, x)?);
        }
    }
    Ok(rec)
}

fn dur_format<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Dur)?;
    let rec = duration_record(ctx, args.get(0))?;
    formatter!(ctx, cell, Dur(f));
    string(ctx, &core_ok(ctx, f.format(&rec))?)
}

fn dur_format_to_parts<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Dur)?;
    let rec = duration_record(ctx, args.get(0))?;
    formatter!(ctx, cell, Dur(f));
    parts_array(ctx, &core_ok(ctx, f.format_to_parts(&rec))?)
}

// ---- Collator ----

fn col_compare_impl<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Col)?;
    let (a, b) = (to_str(ctx, args.get(0))?, to_str(ctx, args.get(1))?);
    formatter!(ctx, cell, Col(f));
    Ok(Value::new_int(ctx.clone(), f.compare(&a, &b)))
}

// ---- the bound functions of `format` and `compare` ----

type Method = for<'js> fn(&Ctx<'js>, &Value<'js>, &Argv<'_, 'js>) -> Result<Value<'js>>;

/// What a bound function runs (its `magic` indexes this): the receiver, `length` and body.
const BOUND: [(Tag, u8, Method); 3] = [
    (Tag::Dtf, 1, dtf_format_impl),
    (Tag::Nf, 1, nf_format_impl),
    (Tag::Col, 2, col_compare_impl),
];

/// The accessor `format` or `compare`: a function bound to the instance, made once. A
/// C function whose data slot holds the instance, so the collector sees the cycle.
fn bound_getter<'js>(ctx: &Ctx<'js>, this: &Value<'js>, which: usize) -> Result<Value<'js>> {
    let cell = expect(ctx, this, BOUND[which].0)?;
    if let Some(f) = &cell.borrow().bound {
        return Ok(f.clone());
    }
    let mut data = this.as_raw();
    // SAFETY: a live context and instance; QuickJS takes its own reference to the data.
    let f = unsafe {
        let raw = qjs::JS_NewCFunctionData(
            ctx.as_raw().as_ptr(),
            Some(bound_call),
            BOUND[which].1 as c_int,
            which as c_int,
            1,
            &mut data,
        );
        Value::from_raw(ctx.clone(), raw)
    };
    if f.is_exception() {
        return Err(Error::Exception);
    }
    cell.borrow_mut().bound = Some(f.clone());
    Ok(f)
}

unsafe extern "C" fn bound_call(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    magic: c_int,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS passes `argc` live values at `argv` and the one data value we gave.
    let (raw, instance) = unsafe {
        let raw = match argc {
            0 => &[][..],
            n => std::slice::from_raw_parts(argv, n as usize),
        };
        (raw, *data)
    };
    // SAFETY: called by QuickJS on this thread.
    unsafe {
        trampoline(ctx, this, |ctx, _| {
            let args = Argv::new(ctx, raw);
            (BOUND[magic as usize].2)(ctx, &borrowed(ctx, instance), &args)
        })
    }
}

fn dtf_format_get<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    bound_getter(ctx, this, 0)
}

fn nf_format_get<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    bound_getter(ctx, this, 1)
}

fn col_compare_get<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    bound_getter(ctx, this, 2)
}

// ---- Locale ----

/// A getter of `Intl.Locale.prototype`: `$body` is an `Option` of a string.
macro_rules! locale_getter {
    ($name:ident, $l:ident => $body:expr) => {
        fn $name<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
            let cell = expect(ctx, this, Tag::Loc)?;
            formatter!(ctx, cell, Loc($l));
            opt_string(ctx, $body)
        }
    };
}

locale_getter!(loc_language, l => Some(l.language()));
locale_getter!(loc_script, l => l.script());
locale_getter!(loc_region, l => l.region());
locale_getter!(loc_variants, l => l.variants());
locale_getter!(loc_base_name, l => Some(l.base_name()));
locale_getter!(loc_calendar, l => l.calendar());
locale_getter!(loc_case_first, l => l.case_first());
locale_getter!(loc_collation, l => l.collation());
locale_getter!(loc_hour_cycle, l => l.hour_cycle());
locale_getter!(loc_numbering_system, l => l.numbering_system());
locale_getter!(loc_first_day_of_week, l => l.first_day_of_week());

fn loc_numeric<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Loc)?;
    formatter!(ctx, cell, Loc(l));
    Ok(Value::new_bool(ctx.clone(), l.numeric()))
}

/// A method of `Intl.Locale.prototype` that answers a list of strings.
macro_rules! locale_list {
    ($name:ident, $l:ident => $body:expr) => {
        fn $name<'js>(
            ctx: &Ctx<'js>,
            this: &Value<'js>,
            _args: &Argv<'_, 'js>,
        ) -> Result<Value<'js>> {
            let cell = expect(ctx, this, Tag::Loc)?;
            formatter!(ctx, cell, Loc($l));
            match $body {
                Some(v) => strings_array(ctx, &v),
                None => Ok(Value::new_undefined(ctx.clone())),
            }
        }
    };
}

locale_list!(loc_calendars, l => Some(l.get_calendars()));
locale_list!(loc_collations, l => Some(l.get_collations()));
locale_list!(loc_hour_cycles, l => Some(l.get_hour_cycles()));
locale_list!(loc_numbering_systems, l => Some(l.get_numbering_systems()));
locale_list!(loc_time_zones, l => l.get_time_zones());

fn loc_to_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Loc)?;
    formatter!(ctx, cell, Loc(l));
    string(ctx, &l.to_string())
}

fn loc_maximize<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Loc)?;
    let max = {
        formatter!(ctx, cell, Loc(l));
        l.maximize()
    };
    make(ctx, Kind::Loc(Box::new(max)))
}

fn loc_minimize<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Loc)?;
    let min = {
        formatter!(ctx, cell, Loc(l));
        l.minimize()
    };
    make(ctx, Kind::Loc(Box::new(min)))
}

fn loc_text_info<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Loc)?;
    formatter!(ctx, cell, Loc(l));
    let o = Object::new(ctx.clone())?;
    put(&o, "direction", string(ctx, l.get_text_info())?)?;
    Ok(o.into_value())
}

fn loc_week_info<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let cell = expect(ctx, this, Tag::Loc)?;
    formatter!(ctx, cell, Loc(l));
    let w = l.get_week_info();
    let o = Object::new(ctx.clone())?;
    put(
        &o,
        "firstDay",
        Value::new_int(ctx.clone(), i32::from(w.first_day)),
    )?;
    let days = Array::new(ctx.clone())?;
    for (i, d) in w.weekend.iter().enumerate() {
        put_item(&days, i, Value::new_int(ctx.clone(), i32::from(*d)))?;
    }
    put(&o, "weekend", days.into_value())?;
    Ok(o.into_value())
}

// ---- the built-in prototypes ----

/// `Date.prototype.toLocale{,Date,Time}String`.
fn date_to_locale<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
    kind: LocaleStringKind,
) -> Result<Value<'js>> {
    // SAFETY: a value of this context.
    if !unsafe { qjs::JS_IsDate(this.as_raw()) } {
        return Err(Exception::throw_type(ctx, "this is not a Date object."));
    }
    let ms = to_number(ctx, this.clone())?;
    let l = locales(ctx, args.get(0))?;
    let o = Opts::new(ctx, args.get(1))?;
    let zone = default_zone(ctx)?;
    if ms.is_nan() {
        return string(ctx, "Invalid Date");
    }
    let r = DateTimeFormat::for_to_locale(kind, &l, &o, &zone).and_then(|f| f.format(ms));
    string(ctx, &o.done(r)?)
}

fn date_locale_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    date_to_locale(ctx, this, args, LocaleStringKind::DateTime)
}

fn date_locale_date_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    date_to_locale(ctx, this, args, LocaleStringKind::Date)
}

fn date_locale_time_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    date_to_locale(ctx, this, args, LocaleStringKind::Time)
}

/// `Number.prototype.toLocaleString` and `BigInt.prototype.toLocaleString`.
fn number_to_locale<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
    big: bool,
) -> Result<Value<'js>> {
    // The original `valueOf` unwraps a primitive or wrapper and throws for anything else.
    let value_of = kept(
        ctx,
        &*shared(ctx)?,
        if big {
            Keep::IntlBigValueOf
        } else {
            Keep::IntlNumValueOf
        },
    )?
    .ok_or_else(|| illegal(ctx))?;
    let v = call_fn(ctx, &value_of, this, &[])?;
    let x = if big {
        NumberInput::BigInt(to_string_lossy(v)?)
    } else {
        NumberInput::Number(v.get::<Coerced<f64>>()?.0)
    };
    let l = locales(ctx, args.get(0))?;
    let o = Opts::new(ctx, args.get(1))?;
    let r = NumberFormat::new(&l, &o).map(|f| f.format(&x));
    string(ctx, &o.done(r)?)
}

fn number_locale_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    number_to_locale(ctx, this, args, false)
}

fn bigint_locale_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    number_to_locale(ctx, this, args, true)
}

fn locale_compare<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    if this.is_undefined() || this.is_null() {
        return Err(Exception::throw_type(
            ctx,
            "String.prototype.localeCompare called on null or undefined",
        ));
    }
    let s = to_str(ctx, this.clone())?;
    let that = to_str(ctx, args.get(0))?;
    let l = locales(ctx, args.get(1))?;
    let o = Opts::new(ctx, args.get(2))?;
    let r = Collator::new(&l, &o).map(|c| c.compare(&s, &that));
    Ok(Value::new_int(ctx.clone(), o.done(r)?))
}

// ---- the rows ----

pub(crate) const MEMBERS: &[Member] = &[
    // ---- Intl ----
    Member::call(On::IntlNs, c"getCanonicalLocales", 1, get_canonical_locales),
    Member::call(On::IntlNs, c"supportedValuesOf", 1, supported_values_of),
    Member::ctor_or_func(On::IntlNs, c"DateTimeFormat", 0, new_dtf),
    Member::ctor_or_func(On::IntlNs, c"NumberFormat", 0, new_nf),
    Member::ctor(On::IntlNs, c"PluralRules", 0, new_pr),
    Member::ctor(On::IntlNs, c"RelativeTimeFormat", 0, new_rtf),
    Member::ctor(On::IntlNs, c"ListFormat", 0, new_lf),
    Member::ctor(On::IntlNs, c"DisplayNames", 2, new_dn),
    Member::ctor(On::IntlNs, c"DurationFormat", 0, new_dur),
    Member::ctor_or_func(On::IntlNs, c"Collator", 0, new_col),
    Member::ctor(On::IntlNs, c"Locale", 1, new_locale),
    // ---- shared ----
    Member::call(
        On::IntlStatic,
        c"supportedLocalesOf",
        1,
        supported_locales_of,
    ),
    Member::call(On::IntlResolved, c"resolvedOptions", 0, resolved_options),
    // ---- DateTimeFormat ----
    Member::get(On::IntlDtf, c"format", Read::Js(dtf_format_get)),
    Member::call(On::IntlDtf, c"formatToParts", 1, dtf_format_to_parts),
    Member::call(On::IntlDtf, c"formatRange", 2, dtf_format_range),
    Member::call(
        On::IntlDtf,
        c"formatRangeToParts",
        2,
        dtf_format_range_to_parts,
    ),
    // ---- NumberFormat ----
    Member::get(On::IntlNf, c"format", Read::Js(nf_format_get)),
    Member::call(On::IntlNf, c"formatToParts", 1, nf_format_to_parts),
    Member::call(On::IntlNf, c"formatRange", 2, nf_format_range),
    Member::call(
        On::IntlNf,
        c"formatRangeToParts",
        2,
        nf_format_range_to_parts,
    ),
    // ---- PluralRules ----
    Member::call(On::IntlPr, c"select", 1, pr_select),
    Member::call(On::IntlPr, c"selectRange", 2, pr_select_range),
    // ---- RelativeTimeFormat ----
    Member::call(On::IntlRtf, c"format", 2, rtf_format),
    Member::call(On::IntlRtf, c"formatToParts", 2, rtf_format_to_parts),
    // ---- ListFormat ----
    Member::call(On::IntlLf, c"format", 1, lf_format),
    Member::call(On::IntlLf, c"formatToParts", 1, lf_format_to_parts),
    // ---- DisplayNames ----
    Member::call(On::IntlDn, c"of", 1, dn_of),
    // ---- DurationFormat ----
    Member::call(On::IntlDur, c"format", 1, dur_format),
    Member::call(On::IntlDur, c"formatToParts", 1, dur_format_to_parts),
    // ---- Collator ----
    Member::get(On::IntlCollator, c"compare", Read::Js(col_compare_get)),
    // ---- Locale ----
    Member::get(On::IntlLocale, c"language", Read::Js(loc_language)),
    Member::get(On::IntlLocale, c"script", Read::Js(loc_script)),
    Member::get(On::IntlLocale, c"region", Read::Js(loc_region)),
    Member::get(On::IntlLocale, c"variants", Read::Js(loc_variants)),
    Member::get(On::IntlLocale, c"baseName", Read::Js(loc_base_name)),
    Member::get(On::IntlLocale, c"calendar", Read::Js(loc_calendar)),
    Member::get(On::IntlLocale, c"caseFirst", Read::Js(loc_case_first)),
    Member::get(On::IntlLocale, c"collation", Read::Js(loc_collation)),
    Member::get(On::IntlLocale, c"hourCycle", Read::Js(loc_hour_cycle)),
    Member::get(On::IntlLocale, c"numeric", Read::Js(loc_numeric)),
    Member::get(
        On::IntlLocale,
        c"numberingSystem",
        Read::Js(loc_numbering_system),
    ),
    Member::get(
        On::IntlLocale,
        c"firstDayOfWeek",
        Read::Js(loc_first_day_of_week),
    ),
    Member::call(On::IntlLocale, c"toString", 0, loc_to_string),
    Member::call(On::IntlLocale, c"maximize", 0, loc_maximize),
    Member::call(On::IntlLocale, c"minimize", 0, loc_minimize),
    Member::call(On::IntlLocale, c"getCalendars", 0, loc_calendars),
    Member::call(On::IntlLocale, c"getCollations", 0, loc_collations),
    Member::call(On::IntlLocale, c"getHourCycles", 0, loc_hour_cycles),
    Member::call(
        On::IntlLocale,
        c"getNumberingSystems",
        0,
        loc_numbering_systems,
    ),
    Member::call(On::IntlLocale, c"getTimeZones", 0, loc_time_zones),
    Member::call(On::IntlLocale, c"getTextInfo", 0, loc_text_info),
    Member::call(On::IntlLocale, c"getWeekInfo", 0, loc_week_info),
    // ---- the built-in prototypes ----
    Member::call(On::IntlDate, c"toLocaleString", 0, date_locale_string),
    Member::call(
        On::IntlDate,
        c"toLocaleDateString",
        0,
        date_locale_date_string,
    ),
    Member::call(
        On::IntlDate,
        c"toLocaleTimeString",
        0,
        date_locale_time_string,
    ),
    Member::call(On::IntlNumber, c"toLocaleString", 0, number_locale_string),
    Member::call(On::IntlBigInt, c"toLocaleString", 0, bigint_locale_string),
    Member::call(On::IntlString, c"localeCompare", 1, locale_compare),
];

// ---- installing ----

/// One constructor of `Intl`.
struct Ctor {
    name: &'static str,
    /// Where its prototype is kept.
    keep: Keep,
    /// The prototype's rows.
    on: On,
    /// Has `resolvedOptions` (and so `supportedLocalesOf` is on its constructor).
    formatter: bool,
}

/// In [`Tag`] order.
const CLASSES: [Ctor; 9] = [
    Ctor {
        name: "DateTimeFormat",
        keep: Keep::IntlDtf,
        on: On::IntlDtf,
        formatter: true,
    },
    Ctor {
        name: "NumberFormat",
        keep: Keep::IntlNf,
        on: On::IntlNf,
        formatter: true,
    },
    Ctor {
        name: "PluralRules",
        keep: Keep::IntlPr,
        on: On::IntlPr,
        formatter: true,
    },
    Ctor {
        name: "RelativeTimeFormat",
        keep: Keep::IntlRtf,
        on: On::IntlRtf,
        formatter: true,
    },
    Ctor {
        name: "ListFormat",
        keep: Keep::IntlLf,
        on: On::IntlLf,
        formatter: true,
    },
    Ctor {
        name: "DisplayNames",
        keep: Keep::IntlDn,
        on: On::IntlDn,
        formatter: true,
    },
    Ctor {
        name: "DurationFormat",
        keep: Keep::IntlDur,
        on: On::IntlDur,
        formatter: true,
    },
    Ctor {
        name: "Collator",
        keep: Keep::IntlCollator,
        on: On::IntlCollator,
        formatter: true,
    },
    Ctor {
        name: "Locale",
        keep: Keep::IntlLocale,
        on: On::IntlLocale,
        formatter: false,
    },
];

// What the last install added to the JS heap, after a collection (tests).
#[cfg(test)]
thread_local! {
    static INSTALL_COST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Bytes the `Intl` install left on the JS heap on this thread (tests).
#[cfg(test)]
pub(crate) fn install_cost() -> usize {
    INSTALL_COST.with(|c| c.get())
}

/// Collects, then the JS heap's live bytes by the meter (tests).
#[cfg(test)]
fn live(ctx: &Ctx, s: &Shared) -> usize {
    // SAFETY: the runtime is alive; a collection may run from a native function.
    unsafe { qjs::JS_RunGC(qjs::JS_GetRuntime(ctx.as_raw().as_ptr())) };
    s.meter.used()
}

/// Defines `Intl` and replaces `toLocaleString` and `localeCompare` on the built-ins.
pub(crate) fn install(ctx: &Ctx, s: &std::rc::Rc<Shared>) -> Result<()> {
    #[cfg(test)]
    let before = live(ctx, s);
    install_all(ctx, s)?;
    #[cfg(test)]
    INSTALL_COST.with(|c| c.set(live(ctx, s).saturating_sub(before)));
    Ok(())
}

fn install_all(ctx: &Ctx, s: &std::rc::Rc<Shared>) -> Result<()> {
    let g = ctx.globals();
    let symbol: Object = g.get("Symbol")?;
    let tag: Value = symbol.get("toStringTag")?;
    let intl = Object::new(ctx.clone())?;
    table::install(ctx, &intl, On::IntlNs)?;
    intl.prop(tag.clone(), Property::from("Intl").configurable())?;
    for class in &CLASSES {
        let ctor: Object = intl.get(class.name)?;
        let proto = Object::new(ctx.clone())?;
        ctor.prop("prototype", Property::from(proto.clone()))?;
        proto.prop(
            "constructor",
            Property::from(ctor.clone()).writable().configurable(),
        )?;
        proto.prop(
            tag.clone(),
            Property::from(format!("Intl.{}", class.name)).configurable(),
        )?;
        table::install(ctx, &proto, class.on)?;
        if class.formatter {
            table::install(ctx, &proto, On::IntlResolved)?;
            table::install(ctx, &ctor, On::IntlStatic)?;
        }
        keep(ctx, s, class.keep, proto.into_value());
    }
    // The members are replaced, which QuickJS does not do for a row: remove them first.
    for (global, on, names) in [
        (
            "Date",
            On::IntlDate,
            &["toLocaleString", "toLocaleDateString", "toLocaleTimeString"][..],
        ),
        ("Number", On::IntlNumber, &["toLocaleString"][..]),
        ("BigInt", On::IntlBigInt, &["toLocaleString"][..]),
        ("String", On::IntlString, &["localeCompare"][..]),
    ] {
        let Some(ctor) = g.get::<_, Option<Object>>(global)? else {
            continue;
        };
        let proto: Object = ctor.get("prototype")?;
        if global == "Number" {
            keep(ctx, s, Keep::IntlNumValueOf, proto.get("valueOf")?);
        } else if global == "BigInt" {
            keep(ctx, s, Keep::IntlBigValueOf, proto.get("valueOf")?);
        }
        for n in names {
            proto.remove(*n)?;
        }
        table::install(ctx, &proto, on)?;
    }
    g.prop("Intl", Property::from(intl).writable().configurable())?;
    Ok(())
}
