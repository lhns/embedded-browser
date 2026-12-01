//! `EventSource` and `WebSocket` over the core's streams (`Net::open`).
//!
//! An EventSource reconnects after the stream's `retry` delay (default 3 s) with
//! `Last-Event-ID`, unless it was refused (another origin, no streams on this `Net`, a status
//! other than 200, the wrong content type): that is permanent, as in browsers.

use std::rc::Rc;

use embedded_browser::{Message, NetError, ReqId, Request, StreamEvent, StreamKind};
use rquickjs::{Class, Ctx, Exception, Object, Persistent, Result, Value};

use super::super::Shared;
use super::super::table::{Argv, string, to_string};
use super::sse::{self, Item};
use super::{
    Data, Inbound, Native, Proto, What, boolean, buffer, bytes_of, fire, int, make, me, resolve,
    undefined,
};

pub(crate) struct Es {
    url: String,
    origin: String,
    /// 0 connecting, 1 open, 2 closed.
    state: u8,
    retry: u64,
    parser: sse::Parser,
    id: Option<u64>,
    closed: bool,
    credentials: bool,
}

pub(crate) struct Ws {
    url: String,
    origin: String,
    /// 0 connecting, 1 open, 2 closing, 3 closed.
    state: u8,
    protocol: String,
    id: Option<u64>,
    /// The status of our own `close()`, reported when the server's close carried none.
    code: u16,
}

const DEFAULT_RETRY_MS: u64 = 3000;

fn object<'js>(c: &Class<'js, Native<'js>>) -> Object<'js> {
    c.as_inner().clone()
}

// ---- EventSource ----

pub(crate) fn new_es<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let url = resolve(ctx, &s, &args.string(0)?)?;
    let credentials = args
        .get(1)
        .as_object()
        .and_then(|o| o.get::<_, Option<bool>>("withCredentials").ok().flatten())
        .unwrap_or(false);
    let es = Es {
        origin: url.origin().ascii_serialization(),
        url: url.into(),
        state: 0,
        retry: DEFAULT_RETRY_MS,
        parser: sse::Parser::default(),
        id: None,
        closed: false,
        credentials,
    };
    let c = make(ctx, Proto::Es, Data::Es(Box::new(es)))?;
    connect_es(ctx, &s, &object(&c))?;
    Ok(c.into_value())
}

/// Opens (or reopens) the connection.
fn connect_es<'js>(ctx: &Ctx<'js>, s: &Shared, obj: &Object<'js>) -> Result<()> {
    let cell = Class::<Native>::from_object(obj)
        .ok_or_else(|| Exception::throw_type(ctx, "not an EventSource"))?;
    let (url, last) = {
        let mut b = cell.borrow_mut();
        let Data::Es(es) = &mut b.data else {
            return Ok(());
        };
        es.state = 0;
        es.parser.reset();
        (es.url.clone(), es.parser.id.clone())
    };
    let mut req = Request::get(url, 0);
    req.headers
        .push(("Accept".into(), "text/event-stream".into()));
    req.headers
        .push(("Cache-Control".into(), "no-cache".into()));
    if !last.is_empty() {
        req.headers.push(("Last-Event-ID".into(), last));
    }
    let opened = s.with_cx(|cx| cx.net.open(req, StreamKind::EventSource));
    match opened {
        Some(Ok(id)) => {
            if let Data::Es(es) = &mut cell.borrow_mut().data {
                es.id = Some(id.0);
            }
            s.net
                .borrow_mut()
                .streams
                .insert(id.0, Persistent::save(ctx, obj.clone()));
        }
        other => {
            let e = match other {
                Some(Err(e)) => e,
                _ => NetError::Failed("no document".into()),
            };
            s.refusal(&e);
            if let Data::Es(es) = &mut cell.borrow_mut().data {
                es.state = 2;
            }
            s.net
                .borrow_mut()
                .push_local(Inbound::StreamFail(Persistent::save(ctx, obj.clone()), e));
        }
    }
    Ok(())
}

/// The reconnect delay is over.
pub(crate) fn reconnect<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, obj: Object<'js>) -> Result<()> {
    let go = Class::<Native>::from_object(&obj)
        .is_some_and(|c| matches!(&c.borrow().data, Data::Es(es) if es.state == 0 && !es.closed && es.id.is_none()));
    if go {
        connect_es(ctx, s, &obj)?;
    }
    Ok(())
}

