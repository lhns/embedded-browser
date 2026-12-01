//! The network APIs of P2 (docs/js/j2-design.md, sections 5 and 6): `XMLHttpRequest`, `fetch`
//! with `Request`, `Response`, `Headers`, `AbortController` and `AbortSignal`, `FormData`,
//! `URL`, `URLSearchParams`, `EventSource` and `WebSocket`.
//!
//! All of them are table rows ([`MEMBERS`], served by the trampolines in `table.rs`) over one
//! rquickjs class, [`Native`]: an enum of each interface's state plus the listeners of an event
//! target. `on*` handlers are plain properties read when an event fires. Requests and streams go
//! through the core's [`HostCx`] (`HostNet`): the page's origin only. What arrives is queued
//! ([`Inbound`]) and handled in `run_tasks`, one JS entry each, so the tick's budget holds.
//!
//! Rooting: an object is held by a `Persistent` only while a request or stream of it is in
//! flight (or a reconnect or timeout waits), and all of them are dropped by [`NetState::clear`]
//! before the context goes.

use std::collections::{HashMap, HashSet, VecDeque};

use embedded_browser::{
    HostCx, JsMeter, LogLevel, Message, NetError, ReqId, Response, StreamEvent,
};
use rquickjs::class::{JsClass, Trace, Tracer, Writable};
use rquickjs::function::{Args, This};
use rquickjs::{
    ArrayBuffer, Class, Constructor, Ctx, Error, Exception, Function, JsLifetime, Object,
    Persistent, Promise, Result, Symbol, Value,
};

use super::bind::On;
use super::table::{self, Argv, Member, Read, Write};
use super::{Shared, report};

mod http;
mod pairs;
mod sse;
mod stream;
mod urls;

/// A network object: its state and, for event targets, its listeners.
pub(crate) struct Native<'js> {
    pub(crate) data: Data<'js>,
    pub(crate) listeners: Vec<(String, Function<'js>)>,
}

