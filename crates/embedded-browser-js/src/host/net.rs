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

use std::collections::VecDeque;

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
use super::table::{self, Argv, Member, Read, Write, string as text};
use super::{Shared, report};

mod http;
mod pairs;
pub(crate) mod readable;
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
    /// `localStorage` (false) or `sessionStorage` (true).
    Storage(bool),
    Stream(Box<readable::Rs<'js>>),
    Reader(Box<readable::Rd<'js>>),
    /// `ReadableStreamDefaultController`: its stream.
    Ctl(Value<'js>),
    /// A stream's async iterator.
    Iter(Box<readable::It<'js>>),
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
            Data::Response(r) => {
                r.headers.trace(tracer);
                r.stream.iter().for_each(|v| v.trace(tracer));
            }
            Data::Stream(s) => s.trace(tracer),
            Data::Reader(r) => r.trace(tracer),
            Data::Ctl(v) => v.trace(tracer),
            Data::Iter(i) => i.trace(tracer),
            Data::Es(_) | Data::Ws(_) | Data::Target | Data::Storage(_) => {}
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
        let __cell = $crate::host::net::expect($ctx, $this, $crate::host::net::Tag::$var)?;
        let mut __b = __cell.borrow_mut();
        let $crate::host::net::Data::$var($x) = &mut __b.data else {
            return Err(rquickjs::Error::Unknown);
        };
    };
}
pub(super) use me;

/// Which variant of [`Data`] a member needs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tag {
    Pairs,
    Url,
    Signal,
    Controller,
    Xhr,
    Request,
    Response,
    Es,
    Ws,
    Target,
    Storage,
    Stream,
    Reader,
    Ctl,
    Iter,
}

impl Data<'_> {
    fn tag(&self) -> Tag {
        match self {
            Data::Pairs(_) => Tag::Pairs,
            Data::Url(_) => Tag::Url,
            Data::Signal(_) => Tag::Signal,
            Data::Controller(_) => Tag::Controller,
            Data::Xhr(_) => Tag::Xhr,
            Data::Request(_) => Tag::Request,
            Data::Response(_) => Tag::Response,
            Data::Es(_) => Tag::Es,
            Data::Ws(_) => Tag::Ws,
            Data::Target => Tag::Target,
            Data::Storage(_) => Tag::Storage,
            Data::Stream(_) => Tag::Stream,
            Data::Reader(_) => Tag::Reader,
            Data::Ctl(_) => Tag::Ctl,
            Data::Iter(_) => Tag::Iter,
        }
    }
}

/// `this` as a [`Native`] of the given variant, or a TypeError. Out of line, so a member's
/// code is its own.
pub(crate) fn expect<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    tag: Tag,
) -> Result<Class<'js, Native<'js>>> {
    let cell = native(this)?;
    if cell.borrow().data.tag() != tag {
        return Err(Exception::throw_type(ctx, "Illegal invocation"));
    }
    Ok(cell)
}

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
    Storage,
    Stream,
    Reader,
    Ctl,
    Iter,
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

/// A few entries by id: at most a handful of requests and streams are open, so a list is
/// smaller than a hash map (and one less instance of it in the image).
pub(crate) struct Slots<T>(Vec<(u64, T)>);

impl<T> Default for Slots<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Slots<T> {
    pub(crate) fn insert(&mut self, id: u64, v: T) {
        self.remove(&id);
        self.0.push((id, v));
    }

    pub(crate) fn get(&self, id: &u64) -> Option<&T> {
        self.0.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }

    pub(crate) fn get_mut(&mut self, id: &u64) -> Option<&mut T> {
        self.0.iter_mut().find(|(k, _)| k == id).map(|(_, v)| v)
    }

    pub(crate) fn remove(&mut self, id: &u64) -> Option<T> {
        let i = self.0.iter().position(|(k, _)| k == id)?;
        Some(self.0.swap_remove(i).1)
    }

