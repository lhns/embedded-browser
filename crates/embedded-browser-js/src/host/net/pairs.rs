//! `Headers`, `URLSearchParams` and `FormData`: one ordered list of name and value pairs, and the
//! members they share.

use rquickjs::{Array, Ctx, Exception, Result, Symbol, Value};

use super::super::table::{Argv, string, to_string as text_of};
use super::{Data, Proto, boolean, call, is_pairs, make, me, native, null, undefined};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Headers,
    Params,
    Form,
}

pub(crate) struct Pairs<'js> {
    pub(crate) kind: Kind,
    pub(crate) list: Vec<(String, String)>,
    /// The `URL` whose query this is (`url.searchParams`): changes are written back to it.
    pub(crate) owner: Option<Value<'js>>,
}

/// `a=1&b=2`, percent-encoded as `application/x-www-form-urlencoded`.
pub(crate) fn urlencode(list: &[(String, String)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    s.extend_pairs(list);
    s.finish()
}

/// The entries as an iteration sees them: a `Headers` combines repeated names (joined with
/// ", ") and sorts by name.
fn snapshot(p: &Pairs) -> Vec<(String, String)> {
    if p.kind != Kind::Headers {
        return p.list.clone();
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in &p.list {
        match out.iter_mut().find(|(n, _)| n == k) {
            Some((_, joined)) => {
                joined.push_str(", ");
                joined.push_str(v);
            }
            None => out.push((k.clone(), v.clone())),
        }
    }
    sort_by_name(&mut out);
    out
}

/// A stable sort by name; lists are short, and this is smaller than `sort_by`.
fn sort_by_name(v: &mut [(String, String)]) {
    for i in 1..v.len() {
        let mut j = i;
        while j > 0 && v[j - 1].0 > v[j].0 {
            v.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// An RFC 7230 token: what header names and WebSocket subprotocols are made of.
pub(crate) fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Whether a header may be sent: a token name, and a (trimmed) value with no CR, LF or NUL,
/// which would otherwise end the header line and inject another.
pub(crate) fn valid_header(name: &str, value: &str) -> bool {
    is_token(name) && !value.contains(['\r', '\n', '\0'])
}

fn name_of(p: &Pairs, name: String) -> String {
    if p.kind == Kind::Headers {
        name.to_ascii_lowercase()
    } else {
        name
    }
}

fn value_of(p: &Pairs, value: String) -> String {
    if p.kind == Kind::Headers {
        value.trim().to_owned()
    } else {
        value
    }
}

/// Appends `list` to a new pairs object's list from an `init` value: a string (query), another
/// pairs object, a sequence of `[name, value]` or a record.
fn fill<'js>(
    ctx: &Ctx<'js>,
    kind: Kind,
    init: &Value<'js>,
    list: &mut Vec<(String, String)>,
) -> Result<()> {
    if init.is_undefined() || init.is_null() {
        return Ok(());
    }
    if let Some(other) = is_pairs(init) {
        if let Data::Pairs(p) = &other.borrow().data {
            list.extend(snapshot(p));
        }
        return Ok(());
    }
    if kind == Kind::Params && init.is_string() {
        let q = text_of(init.clone())?;
        list.extend(url::form_urlencoded::parse(q.trim_start_matches('?').as_bytes()).into_owned());
        return Ok(());
    }
    let Some(obj) = init.as_object() else {
        return if kind == Kind::Params {
            list.extend(
                url::form_urlencoded::parse(text_of(init.clone())?.as_bytes()).into_owned(),
            );
            Ok(())
        } else {
            Err(Exception::throw_type(ctx, "not a sequence or record"))
        };
    };
    if let Some(items) = obj.as_array() {
        for item in items.iter::<Value>() {
            let pair = item?;
            let Some(pair) = pair.as_array() else {
                return Err(Exception::throw_type(
                    ctx,
                    "each entry needs a name and a value",
                ));
            };
            if pair.len() != 2 {
                return Err(Exception::throw_type(
                    ctx,
                    "each entry needs a name and a value",
                ));
            }
            list.push((text_of(pair.get(0)?)?, text_of(pair.get(1)?)?));
        }
    } else {
        for k in obj.keys::<String>() {
            let k = k?;
            let v: Value = obj.get(k.as_str())?;
            list.push((k, text_of(v)?));
        }
    }
    Ok(())
}

/// `Headers` init (a record, a sequence or another `Headers`) as a normalised list.
pub(crate) fn collect_headers<'js>(
    ctx: &Ctx<'js>,
    init: &Value<'js>,
) -> Result<Vec<(String, String)>> {
    let mut list = Vec::new();
    fill(ctx, Kind::Headers, init, &mut list)?;
    for (k, v) in &mut list {
        *k = k.to_ascii_lowercase();
        *v = v.trim().to_owned();
        if !valid_header(k, v) {
            return Err(Exception::throw_type(ctx, "invalid header name or value"));
        }
    }
    Ok(list)
}

fn build<'js>(ctx: &Ctx<'js>, kind: Kind, init: Value<'js>, proto: Proto) -> Result<Value<'js>> {
    let mut list = Vec::new();
    if kind == Kind::Headers {
        list = collect_headers(ctx, &init)?;
    } else {
        fill(ctx, kind, &init, &mut list)?;
    }
    let p = Pairs {
        kind,
        list,
        owner: None,
    };
    Ok(make(ctx, proto, Data::Pairs(p))?.into_value())
}

pub(crate) fn new_headers<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    build(ctx, Kind::Headers, args.get(0), Proto::Headers)
}

pub(crate) fn new_params<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    build(ctx, Kind::Params, args.get(0), Proto::Params)
}

/// `new FormData(form)`: the form's successful controls.
pub(crate) fn new_form<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let form = args.get(0);
    let list = if form.is_undefined() {
        Vec::new()
    } else {
        let Some(node) = super::super::bind::node_handle(&form) else {
            return Err(Exception::throw_type(ctx, "not a form"));
        };
        super::super::bind::dom(ctx, |cx| form_entries(&*cx.dom, node))?
    };
    let p = Pairs {
        kind: Kind::Form,
        list,
        owner: None,
    };
    Ok(make(ctx, Proto::Form, Data::Pairs(p))?.into_value())
}

