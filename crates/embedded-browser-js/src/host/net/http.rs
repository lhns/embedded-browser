//! `fetch`, `Request`, `Response`, `AbortController`, `AbortSignal` and `XMLHttpRequest` (async
//! only), over the core's `HostNet`.

use std::rc::Rc;

use embedded_browser::{JsMeter, Method, NetError, ReqId, Request, Response};
use rquickjs::{Class, Ctx, Exception, Object, Persistent, Promise, Result, Value};

use super::super::Shared;
use super::super::table::{Argv, string, to_string};
use super::pairs::{self, Kind};
use super::{
    Data, Inbound, Native, Pending, Proto, What, boolean, buffer, bytes_of, call, error_value,
    fire, int, make, me, null, resolve, settled, undefined,
};

/// A response body, counted in the JS heap's meter while it lives (it is kept as bytes, outside
/// the JS heap, until a script reads it).
pub(crate) struct Body {
    bytes: Vec<u8>,
    meter: JsMeter,
}

impl Body {
    /// `None` when the JS heap has no room for it.
    pub(crate) fn new(bytes: Vec<u8>, meter: &JsMeter) -> Option<Self> {
        if !meter.fits(bytes.len()) {
            return None;
        }
        meter.add(bytes.len());
        Some(Self {
            bytes,
            meter: meter.clone(),
        })
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        self.meter.sub(self.bytes.len());
    }
}

pub(crate) struct Signal<'js> {
    aborted: bool,
    pub(crate) reason: Value<'js>,
    id: u64,
}

pub(crate) struct Req<'js> {
    url: String,
    method: String,
    pub(crate) headers: Value<'js>,
    body: Option<Vec<u8>>,
    pub(crate) signal: Value<'js>,
}

pub(crate) struct Resp<'js> {
    status: u16,
    url: String,
    pub(crate) headers: Value<'js>,
    body: Option<Body>,
    used: bool,
}

pub(crate) struct Xhr<'js> {
    state: u8,
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    /// `send` was called and the request has not finished.
    sent: bool,
    /// The request in flight.
    id: Option<u64>,
    timeout: u32,
    response_type: String,
    credentials: bool,
    status: u16,
    resp_url: String,
    resp_headers: Vec<(String, String)>,
    body: Option<Body>,
    /// `response` for `json`, parsed once.
    pub(crate) parsed: Option<Value<'js>>,
    pub(crate) upload: Option<Value<'js>>,
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

fn method_of(name: &str) -> Option<Method> {
    Some(match name.to_ascii_uppercase().as_str() {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "PATCH" => Method::Patch,
        "HEAD" => Method::Head,
        "OPTIONS" => Method::Options,
        _ => return None,
    })
}

fn meter(ctx: &Ctx) -> Result<JsMeter> {
    Ok(super::shared(ctx)?.net.borrow().meter.clone())
}

/// The body of a `fetch`, `send` or `Response` and the content type it implies.
fn encode_body(ctx: &Ctx, v: &Value) -> Result<Option<(Vec<u8>, Option<String>)>> {
    if v.is_undefined() || v.is_null() {
        return Ok(None);
    }
    if v.is_string() {
        return Ok(Some((
            to_string(v.clone())?.into_bytes(),
            Some("text/plain;charset=UTF-8".into()),
        )));
    }
    if let Some((kind, list)) = pairs::list_of(v) {
        return Ok(Some(match kind {
            Kind::Params => (
                pairs::urlencode(&list).into_bytes(),
                Some("application/x-www-form-urlencoded;charset=UTF-8".into()),
            ),
            Kind::Form => {
                let (body, ct) = pairs::multipart(&list);
                (body, Some(ct))
            }
            Kind::Headers => return Err(Exception::throw_type(ctx, "Headers is not a body")),
        }));
    }
    if let Some(b) = bytes_of(v) {
        return Ok(Some((b, None)));
    }
    Ok(Some((
        to_string(v.clone())?.into_bytes(),
        Some("text/plain;charset=UTF-8".into()),
    )))
}

/// A signal's id and whether it is aborted, for a `signal` value.
fn signal_state(v: &Value) -> Option<(u64, bool)> {
    let c = Class::<Native>::from_value(v).ok()?;
    match &c.borrow().data {
        Data::Signal(s) => Some((s.id, s.aborted)),
        _ => None,
    }
}