pub(crate) enum Data<'js> {
    Pairs(pairs::Pairs<'js>),
    Url(urls::UrlData<'js>),
    Signal(http::Signal<'js>),
    /// `AbortController`: its signal.
    Controller(Value<'js>),
    Xhr(Box<http::Xhr<'js>>),
    Request(Box<http::Req<'js>>),
    Response(Box<http::Resp<'js>>),
    Es(Box<stream::Es>),
    Ws(Box<stream::Ws>),
    /// An inert event target (`xhr.upload`).
    Target,
}

// SAFETY: the only lifetime is 'js, and it is replaced as a whole.
unsafe impl<'js> JsLifetime<'js> for Native<'js> {
    type Changed<'to> = Native<'to>;
}

impl<'js> Trace<'js> for Native<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        for (_, f) in &self.listeners {
            f.as_value().trace(tracer);
        }
        match &self.data {
            Data::Pairs(p) => p.owner.iter().for_each(|v| v.trace(tracer)),
            Data::Url(u) => u.params.iter().for_each(|v| v.trace(tracer)),
            Data::Signal(s) => s.reason.trace(tracer),
            Data::Controller(v) => v.trace(tracer),
            Data::Xhr(x) => {
                x.parsed.iter().for_each(|v| v.trace(tracer));
                x.upload.iter().for_each(|v| v.trace(tracer));
            }
            Data::Request(r) => {
                r.headers.trace(tracer);
                r.signal.trace(tracer);
            }
            Data::Response(r) => r.headers.trace(tracer),
            Data::Es(_) | Data::Ws(_) | Data::Target => {}
        }
    }
}

impl<'js> JsClass<'js> for Native<'js> {
    const NAME: &'static str = "NetObject";
    type Mutable = Writable;
    fn constructor(_ctx: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// Borrows `this` as a [`Native`] with the given variant, or throws a TypeError. Expands to
/// bindings, so the borrow lasts to the end of the caller's block: never call into JS inside it.
macro_rules! me {
    ($ctx:expr, $this:expr, $var:ident($x:ident)) => {
        let __cell = $crate::host::net::native($this)?;
        let mut __b = __cell.borrow_mut();
        let $crate::host::net::Data::$var($x) = &mut __b.data else {
            return Err(rquickjs::Exception::throw_type($ctx, "Illegal invocation"));
        };
    };
}
pub(super) use me;

pub(crate) fn native<'js>(this: &Value<'js>) -> Result<Class<'js, Native<'js>>> {
    Class::from_value(this)
}

/// The interfaces' prototypes, in the order [`NetState::protos`] keeps them.
#[derive(Clone, Copy)]
pub(crate) enum Proto {
    Target,
    Event,
    Pairs,
    Headers,
    Params,
    Form,
    Url,
    Signal,
    Controller,
    Xhr,
    Request,
    Response,
    Es,
    Ws,
}

/// A `Native` of the given interface.
pub(crate) fn make<'js>(
    ctx: &Ctx<'js>,
    proto: Proto,
    data: Data<'js>,
) -> Result<Class<'js, Native<'js>>> {
    let proto = shared(ctx)?.net.borrow().protos[proto as usize]
        .clone()
        .restore(ctx)?;
    Class::instance_proto(
        Native {
            data,
            listeners: Vec::new(),
        },
        proto,
    )
}

fn shared(ctx: &Ctx) -> Result<std::rc::Rc<Shared>> {
    super::bind::shared(ctx)
}

/// What a request or stream refused or failed with, as the page sees it.
fn net_error(e: &NetError) -> String {
    e.to_string()
}

// ---- state ----

/// A host request in flight.
pub(crate) enum Pending {
    Fetch {
        on_ok: Persistent<Function<'static>>,
        on_err: Persistent<Function<'static>>,
        /// The `AbortSignal`'s id, or 0.
        signal: u64,
    },
    Xhr(Persistent<Object<'static>>),
}

/// Something that arrived for the page.
pub(crate) enum Inbound {
    Response(Pending, std::result::Result<Response, NetError>),
    Stream(u64, StreamEvent),
    /// A stream that could not be opened.
    StreamFail(Persistent<Object<'static>>, NetError),
}

pub(crate) enum What {
    /// The request's `timeout` ran out.
    Timeout(u64),
    /// An EventSource's `retry` delay ran out.
    Reconnect(Persistent<Object<'static>>),
}

struct Due {
    at: u64,
    what: What,
}

/// Work for one JS entry.
pub(crate) enum Work {
    In(Inbound),
    Due(What),
}

/// A stream's events that wait in the queue count against this (section 6).
const STREAM_QUEUE: usize = 64 << 10;

#[derive(Default)]
pub(crate) struct NetState {
    protos: Vec<Persistent<Object<'static>>>,
    /// Host requests in flight, by request id.
    pub(crate) reqs: HashMap<u64, Pending>,
    /// Open streams, by id: the EventSource or WebSocket object.
    pub(crate) streams: HashMap<u64, Persistent<Object<'static>>>,
    inbox: VecDeque<Inbound>,
    /// Bytes of each stream's events in the inbox.
    queued: HashMap<u64, usize>,
    /// Streams closed for a full queue: later events are dropped.
    overflowed: HashSet<u64>,
    due: Vec<Due>,
    pub(crate) next_signal: u64,
    /// The JS heap's meter: response bodies are counted in it.
    pub(crate) meter: JsMeter,
    /// A refused request was logged.
    pub(crate) refused: bool,
}

impl NetState {
    pub(crate) fn new(meter: JsMeter) -> Self {
        Self {
            meter,
            ..Self::default()
        }
    }

    /// Drops every root (before the context is freed).
    pub(crate) fn clear(&mut self) {
        *self = Self {
            meter: self.meter.clone(),
            ..Self::default()
        };
    }

    /// A response for a request of the page.
    pub(crate) fn response(&mut self, id: ReqId, result: std::result::Result<Response, NetError>) {
        if let Some(p) = self.reqs.remove(&id.0) {
            self.inbox.push_back(Inbound::Response(p, result));
        }
    }

    /// An event of a stream. A stream whose events pass [`STREAM_QUEUE`] unread is closed with
    /// 1009 (a WebSocket) or reconnected (an EventSource, which takes any `Closed`).
    pub(crate) fn stream(&mut self, cx: &mut HostCx, id: ReqId, event: StreamEvent) {
        let id = id.0;
        if !self.streams.contains_key(&id) || self.overflowed.contains(&id) {
            return;
        }
        let len = match &event {
            StreamEvent::Data(d) => d.len(),
            StreamEvent::Message(Message::Text(t)) => t.len(),
            StreamEvent::Message(Message::Binary(b)) => b.len(),
            _ => 0,
        };
        let queued = self.queued.entry(id).or_default();
        *queued += len;
        if *queued > STREAM_QUEUE {
            self.queued.remove(&id);
            self.overflowed.insert(id);
            self.inbox
                .retain(|i| !matches!(i, Inbound::Stream(s, _) if *s == id));
            cx.net.close(ReqId(id), 1009);
            let closed = StreamEvent::Closed(Ok(Some((1009, "queue full".into()))));
            self.inbox.push_back(Inbound::Stream(id, closed));
        } else {
            self.inbox.push_back(Inbound::Stream(id, event));
        }
    }

    /// When work is next due, `now` if some waits.
    pub(crate) fn next_wake(&self, now: u64) -> Option<u64> {
        if !self.inbox.is_empty() {
            return Some(now);
        }
        self.due.iter().map(|d| d.at).min()
    }

    /// The next work: what arrived, then what is due at `now`.
    pub(crate) fn take_work(&mut self, now: u64) -> Option<Work> {
        if let Some(i) = self.inbox.pop_front() {
            if let Inbound::Stream(id, ev) = &i {
                let bytes = match ev {
                    StreamEvent::Data(d) => d.len(),
                    StreamEvent::Message(Message::Text(t)) => t.len(),
                    StreamEvent::Message(Message::Binary(b)) => b.len(),
                    _ => 0,
                };
                if let Some(q) = self.queued.get_mut(id) {
                    *q = q.saturating_sub(bytes);
                }
            }
            return Some(Work::In(i));
        }
        let at = self.due.iter().position(|d| d.at <= now)?;
        Some(Work::Due(self.due.remove(at).what))
    }

    /// A result that is known already (a refused request) is handled with the rest, in a task.
    pub(crate) fn push_local(&mut self, i: Inbound) {
        self.inbox.push_back(i);
    }

    /// A request is gone (aborted, reopened): its timeout too.
    pub(crate) fn forget(&mut self, id: u64) {
        self.reqs.remove(&id);
        self.due
            .retain(|d| !matches!(d.what, What::Timeout(t) if t == id));
    }

    pub(crate) fn after(&mut self, at: u64, what: What) {
        self.due.push(Due { at, what });
    }

    /// The stop policy dropped the page: cancel what it has in the net.
    pub(crate) fn abort_all(&mut self, cx: &mut HostCx) {
        for id in self.reqs.keys() {
            cx.net.cancel(ReqId(*id));
        }
        for id in self.streams.keys() {
            cx.net.close(ReqId(*id), 1001);
        }
        self.clear();
    }
}

/// Runs one unit of work in a JS entry.
pub(crate) fn run<'js>(ctx: &Ctx<'js>, s: &std::rc::Rc<Shared>, work: Work) -> Result<()> {
    match work {
        Work::In(Inbound::Response(p, r)) => http::finish(ctx, s, p, r),
        Work::In(Inbound::Stream(id, ev)) => stream::event(ctx, s, id, ev),
        Work::In(Inbound::StreamFail(o, e)) => stream::failed(ctx, s, o.restore(ctx)?, &e),
        Work::Due(What::Timeout(id)) => http::timed_out(ctx, s, id),
        Work::Due(What::Reconnect(o)) => stream::reconnect(ctx, s, o.restore(ctx)?),
    }
}

// ---- events ----

/// A plain event object: `type`, `target`, `currentTarget`, `bubbles`, `cancelable`,
/// `defaultPrevented`, `isTrusted`.
pub(crate) fn event<'js>(ctx: &Ctx<'js>, kind: &str, target: &Object<'js>) -> Result<Object<'js>> {
    let proto = shared(ctx)?.net.borrow().protos[Proto::Event as usize]
        .clone()
        .restore(ctx)?;
    let ev = Object::new_proto(ctx.clone(), Some(&proto))?;
    ev.set("type", kind)?;
    ev.set("target", target.clone())?;
    ev.set("currentTarget", target.clone())?;
    ev.set("bubbles", false)?;
    ev.set("cancelable", false)?;
    ev.set("defaultPrevented", false)?;
    ev.set("isTrusted", true)?;
    Ok(ev)
}

/// Fires an event of `kind` at `target`, after `fill` added its fields.
pub(crate) fn fire<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    target: &Object<'js>,
    kind: &str,
    fill: impl FnOnce(&Object<'js>) -> Result<()>,
) -> Result<()> {
    let ev = event(ctx, kind, target)?;
    fill(&ev)?;
    dispatch(ctx, s, target, &ev)
}

/// Calls the `on<type>` property, then the listeners; an error in one is logged and the rest
/// still run (until the entry's time is up).
pub(crate) fn dispatch<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    target: &Object<'js>,
    ev: &Object<'js>,
) -> Result<()> {
    let kind: String = ev.get("type")?;
    let mut calls: Vec<Value<'js>> = Vec::new();
    let handler: Value = target.get(format!("on{kind}"))?;
    if handler.is_function() {
        calls.push(handler);
    }
    if let Some(cell) = Class::<Native>::from_object(target) {
        calls.extend(
            cell.borrow()
                .listeners
                .iter()
                .filter(|(k, _)| *k == kind)
                .map(|(_, f)| f.clone().into_value()),
        );
    }
    for f in calls {
        let Some(f) = f.as_function() else { continue };
        if f.call::<_, Value>((This(target.clone()), ev.clone()))
            .is_err()
        {
            report(ctx, s);
            if s.past_deadline() {
                break;
            }
        }
    }
    Ok(())
}

// ---- helpers shared by the interfaces ----

pub(crate) fn undefined<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    Ok(Value::new_undefined(ctx.clone()))
}

pub(crate) fn int<'js>(ctx: &Ctx<'js>, n: impl Into<i32>) -> Result<Value<'js>> {
    Ok(Value::new_int(ctx.clone(), n.into()))
}

