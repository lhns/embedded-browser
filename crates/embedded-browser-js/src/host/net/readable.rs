//! `ReadableStream`, its default reader and controller (WHATWG Streams, the readable half).
//!
//! The Rust side keeps the fixed-size state (charged to the JS meter, [`Charge`]); queued
//! chunks and pending reads live in JS arrays of the stream object (chunks and sizes, resolve
//! and reject functions, alternating; a [`Fifo`]), so the page's heap budget meters them. Both
//! are capped ([`MAX_QUEUED`], [`MAX_READS`]). Nothing here looks up a built-in on a live
//! object (`Array.prototype.shift`, `Promise.prototype.then`, `Function.prototype.bind`): a
//! page may replace them; the host calls the ones it kept at install.
//!
//! Left out: `tee`, `pipeTo`, `pipeThrough`, BYOB readers (`getReader({mode: 'byob'})` is a
//! TypeError; a `type: 'bytes'` source gets the default controller with `byobRequest` null).
//! `Response.body` is a stream over the bytes the response holds, 64 KiB a chunk.

use embedded_browser::JsMeter;
use rquickjs::class::Trace;
use rquickjs::convert::Coerced;
use rquickjs::function::{Opt, This};
use rquickjs::{Array, Class, Ctx, Error, Exception, Function, Object, Promise, Result, Value};

use super::super::bind::{Keep, On, kept};
use super::super::table::{Argv, Member, Read, call_fn, item, prop, put, put_item, to_string};
use super::{Data, Native, Proto, Tag, call, expect, make, rejected, shared, undefined};

const READABLE: u8 = 0;
const CLOSED: u8 = 1;
const ERRORED: u8 = 2;

/// Chunks a stream may hold; one more errors the stream.
pub(crate) const MAX_QUEUED: usize = 4096;
/// Reads one stream may have waiting; one more is rejected.
pub(crate) const MAX_READS: usize = 1024;
/// What a `Response.body` chunk holds at most.
const BODY_CHUNK: usize = 64 << 10;

type Cell<'js> = Class<'js, Native<'js>>;

pub(crate) struct Rs<'js> {
    state: u8,
    error: Value<'js>,
    /// Chunk, size, chunk, size ...
    queue: Fifo<'js>,
    total: f64,
    /// Resolve, reject, resolve, reject ... of the reads waiting for a chunk.
    reads: Fifo<'js>,
    /// The reader, `undefined` when unlocked (`true` once a body method consumed the stream).
    reader: Value<'js>,
    controller: Value<'js>,
    source: Value<'js>,
    size: Value<'js>,
    hwm: f64,
    bytes: bool,
    started: bool,
    pulling: bool,
    pull_again: bool,
    close_requested: bool,
    disturbed: bool,
    /// A `Response.body`: the response and how much of its bytes were handed out.
    body: Option<(Value<'js>, usize)>,
    _charge: Charge,
}

impl<'js> Rs<'js> {
    pub(crate) fn trace(&self, t: rquickjs::class::Tracer<'_, 'js>) {
        for v in [
            &self.error,
            self.queue.arr.as_value(),
            self.reads.arr.as_value(),
            &self.reader,
            &self.controller,
            &self.source,
            &self.size,
        ] {
            v.trace(t);
        }
        if let Some((r, _)) = &self.body {
            r.trace(t);
        }
    }

    fn desired(&self) -> Option<f64> {
        match self.state {
            ERRORED => None,
            CLOSED => Some(0.0),
            _ => Some(self.hwm - self.total),
        }
    }

    fn wants_pull(&self) -> bool {
        self.state == READABLE
            && !self.close_requested
            && self.started
            && (!self.reads.is_empty() || self.desired().is_some_and(|d| d > 0.0))
    }
}

pub(crate) struct Rd<'js> {
    /// `undefined` once released.
    stream: Value<'js>,
    /// The `closed` promise, its resolve and its reject (undefined for a settled one).
    closed: Option<(Value<'js>, Value<'js>, Value<'js>)>,
    /// Made by `values()`: released when the stream ends.
    auto: bool,
    _charge: Charge,
}

impl<'js> Rd<'js> {
    pub(crate) fn trace(&self, t: rquickjs::class::Tracer<'_, 'js>) {
        self.stream.trace(t);
        if let Some((a, b, c)) = &self.closed {
            a.trace(t);
            b.trace(t);
            c.trace(t);
        }
    }
}

/// An async iterator over a stream (`values()`).
pub(crate) struct It<'js> {
    reader: Value<'js>,
    prevent_cancel: bool,
    _charge: Charge,
}

impl<'js> It<'js> {
    pub(crate) fn trace(&self, t: rquickjs::class::Tracer<'_, 'js>) {
        self.reader.trace(t);
    }
}

pub(crate) const RS_BYTES: usize = 2 * std::mem::size_of::<Rs>();
pub(crate) const RD_BYTES: usize = 2 * std::mem::size_of::<Rd>();
pub(crate) const IT_BYTES: usize = 2 * std::mem::size_of::<It>();