// ---- Request, and what fetch and XHR share ----

/// What a request needs, from `(input, init)`.
struct Parts<'js> {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    signal: Value<'js>,
}

fn parts<'js>(ctx: &Ctx<'js>, input: &Value<'js>, init: &Value<'js>) -> Result<Parts<'js>> {
    let mut p = Parts {
        url: String::new(),
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        signal: Value::new_undefined(ctx.clone()),
    };
    let mut input_is_request = false;
    if let Ok(c) = Class::<Native>::from_value(input) {
        match &c.borrow().data {
            Data::Request(r) => {
                input_is_request = true;
                p.url = r.url.clone();
                p.method = r.method.clone();
                p.body = r.body.clone();
                p.signal = r.signal.clone();
                p.headers = pairs::list_of(&r.headers)
                    .map(|(_, l)| l)
                    .unwrap_or_default();
            }
            Data::Url(u) => p.url = u.url.as_str().to_owned(),
            _ => {}
        }
    }
    if p.url.is_empty() && !input_is_request {
        p.url = to_string(input.clone())?;
    }
    if let Some(o) = init.as_object() {
        let m: Value = o.get("method")?;
        if !m.is_undefined() {
            p.method = to_string(m)?;
        }
        let h: Value = o.get("headers")?;
        if !h.is_undefined() {
            p.headers = pairs::collect_headers(ctx, &h)?;
        }
        let sig: Value = o.get("signal")?;
        if !sig.is_undefined() && !sig.is_null() {
            p.signal = sig;
        }
        if let Some((body, content_type)) = encode_body(ctx, &o.get::<_, Value>("body")?)? {
            if let Some(ct) = content_type
                && !p
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                p.headers.push(("content-type".into(), ct));
            }
            p.body = Some(body);
        }
    }
    if method_of(&p.method).is_none() {
        return Err(Exception::throw_type(
            ctx,
            &format!("invalid method: {}", p.method),
        ));
    }
    Ok(p)
}

/// The core's request for `parts`.
fn request_of(p: &Parts, url: String) -> Request {
    let mut r = Request::get(url, 0);
    r.method = method_of(&p.method).unwrap_or(Method::Get);
    r.headers = p.headers.clone();
    if r.method.has_body() {
        r.body = p.body.clone().unwrap_or_default();
    }
    r
}

pub(crate) fn new_request<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let p = parts(ctx, &args.get(0), &args.get(1))?;
    let url = resolve(ctx, &*super::shared(ctx)?, &p.url)?.into();
    let r = Req {
        url,
        method: p.method.to_ascii_uppercase(),
        headers: pairs::headers_from(ctx, p.headers)?,
        body: p.body,
        signal: p.signal,
    };
    Ok(make(ctx, Proto::Request, Data::Request(Box::new(r)))?.into_value())
}

pub(crate) fn request_url<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Request(r));
    string(ctx, &r.url)
}

pub(crate) fn request_method<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Request(r));
    string(ctx, &r.method)
}

pub(crate) fn request_headers<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Request(r));
    Ok(r.headers.clone())
}

pub(crate) fn request_signal<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Request(r));
    if r.signal.is_undefined() {
        return null(ctx);
    }
    Ok(r.signal.clone())
}

// ---- fetch ----

pub(crate) fn fetch<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    match start_fetch(ctx, args) {
        Ok(p) => Ok(p),
        Err(e) => settled(ctx, Err(e)),
    }
}

fn start_fetch<'js>(ctx: &Ctx<'js>, args: &Argv<'_, 'js>) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let p = parts(ctx, &args.get(0), &args.get(1))?;
    let (signal, aborted) = signal_state(&p.signal).unwrap_or((0, false));
    if aborted {
        let reason = {
            me!(ctx, &p.signal, Signal(sig));
            sig.reason.clone()
        };
        return reject_with(ctx, reason);
    }
    let url: String = resolve(ctx, &s, &p.url)?.into();
    let request = request_of(&p, url);
    let (promise, res, rej) = Promise::new(ctx)?;
    let started = s.with_cx(|cx| cx.net.fetch(request));
    match started {
        Some(Ok(id)) => {
            s.net.borrow_mut().reqs.insert(
                id.0,
                Pending::Fetch {
                    on_ok: Persistent::save(ctx, res),
                    on_err: Persistent::save(ctx, rej),
                    signal,
                },
            );
        }
        other => {
            let e = match other {
                Some(Err(e)) => e,
                _ => NetError::Failed("no document".into()),
            };
            s.refusal(&e);
            let err = error_value(ctx, "TypeError", &format!("Failed to fetch: {e}"));
            call(ctx, &rej, undefined(ctx)?, &[err])?;
        }
    }
    Ok(promise.into_value())
}