pub(crate) fn boolean<'js>(ctx: &Ctx<'js>, b: bool) -> Result<Value<'js>> {
    Ok(Value::new_bool(ctx.clone(), b))
}

pub(crate) fn null<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    Ok(Value::new_null(ctx.clone()))
}

/// An error object with the given name (`TypeError`, `AbortError`, `InvalidStateError` ...).
pub(crate) fn error_value<'js>(ctx: &Ctx<'js>, name: &str, message: &str) -> Value<'js> {
    drop(Exception::throw_dom(ctx, name, message));
    ctx.catch()
}

/// A function call with arguments, without a generic instance per call site.
pub(crate) fn call<'js>(
    ctx: &Ctx<'js>,
    f: &Function<'js>,
    this: Value<'js>,
    args: &[Value<'js>],
) -> Result<Value<'js>> {
    let mut a = Args::new(ctx.clone(), args.len());
    a.this(this)?;
    for v in args {
        a.push_arg(v.clone())?;
    }
    f.call_arg(a)
}

/// A promise settled with `r`: a thrown JS error rejects it.
pub(crate) fn settled<'js>(ctx: &Ctx<'js>, r: Result<Value<'js>>) -> Result<Value<'js>> {
    let (p, resolve, reject) = Promise::new(ctx)?;
    let undef = Value::new_undefined(ctx.clone());
    match r {
        Ok(v) => call(ctx, &resolve, undef, &[v])?,
        Err(Error::Exception) => call(ctx, &reject, undef, &[ctx.catch()])?,
        Err(e) => call(
            ctx,
            &reject,
            undef,
            &[error_value(ctx, "TypeError", &e.to_string())],
        )?,
    };
    Ok(p.into_value())
}