#[cfg(test)]
thread_local! {
    static CHARGED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Bytes of boxes charged on this thread right now (tests).
#[cfg(test)]
pub(crate) fn charged_now() -> usize {
    CHARGED.with(|c| c.get())
}

/// A Rust box outside the JS heap, counted on the JS meter while it lives (as `observe.rs`).
struct Charge {
    meter: JsMeter,
    bytes: usize,
}

impl Charge {
    fn new(ctx: &Ctx, bytes: usize) -> Result<Self> {
        let meter = shared(ctx)?.meter.clone();
        meter.add(bytes);
        #[cfg(test)]
        CHARGED.with(|c| c.set(c.get() + bytes));
        Ok(Self { meter, bytes })
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.meter.sub(self.bytes);
        #[cfg(test)]
        CHARGED.with(|c| c.set(c.get() - self.bytes));
    }
}

/// A first-in first-out list in a JS array (so the page's heap budget meters it): a head
/// index, no `shift`. Popped slots are cleared; the array is rebuilt once the dead head is
/// as long as the live rest, so a dequeue is O(1) amortised.
#[derive(Clone)]
struct Fifo<'js> {
    arr: Array<'js>,
    head: usize,
    tail: usize,
}

impl<'js> Fifo<'js> {
    fn new(ctx: &Ctx<'js>) -> Result<Self> {
        Ok(Self {
            arr: Array::new(ctx.clone())?,
            head: 0,
            tail: 0,
        })
    }

    fn len(&self) -> usize {
        self.tail - self.head
    }

    fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    fn push(&mut self, v: Value<'js>) -> Result<()> {
        put_item(&self.arr, self.tail, v)?;
        self.tail += 1;
        Ok(())
    }

    fn pop(&mut self, ctx: &Ctx<'js>) -> Result<Option<Value<'js>>> {
        if self.is_empty() {
            return Ok(None);
        }
        let v = item(&self.arr, self.head)?;
        put_item(&self.arr, self.head, Value::new_undefined(ctx.clone()))?;
        self.head += 1;
        if self.head >= 64 && self.head >= self.len() {
            let live = self.items()?;
            *self = Self::new(ctx)?;
            for v in live {
                self.push(v)?;
            }
        }
        Ok(Some(v))
    }

    /// The live items, in order.
    fn items(&self) -> Result<Vec<Value<'js>>> {
        (self.head..self.tail).map(|i| item(&self.arr, i)).collect()
    }
}

/// `f` on the list `pick` finds in the stream. The list is worked on outside the stream's
/// borrow (making arrays may collect, and a collection traces the stream).
fn fifo<'js, R>(
    c: &Cell<'js>,
    pick: for<'a> fn(&'a mut Rs<'js>) -> &'a mut Fifo<'js>,
    f: impl FnOnce(&mut Fifo<'js>) -> Result<R>,
) -> Result<R> {
    let mut l = with(c, |s| pick(s).clone())?;
    let r = f(&mut l);
    with(c, |s| *pick(s) = l)?;
    r
}

fn queue_of<'a, 'js>(s: &'a mut Rs<'js>) -> &'a mut Fifo<'js> {
    &mut s.queue
}

fn reads_of<'a, 'js>(s: &'a mut Rs<'js>) -> &'a mut Fifo<'js> {
    &mut s.reads
}

// ---- small helpers ----

fn type_error<'js>(ctx: &Ctx<'js>, msg: &str) -> Value<'js> {
    drop(Exception::throw_type(ctx, msg));
    ctx.catch()
}

fn range_error<'js>(ctx: &Ctx<'js>, msg: &str) -> Value<'js> {
    drop(Exception::throw_range(ctx, msg));
    ctx.catch()
}

fn with<'js, R>(c: &Cell<'js>, f: impl FnOnce(&mut Rs<'js>) -> R) -> Result<R> {
    match &mut c.borrow_mut().data {
        Data::Stream(s) => Ok(f(s)),
        _ => Err(Error::Unknown),
    }
}

fn resolved<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<Value<'js>> {
    super::settled(ctx, Ok(v))
}

fn result<'js>(ctx: &Ctx<'js>, value: Value<'js>, done: bool) -> Result<Value<'js>> {
    let o = Object::new(ctx.clone())?;
    put(&o, "value", value)?;
    put(&o, "done", Value::new_bool(ctx.clone(), done))?;
    Ok(o.into_value())
}

/// A built-in the host kept at install.
fn intrinsic<'js>(ctx: &Ctx<'js>, k: Keep) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    kept(ctx, &s, k)?.ok_or(Error::Unknown)
}

/// `p.then(ok, err)`, with the `then` of the built-in `Promise`.
fn then<'js>(
    ctx: &Ctx<'js>,
    p: &Value<'js>,
    ok: Function<'js>,
    err: Option<Function<'js>>,
) -> Result<Value<'js>> {
    let err = err.map_or_else(|| Value::new_undefined(ctx.clone()), Function::into_value);
    call_fn(
        ctx,
        &intrinsic(ctx, Keep::PromiseThen)?,
        p,
        &[ok.into_value(), err],
    )
}

/// A promise for `v`: itself when it is one (resolving a promise with it would look up its
/// `then`, which the page may have replaced), else a promise resolved with it.
fn promise_of<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> Result<Value<'js>> {
    match v.is_promise() {
        true => Ok(v),
        false => resolved(ctx, v),
    }
}