/// The name and value of each control of `form` that a submission would send (no files, no
/// buttons, unchecked boxes and radios left out).
fn form_entries(
    dom: &dyn embedded_browser::Dom,
    form: embedded_browser::NodeHandle,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(controls) = dom.query_selector_all(form, "input, select, textarea") else {
        return out;
    };
    for c in controls {
        let Some(name) = dom.attr(c, "name").filter(|n| !n.is_empty()) else {
            continue;
        };
        if dom.attr(c, "disabled").is_some() {
            continue;
        }
        let tag = dom.tag(c).unwrap_or_default();
        let kind = dom.attr(c, "type").unwrap_or_default().to_ascii_lowercase();
        let value = match tag.as_str() {
            "select" => {
                let options = dom.query_selector_all(c, "option").unwrap_or_default();
                let chosen = options
                    .iter()
                    .find(|o| dom.attr(**o, "selected").is_some())
                    .or(options.first());
                match chosen {
                    Some(&o) => dom.attr(o, "value").unwrap_or_else(|| dom.text(o)),
                    None => continue,
                }
            }
            "textarea" => dom.value(c).unwrap_or_else(|| dom.text(c)),
            _ => match kind.as_str() {
                "submit" | "button" | "reset" | "image" | "file" => continue,
                "checkbox" | "radio" => {
                    if dom.checked(c) != Some(true) {
                        continue;
                    }
                    dom.attr(c, "value").unwrap_or_else(|| "on".into())
                }
                _ => dom.value(c).unwrap_or_default(),
            },
        };
        out.push((name, value));
    }
    out
}

/// Writes a `searchParams` change back to its URL.
fn write_back<'js>(
    ctx: &Ctx<'js>,
    owner: Option<Value<'js>>,
    list: &[(String, String)],
) -> Result<()> {
    if let Some(owner) = owner {
        super::urls::set_query(ctx, &owner, &urlencode(list))?;
    }
    Ok(())
}