/// A JS `ArrayBuffer` with a copy of `bytes`.
pub(crate) fn buffer<'js>(ctx: &Ctx<'js>, bytes: &[u8]) -> Result<Value<'js>> {
    Ok(ArrayBuffer::new_copy(ctx.clone(), bytes)?.into_value())
}

/// The bytes of an `ArrayBuffer` or a view of one.
pub(crate) fn bytes_of(v: &Value) -> Option<Vec<u8>> {
    let obj = v.as_object()?;
    if let Some(b) = ArrayBuffer::from_object(obj.clone()) {
        // SAFETY: read at once, before any JS runs.
        return b.as_raw().map(|p| unsafe { p.as_ref() }.to_vec());
    }
    let b: Object = obj.get("buffer").ok()?;
    let (off, len): (usize, usize) = (obj.get("byteOffset").ok()?, obj.get("byteLength").ok()?);
    let all = ArrayBuffer::from_object(b)?.as_raw()?;
    // SAFETY: as above.
    unsafe { all.as_ref() }
        .get(off..off.checked_add(len)?)
        .map(<[u8]>::to_vec)
}

/// Whether `v` is an object of the given interface.
pub(crate) fn is_pairs<'js>(v: &Value<'js>) -> Option<Class<'js, Native<'js>>> {
    let c = Class::<Native>::from_value(v).ok()?;
    let is = matches!(c.borrow().data, Data::Pairs(_));
    is.then_some(c)
}