/// Marks a promise as handled (a rejection of it is not reported).
fn quiet<'js>(ctx: &Ctx<'js>, p: &Value<'js>) -> Result<()> {
    let noop = Function::new(ctx.clone(), || ())?;
    let undef = Value::new_undefined(ctx.clone());
    call_fn(
        ctx,
        &intrinsic(ctx, Keep::PromiseThen)?,
        p,
        &[undef, noop.into_value()],
    )?;
    Ok(())
}

/// `f` with `this` bound to `this`. The handlers of a promise are made so, not as closures over
/// the object: what a closure holds is invisible to the collector, and a pending promise that
/// the stream's own source reaches would keep the stream (and the page's heap) alive for good.
fn bound<'js>(ctx: &Ctx<'js>, f: Function<'js>, this: &Value<'js>) -> Result<Function<'js>> {
    let bind = intrinsic(ctx, Keep::FnBind)?;
    call_fn(ctx, &bind, f.as_value(), std::slice::from_ref(this))?
        .into_function()
        .ok_or(Error::Unknown)
}

/// The pairs of a flat list.
fn pairs<'js>(items: Vec<Value<'js>>) -> Vec<(Value<'js>, Value<'js>)> {
    items
        .chunks_exact(2)
        .map(|p| (p[0].clone(), p[1].clone()))
        .collect()
}

fn cell_of<'js>(ctx: &Ctx<'js>, v: &Value<'js>, tag: Tag) -> Result<Cell<'js>> {
    expect(ctx, v, tag)
}

// ---- state changes ----

/// Settles the reader's `closed` promise, if it was asked for.
fn settle_closed<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, err: Option<Value<'js>>) -> Result<()> {
    let reader = with(c, |s| s.reader.clone())?;
    let Ok(rc) = Class::<Native>::from_value(&reader) else {
        return Ok(());
    };
    let fns = match &rc.borrow().data {
        Data::Reader(rd) => rd.closed.as_ref().map(|(_, a, b)| (a.clone(), b.clone())),
        _ => None,
    };
    if let Some((res, rej)) = fns {
        let undef = undefined(ctx)?;
        match (err, res.as_function(), rej.as_function()) {
            (None, Some(f), _) => drop(call(ctx, f, undef, &[Value::new_undefined(ctx.clone())])?),
            (Some(e), _, Some(f)) => drop(call(ctx, f, undef, &[e])?),
            _ => {}
        }
    }
    Ok(())
}

/// Ends a readable stream: closed (`Ok`: waiting reads see `done`) or errored with the value
/// (they reject). Drops the queue and settles `closed`.
fn end<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, how: std::result::Result<(), Value<'js>>) -> Result<()> {
    if with(c, |s| s.state != READABLE)? {
        return Ok(());
    }
    let (q, r) = (Fifo::new(ctx)?, Fifo::new(ctx)?);
    let reads = with(c, |s| {
        match &how {
            Ok(()) => s.state = CLOSED,
            Err(e) => {
                s.state = ERRORED;
                s.error = e.clone();
            }
        }
        s.total = 0.0;
        s.queue = q;
        std::mem::replace(&mut s.reads, r)
    })?;
    release_body(c)?;
    for (res, rej) in pairs(reads.items()?) {
        match &how {
            Ok(()) => {
                if let Some(f) = res.as_function() {
                    let v = result(ctx, Value::new_undefined(ctx.clone()), true)?;
                    call(ctx, f, undefined(ctx)?, &[v])?;
                }
            }
            Err(e) => {
                if let Some(f) = rej.as_function() {
                    call(ctx, f, undefined(ctx)?, std::slice::from_ref(e))?;
                }
            }
        }
    }
    settle_closed(ctx, c, how.err())?;
    auto_release(ctx, c)
}

fn finish_close<'js>(ctx: &Ctx<'js>, c: &Cell<'js>) -> Result<()> {
    end(ctx, c, Ok(()))
}

pub(crate) fn error<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, e: Value<'js>) -> Result<()> {
    end(ctx, c, Err(e))
}

/// A `Response.body` stream that ended (read out, cancelled, errored) lets go of the response's
/// bytes and their charge: nothing reads them through the stream any more, and the body
/// methods refuse a stream that was disturbed.
fn release_body<'js>(c: &Cell<'js>) -> Result<()> {
    let Some((resp, _)) = with(c, |s| s.body.take())? else {
        return Ok(());
    };
    if let Ok(rc) = Class::<Native>::from_value(&resp)
        && let Data::Response(r) = &mut rc.borrow_mut().data
    {
        r.body = None;
    }
    Ok(())
}

/// An iterator's reader lets go of a stream that ended.
fn auto_release<'js>(ctx: &Ctx<'js>, c: &Cell<'js>) -> Result<()> {
    let reader = with(c, |s| s.reader.clone())?;
    let auto = Class::<Native>::from_value(&reader)
        .is_ok_and(|r| matches!(&r.borrow().data, Data::Reader(rd) if rd.auto));
    match auto {
        true => release(ctx, &reader),
        false => Ok(()),
    }
}