fn reject_with<'js>(ctx: &Ctx<'js>, err: Value<'js>) -> Result<Value<'js>> {
    let (promise, _, rej) = Promise::new(ctx)?;
    call(ctx, &rej, undefined(ctx)?, &[err])?;
    Ok(promise.into_value())
}

/// The response of a request the page made: a settled fetch or a finished XHR.
pub(crate) fn finish<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    p: Pending,
    result: std::result::Result<Response, NetError>,
) -> Result<()> {
    match p {
        Pending::Fetch { on_ok, on_err, .. } => {
            let undef = undefined(ctx)?;
            let outcome = result
                .map_err(|e| e.to_string())
                .and_then(|r| make_response(ctx, r).map_err(|_| "out of memory".to_owned()));
            match outcome {
                Ok(resp) => call(ctx, &on_ok.restore(ctx)?, undef, &[resp])?,
                Err(e) => {
                    let err = error_value(ctx, "TypeError", &format!("Failed to fetch: {e}"));
                    call(ctx, &on_err.restore(ctx)?, undef, &[err])?
                }
            };
            Ok(())
        }
        Pending::Xhr(o) => xhr_done(ctx, s, &o.restore(ctx)?, result),
    }
}

/// A `Response` for the core's.
fn make_response<'js>(ctx: &Ctx<'js>, r: Response) -> Result<Value<'js>> {
    let body = Body::new(r.body, &meter(ctx)?)
        .ok_or_else(|| Exception::throw_range(ctx, "out of memory"))?;
    let headers = pairs::headers_from(ctx, visible(r.headers))?;
    let resp = Resp {
        status: r.status,
        url: r.url,
        headers,
        body: Some(body),
        used: false,
    };
    Ok(make(ctx, Proto::Response, Data::Response(Box::new(resp)))?.into_value())
}

/// The response headers a script may see (not the cookies).
fn visible(headers: Vec<(String, String)>) -> Vec<(String, String)> {
    headers
        .into_iter()
        .filter(|(k, _)| {
            !k.eq_ignore_ascii_case("set-cookie") && !k.eq_ignore_ascii_case("set-cookie2")
        })
        .collect()
}

// ---- Response ----

pub(crate) fn new_response<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let init = args.get(1);
    let mut status = 200;
    let mut list = Vec::new();
    if let Some(o) = init.as_object() {
        if let Some(n) = o.get::<_, Option<f64>>("status")? {
            status = n as u16;
        }
        let h: Value = o.get("headers")?;
        if !h.is_undefined() {
            list = pairs::collect_headers(ctx, &h)?;
        }
    }
    let mut bytes = Vec::new();
    if let Some((b, ct)) = encode_body(ctx, &args.get(0))? {
        bytes = b;
        if let Some(ct) = ct
            && !list
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        {
            list.push(("content-type".into(), ct));
        }
    }
    let body = Body::new(bytes, &meter(ctx)?)
        .ok_or_else(|| Exception::throw_range(ctx, "out of memory"))?;
    let resp = Resp {
        status,
        url: String::new(),
        headers: pairs::headers_from(ctx, list)?,
        body: Some(body),
        used: false,
    };
    Ok(make(ctx, Proto::Response, Data::Response(Box::new(resp)))?.into_value())
}

pub(crate) fn response_ok<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Response(r));
    boolean(ctx, (200..300).contains(&r.status))
}

pub(crate) fn response_status<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Response(r));
    int(ctx, r.status)
}

pub(crate) fn response_status_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Response(r));
    string(ctx, reason(r.status))
}

pub(crate) fn response_url<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Response(r));
    string(ctx, &r.url)
}