/// The request's URL against the page: `None` for one that does not parse.
pub(crate) fn resolve(ctx: &Ctx, s: &Shared, rel: &str) -> Result<url::Url> {
    let base = s
        .with_cx(|cx| cx.net.page_url().to_owned())
        .ok_or_else(|| Exception::throw_internal(ctx, "no document"))?;
    url::Url::parse(&base)
        .and_then(|b| b.join(rel))
        .map_err(|_| Exception::throw_dom(ctx, "SyntaxError", &format!("invalid URL: {rel}")))
}

impl Shared {
    /// Logs the first refused request of the page.
    pub(crate) fn refusal(&self, e: &NetError) {
        let first = !std::mem::replace(&mut self.net.borrow_mut().refused, true);
        if first {
            self.log(
                LogLevel::Warn,
                format!("js: request failed: {}", net_error(e)),
            );
        }
    }
}

// ---- the bound members ----

const fn pr(on: On, name: &'static std::ffi::CStr, f: table::Get) -> Member {
    Member::get(on, name, Read::Js(f))
}

/// The network members (docs/js/j2-design.md section 12, the binding pattern); each object's
/// rows are contiguous.
pub(crate) const MEMBERS: &[Member] = &[
    // ---- globals ----
    Member::call(On::Net, c"fetch", 1, http::fetch),
    Member::ctor(On::Net, c"Headers", 0, pairs::new_headers),
    Member::ctor(On::Net, c"URLSearchParams", 0, pairs::new_params),
    Member::ctor(On::Net, c"FormData", 0, pairs::new_form),
    Member::ctor(On::Net, c"URL", 1, urls::new_url),
    Member::ctor(On::Net, c"AbortController", 0, http::new_controller),
    Member::ctor(On::Net, c"AbortSignal", 0, http::illegal),
    Member::ctor(On::Net, c"XMLHttpRequest", 0, http::new_xhr),
    Member::ctor(On::Net, c"Request", 1, http::new_request),
    Member::ctor(On::Net, c"Response", 0, http::new_response),
    Member::ctor(On::Net, c"EventSource", 1, stream::new_es),
    Member::ctor(On::Net, c"WebSocket", 1, stream::new_ws),
    // ---- event targets ----
    Member::call(On::Target, c"addEventListener", 2, add_listener),
    Member::call(On::Target, c"removeEventListener", 2, remove_listener),
    Member::call(On::Target, c"dispatchEvent", 1, dispatch_event),
    // ---- events ----
    Member::call(On::NetEvent, c"preventDefault", 0, no_op),
    Member::call(On::NetEvent, c"stopPropagation", 0, no_op),
    Member::call(On::NetEvent, c"stopImmediatePropagation", 0, no_op),
    // ---- Headers, URLSearchParams and FormData ----
    Member::call(On::Pairs, c"append", 2, pairs::append),
    Member::call(On::Pairs, c"delete", 1, pairs::delete),
    Member::call(On::Pairs, c"get", 1, pairs::get),
    Member::call(On::Pairs, c"getAll", 1, pairs::get_all),
    Member::call(On::Pairs, c"has", 1, pairs::has),
    Member::call(On::Pairs, c"set", 2, pairs::set),
    Member::call(On::Pairs, c"forEach", 1, pairs::for_each),
    Member::call(On::Pairs, c"keys", 0, pairs::keys),
    Member::call(On::Pairs, c"values", 0, pairs::values),
    Member::call(On::Pairs, c"entries", 0, pairs::entries),
    Member::call(On::Params, c"sort", 0, pairs::sort),
    Member::call(On::Params, c"toString", 0, pairs::to_string),
    pr(On::Params, c"size", pairs::size),
    // ---- URL ----
    pr(On::Url, c"searchParams", urls::search_params),
    Member::call(On::Url, c"toString", 0, urls::to_string_call),
    Member::call(On::Url, c"toJSON", 0, urls::to_string_call),
    Member::prop(
        On::Url,
        c"href",
        Read::Js(urls::href),
        Write::Js(urls::set_href),
    ),
    pr(On::Url, c"origin", urls::origin),
    Member::prop(
        On::Url,
        c"protocol",
        Read::Js(urls::protocol),
        Write::Js(urls::set_protocol),
    ),
    Member::prop(
        On::Url,
        c"username",
        Read::Js(urls::username),
        Write::Js(urls::set_username),
    ),
    Member::prop(
        On::Url,
        c"password",
        Read::Js(urls::password),
        Write::Js(urls::set_password),
    ),
    Member::prop(
        On::Url,
        c"host",
        Read::Js(urls::host),
        Write::Js(urls::set_host),
    ),
    Member::prop(
        On::Url,
        c"hostname",
        Read::Js(urls::hostname),
        Write::Js(urls::set_hostname),
    ),
    Member::prop(
        On::Url,
        c"port",
        Read::Js(urls::port),
        Write::Js(urls::set_port),
    ),
    Member::prop(
        On::Url,
        c"pathname",
        Read::Js(urls::pathname),
        Write::Js(urls::set_pathname),
    ),
    Member::prop(
        On::Url,
        c"search",
        Read::Js(urls::search),
        Write::Js(urls::set_search),
    ),
    Member::prop(
        On::Url,
        c"hash",
        Read::Js(urls::hash),
        Write::Js(urls::set_hash),
    ),
    // ---- AbortSignal and AbortController ----
    pr(On::Signal, c"aborted", http::signal_aborted),
    pr(On::Signal, c"reason", http::signal_reason),
    Member::call(On::Signal, c"throwIfAborted", 0, http::throw_if_aborted),
    pr(On::Controller, c"signal", http::controller_signal),
    Member::call(On::Controller, c"abort", 0, http::controller_abort),
    // ---- XMLHttpRequest ----
    Member::call(On::Xhr, c"open", 2, http::xhr_open),
    Member::call(On::Xhr, c"send", 0, http::xhr_send),
    Member::call(On::Xhr, c"abort", 0, http::xhr_abort),
    Member::call(On::Xhr, c"setRequestHeader", 2, http::xhr_set_header),
    Member::call(On::Xhr, c"getResponseHeader", 1, http::xhr_get_header),
    Member::call(On::Xhr, c"getAllResponseHeaders", 0, http::xhr_all_headers),
    Member::call(On::Xhr, c"overrideMimeType", 1, no_op),
    pr(On::Xhr, c"readyState", http::xhr_ready_state),
    pr(On::Xhr, c"status", http::xhr_status),
    pr(On::Xhr, c"statusText", http::xhr_status_text),
    pr(On::Xhr, c"response", http::xhr_response),
    pr(On::Xhr, c"responseText", http::xhr_response_text),
    pr(On::Xhr, c"responseURL", http::xhr_response_url),
    pr(On::Xhr, c"upload", http::xhr_upload),
    Member::prop(
        On::Xhr,
        c"responseType",
        Read::Js(http::xhr_response_type),
        Write::Js(http::xhr_set_response_type),
    ),
    Member::prop(
        On::Xhr,
        c"timeout",
        Read::Js(http::xhr_timeout),
        Write::Js(http::xhr_set_timeout),
    ),
    Member::prop(
        On::Xhr,
        c"withCredentials",
        Read::Js(http::xhr_credentials),
        Write::Js(http::xhr_set_credentials),
    ),
    Member::konst(On::XhrK, c"UNSENT", 0),
    Member::konst(On::XhrK, c"OPENED", 1),
    Member::konst(On::XhrK, c"HEADERS_RECEIVED", 2),
    Member::konst(On::XhrK, c"LOADING", 3),
    Member::konst(On::XhrK, c"DONE", 4),
    // ---- Request and Response ----
    pr(On::Request, c"url", http::request_url),
    pr(On::Request, c"method", http::request_method),
    pr(On::Request, c"headers", http::request_headers),
    pr(On::Request, c"signal", http::request_signal),
    pr(On::Response, c"ok", http::response_ok),
    pr(On::Response, c"status", http::response_status),
    pr(On::Response, c"statusText", http::response_status_text),
    pr(On::Response, c"url", http::response_url),
    pr(On::Response, c"headers", http::response_headers),
    pr(On::Response, c"bodyUsed", http::response_used),
    Member::call(On::Response, c"text", 0, http::response_text),
    Member::call(On::Response, c"json", 0, http::response_json),
    Member::call(On::Response, c"arrayBuffer", 0, http::response_array_buffer),
    // ---- EventSource ----
    pr(On::Es, c"url", stream::es_url),
    pr(On::Es, c"readyState", stream::es_ready_state),
    pr(On::Es, c"withCredentials", stream::es_credentials),
    Member::call(On::Es, c"close", 0, stream::es_close),
    Member::konst(On::EsK, c"CONNECTING", 0),
    Member::konst(On::EsK, c"OPEN", 1),
    Member::konst(On::EsK, c"CLOSED", 2),
    // ---- WebSocket ----
    pr(On::Ws, c"url", stream::ws_url),
    pr(On::Ws, c"readyState", stream::ws_ready_state),
    pr(On::Ws, c"protocol", stream::ws_protocol),
    pr(On::Ws, c"extensions", stream::ws_extensions),
    pr(On::Ws, c"bufferedAmount", stream::ws_buffered),
    Member::call(On::Ws, c"send", 1, stream::ws_send),
    Member::call(On::Ws, c"close", 0, stream::ws_close),
    Member::konst(On::WsK, c"CONNECTING", 0),
    Member::konst(On::WsK, c"OPEN", 1),
    Member::konst(On::WsK, c"CLOSING", 2),
    Member::konst(On::WsK, c"CLOSED", 3),
];