fn enqueue<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, chunk: Value<'js>) -> Result<()> {
    let (open, size_fn, bytes) = with(c, |s| {
        (
            s.state == READABLE && !s.close_requested,
            s.size.clone(),
            s.bytes,
        )
    })?;
    if !open {
        return Err(Exception::throw_type(
            ctx,
            "cannot enqueue: the stream is closed",
        ));
    }
    let size = if bytes {
        chunk
            .as_object()
            .and_then(|o| prop(o, "byteLength").ok())
            .and_then(|v| v.as_number())
            .unwrap_or(0.0)
    } else if size_fn.is_function() {
        let n = call_fn(
            ctx,
            &size_fn,
            &undefined(ctx)?,
            std::slice::from_ref(&chunk),
        )
        .and_then(|v| v.get::<Coerced<f64>>().map(|n| n.0));
        match n {
            Ok(n) if n.is_finite() && n >= 0.0 => n,
            Ok(_) => return fail(ctx, c, range_error(ctx, "invalid chunk size")),
            Err(_) => return fail(ctx, c, ctx.catch()),
        }
    } else {
        1.0
    };
    let waiting = fifo(c, reads_of, |l| {
        let res = l.pop(ctx)?;
        if res.is_some() {
            l.pop(ctx)?;
        }
        Ok(res)
    })?;
    if let Some(res) = waiting {
        let v = result(ctx, chunk, false)?;
        if let Some(f) = res.as_function() {
            call(ctx, f, undefined(ctx)?, &[v])?;
        }
    } else {
        if with(c, |s| s.queue.len() >= 2 * MAX_QUEUED)? {
            let msg = format!(
                "ReadableStream: more than {MAX_QUEUED} chunks queued without being read (host limit)"
            );
            return fail(ctx, c, range_error(ctx, &msg));
        }
        with(c, |s| s.total += size)?;
        fifo(c, queue_of, |l| {
            l.push(chunk)?;
            l.push(Value::new_float(ctx.clone(), size))
        })?;
    }
    pull_if_needed(ctx, c)
}

/// Errors the stream with `e` and throws it.
fn fail<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, e: Value<'js>) -> Result<()> {
    error(ctx, c, e.clone())?;
    Err(ctx.throw(e))
}

fn close<'js>(ctx: &Ctx<'js>, c: &Cell<'js>) -> Result<()> {
    let empty = with(c, |s| {
        if s.close_requested || s.state != READABLE {
            return None;
        }
        s.close_requested = true;
        Some(s.queue.is_empty())
    })?;
    match empty {
        None => Err(Exception::throw_type(ctx, "the stream is already closed")),
        Some(true) => finish_close(ctx, c),
        Some(false) => Ok(()),
    }
}

/// Calls the source's `pull` when the stream wants a chunk and no pull is running.
fn pull_if_needed<'js>(ctx: &Ctx<'js>, c: &Cell<'js>) -> Result<()> {
    loop {
        let go = with(c, |s| {
            if !s.wants_pull() {
                return false;
            }
            if s.pulling {
                s.pull_again = true;
                return false;
            }
            s.pulling = true;
            true
        })?;
        if !go {
            return Ok(());
        }
        let (source, ctl, body) = with(c, |s| {
            (s.source.clone(), s.controller.clone(), s.body.is_some())
        })?;
        if body {
            body_pull(ctx, c)?;
        } else {
            // The `pull` lookup may throw (a getter) as well as the call.
            let called = match source.as_object().map(|o| prop(o, "pull")) {
                Some(Ok(f)) if f.is_function() => call_fn(ctx, &f, &source, &[ctl]).map(Some),
                Some(Err(e)) => Err(e),
                _ => Ok(None),
            };
            match called {
                Ok(Some(v)) => return pull_settles(ctx, c, v),
                Ok(None) => {}
                Err(_) => {
                    let e = ctx.catch();
                    with(c, |s| s.pulling = false)?;
                    return error(ctx, c, e);
                }
            }
        }
        let again = with(c, |s| {
            s.pulling = false;
            std::mem::replace(&mut s.pull_again, false)
        })?;
        if !again {
            return Ok(());
        }
    }
}

/// A pull returned `v`: when it settles, pull again if asked, or error the stream.
fn pull_settles<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, v: Value<'js>) -> Result<()> {
    let p = promise_of(ctx, v)?;
    let ctl = c.clone().into_value();
    let ok = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>, this: This<Value<'js>>| -> Result<()> {
            let c = Class::<Native>::from_value(&this.0)?;
            let again = with(&c, |s| {
                s.pulling = false;
                std::mem::replace(&mut s.pull_again, false)
            })?;
            match again {
                true => pull_if_needed(&ctx, &c),
                false => Ok(()),
            }
        },
    )?;
    let err = failed(ctx)?;
    then(ctx, &p, bound(ctx, ok, &ctl)?, Some(bound(ctx, err, &ctl)?))?;
    Ok(())
}

/// A handler (to be bound to a stream) that errors the stream with its argument.
fn failed<'js>(ctx: &Ctx<'js>) -> Result<Function<'js>> {
    Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>, this: This<Value<'js>>, e: Opt<Value<'js>>| -> Result<()> {
            let c = Class::<Native>::from_value(&this.0)?;
            with(&c, |s| s.pulling = false)?;
            let e = e.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
            error(&ctx, &c, e)
        },
    )
}