    pub(crate) fn contains_key(&self, id: &u64) -> bool {
        self.get(id).is_some()
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &u64> {
        self.0.iter().map(|(k, _)| k)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&u64, &T)> {
        self.0.iter().map(|(k, v)| (k, v))
    }
}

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

/// A stream's events that wait in the queue count against this by default (section 6;
/// `HostOptions::stream_queue`).
pub(crate) const STREAM_QUEUE: usize = 64 << 10;

#[derive(Default)]
pub(crate) struct NetState {
    protos: Vec<Persistent<Object<'static>>>,
    /// Host requests in flight, by request id.
    pub(crate) reqs: Slots<Pending>,
    /// Open streams, by id: the EventSource or WebSocket object.
    pub(crate) streams: Slots<Persistent<Object<'static>>>,
    inbox: VecDeque<Inbound>,
    /// Bytes of each stream's events in the inbox.
    queued: Slots<usize>,
    /// Streams closed for a full queue: later events are dropped.
    overflowed: Vec<u64>,
    due: Vec<Due>,
    pub(crate) next_signal: u64,
    /// The JS heap's meter: response bodies are counted in it.
    pub(crate) meter: JsMeter,
    /// A refused request was logged.
    pub(crate) refused: bool,
    /// What one stream's waiting events may hold ([`STREAM_QUEUE`] unless the options say).
    queue_cap: usize,
}

impl NetState {
    pub(crate) fn new(meter: JsMeter, queue_cap: usize) -> Self {
        Self {
            meter,
            queue_cap,
            ..Self::default()
        }
    }

    /// Drops every root (before the context is freed).
    pub(crate) fn clear(&mut self) {
        *self = Self {
            meter: self.meter.clone(),
            queue_cap: self.queue_cap,
            ..Self::default()
        };
    }

    /// A response for a request of the page.
    pub(crate) fn response(&mut self, id: ReqId, result: std::result::Result<Response, NetError>) {
        if let Some(p) = self.reqs.remove(&id.0) {
            self.inbox.push_back(Inbound::Response(p, result));
        }
    }