// ---- EventTarget ----

fn no_op<'js>(ctx: &Ctx<'js>, _this: &Value<'js>, _: &Argv<'_, 'js>) -> Result<Value<'js>> {
    undefined(ctx)
}

fn add_listener<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let kind = args.string(0)?;
    if let Some(f) = args.function(1)? {
        let cell = native(this)?;
        let mut n = cell.borrow_mut();
        if !n.listeners.iter().any(|(k, g)| *k == kind && *g == f) {
            n.listeners.push((kind, f));
        }
    }
    undefined(ctx)
}

fn remove_listener<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let kind = args.string(0)?;
    if let Some(f) = args.function(1)? {
        native(this)?
            .borrow_mut()
            .listeners
            .retain(|(k, g)| !(*k == kind && *g == f));
    }
    undefined(ctx)
}

fn dispatch_event<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let (Some(target), Some(ev)) = (this.as_object(), args.get(0).into_object()) else {
        return Err(Exception::throw_type(ctx, "not an event"));
    };
    dispatch(ctx, &*shared(ctx)?, target, &ev)?;
    boolean(ctx, !ev.get::<_, bool>("defaultPrevented").unwrap_or(false))
}

// ---- installing ----

/// Interfaces with a constructor: the global's name and its prototype.
const INTERFACES: [(&str, Proto); 11] = [
    ("Headers", Proto::Headers),
    ("URLSearchParams", Proto::Params),
    ("FormData", Proto::Form),
    ("URL", Proto::Url),
    ("AbortController", Proto::Controller),
    ("AbortSignal", Proto::Signal),
    ("XMLHttpRequest", Proto::Xhr),
    ("Request", Proto::Request),
    ("Response", Proto::Response),
    ("EventSource", Proto::Es),
    ("WebSocket", Proto::Ws),
];