/// The next chunk of a `Response.body`, or its end.
fn body_pull<'js>(ctx: &Ctx<'js>, c: &Cell<'js>) -> Result<()> {
    let Some((resp, at)) = with(c, |s| s.body.clone())? else {
        return Ok(());
    };
    let chunk = {
        let rc = Class::<Native>::from_value(&resp)?;
        let b = rc.borrow();
        match &b.data {
            Data::Response(r) => r.body.as_ref().map(|b| {
                let bytes = b.bytes.get(at..).unwrap_or_default();
                bytes[..bytes.len().min(BODY_CHUNK)].to_vec()
            }),
            _ => None,
        }
    };
    match chunk {
        Some(v) if !v.is_empty() => {
            with(c, |s| {
                if let Some(b) = &mut s.body {
                    b.1 += v.len();
                }
            })?;
            let a = rquickjs::TypedArray::<u8>::new(ctx.clone(), v)?;
            enqueue(ctx, c, a.into_value())
        }
        _ => close(ctx, c),
    }
}

fn read<'js>(ctx: &Ctx<'js>, c: &Cell<'js>) -> Result<Value<'js>> {
    let (state, err) = with(c, |s| {
        s.disturbed = true;
        (s.state, s.error.clone())
    })?;
    match state {
        CLOSED | ERRORED => {
            let r = match state {
                CLOSED => resolved(ctx, result(ctx, Value::new_undefined(ctx.clone()), true)?),
                _ => rejected(ctx, err),
            };
            auto_release(ctx, c)?;
            return r;
        }
        _ => {}
    }
    if !with(c, |s| s.queue.is_empty())? {
        let (chunk, size) = fifo(c, queue_of, |l| Ok((l.pop(ctx)?, l.pop(ctx)?)))?;
        let chunk = chunk.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
        let size = size.and_then(|v| v.as_number()).unwrap_or(0.0);
        let drained = with(c, |s| {
            s.total = (s.total - size).max(0.0);
            s.close_requested && s.queue.is_empty()
        })?;
        match drained {
            true => finish_close(ctx, c)?,
            false => pull_if_needed(ctx, c)?,
        }
        return resolved(ctx, result(ctx, chunk, false)?);
    }
    if with(c, |s| s.reads.len())? >= 2 * MAX_READS {
        let msg = format!("ReadableStream: more than {MAX_READS} reads waiting (host limit)");
        return rejected(ctx, type_error(ctx, &msg));
    }
    let (p, res, rej) = Promise::new(ctx)?;
    fifo(c, reads_of, |l| {
        l.push(res.into_value())?;
        l.push(rej.into_value())
    })?;
    pull_if_needed(ctx, c)?;
    Ok(p.into_value())
}

fn cancel<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, reason: Value<'js>) -> Result<Value<'js>> {
    let (state, err, source) = with(c, |s| {
        s.disturbed = true;
        (s.state, s.error.clone(), s.source.clone())
    })?;
    match state {
        CLOSED => return resolved(ctx, Value::new_undefined(ctx.clone())),
        ERRORED => return rejected(ctx, err),
        _ => {}
    }
    finish_close(ctx, c)?;
    let f = match source.as_object().map(|o| prop(o, "cancel")) {
        Some(Ok(f)) => f,
        Some(Err(_)) => return rejected(ctx, ctx.catch()),
        None => Value::new_undefined(ctx.clone()),
    };
    if !f.is_function() {
        return resolved(ctx, Value::new_undefined(ctx.clone()));
    }
    match call_fn(ctx, &f, &source, &[reason]) {
        Ok(v) => {
            let p = promise_of(ctx, v)?;
            let to_undefined = Function::new(ctx.clone(), || ())?;
            then(ctx, &p, to_undefined, None)
        }
        Err(_) => rejected(ctx, ctx.catch()),
    }
}

/// A body method read the whole stream: it is locked, disturbed and finished.
pub(crate) fn consumed<'js>(ctx: &Ctx<'js>, stream: &Value<'js>) -> Result<()> {
    let c = Class::<Native>::from_value(stream)?;
    let q = Fifo::new(ctx)?;
    with(&c, |s| {
        s.disturbed = true;
        s.state = CLOSED;
        s.queue = q;
        s.total = 0.0;
        s.reader = Value::new_bool(ctx.clone(), true);
    })
}

/// Whether the stream is locked or disturbed (a body method cannot take it).
pub(crate) fn taken(stream: &Value) -> bool {
    Class::<Native>::from_value(stream)
        .ok()
        .and_then(|c| with(&c, |s| s.disturbed || !s.reader.is_undefined()).ok())
        .unwrap_or(true)
}

pub(crate) fn disturbed(stream: &Value) -> bool {
    Class::<Native>::from_value(stream)
        .ok()
        .and_then(|c| with(&c, |s| s.disturbed).ok())
        .unwrap_or(false)
}

// ---- creating streams ----

