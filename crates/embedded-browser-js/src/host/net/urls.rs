//! `URL` over the `url` crate the core already links.

use rquickjs::{Ctx, Exception, Result, Value};
use url::Url;

use super::super::table::{Argv, string, to_string};
use super::{Data, Proto, make, me, pairs};

pub(crate) struct UrlData<'js> {
    pub(crate) url: Url,
    /// `url.searchParams`, once asked for.
    pub(crate) params: Option<Value<'js>>,
}

pub(crate) fn new_url<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let input = args.string(0)?;
    let base = args.get(1);
    let parsed = if base.is_undefined() {
        Url::parse(&input)
    } else {
        Url::parse(&to_string(base)?).and_then(|b| b.join(&input))
    };
    let url = parsed.map_err(|_| Exception::throw_type(ctx, &format!("Invalid URL: {input}")))?;
    Ok(make(ctx, Proto::Url, Data::Url(UrlData { url, params: None }))?.into_value())
}

/// A string member: `f` of the URL.
fn part<'js>(ctx: &Ctx<'js>, this: &Value<'js>, f: fn(&Url) -> String) -> Result<Value<'js>> {
    me!(ctx, this, Url(u));
    string(ctx, &f(&u.url))
}

/// A member's setter: `f` on the URL with the string value; a refused change is ignored, as
/// in browsers. `params` is true when the query changes.
fn change<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    v: Value<'js>,
    f: fn(&mut Url, &str),
) -> Result<()> {
    let s = to_string(v)?;
    let params = {
        me!(ctx, this, Url(u));
        let before = u.url.query().map(str::to_owned);
        f(&mut u.url, &s);
        if u.url.query().map(str::to_owned) == before {
            None
        } else {
            u.params.clone().map(|p| (p, query_pairs(&u.url)))
        }
    };
    if let Some((p, list)) = params {
        pairs::replace(&p, list);
    }
    Ok(())
}

fn query_pairs(u: &Url) -> Vec<(String, String)> {
    u.query_pairs().into_owned().collect()
}

pub(crate) fn href<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| u.as_str().to_owned())
}

pub(crate) fn to_string_call<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    href(ctx, this)
}

pub(crate) fn set_href<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let s = to_string(v)?;
    let new =
        Url::parse(&s).map_err(|_| Exception::throw_type(ctx, &format!("Invalid URL: {s}")))?;
    let params = {
        me!(ctx, this, Url(u));
        u.url = new;
        u.params.clone().map(|p| (p, query_pairs(&u.url)))
    };
    if let Some((p, list)) = params {
        pairs::replace(&p, list);
    }
    Ok(())
}

pub(crate) fn origin<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| u.origin().ascii_serialization())
}

pub(crate) fn protocol<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| format!("{}:", u.scheme()))
}

pub(crate) fn set_protocol<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let _ = u.set_scheme(s.trim_end_matches(':'));
    })
}

pub(crate) fn username<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| u.username().to_owned())
}

pub(crate) fn set_username<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let _ = u.set_username(s);
    })
}

pub(crate) fn password<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| u.password().unwrap_or("").to_owned())
}

pub(crate) fn set_password<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let _ = u.set_password(Some(s).filter(|s| !s.is_empty()));
    })
}

pub(crate) fn hostname<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| u.host_str().unwrap_or("").to_owned())
}

pub(crate) fn set_hostname<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let _ = u.set_host(Some(s));
    })
}

pub(crate) fn host<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => String::new(),
    })
}

pub(crate) fn set_host<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let (h, port) = s.rsplit_once(':').unwrap_or((s, ""));
        if u.set_host(Some(h)).is_ok()
            && let Ok(p) = port.parse::<u16>()
        {
            let _ = u.set_port(Some(p));
        }
    })
}

pub(crate) fn port<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| {
        u.port().map(|p| p.to_string()).unwrap_or_default()
    })
}

pub(crate) fn set_port<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let _ = u.set_port(s.parse().ok());
    })
}

pub(crate) fn pathname<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| u.path().to_owned())
}

pub(crate) fn set_pathname<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| u.set_path(s))
}

pub(crate) fn search<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| match u.query() {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    })
}

pub(crate) fn set_search<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let q = s.trim_start_matches('?');
        u.set_query(Some(q).filter(|q| !q.is_empty()));
    })
}

pub(crate) fn hash<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    part(ctx, this, |u| match u.fragment() {
        Some(f) if !f.is_empty() => format!("#{f}"),
        _ => String::new(),
    })
}

pub(crate) fn set_hash<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    change(ctx, this, v, |u, s| {
        let f = s.trim_start_matches('#');
        u.set_fragment(Some(f).filter(|f| !f.is_empty()));
    })
}

/// `url.searchParams`: one live object per URL.
pub(crate) fn search_params<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let list = {
        me!(ctx, this, Url(u));
        if let Some(p) = &u.params {
            return Ok(p.clone());
        }
        query_pairs(&u.url)
    };
    let params = pairs::params_for(ctx, this.clone(), list)?;
    me!(ctx, this, Url(u));
    u.params = Some(params.clone());
    Ok(params)
}

/// A `searchParams` change: the URL's query is now `query`.
pub(crate) fn set_query<'js>(ctx: &Ctx<'js>, owner: &Value<'js>, query: &str) -> Result<()> {
    me!(ctx, owner, Url(u));
    u.url.set_query(Some(query).filter(|q| !q.is_empty()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use url::Url;

    #[test]
    fn query_pairs_round_trip() {
        let u = Url::parse("http://h/p?a=1&b=x%20y&a=2").unwrap();
        let list: Vec<_> = super::query_pairs(&u);
        assert_eq!(list[1], ("b".to_owned(), "x y".to_owned()));
        assert_eq!(super::pairs::urlencode(&list), "a=1&b=x+y&a=2");
    }
}