/// Makes the prototypes and defines the globals.
pub(crate) fn install(ctx: &Ctx, shared: &std::rc::Rc<Shared>) -> Result<()> {
    let new = || Object::new(ctx.clone());
    // In `Proto` order.
    let protos = [
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
        new()?,
    ];
    let at = |p: Proto| &protos[p as usize];
    // Headers, URLSearchParams and FormData share the pairs members; the targets share
    // `addEventListener`.
    for p in [Proto::Headers, Proto::Params, Proto::Form] {
        at(p).set_prototype(Some(at(Proto::Pairs)))?;
    }
    for p in [Proto::Signal, Proto::Xhr, Proto::Es, Proto::Ws] {
        at(p).set_prototype(Some(at(Proto::Target)))?;
    }
    for (p, on) in [
        (Proto::Target, On::Target),
        (Proto::Event, On::NetEvent),
        (Proto::Pairs, On::Pairs),
        (Proto::Params, On::Params),
        (Proto::Url, On::Url),
        (Proto::Signal, On::Signal),
        (Proto::Controller, On::Controller),
        (Proto::Xhr, On::Xhr),
        (Proto::Request, On::Request),
        (Proto::Response, On::Response),
        (Proto::Es, On::Es),
        (Proto::Ws, On::Ws),
    ] {
        table::install(ctx, at(p), on)?;
    }
    let g = ctx.globals();
    table::install(ctx, &g, On::Net)?;
    for (name, proto) in INTERFACES {
        let p = at(proto);
        let ctor: Object = g.get(name)?;
        ctor.set("prototype", p.clone())?;
        p.set("constructor", ctor.clone())?;
        let constants = match proto {
            Proto::Xhr => On::XhrK,
            Proto::Es => On::EsK,
            Proto::Ws => On::WsK,
            _ => continue,
        };
        table::install(ctx, &ctor, constants)?;
        table::install(ctx, p, constants)?;
    }
    // `for (const [k, v] of headers)`
    let entries: Value = at(Proto::Pairs).get("entries")?;
    at(Proto::Pairs).set(Symbol::iterator(ctx.clone()), entries)?;
    let saved: Vec<_> = protos
        .iter()
        .map(|p| Persistent::save(ctx, p.clone()))
        .collect();
    shared.net.borrow_mut().protos = saved;
    Ok(())
}