fn create<'js>(
    ctx: &Ctx<'js>,
    proto: Option<Object<'js>>,
    source: Value<'js>,
    hwm: f64,
    size: Value<'js>,
    bytes: bool,
    body: Option<(Value<'js>, usize)>,
) -> Result<(Cell<'js>, Value<'js>)> {
    let undef = || Value::new_undefined(ctx.clone());
    let rs = Rs {
        state: READABLE,
        error: undef(),
        queue: Fifo::new(ctx)?,
        total: 0.0,
        reads: Fifo::new(ctx)?,
        reader: undef(),
        controller: undef(),
        source: source.clone(),
        size,
        hwm,
        bytes,
        started: body.is_some(),
        pulling: false,
        pull_again: false,
        close_requested: false,
        disturbed: false,
        body,
        _charge: Charge::new(ctx, RS_BYTES)?,
    };
    let data = Data::Stream(Box::new(rs));
    let c = match proto {
        Some(p) => Class::instance_proto(
            Native {
                data,
                listeners: Vec::new(),
            },
            p,
        )?,
        None => make(ctx, Proto::Stream, data)?,
    };
    let ctl = make(ctx, Proto::Ctl, Data::Ctl(c.clone().into_value()))?.into_value();
    with(&c, |s| s.controller = ctl.clone())?;
    Ok((c, ctl))
}

/// The stream of a `Response.body`; `used` when a body method already consumed it.
pub(crate) fn body_stream<'js>(ctx: &Ctx<'js>, resp: Value<'js>, used: bool) -> Result<Value<'js>> {
    let undef = Value::new_undefined(ctx.clone());
    let (c, _) = create(ctx, None, undef.clone(), 0.0, undef, false, Some((resp, 0)))?;
    let v = c.into_value();
    if used {
        consumed(ctx, &v)?;
    }
    Ok(v)
}

pub(crate) fn new_stream<'js>(
    ctx: &Ctx<'js>,
    target: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let dict = |v: Value<'js>| -> Result<Object<'js>> {
        if v.is_undefined() || v.is_null() {
            return Object::new(ctx.clone());
        }
        v.into_object()
            .ok_or_else(|| Exception::throw_type(ctx, "not an object"))
    };
    let source = dict(args.get(0))?;
    let strategy = dict(args.get(1))?;
    let ty = prop(&source, "type")?;
    let bytes = if ty.is_undefined() {
        false
    } else if to_string(ty)? == "bytes" {
        true
    } else {
        return Err(Exception::throw_range(
            ctx,
            "invalid type for the stream's source",
        ));
    };
    let hwm = match prop(&strategy, "highWaterMark")? {
        v if v.is_undefined() => f64::from(u8::from(!bytes)),
        v => match v.get::<Coerced<f64>>()?.0 {
            n if n.is_nan() || n < 0.0 => {
                return Err(Exception::throw_range(ctx, "invalid highWaterMark"));
            }
            n => n,
        },
    };
    let size = prop(&strategy, "size")?;
    if !size.is_undefined() && !size.is_function() {
        return Err(Exception::throw_type(ctx, "size is not a function"));
    }
    let proto = super::super::table::target_proto(target);
    let (c, ctl) = create(
        ctx,
        proto,
        source.clone().into_value(),
        hwm,
        size,
        bytes,
        None,
    )?;
    let start = prop(&source, "start")?;
    let v = match start.is_function() {
        true => call_fn(ctx, &start, source.as_value(), &[ctl])?,
        false => Value::new_undefined(ctx.clone()),
    };
    let p = promise_of(ctx, v)?;
    let sv = c.clone().into_value();
    let ok = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>, this: This<Value<'js>>| -> Result<()> {
            let c = Class::<Native>::from_value(&this.0)?;
            with(&c, |s| s.started = true)?;
            pull_if_needed(&ctx, &c)
        },
    )?;
    then(
        ctx,
        &p,
        bound(ctx, ok, &sv)?,
        Some(bound(ctx, failed(ctx)?, &sv)?),
    )?;
    Ok(c.into_value())
}

// ---- ReadableStream ----

fn stream<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Cell<'js>> {
    cell_of(ctx, this, Tag::Stream)
}

pub(crate) fn locked<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let c = stream(ctx, this)?;
    let l = with(&c, |s| !s.reader.is_undefined())?;
    Ok(Value::new_bool(ctx.clone(), l))
}

fn acquire<'js>(ctx: &Ctx<'js>, c: &Cell<'js>, auto: bool) -> Result<Cell<'js>> {
    if with(c, |s| !s.reader.is_undefined())? {
        return Err(Exception::throw_type(
            ctx,
            "the stream is locked to a reader",
        ));
    }
    let rd = Rd {
        stream: c.clone().into_value(),
        closed: None,
        auto,
        _charge: Charge::new(ctx, RD_BYTES)?,
    };
    let r = make(ctx, Proto::Reader, Data::Reader(Box::new(rd)))?;
    with(c, |s| s.reader = r.clone().into_value())?;
    Ok(r)
}

fn mode_of<'js>(ctx: &Ctx<'js>, opts: Value<'js>) -> Result<()> {
    let Some(o) = opts.as_object() else {
        return Ok(());
    };
    let m = prop(o, "mode")?;
    if m.is_undefined() {
        return Ok(());
    }
    let what = match to_string(m)?.as_str() {
        "byob" => "BYOB readers are not supported",
        _ => "invalid reader mode",
    };
    Err(Exception::throw_type(ctx, what))
}