/// Runs `$body` on the pairs `$p` of `$this`, then writes the list back to the owning URL.
macro_rules! edit {
    ($ctx:expr, $this:expr, $p:ident, $body:block) => {{
        let cell = native($this)?;
        let mut guard = cell.borrow_mut();
        let Data::Pairs($p) = &mut guard.data else {
            return Err(Exception::throw_type($ctx, "Illegal invocation"));
        };
        $body;
        let (owner, list) = ($p.owner.clone(), $p.list.clone());
        drop(guard);
        write_back($ctx, owner, &list)?;
    }};
}

pub(crate) fn append<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (k, v) = (args.string(0)?, args.string(1)?);
    edit!(ctx, this, p, {
        let (k, v) = (name_of(p, k), value_of(p, v));
        if p.kind == Kind::Headers && !valid_header(&k, &v) {
            return Err(Exception::throw_type(ctx, "invalid header name or value"));
        }
        p.list.push((k, v));
    });
    undefined(ctx)
}

pub(crate) fn delete<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let k = args.string(0)?;
    edit!(ctx, this, p, {
        let k = name_of(p, k);
        p.list.retain(|(n, _)| *n != k);
    });
    undefined(ctx)
}

pub(crate) fn set<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (k, v) = (args.string(0)?, args.string(1)?);
    edit!(ctx, this, p, {
        let (k, v) = (name_of(p, k), value_of(p, v));
        if p.kind == Kind::Headers && !valid_header(&k, &v) {
            return Err(Exception::throw_type(ctx, "invalid header name or value"));
        }
        match p.list.iter().position(|(n, _)| *n == k) {
            Some(i) => {
                p.list[i].1 = v;
                let mut seen = 0;
                p.list.retain(|(n, _)| {
                    seen += usize::from(*n == k);
                    *n != k || seen == 1
                });
            }
            None => p.list.push((k, v)),
        }
    });
    undefined(ctx)
}

pub(crate) fn sort<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    edit!(ctx, this, p, {
        sort_by_name(&mut p.list);
    });
    undefined(ctx)
}

pub(crate) fn get<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let k = args.string(0)?;
    me!(ctx, this, Pairs(p));
    let k = name_of(p, k);
    let all: Vec<&str> = p
        .list
        .iter()
        .filter(|(n, _)| *n == k)
        .map(|(_, v)| v.as_str())
        .collect();
    match all.first() {
        None => null(ctx),
        Some(_) if p.kind == Kind::Headers => string(ctx, &all.join(", ")),
        Some(v) => string(ctx, v),
    }
}

pub(crate) fn get_all<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let k = args.string(0)?;
    me!(ctx, this, Pairs(p));
    let k = name_of(p, k);
    let out = Array::new(ctx.clone())?;
    for (i, (_, v)) in p.list.iter().filter(|(n, _)| *n == k).enumerate() {
        out.set(i, v.as_str())?;
    }
    Ok(out.into_value())
}

pub(crate) fn has<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let k = args.string(0)?;
    me!(ctx, this, Pairs(p));
    let k = name_of(p, k);
    boolean(ctx, p.list.iter().any(|(n, _)| *n == k))
}

pub(crate) fn to_string<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    me!(ctx, this, Pairs(p));
    string(ctx, &urlencode(&p.list))
}

/// `forEach(callback, thisArg)`: `callback(value, name, object)`.
pub(crate) fn for_each<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let Some(f) = args.function(0)? else {
        return Err(Exception::throw_type(ctx, "not a function"));
    };
    let entries = {
        me!(ctx, this, Pairs(p));
        snapshot(p)
    };
    for (k, v) in entries {
        call(
            ctx,
            &f,
            args.get(1),
            &[string(ctx, &v)?, string(ctx, &k)?, this.clone()],
        )?;
    }
    undefined(ctx)
}

/// An array's iterator over `items`.
fn iterator<'js>(ctx: &Ctx<'js>, items: Array<'js>) -> Result<Value<'js>> {
    let make: Value = items.as_object().get(Symbol::iterator(ctx.clone()))?;
    let Some(f) = make.as_function() else {
        return undefined(ctx);
    };
    call(ctx, f, items.into_value(), &[])
}