pub(crate) fn response_headers<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Response(r));
    Ok(r.headers.clone())
}

pub(crate) fn response_used<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Response(r));
    boolean(ctx, r.used)
}

/// The body, once: reading it again is a TypeError.
fn consume<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Vec<u8>> {
    me!(ctx, this, Response(r));
    if r.used {
        return Err(Exception::throw_type(ctx, "body stream already read"));
    }
    r.used = true;
    Ok(r.body.as_ref().map(|b| b.bytes.clone()).unwrap_or_default())
}

pub(crate) fn response_text<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let r = consume(ctx, this).and_then(|b| string(ctx, &String::from_utf8_lossy(&b)));
    settled(ctx, r)
}

pub(crate) fn response_json<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let r = consume(ctx, this).and_then(|b| ctx.json_parse(b));
    settled(ctx, r)
}

pub(crate) fn response_array_buffer<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let r = consume(ctx, this).and_then(|b| buffer(ctx, &b));
    settled(ctx, r)
}

// ---- AbortController and AbortSignal ----

pub(crate) fn illegal<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    Err(Exception::throw_type(ctx, "Illegal constructor"))
}

pub(crate) fn new_controller<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let id = {
        let mut n = s.net.borrow_mut();
        n.next_signal += 1;
        n.next_signal
    };
    let signal = make(
        ctx,
        Proto::Signal,
        Data::Signal(Signal {
            aborted: false,
            reason: undefined(ctx)?,
            id,
        }),
    )?;
    Ok(make(
        ctx,
        Proto::Controller,
        Data::Controller(signal.into_value()),
    )?
    .into_value())
}

pub(crate) fn signal_aborted<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Signal(s));
    boolean(ctx, s.aborted)
}

pub(crate) fn signal_reason<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Signal(s));
    Ok(s.reason.clone())
}

pub(crate) fn throw_if_aborted<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let reason = {
        me!(ctx, this, Signal(s));
        s.aborted.then(|| s.reason.clone())
    };
    match reason {
        Some(r) => Err(ctx.throw(r)),
        None => undefined(ctx),
    }
}

pub(crate) fn controller_signal<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Controller(v));
    Ok(v.clone())
}

pub(crate) fn controller_abort<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let signal = {
        me!(ctx, this, Controller(v));
        v.clone()
    };
    let reason = match args.get(0) {
        r if r.is_undefined() => error_value(ctx, "AbortError", "signal is aborted without reason"),
        r => r,
    };
    let s = super::shared(ctx)?;
    let id = {
        me!(ctx, &signal, Signal(sig));
        if sig.aborted {
            return undefined(ctx);
        }
        sig.aborted = true;
        sig.reason = reason.clone();
        sig.id
    };
    // Reject the fetches that carry this signal.
    let hit: Vec<u64> = s
        .net
        .borrow()
        .reqs
        .iter()
        .filter(|(_, p)| matches!(p, Pending::Fetch { signal, .. } if *signal == id))
        .map(|(k, _)| *k)
        .collect();
    for k in hit {
        let p = s.net.borrow_mut().reqs.remove(&k);
        if let Some(Pending::Fetch { on_err, .. }) = p {
            s.with_cx(|cx| cx.net.cancel(ReqId(k)));
            call(
                ctx,
                &on_err.restore(ctx)?,
                undefined(ctx)?,
                std::slice::from_ref(&reason),
            )?;
        }
    }
    if let Some(target) = signal.as_object() {
        fire(ctx, &s, target, "abort", |_| Ok(()))?;
    }
    undefined(ctx)
}

// ---- XMLHttpRequest ----

impl Xhr<'_> {
    /// `open()`: everything but `timeout`, `responseType`, `withCredentials` and `upload`.
    fn reset(&mut self, method: String, url: String) {
        self.state = 0;
        self.method = method;
        self.url = url;
        self.headers.clear();
        self.sent = false;
        self.status = 0;
        self.resp_url.clear();
        self.resp_headers.clear();
        self.body = None;
        self.parsed = None;
    }
}