pub(crate) fn get_reader<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let c = stream(ctx, this)?;
    mode_of(ctx, args.get(0))?;
    Ok(acquire(ctx, &c, false)?.into_value())
}

pub(crate) fn stream_cancel<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let Ok(c) = stream(ctx, this) else {
        drop(ctx.catch());
        return rejected(ctx, type_error(ctx, "not a ReadableStream"));
    };
    if with(&c, |s| !s.reader.is_undefined())? {
        return rejected(ctx, type_error(ctx, "the stream is locked"));
    }
    cancel(ctx, &c, args.get(0))
}

pub(crate) fn values<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let c = stream(ctx, this)?;
    let prevent = match args.get(0).as_object() {
        Some(o) => super::super::table::truthy(&prop(o, "preventCancel")?),
        None => false,
    };
    let reader = acquire(ctx, &c, true)?.into_value();
    let it = It {
        reader,
        prevent_cancel: prevent,
        _charge: Charge::new(ctx, IT_BYTES)?,
    };
    Ok(make(ctx, Proto::Iter, Data::Iter(Box::new(it)))?.into_value())
}

// ---- the iterator ----

fn iter_cell<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Cell<'js>> {
    cell_of(ctx, this, Tag::Iter)
}

/// The iterator's reader and the stream it still holds (`None` once the stream ended or the
/// iterator returned).
fn iter_state<'js>(it: &Cell<'js>) -> Result<(Value<'js>, bool, Option<Cell<'js>>)> {
    let (reader, prevent) = match &it.borrow().data {
        Data::Iter(i) => (i.reader.clone(), i.prevent_cancel),
        _ => return Err(Error::Unknown),
    };
    let stream = Class::<Native>::from_value(&reader)
        .ok()
        .and_then(|r| held(&r));
    Ok((reader, prevent, stream))
}

pub(crate) fn iter_next<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    match iter_state(&iter_cell(ctx, this)?)?.2 {
        Some(c) => read(ctx, &c),
        None => resolved(ctx, result(ctx, Value::new_undefined(ctx.clone()), true)?),
    }
}

pub(crate) fn iter_return<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let done = result(ctx, args.get(0), true)?;
    let (reader, prevent, stream) = iter_state(&iter_cell(ctx, this)?)?;
    let Some(c) = stream else {
        return resolved(ctx, done);
    };
    let cancelled = match prevent {
        true => None,
        false => Some(cancel(ctx, &c, args.get(0))?),
    };
    release(ctx, &reader)?;
    match cancelled {
        None => resolved(ctx, done),
        Some(p) => {
            // Bound to the result: `then` hands it back.
            let itself = Function::new(ctx.clone(), |this: This<Value<'js>>| this.0)?;
            then(ctx, &p, bound(ctx, itself, &done)?, None)
        }
    }
}

// ---- the reader ----

fn reader_cell<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Cell<'js>> {
    cell_of(ctx, this, Tag::Reader)
}

/// The stream a reader holds, `None` once released.
fn held<'js>(r: &Cell<'js>) -> Option<Cell<'js>> {
    match &r.borrow().data {
        Data::Reader(rd) => Class::<Native>::from_value(&rd.stream).ok(),
        _ => None,
    }
}

pub(crate) fn new_reader<'js>(
    ctx: &Ctx<'js>,
    _: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let c = stream(ctx, &args.get(0))?;
    Ok(acquire(ctx, &c, false)?.into_value())
}

fn released<'js>(ctx: &Ctx<'js>) -> Result<Value<'js>> {
    rejected(ctx, type_error(ctx, "the reader was released"))
}

fn reader_read_value<'js>(ctx: &Ctx<'js>, reader: &Value<'js>) -> Result<Value<'js>> {
    let r = reader_cell(ctx, reader)?;
    match held(&r) {
        Some(c) => read(ctx, &c),
        None => released(ctx),
    }
}

fn reader_cancel_value<'js>(
    ctx: &Ctx<'js>,
    reader: &Value<'js>,
    reason: Value<'js>,
) -> Result<Value<'js>> {
    let Ok(r) = reader_cell(ctx, reader) else {
        drop(ctx.catch());
        return rejected(ctx, type_error(ctx, "not a ReadableStreamDefaultReader"));
    };
    match held(&r) {
        Some(c) => cancel(ctx, &c, reason),
        None => released(ctx),
    }
}

pub(crate) fn reader_read<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    reader_read_value(ctx, this)
}

pub(crate) fn reader_cancel<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    reader_cancel_value(ctx, this, args.get(0))
}