    /// An event of a stream. A stream whose events pass its queue cap unread is closed with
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
        let total = self.queued.get(&id).copied().unwrap_or(0) + len;
        if total <= self.queue_cap {
            self.queued.insert(id, total);
        }
        if total > self.queue_cap {
            (cx.log)(embedded_browser::LogLine::new(
                LogLevel::Warn,
                format!(
                    "js: stream closed: {total} bytes waiting, over its {} B queue",
                    self.queue_cap
                ),
            ));
            self.queued.remove(&id);
            self.overflowed.push(id);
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
    // Own data properties: the DOM's `Event` prototype (the parent) has getters of these names.
    let no = || Value::new_bool(ctx.clone(), false);
    own(&ev, c"type", text(ctx, kind)?)?;
    own(&ev, c"target", target.clone().into_value())?;
    own(&ev, c"currentTarget", target.clone().into_value())?;
    own(&ev, c"bubbles", no())?;
    own(&ev, c"cancelable", no())?;
    own(&ev, c"defaultPrevented", no())?;
    own(&ev, c"isTrusted", Value::new_bool(ctx.clone(), true))?;
    Ok(ev)
}

/// Defines a writable own data property (not a set, which would reach an inherited getter).
fn own<'js>(o: &Object<'js>, key: &std::ffi::CStr, v: Value<'js>) -> Result<()> {
    let ctx = o.ctx();
    // SAFETY: live values of this context; the call takes the extra reference made here.
    let r = unsafe {
        let raw = rquickjs::qjs::JS_DupValue(ctx.as_raw().as_ptr(), v.as_raw());
        rquickjs::qjs::JS_DefinePropertyValueStr(
            ctx.as_raw().as_ptr(),
            o.as_raw(),
            key.as_ptr(),
            raw,
            rquickjs::qjs::JS_PROP_C_W_E as _,
        )
    };
    match r < 0 {
        true => Err(rquickjs::Error::Exception),
        false => Ok(()),
    }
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

/// A promise already rejected with `e`.
pub(crate) fn rejected<'js>(ctx: &Ctx<'js>, e: Value<'js>) -> Result<Value<'js>> {
    let (p, _, rej) = Promise::new(ctx)?;
    call(ctx, &rej, undefined(ctx)?, &[e])?;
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

/// A field of a network object as a value.
pub(crate) enum Field<'a, 'js> {
    /// Wrong kind of `this`.
    None,
    Null,
    Str(&'a str),
    Int(i32),
    Bool(bool),
    Val(&'a Value<'js>),
}

type Pick = for<'a, 'js> fn(&'a Data<'js>) -> Field<'a, 'js>;

/// One getter for all the plain fields: `pick` reads it off the object's data.
fn field<'js>(ctx: &Ctx<'js>, this: &Value<'js>, pick: Pick) -> Result<Value<'js>> {
    let cell = native(this)?;
    let b = cell.borrow();
    match pick(&b.data) {
        Field::Str(s) => text(ctx, s),
        Field::Int(n) => int(ctx, n),
        Field::Bool(v) => boolean(ctx, v),
        Field::Val(v) => Ok(v.clone()),
        Field::Null => null(ctx),
        Field::None => Err(Exception::throw_type(ctx, "Illegal invocation")),
    }
}

macro_rules! fld {
    ($on:expr, $name:expr, $var:ident($x:ident) => $e:expr) => {
        Member::get(
            $on,
            $name,
            Read::Js(|ctx, this| {
                field(ctx, this, |d| match d {
                    Data::$var($x) => $e,
                    _ => Field::None,
                })
            }),
        )
    };
}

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
    Member::ctor(On::Net, c"Response", 0, http::illegal),
    Member::ctor(On::Net, c"EventSource", 1, stream::new_es),
    Member::ctor(On::Net, c"WebSocket", 1, stream::new_ws),
    Member::ctor(On::Net, c"ReadableStream", 0, readable::new_stream),
    Member::ctor(
        On::Net,
        c"ReadableStreamDefaultReader",
        1,
        readable::new_reader,
    ),
    Member::ctor(
        On::Net,
        c"ReadableStreamDefaultController",
        0,
        http::illegal,
    ),
    // `localStorage instanceof Storage`; not constructible.
    Member::ctor(On::Net, c"Storage", 0, http::illegal),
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
    fld!(On::Params, c"size", Pairs(p) => Field::Int(p.list.len() as i32)),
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
    pr(On::Url, c"protocol", urls::protocol),
    pr(On::Url, c"username", urls::username),
    pr(On::Url, c"password", urls::password),
    pr(On::Url, c"host", urls::host),
    pr(On::Url, c"hostname", urls::hostname),
    pr(On::Url, c"port", urls::port),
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
    fld!(On::Signal, c"aborted", Signal(s) => Field::Bool(s.aborted)),
    fld!(On::Signal, c"reason", Signal(s) => Field::Val(&s.reason)),
    Member::call(On::Signal, c"throwIfAborted", 0, http::throw_if_aborted),
    fld!(On::Controller, c"signal", Controller(v) => Field::Val(v)),
    Member::call(On::Controller, c"abort", 0, http::controller_abort),
    // ---- XMLHttpRequest ----
    Member::call(On::Xhr, c"open", 2, http::xhr_open),
    Member::call(On::Xhr, c"send", 0, http::xhr_send),
    Member::call(On::Xhr, c"abort", 0, http::xhr_abort),
    Member::call(On::Xhr, c"setRequestHeader", 2, http::xhr_set_header),
    Member::call(On::Xhr, c"getResponseHeader", 1, http::xhr_get_header),
    Member::call(On::Xhr, c"getAllResponseHeaders", 0, http::xhr_all_headers),
    Member::call(On::Xhr, c"overrideMimeType", 1, no_op),
    fld!(On::Xhr, c"readyState", Xhr(x) => Field::Int(x.state.into())),
    fld!(On::Xhr, c"status", Xhr(x) => Field::Int(if x.state >= 2 { x.status.into() } else { 0 })),
    fld!(On::Xhr, c"statusText", Xhr(x) => Field::Str(if x.state >= 2 { http::reason(x.status) } else { "" })),
    pr(On::Xhr, c"response", http::xhr_response),
    pr(On::Xhr, c"responseText", http::xhr_response_text),
    fld!(On::Xhr, c"responseURL", Xhr(x) => Field::Str(&x.resp_url)),
    pr(On::Xhr, c"upload", http::xhr_upload),
    Member::prop(
        On::Xhr,
        c"responseType",
        Read::Js(|ctx, this| {
            field(ctx, this, |d| match d {
                Data::Xhr(x) => Field::Str(&x.response_type),
                _ => Field::None,
            })
        }),
        Write::Js(http::xhr_set_response_type),
    ),
    Member::prop(
        On::Xhr,
        c"timeout",
        Read::Js(|ctx, this| {
            field(ctx, this, |d| match d {
                Data::Xhr(x) => Field::Int(x.timeout as i32),
                _ => Field::None,
            })
        }),
        Write::Js(http::xhr_set_timeout),
    ),
    Member::prop(
        On::Xhr,
        c"withCredentials",
        Read::Js(|ctx, this| {
            field(ctx, this, |d| match d {
                Data::Xhr(x) => Field::Bool(x.credentials),
                _ => Field::None,
            })
        }),
        Write::Js(http::xhr_set_credentials),
    ),
    Member::konst(On::XhrK, c"UNSENT", 0),
    Member::konst(On::XhrK, c"OPENED", 1),
    Member::konst(On::XhrK, c"HEADERS_RECEIVED", 2),
    Member::konst(On::XhrK, c"LOADING", 3),
    Member::konst(On::XhrK, c"DONE", 4),
    // ---- Request and Response ----
    fld!(On::Request, c"url", Request(r) => Field::Str(&r.url)),
    fld!(On::Request, c"method", Request(r) => Field::Str(&r.method)),
    fld!(On::Request, c"headers", Request(r) => Field::Val(&r.headers)),
    fld!(On::Request, c"signal", Request(r) => if r.signal.is_undefined() { Field::Null } else { Field::Val(&r.signal) }),
    fld!(On::Response, c"ok", Response(r) => Field::Bool((200..300).contains(&r.status))),
    fld!(On::Response, c"status", Response(r) => Field::Int(r.status.into())),
    fld!(On::Response, c"statusText", Response(r) => Field::Str(http::reason(r.status))),
    fld!(On::Response, c"url", Response(r) => Field::Str(&r.url)),
    fld!(On::Response, c"headers", Response(r) => Field::Val(&r.headers)),
    pr(On::Response, c"bodyUsed", http::body_used),
    pr(On::Response, c"body", http::response_body),
    Member::call(On::Response, c"text", 0, http::response_text),
    Member::call(On::Response, c"json", 0, http::response_json),
    Member::call(On::Response, c"arrayBuffer", 0, http::response_array_buffer),
    // ---- EventSource ----
    fld!(On::Es, c"url", Es(e) => Field::Str(&e.url)),
    fld!(On::Es, c"readyState", Es(e) => Field::Int(e.state.into())),
    fld!(On::Es, c"withCredentials", Es(e) => Field::Bool(e.credentials)),
    Member::call(On::Es, c"close", 0, stream::es_close),
    Member::konst(On::EsK, c"CONNECTING", 0),
    Member::konst(On::EsK, c"OPEN", 1),
    Member::konst(On::EsK, c"CLOSED", 2),
    // ---- WebSocket ----
    fld!(On::Ws, c"url", Ws(w) => Field::Str(&w.url)),
    fld!(On::Ws, c"readyState", Ws(w) => Field::Int(w.state.into())),
    fld!(On::Ws, c"protocol", Ws(w) => Field::Str(&w.protocol)),
    fld!(On::Ws, c"extensions", Ws(_w) => Field::Str("")),
    fld!(On::Ws, c"bufferedAmount", Ws(_w) => Field::Int(0)),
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
const INTERFACES: [(&str, Proto); 15] = [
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
    ("Storage", Proto::Storage),
    ("ReadableStream", Proto::Stream),
    ("ReadableStreamDefaultReader", Proto::Reader),
    ("ReadableStreamDefaultController", Proto::Ctl),
];

/// Makes the prototypes and defines the globals.
pub(crate) fn install(ctx: &Ctx, shared: &std::rc::Rc<Shared>) -> Result<()> {
    let new = || Object::new(ctx.clone());
    // In `Proto` order.
    let protos = (0..19).map(|_| new()).collect::<Result<Vec<_>>>()?;
    let at = |p: Proto| &protos[p as usize];
    // Network events are plain objects; `instanceof Event` holds through the DOM's `Event`.
    at(Proto::Event).set_prototype(Some(&super::node::proto(
        ctx,
        shared,
        super::bind::If::Event,
    )?))?;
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
        (Proto::Storage, On::Storage),
        (Proto::Stream, On::Stream),
        (Proto::Reader, On::Reader),
        (Proto::Ctl, On::Ctl),
        (Proto::Iter, On::Iter),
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
    readable::install(ctx, at(Proto::Stream), at(Proto::Iter))?;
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