pub(crate) fn new_xhr<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let x = Xhr {
        state: 0,
        method: String::new(),
        url: String::new(),
        headers: Vec::new(),
        sent: false,
        id: None,
        timeout: 0,
        response_type: String::new(),
        credentials: false,
        status: 0,
        resp_url: String::new(),
        resp_headers: Vec::new(),
        body: None,
        parsed: None,
        upload: None,
    };
    Ok(make(ctx, Proto::Xhr, Data::Xhr(Box::new(x)))?.into_value())
}

/// Sets the ready state and fires `readystatechange`.
fn set_state<'js>(ctx: &Ctx<'js>, s: &Shared, obj: &Object<'js>, state: u8) -> Result<()> {
    {
        let cell = Class::<Native>::from_object(obj)
            .ok_or_else(|| Exception::throw_type(ctx, "not an XHR"))?;
        if let Data::Xhr(x) = &mut cell.borrow_mut().data {
            x.state = state;
        }
    }
    fire(ctx, s, obj, "readystatechange", |_| Ok(()))
}

/// A `ProgressEvent` of `kind`.
fn progress<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    obj: &Object<'js>,
    kind: &str,
    loaded: usize,
    total: usize,
) -> Result<()> {
    fire(ctx, s, obj, kind, |ev| {
        ev.set("lengthComputable", total > 0)?;
        ev.set("loaded", loaded as f64)?;
        ev.set("total", total as f64)
    })
}

pub(crate) fn xhr_open<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let method = args.string(0)?;
    if method_of(&method).is_none() {
        return Err(Exception::throw_dom(ctx, "SyntaxError", "invalid method"));
    }
    let url: String = resolve(ctx, &s, &args.string(1)?)?.into();
    if args.len() > 2 && !args.get(2).as_bool().unwrap_or(true) {
        s.log(
            embedded_browser::LogLevel::Warn,
            "js: synchronous XMLHttpRequest is not supported; the request is asynchronous".into(),
        );
    }
    let was_in_flight = {
        me!(ctx, this, Xhr(x));
        let in_flight = x.id.take();
        x.reset(method.to_ascii_uppercase(), url);
        in_flight
    };
    if let Some(id) = was_in_flight {
        s.net.borrow_mut().forget(id);
        s.with_cx(|cx| cx.net.cancel(ReqId(id)));
    }
    let Some(obj) = this.as_object() else {
        return undefined(ctx);
    };
    set_state(ctx, &s, obj, 1)?;
    undefined(ctx)
}

pub(crate) fn xhr_set_header<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (k, v) = (args.string(0)?, args.string(1)?);
    me!(ctx, this, Xhr(x));
    if x.state != 1 || x.sent {
        return Err(Exception::throw_dom(
            ctx,
            "InvalidStateError",
            "the request is not open",
        ));
    }
    match x
        .headers
        .iter_mut()
        .find(|(n, _)| n.eq_ignore_ascii_case(&k))
    {
        Some((_, old)) => {
            old.push_str(", ");
            old.push_str(&v);
        }
        None => x.headers.push((k, v)),
    }
    undefined(ctx)
}

pub(crate) fn xhr_send<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let body = encode_body(ctx, &args.get(0))?;
    let Some(obj) = this.as_object() else {
        return undefined(ctx);
    };
    let request = {
        me!(ctx, this, Xhr(x));
        if x.state != 1 || x.sent {
            return Err(Exception::throw_dom(
                ctx,
                "InvalidStateError",
                "the request is not open",
            ));
        }
        x.sent = true;
        let mut p = Parts {
            url: x.url.clone(),
            method: x.method.clone(),
            headers: x.headers.clone(),
            body: None,
            signal: Value::new_undefined(ctx.clone()),
        };
        if let Some((b, ct)) = body {
            if let Some(ct) = ct
                && !p
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                p.headers.push(("content-type".into(), ct));
            }
            p.body = Some(b);
        }
        request_of(&p, x.url.clone())
    };
    let timeout = {
        me!(ctx, this, Xhr(x));
        x.timeout
    };
    progress(ctx, &s, obj, "loadstart", 0, 0)?;
    match s.with_cx(|cx| cx.net.fetch(request)) {
        Some(Ok(id)) => {
            let still = {
                me!(ctx, this, Xhr(x));
                // A handler of `loadstart` may have aborted it.
                if x.sent {
                    x.id = Some(id.0);
                }
                x.sent
            };
            if !still {
                s.with_cx(|cx| cx.net.cancel(id));
                return undefined(ctx);
            }
            let now = s.now.get();
            let mut n = s.net.borrow_mut();
            n.reqs
                .insert(id.0, Pending::Xhr(Persistent::save(ctx, obj.clone())));
            if timeout > 0 {
                n.after(now + u64::from(timeout), What::Timeout(id.0));
            }
        }
        other => {
            let e = match other {
                Some(Err(e)) => e,
                _ => NetError::Failed("no document".into()),
            };
            s.refusal(&e);
            // Reported asynchronously, as a network error.
            s.net.borrow_mut().push_local(Inbound::Response(
                Pending::Xhr(Persistent::save(ctx, obj.clone())),
                Err(e),
            ));
        }
    }
    undefined(ctx)
}