/// Unlocks the stream: waiting reads and a pending `closed` reject with a TypeError.
fn release<'js>(ctx: &Ctx<'js>, reader: &Value<'js>) -> Result<()> {
    let r = reader_cell(ctx, reader)?;
    let Some(c) = held(&r) else {
        return Ok(());
    };
    // While the stream is readable, `closed` keeps its identity and rejects below; once the
    // stream ended, `closed` becomes a new rejected promise (the getter makes it).
    let (rej_closed, readable) = {
        let mut b = r.borrow_mut();
        let Data::Reader(rd) = &mut b.data else {
            return Err(Error::Unknown);
        };
        rd.stream = Value::new_undefined(ctx.clone());
        let readable = with(&c, |s| s.state == READABLE)?;
        let closed = match readable {
            true => rd.closed.clone(),
            false => rd.closed.take(),
        };
        (closed.map(|(_, _, rej)| rej), readable)
    };
    let fresh = Fifo::new(ctx)?;
    let reads = with(&c, |s| {
        s.reader = Value::new_undefined(ctx.clone());
        std::mem::replace(&mut s.reads, fresh)
    })?;
    let err = type_error(ctx, "the reader was released");
    for (_, rej) in pairs(reads.items()?) {
        if let Some(f) = rej.as_function() {
            call(ctx, f, undefined(ctx)?, std::slice::from_ref(&err))?;
        }
    }
    if let (true, Some(rej)) = (readable, rej_closed)
        && let Some(f) = rej.as_function()
    {
        call(ctx, f, undefined(ctx)?, &[err])?;
    }
    Ok(())
}

pub(crate) fn release_lock<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    release(ctx, this)?;
    undefined(ctx)
}

pub(crate) fn reader_closed<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let r = reader_cell(ctx, this)?;
    if let Data::Reader(rd) = &r.borrow().data
        && let Some((p, ..)) = &rd.closed
    {
        return Ok(p.clone());
    }
    let undef = || Value::new_undefined(ctx.clone());
    let entry = match held(&r) {
        None => (
            rejected(ctx, type_error(ctx, "the reader was released"))?,
            undef(),
            undef(),
        ),
        Some(c) => {
            let (state, err) = with(&c, |s| (s.state, s.error.clone()))?;
            match state {
                CLOSED => (resolved(ctx, undef())?, undef(), undef()),
                ERRORED => (rejected(ctx, err)?, undef(), undef()),
                _ => {
                    let (p, res, rej) = Promise::new(ctx)?;
                    (p.into_value(), res.into_value(), rej.into_value())
                }
            }
        }
    };
    quiet(ctx, &entry.0)?;
    let p = entry.0.clone();
    if let Data::Reader(rd) = &mut r.borrow_mut().data {
        rd.closed = Some(entry);
    }
    Ok(p)
}

// ---- the controller ----

fn controller<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Cell<'js>> {
    let c = cell_of(ctx, this, Tag::Ctl)?;
    let s = match &c.borrow().data {
        Data::Ctl(s) => s.clone(),
        _ => return Err(Error::Unknown),
    };
    Class::<Native>::from_value(&s)
}

pub(crate) fn ctl_enqueue<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    enqueue(ctx, &controller(ctx, this)?, args.get(0))?;
    undefined(ctx)
}

pub(crate) fn ctl_close<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    _: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    close(ctx, &controller(ctx, this)?)?;
    undefined(ctx)
}

pub(crate) fn ctl_error<'js>(
    ctx: &Ctx<'js>,
    this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    error(ctx, &controller(ctx, this)?, args.get(0))?;
    undefined(ctx)
}

pub(crate) fn desired_size<'js>(ctx: &Ctx<'js>, this: &Value<'js>) -> Result<Value<'js>> {
    let c = controller(ctx, this)?;
    Ok(match with(&c, |s| s.desired())? {
        Some(d) => Value::new_float(ctx.clone(), d),
        None => Value::new_null(ctx.clone()),
    })
}

pub(crate) fn byob_request<'js>(ctx: &Ctx<'js>, _: &Value<'js>) -> Result<Value<'js>> {
    Ok(Value::new_null(ctx.clone()))
}

pub(crate) const MEMBERS: &[Member] = &[
    Member::get(On::Stream, c"locked", Read::Js(locked)),
    Member::call(On::Stream, c"getReader", 0, get_reader),
    Member::call(On::Stream, c"cancel", 0, stream_cancel),
    Member::call(On::Stream, c"values", 0, values),
    Member::call(On::Reader, c"read", 0, reader_read),
    Member::call(On::Reader, c"cancel", 0, reader_cancel),
    Member::call(On::Reader, c"releaseLock", 0, release_lock),
    Member::get(On::Reader, c"closed", Read::Js(reader_closed)),
    Member::call(On::Ctl, c"enqueue", 0, ctl_enqueue),
    Member::call(On::Ctl, c"close", 0, ctl_close),
    Member::call(On::Ctl, c"error", 0, ctl_error),
    Member::get(On::Ctl, c"desiredSize", Read::Js(desired_size)),
    Member::get(On::Ctl, c"byobRequest", Read::Js(byob_request)),
    Member::call(On::Iter, c"next", 0, iter_next),
    Member::call(On::Iter, c"return", 0, iter_return),
];

/// `for await (const x of stream)` and of the iterator itself.
pub(crate) fn install<'js>(ctx: &Ctx<'js>, stream: &Object<'js>, iter: &Object<'js>) -> Result<()> {
    let key = rquickjs::Symbol::async_iterator(ctx.clone());
    let values: Value = stream.get("values")?;
    stream.set(key.clone(), values)?;
    let itself = Function::new(ctx.clone(), |this: rquickjs::function::This<Value<'js>>| {
        this.0
    })?;
    iter.set(key, itself)
}