fn list_with<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    pick: fn(&Ctx<'js>, &str, &str) -> Result<Value<'js>>,
) -> Result<Value<'js>> {
    let entries = {
        me!(ctx, this, Pairs(p));
        snapshot(p)
    };
    let out = Array::new(ctx.clone())?;
    for (i, (k, v)) in entries.iter().enumerate() {
        out.set(i, pick(ctx, k, v)?)?;
    }
    iterator(ctx, out)
}

pub(crate) fn keys<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    list_with(ctx, this, |ctx, k, _| string(ctx, k))
}

pub(crate) fn values<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    list_with(ctx, this, |ctx, _, v| string(ctx, v))
}

pub(crate) fn entries<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    list_with(ctx, this, |ctx, k, v| {
        let pair = Array::new(ctx.clone())?;
        pair.set(0, k)?;
        pair.set(1, v)?;
        Ok(pair.into_value())
    })
}

// ---- for the other interfaces ----

/// A `Headers` object made from a list.
pub(crate) fn headers_from<'js>(ctx: &Ctx<'js>, list: Vec<(String, String)>) -> Result<Value<'js>> {
    let p = Pairs {
        kind: Kind::Headers,
        list,
        owner: None,
    };
    Ok(make(ctx, Proto::Headers, Data::Pairs(p))?.into_value())
}

/// The pairs of a `Headers`, `URLSearchParams` or `FormData` value.
pub(crate) fn list_of(v: &Value) -> Option<(Kind, Vec<(String, String)>)> {
    let c = is_pairs(v)?;
    let b = c.borrow();
    match &b.data {
        Data::Pairs(p) => Some((p.kind, p.list.clone())),
        _ => None,
    }
}

/// A `URLSearchParams` for `url.searchParams`.
pub(crate) fn params_for<'js>(
    ctx: &Ctx<'js>,
    owner: Value<'js>,
    list: Vec<(String, String)>,
) -> Result<Value<'js>> {
    let p = Pairs {
        kind: Kind::Params,
        list,
        owner: Some(owner),
    };
    Ok(make(ctx, Proto::Params, Data::Pairs(p))?.into_value())
}

/// Replaces the list of a `URLSearchParams` (its URL's query changed).
pub(crate) fn replace(params: &Value, list: Vec<(String, String)>) {
    if let Some(c) = is_pairs(params)
        && let Data::Pairs(p) = &mut c.borrow_mut().data
    {
        p.list = list;
    }
}

/// `multipart/form-data` for a `FormData`: the body and its `Content-Type`.
pub(crate) fn multipart(list: &[(String, String)]) -> (Vec<u8>, String) {
    let boundary = "----eb-form-boundary-0123456789abcdef";
    let mut body = Vec::new();
    for (k, v) in list {
        let k = k.replace('"', "%22").replace(['\r', '\n'], " ");
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (body, format!("multipart/form-data; boundary={boundary}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlencoding_and_multipart() {
        let list = vec![
            ("a b".to_owned(), "1&2".to_owned()),
            ("c".to_owned(), "\u{e9}".to_owned()),
        ];
        assert_eq!(urlencode(&list), "a+b=1%262&c=%C3%A9");
        let (body, ct) = multipart(&list);
        let body = String::from_utf8(body).unwrap();
        assert!(ct.starts_with("multipart/form-data; boundary="));
        assert!(body.contains("name=\"a b\"\r\n\r\n1&2\r\n"));
        assert!(body.ends_with("--\r\n"));
    }

    #[test]
    fn headers_combine_and_sort() {
        let p = Pairs {
            kind: Kind::Headers,
            list: vec![
                ("x-b".into(), "1".into()),
                ("a".into(), "z".into()),
                ("x-b".into(), "2".into()),
            ],
            owner: None,
        };
        assert_eq!(
            snapshot(&p),
            [
                ("a".to_owned(), "z".to_owned()),
                ("x-b".to_owned(), "1, 2".to_owned())
            ]
        );
    }
}