fn es_event<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    obj: &Object<'js>,
    id: u64,
    ev: StreamEvent,
) -> Result<()> {
    let cell = Class::<Native>::from_object(obj)
        .ok_or_else(|| Exception::throw_type(ctx, "not an EventSource"))?;
    match ev {
        StreamEvent::Open {
            status, headers, ..
        } => {
            let ok = status == 200
                && headers.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("content-type")
                        && v.trim()
                            .to_ascii_lowercase()
                            .starts_with("text/event-stream")
                });
            if ok {
                if let Data::Es(es) = &mut cell.borrow_mut().data {
                    es.state = 1;
                }
                fire(ctx, s, obj, "open", |_| Ok(()))
            } else {
                // Not an event stream: failed for good.
                s.with_cx(|cx| cx.net.close(ReqId(id), 1000));
                s.net.borrow_mut().streams.remove(&id);
                if let Data::Es(es) = &mut cell.borrow_mut().data {
                    es.state = 2;
                    es.id = None;
                }
                fire(ctx, s, obj, "error", |_| Ok(()))
            }
        }
        StreamEvent::Data(bytes) => {
            let (items, origin) = {
                let mut b = cell.borrow_mut();
                let Data::Es(es) = &mut b.data else {
                    return Ok(());
                };
                (es.parser.feed(&bytes), es.origin.clone())
            };
            for item in items {
                match item {
                    Item::Retry(ms) => {
                        if let Data::Es(es) = &mut cell.borrow_mut().data {
                            es.retry = ms;
                        }
                    }
                    Item::Event { kind, data, id } => {
                        if !matches!(&cell.borrow().data, Data::Es(es) if es.state == 1) {
                            break;
                        }
                        fire(ctx, s, obj, &kind, |e| {
                            e.set("data", data)?;
                            e.set("lastEventId", id)?;
                            e.set("origin", origin.as_str())
                        })?;
                    }
                }
            }
            Ok(())
        }
        StreamEvent::Closed(_) => {
            s.net.borrow_mut().streams.remove(&id);
            let retry = {
                let mut b = cell.borrow_mut();
                let Data::Es(es) = &mut b.data else {
                    return Ok(());
                };
                es.id = None;
                if es.closed {
                    return Ok(());
                }
                es.state = 0;
                es.retry
            };
            fire(ctx, s, obj, "error", |_| Ok(()))?;
            // The handler may have closed it.
            if matches!(&cell.borrow().data, Data::Es(es) if !es.closed) {
                let at = s.now.get() + retry;
                s.net
                    .borrow_mut()
                    .after(at, What::Reconnect(Persistent::save(ctx, obj.clone())));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn es_url<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Es(e));
    string(ctx, &e.url)
}

pub(crate) fn es_ready_state<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Es(e));
    int(ctx, e.state)
}

pub(crate) fn es_credentials<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Es(e));
    boolean(ctx, e.credentials)
}

pub(crate) fn es_close<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let id = {
        me!(ctx, this, Es(e));
        e.state = 2;
        e.closed = true;
        e.id.take()
    };
    if let Some(id) = id {
        s.net.borrow_mut().streams.remove(&id);
        s.with_cx(|cx| cx.net.close(ReqId(id), 1000));
    }
    undefined(ctx)
}

// ---- WebSocket ----

pub(crate) fn new_ws<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let s = super::shared(ctx)?;
    let mut url = resolve(ctx, &s, &args.string(0)?)?;
    let scheme = match url.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        _ => {
            return Err(Exception::throw_dom(
                ctx,
                "SyntaxError",
                "not a WebSocket URL",
            ));
        }
    };
    let _ = url.set_scheme(scheme);
    url.set_fragment(None);
    let mut protocols = Vec::new();
    let p = args.get(1);
    if let Some(list) = p.as_array() {
        for v in list.iter::<Value>() {
            protocols.push(to_string(v?)?);
        }
    } else if !p.is_undefined() {
        protocols.push(to_string(p)?);
    }
    let ws = Ws {
        origin: url.origin().ascii_serialization(),
        url: url.as_str().to_owned(),
        state: 0,
        protocol: String::new(),
        id: None,
        code: 1005,
    };
    let c = make(ctx, Proto::Ws, Data::Ws(Box::new(ws)))?;
    c.as_inner().set("binaryType", "blob")?;
    let obj = object(&c);
    let opened = s.with_cx(|cx| {
        cx.net.open(
            Request::get(url.as_str(), 0),
            StreamKind::WebSocket { protocols },
        )
    });
    match opened {
        Some(Ok(id)) => {
            if let Data::Ws(w) = &mut c.borrow_mut().data {
                w.id = Some(id.0);
            }
            s.net
                .borrow_mut()
                .streams
                .insert(id.0, Persistent::save(ctx, obj));
        }
        other => {
            let e = match other {
                Some(Err(e)) => e,
                _ => NetError::Failed("no document".into()),
            };
            s.refusal(&e);
            s.net
                .borrow_mut()
                .push_local(Inbound::StreamFail(Persistent::save(ctx, obj), e));
        }
    }
    Ok(c.into_value())
}