pub(crate) fn xhr_abort<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let Some(obj) = this.as_object() else {
        return undefined(ctx);
    };
    let (active, id) = {
        me!(ctx, this, Xhr(x));
        let active = x.sent && x.state != 4;
        let id = x.id.take();
        x.sent = false;
        (active, id)
    };
    if let Some(id) = id {
        s.net.borrow_mut().forget(id);
        s.with_cx(|cx| cx.net.cancel(ReqId(id)));
    }
    if active {
        {
            me!(ctx, this, Xhr(x));
            x.status = 0;
        }
        set_state(ctx, &s, obj, 4)?;
        progress(ctx, &s, obj, "abort", 0, 0)?;
        progress(ctx, &s, obj, "loadend", 0, 0)?;
    }
    me!(ctx, this, Xhr(x));
    x.state = 0;
    undefined(ctx)
}

/// The response arrived or the request failed.
fn xhr_done<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    obj: &Object<'js>,
    result: std::result::Result<Response, NetError>,
) -> Result<()> {
    let cell = Class::<Native>::from_object(obj)
        .ok_or_else(|| Exception::throw_type(ctx, "not an XHR"))?;
    let mut total = 0;
    {
        let mut b = cell.borrow_mut();
        let Data::Xhr(x) = &mut b.data else {
            return Ok(());
        };
        if !x.sent {
            // Aborted or reopened since.
            return Ok(());
        }
        x.sent = false;
        x.id = None;
        x.body = None;
        x.parsed = None;
        match result {
            Ok(r) => {
                x.status = r.status;
                x.resp_url = r.url;
                x.resp_headers = visible(r.headers);
                total = r.body.len();
                match Body::new(r.body, &meter(ctx)?) {
                    Some(body) => x.body = Some(body),
                    None => x.status = 0,
                }
            }
            Err(e) => {
                x.status = 0;
                s.refusal(&e);
            }
        }
    }
    let ok = {
        let b = cell.borrow();
        matches!(&b.data, Data::Xhr(x) if x.status != 0)
    };
    if ok {
        set_state(ctx, s, obj, 2)?;
        set_state(ctx, s, obj, 3)?;
        progress(ctx, s, obj, "progress", total, total)?;
        set_state(ctx, s, obj, 4)?;
        progress(ctx, s, obj, "load", total, total)?;
    } else {
        set_state(ctx, s, obj, 4)?;
        progress(ctx, s, obj, "error", 0, 0)?;
    }
    progress(ctx, s, obj, "loadend", total, total)
}

/// A request's `timeout` ran out.
pub(crate) fn timed_out<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, id: u64) -> Result<()> {
    let Some(Pending::Xhr(o)) = s.net.borrow_mut().reqs.remove(&id) else {
        return Ok(());
    };
    s.with_cx(|cx| cx.net.cancel(ReqId(id)));
    let obj = o.restore(ctx)?;
    {
        let cell = Class::<Native>::from_object(&obj)
            .ok_or_else(|| Exception::throw_type(ctx, "not an XHR"))?;
        let mut b = cell.borrow_mut();
        let Data::Xhr(x) = &mut b.data else {
            return Ok(());
        };
        x.sent = false;
        x.id = None;
        x.status = 0;
    }
    set_state(ctx, s, &obj, 4)?;
    progress(ctx, s, &obj, "timeout", 0, 0)?;
    progress(ctx, s, &obj, "loadend", 0, 0)
}

