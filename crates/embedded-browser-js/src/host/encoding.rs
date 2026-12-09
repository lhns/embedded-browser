//! `TextEncoder` and `TextDecoder`, UTF-8 only (docs/js/web-apis.md): the Encoding standard's
//! one required encoding, which is what pages construct them for. Another label is a
//! `RangeError`, as for an encoding a browser lacks.

use rquickjs::{Class, Ctx, Exception, Object, TypedArray, Value};

type Result<T, E = rquickjs::Error> = std::result::Result<T, E>;

use super::bind::{If, On, shared};
use super::events;
use super::net::bytes_of;
use super::node::{self, NodeObj, Wrapper};
use super::table::{self, Argv, Member, Read, string, to_string, truthy};

pub(crate) const MEMBERS: &[Member] = &[
    Member::get(On::TextEncoder, c"encoding", Read::Js(utf8)),
    Member::call(On::TextEncoder, c"encode", 0, encode),
    Member::call(On::TextEncoder, c"encodeInto", 2, encode_into),
    Member::get(On::TextDecoder, c"encoding", Read::Js(utf8)),
    Member::get(On::TextDecoder, c"fatal", Read::Js(|c, t| flag(c, t, "f"))),
    Member::get(
        On::TextDecoder,
        c"ignoreBOM",
        Read::Js(|c, t| flag(c, t, "b")),
    ),
    Member::call(On::TextDecoder, c"decode", 0, decode),
];

fn utf8<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, "utf-8")
}

/// An instance of `i` for `new.target`: a wrapper without a node, its state in its data.
fn instance<'js>(ctx: &Ctx<'js>, target: &Value<'js>, i: If) -> Result<Wrapper<'js>> {
    let proto = match target.as_object().map(|t| table::prop(t, "prototype")) {
        Some(Ok(p)) if p.is_object() => p.into_object(),
        _ => None,
    };
    let proto = match proto {
        Some(p) => p,
        None => node::proto(ctx, &*shared(ctx)?, i)?,
    };
    Class::instance_proto(NodeObj::window(), proto)
}

pub(crate) fn new_encoder<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    _args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Ok(instance(ctx, target, If::TextEncoder)?.into_value())
}

/// `new TextDecoder(label = 'utf-8', {fatal, ignoreBOM})`.
pub(crate) fn new_decoder<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let label = match args.get(0) {
        v if v.is_undefined() => "utf-8".to_owned(),
        v => to_string(v)?.trim().to_ascii_lowercase(),
    };
    if !matches!(label.as_str(), "utf-8" | "utf8" | "unicode-1-1-utf-8") {
        return Err(Exception::throw_range(
            ctx,
            &format!("TextDecoder: encoding '{label}' is not supported"),
        ));
    }
    let o = instance(ctx, target, If::TextDecoder)?;
    let data = events::data(ctx, &o)?;
    if let Some(opts) = args.get(1).into_object() {
        for (key, slot) in [("fatal", "f"), ("ignoreBOM", "b")] {
            let on = truthy(&table::prop(&opts, key)?);
            table::put(&data, slot, Value::new_bool(ctx.clone(), on))?;
        }
    }
    Ok(o.into_value())
}

/// The decoder's data; a TypeError for anything else.
fn data_of<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Object<'js>> {
    let w =
        Wrapper::from_value(this).map_err(|_| Exception::throw_type(ctx, "not a TextDecoder"))?;
    events::data(ctx, &w)
}

fn flag<'js>(ctx: &Ctx<'js>, this: &Value<'js>, slot: &str) -> Result<Value<'js>> {
    let on = truthy(&table::prop(&data_of(ctx, this)?, slot)?);
    Ok(Value::new_bool(ctx.clone(), on))
}

/// `encode(text)`: its UTF-8 bytes in a new `Uint8Array`.
fn encode<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let text = match args.get(0) {
        v if v.is_undefined() => String::new(),
        v => to_string(v)?,
    };
    Ok(TypedArray::<u8>::new(ctx.clone(), text.into_bytes())?.into_value())
}

/// `encodeInto(text, bytes)`: as much of `text` as fits, whole characters only; `read` counts
/// UTF-16 code units.
fn encode_into<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let text = to_string(args.get(0))?;
    let not = || Exception::throw_type(ctx, "encodeInto: not a Uint8Array");
    let dest = args.get(1);
    let arr = TypedArray::<u8>::from_value(dest).map_err(|_| not())?;
    let mut raw = arr.as_raw().ok_or_else(not)?;
    // SAFETY: the buffer is live and not detached (as_raw), and no JS runs while it is written.
    let out = unsafe { raw.as_mut() };
    let (mut read, mut written) = (0usize, 0usize);
    for c in text.chars() {
        let n = c.len_utf8();
        if written + n > out.len() {
            break;
        }
        c.encode_utf8(&mut out[written..written + n]);
        written += n;
        read += c.len_utf16();
    }
    let o = Object::new(ctx.clone())?;
    table::put(&o, "read", Value::new_number(ctx.clone(), read as f64))?;
    table::put(
        &o,
        "written",
        Value::new_number(ctx.clone(), written as f64),
    )?;
    Ok(o.into_value())
}

/// `decode(bytes, {stream})`: UTF-8 with U+FFFD for bad bytes (a TypeError when `fatal`), the
/// BOM dropped unless `ignoreBOM`. With `stream`, an incomplete last character waits for the
/// next call.
fn decode<'js>(ctx: &Ctx<'js>, this: &Value<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let data = data_of(ctx, this)?;
    let input = args.get(0);
    let mut bytes = match input.is_undefined() {
        true => Vec::new(),
        false => bytes_of(&input).ok_or_else(|| {
            Exception::throw_type(ctx, "decode: not an ArrayBuffer or a view of one")
        })?,
    };
    let stream = args
        .get(1)
        .into_object()
        .map(|o| table::prop(&o, "stream").map(|v| truthy(&v)))
        .transpose()?
        .unwrap_or(false);
    // Bytes an earlier streaming call left (`p`), and whether the stream has begun (`s`).
    if let Some(held) = bytes_of(&table::prop(&data, "p")?) {
        bytes.splice(0..0, held);
    }
    let begun = truthy(&table::prop(&data, "s")?);
    let mut keep = 0;
    if stream && let Err(e) = std::str::from_utf8(&bytes) {
        if e.error_len().is_none() {
            keep = bytes.len() - e.valid_up_to();
        }
    }
    let held = bytes.split_off(bytes.len() - keep);
    match held.is_empty() {
        true => table::put(&data, "p", Value::new_undefined(ctx.clone()))?,
        false => table::put(&data, "p", super::net::buffer(ctx, &held)?)?,
    }
    let bom = !begun && !truthy(&table::prop(&data, "b")?) && bytes.starts_with(b"\xEF\xBB\xBF");
    let body = if bom { &bytes[3..] } else { &bytes[..] };
    table::put(&data, "s", Value::new_bool(ctx.clone(), stream))?;
    let text = match std::str::from_utf8(body) {
        Ok(t) => std::borrow::Cow::Borrowed(t),
        Err(_) if truthy(&table::prop(&data, "f")?) => {
            return Err(Exception::throw_type(ctx, "decode: invalid UTF-8"));
        }
        Err(_) => String::from_utf8_lossy(body),
    };
    string(ctx, &text)
}