fn ws_event<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    obj: &Object<'js>,
    id: u64,
    ev: StreamEvent,
) -> Result<()> {
    let cell = Class::<Native>::from_object(obj)
        .ok_or_else(|| Exception::throw_type(ctx, "not a WebSocket"))?;
    match ev {
        StreamEvent::Open { protocol, .. } => {
            if let Data::Ws(w) = &mut cell.borrow_mut().data {
                if w.state != 0 {
                    return Ok(());
                }
                w.state = 1;
                w.protocol = protocol.unwrap_or_default();
            }
            fire(ctx, s, obj, "open", |_| Ok(()))
        }
        StreamEvent::Message(m) => {
            let origin = match &cell.borrow().data {
                Data::Ws(w) if w.state == 1 => w.origin.clone(),
                _ => return Ok(()),
            };
            let data = match &m {
                Message::Text(t) => string(ctx, t)?,
                Message::Binary(b) => buffer(ctx, b)?,
            };
            fire(ctx, s, obj, "message", |e| {
                e.set("data", data)?;
                e.set("origin", origin.as_str())?;
                e.set("lastEventId", "")
            })
        }
        StreamEvent::Closed(r) => {
            s.net.borrow_mut().streams.remove(&id);
            let ours = {
                let mut b = cell.borrow_mut();
                let Data::Ws(w) = &mut b.data else {
                    return Ok(());
                };
                w.state = 3;
                w.id = None;
                w.code
            };
            ws_closed(ctx, s, obj, r, ours)
        }
        _ => Ok(()),
    }
}

/// `error` (for a failure) then `close`.
fn ws_closed<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    obj: &Object<'js>,
    r: std::result::Result<Option<(u16, String)>, NetError>,
    ours: u16,
) -> Result<()> {
    let (code, reason, clean) = match r {
        Ok(Some((c, t))) => (c, t, true),
        Ok(None) => (ours, String::new(), true),
        Err(_) => {
            fire(ctx, s, obj, "error", |_| Ok(()))?;
            (1006, String::new(), false)
        }
    };
    fire(ctx, s, obj, "close", |e| {
        e.set("code", i32::from(code))?;
        e.set("reason", reason)?;
        e.set("wasClean", clean)
    })
}

pub(crate) fn ws_url<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Ws(w));
    string(ctx, &w.url)
}

pub(crate) fn ws_ready_state<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Ws(w));
    int(ctx, w.state)
}

pub(crate) fn ws_protocol<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    me!(ctx, this, Ws(w));
    string(ctx, &w.protocol)
}

pub(crate) fn ws_extensions<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    string(ctx, "")
}

pub(crate) fn ws_buffered<'js>(ctx: &Ctx<'js>, _this: &Value<'js>) -> Result<Value<'js>> {
    int(ctx, 0)
}

pub(crate) fn ws_send<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let data = args.get(0);
    let msg = if data.is_string() {
        Message::Text(to_string(data)?)
    } else if let Some(b) = bytes_of(&data) {
        Message::Binary(b)
    } else {
        Message::Text(to_string(data)?)
    };
    let id = {
        me!(ctx, this, Ws(w));
        match w.state {
            0 => {
                return Err(Exception::throw_dom(
                    ctx,
                    "InvalidStateError",
                    "the WebSocket is not open yet",
                ));
            }
            1 => w.id,
            _ => None,
        }
    };
    if let Some(id) = id {
        super::shared(ctx)?.with_cx(|cx| cx.net.send(ReqId(id), msg));
    }
    undefined(ctx)
}

pub(crate) fn ws_close<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let code = match args.number(0)? {
        None => 1000,
        Some(c) if c == 1000.0 || (3000.0..5000.0).contains(&c) => c as u16,
        Some(_) => {
            return Err(Exception::throw_dom(
                ctx,
                "InvalidAccessError",
                "invalid close code",
            ));
        }
    };
    let id = {
        me!(ctx, this, Ws(w));
        if w.state >= 2 {
            return undefined(ctx);
        }
        w.state = 2;
        w.code = code;
        w.id
    };
    if let Some(id) = id {
        super::shared(ctx)?.with_cx(|cx| cx.net.close(ReqId(id), code));
    }
    undefined(ctx)
}

// ---- both ----

/// An event of a stream whose object is still held.
pub(crate) fn event<'js>(ctx: &Ctx<'js>, s: &Rc<Shared>, id: u64, ev: StreamEvent) -> Result<()> {
    let held = s.net.borrow().streams.get(&id).cloned();
    let Some(held) = held else { return Ok(()) };
    let obj = held.restore(ctx)?;
    let is_ws = match Class::<Native>::from_object(&obj) {
        Some(c) => matches!(c.borrow().data, Data::Ws(_)),
        None => return Ok(()),
    };
    if is_ws {
        ws_event(ctx, s, &obj, id, ev)
    } else {
        es_event(ctx, s, &obj, id, ev)
    }
}

/// A stream the net refused to open: `error` (and for a WebSocket `close` with 1006).
pub(crate) fn failed<'js>(
    ctx: &Ctx<'js>,
    s: &Rc<Shared>,
    obj: Object<'js>,
    e: &NetError,
) -> Result<()> {
    let ws = {
        let Some(c) = Class::<Native>::from_object(&obj) else {
            return Ok(());
        };
        let mut b = c.borrow_mut();
        match &mut b.data {
            Data::Ws(w) => {
                w.state = 3;
                true
            }
            Data::Es(es) => {
                es.state = 2;
                false
            }
            _ => return Ok(()),
        }
    };
    if ws {
        ws_closed(ctx, s, &obj, Err(e.clone()), 1006)
    } else {
        fire(ctx, s, &obj, "error", |_| Ok(()))
    }
}