pub(crate) fn xhr_get_header<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let k = args.string(0)?;
    me!(ctx, this, Xhr(x));
    if x.state < 2 {
        return null(ctx);
    }
    let all: Vec<&str> = x
        .resp_headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(&k))
        .map(|(_, v)| v.as_str())
        .collect();
    if all.is_empty() {
        return null(ctx);
    }
    string(ctx, &all.join(", "))
}

pub(crate) fn xhr_all_headers<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    let mut out = String::new();
    if x.state >= 2 {
        for (k, v) in &x.resp_headers {
            out.push_str(&k.to_ascii_lowercase());
            out.push_str(": ");
            out.push_str(v);
            out.push_str("\r\n");
        }
    }
    string(ctx, &out)
}

pub(crate) fn xhr_ready_state<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    int(ctx, x.state)
}

pub(crate) fn xhr_status<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    int(ctx, if x.state >= 2 { x.status } else { 0 })
}

pub(crate) fn xhr_status_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    string(ctx, if x.state >= 2 { reason(x.status) } else { "" })
}

pub(crate) fn xhr_response_url<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    string(ctx, &x.resp_url)
}

/// The body as text, once the request is done.
fn xhr_text(x: &Xhr) -> String {
    match (&x.body, x.state) {
        (Some(b), 3 | 4) => String::from_utf8_lossy(&b.bytes).into_owned(),
        _ => String::new(),
    }
}

pub(crate) fn xhr_response_text<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    string(ctx, &xhr_text(x))
}

/// `response` by `responseType`: text, parsed JSON (`null` when it does not parse) or an
/// `ArrayBuffer`.
pub(crate) fn xhr_response<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let (kind, text, bytes, cached) = {
        me!(ctx, this, Xhr(x));
        if x.state != 4 {
            return if x.response_type.is_empty() || x.response_type == "text" {
                string(ctx, &xhr_text(x))
            } else {
                null(ctx)
            };
        }
        let bytes = if x.response_type == "arraybuffer" {
            x.body.as_ref().map(|b| b.bytes.clone())
        } else {
            None
        };
        (
            x.response_type.clone(),
            xhr_text(x),
            bytes,
            x.parsed.clone(),
        )
    };
    match kind.as_str() {
        "arraybuffer" => buffer(ctx, &bytes.unwrap_or_default()),
        "json" => {
            if let Some(v) = cached {
                return Ok(v);
            }
            let v = ctx.json_parse(text).or_else(|_| {
                let _ = ctx.catch();
                null(ctx)
            })?;
            me!(ctx, this, Xhr(x));
            x.parsed = Some(v.clone());
            Ok(v)
        }
        _ => string(ctx, &text),
    }
}

pub(crate) fn xhr_upload<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    {
        me!(ctx, this, Xhr(x));
        if let Some(u) = &x.upload {
            return Ok(u.clone());
        }
    }
    let target = make(ctx, Proto::Target, Data::Target)?.into_value();
    me!(ctx, this, Xhr(x));
    x.upload = Some(target.clone());
    Ok(target)
}

pub(crate) fn xhr_response_type<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    string(ctx, &x.response_type)
}

pub(crate) fn xhr_set_response_type<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    v: Value<'js>,
) -> Result<()> {
    let t = to_string(v)?;
    me!(ctx, this, Xhr(x));
    if matches!(t.as_str(), "" | "text" | "json" | "arraybuffer") {
        x.response_type = t;
    }
    Ok(())
}

pub(crate) fn xhr_timeout<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    int(ctx, x.timeout as i32)
}

pub(crate) fn xhr_set_timeout<'js>(ctx: &Ctx<'js>, this: &Value<'js>, v: Value<'js>) -> Result<()> {
    let n = to_string(v)?.parse::<f64>().unwrap_or(0.0);
    me!(ctx, this, Xhr(x));
    x.timeout = n.clamp(0.0, f64::from(u32::MAX)) as u32;
    Ok(())
}

pub(crate) fn xhr_credentials<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Xhr(x));
    boolean(ctx, x.credentials)
}

pub(crate) fn xhr_set_credentials<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    v: Value<'js>,
) -> Result<()> {
    let b = v.as_bool().unwrap_or(false);
    me!(ctx, this, Xhr(x));
    x.credentials = b;
    Ok(())
}
