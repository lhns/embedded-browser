//! Table-driven bindings (docs/js/j2-design.md, section 12, "the binding pattern").
//!
//! Every bound member is a row of one static table, [`MEMBERS`](super::bind::MEMBERS). Three
//! native trampolines, one per call shape (getter, setter, method), serve all rows: QuickJS
//! passes the row's index back as the function's `magic`. QuickJS's own rows
//! (`JSCFunctionListEntry`, [`TABLE`]) are built from ours at compile time and registered with
//! one `JS_SetPropertyFunctionList` call per object; methods are made lazily, on first read.
//!
//! A member that only reads or writes its node through the [`Dom`] facade is a row with a
//! plain Rust function over the facade (the `Dom` variants below): the trampoline finds the
//! node, lends the facade and converts the result, so the member's own code is the facade
//! call. Anything else (wrappers, listeners, events, timers) is a `Js` row with a body over
//! rquickjs values. Neither monomorphises per member.

use std::ffi::{CStr, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;

use embedded_browser::{Dom, DomError, NodeHandle};
use rquickjs::convert::Coerced;
use rquickjs::{Ctx, Error, Exception, Function, Object, Result, Value, qjs};

use super::bind::{self, MEMBERS, On};
use super::net;
use super::wc;
use super::web;

/// What a facade call returns.
type DomResult<T> = std::result::Result<T, DomError>;

/// A getter over rquickjs values: `this` in, the value out.
pub(crate) type Get = for<'js> fn(&Ctx<'js>, &Value<'js>) -> Result<Value<'js>>;
/// A setter over rquickjs values: `this` and the value.
pub(crate) type Set = for<'js> fn(&Ctx<'js>, &Value<'js>, Value<'js>) -> Result<()>;
/// A method over rquickjs values: `this` and the arguments.
pub(crate) type Call = for<'js> fn(&Ctx<'js>, &Value<'js>, &Argv<'_, 'js>) -> Result<Value<'js>>;
/// A constructor: `new.target` and the arguments.
pub(crate) type Construct =
    for<'js> fn(&Ctx<'js>, &Value<'js>, &Argv<'_, 'js>) -> Result<Value<'js>>;

/// How a property reads. The facade variants read `this`'s node; a wrapper without a live
/// node reads as `""`, `null` or `0`.
#[derive(Clone, Copy)]
pub(crate) enum Read {
    Js(Get),
    /// A part of the page's URL (`location`).
    Url(fn(&url::Url) -> String),
    Str(fn(&dyn Dom, NodeHandle) -> String),
    Node(fn(&dyn Dom, NodeHandle) -> Option<NodeHandle>),
    Int(fn(&dyn Dom, NodeHandle) -> i32),
    /// A reflected content attribute: `""` when absent.
    Attr(&'static str),
    Bool(fn(&dyn Dom, NodeHandle) -> bool),
    /// Nodes, as an array of wrappers (a static list).
    List(fn(&dyn Dom, NodeHandle) -> Vec<NodeHandle>),
    /// A reflected boolean attribute: whether it is present.
    Flag(&'static str),
    /// An event handler property (`onclick`): its event type.
    Handler(&'static str),
    /// A known but unmodelled member: logged at its first use, then the stub's value.
    Stub(&'static str, Stub),
}

/// What a stub member gives (docs/js/j2-design.md section 5, stub-and-log).
#[derive(Clone, Copy)]
pub(crate) enum Stub {
    /// A callable, constructible object whose members are further stubs.
    Deep,
    False,
    True,
    Null,
    Empty,
    Undefined,
}

/// How a property writes. The facade variants take the value as a string (`String(v)`) and
/// do nothing on a wrapper without a live node.
#[derive(Clone, Copy)]
pub(crate) enum Write {
    /// Read-only.
    No,
    Str(fn(&mut dyn Dom, NodeHandle, &str) -> DomResult<()>),
    /// A reflected content attribute (`setAttribute`).
    Attr(&'static str),
    Js(Set),
    Bool(fn(&mut dyn Dom, NodeHandle, bool)),
    /// A reflected boolean attribute: set (empty) when truthy, removed otherwise.
    Flag(&'static str),
    Handler(&'static str),
    /// WebIDL's `[Replaceable]`: assigning defines a plain data property of that name on the
    /// object, which hides the getter (`var parent = 1` in a page script).
    Replace,
}

/// How a method is called.
#[derive(Clone, Copy)]
pub(crate) enum Method {
    Js(Call),
    /// One string argument (`String(v)`, required), a node or `null` back.
    StrToNode(fn(&dyn Dom, NodeHandle, &str) -> DomResult<Option<NodeHandle>>),
    /// One string argument, an array of wrappers back.
    StrToList(fn(&dyn Dom, NodeHandle, &str) -> DomResult<Vec<NodeHandle>>),
    /// One string argument, a boolean back.
    StrToBool(fn(&dyn Dom, NodeHandle, &str) -> DomResult<bool>),
    /// One string argument, a string or `null` back.
    StrToStr(fn(&dyn Dom, NodeHandle, &str) -> Option<String>),
    Stub(&'static str, Stub),
}

#[derive(Clone, Copy)]
pub(crate) enum Shape {
    Prop(Read, Write),
    /// A method, with its `length` (the number of required arguments).
    Call(Method, u8),
    /// A constructor (`new X(...)`; `this` is `new.target`), with its `length`.
    Ctor(Call, u8),
    /// A constructor that `X(...)` also calls (`this` is `undefined` then), with its `length`:
    /// QuickJS's `JS_CFUNC_constructor_or_func`, for `Intl.NumberFormat` and its kin.
    #[cfg_attr(not(feature = "js-intl"), allow(dead_code))]
    CtorOrFunc(Call, u8),
    /// A read-only integer constant.
    Const(i32),
}

/// One bound member: the object it is defined on, its name and how it is called.
pub(crate) struct Member {
    pub(crate) on: On,
    pub(crate) name: &'static CStr,
    pub(crate) shape: Shape,
}

impl Member {
    pub(crate) const fn prop(on: On, name: &'static CStr, read: Read, write: Write) -> Self {
        Self {
            on,
            name,
            shape: Shape::Prop(read, write),
        }
    }

    pub(crate) const fn get(on: On, name: &'static CStr, read: Read) -> Self {
        Self::prop(on, name, read, Write::No)
    }

    pub(crate) const fn reflect(on: On, name: &'static CStr, attr: &'static str) -> Self {
        Self::prop(on, name, Read::Attr(attr), Write::Attr(attr))
    }

    pub(crate) const fn method(on: On, name: &'static CStr, length: u8, m: Method) -> Self {
        Self {
            on,
            name,
            shape: Shape::Call(m, length),
        }
    }

    pub(crate) const fn call(on: On, name: &'static CStr, length: u8, f: Call) -> Self {
        Self::method(on, name, length, Method::Js(f))
    }

    pub(crate) const fn ctor(on: On, name: &'static CStr, length: u8, f: Call) -> Self {
        Self {
            on,
            name,
            shape: Shape::Ctor(f, length),
        }
    }

    #[cfg_attr(not(feature = "js-intl"), allow(dead_code))]
    pub(crate) const fn ctor_or_func(on: On, name: &'static CStr, length: u8, f: Call) -> Self {
        Self {
            on,
            name,
            shape: Shape::CtorOrFunc(f, length),
        }
    }

    pub(crate) const fn konst(on: On, name: &'static CStr, value: i32) -> Self {
        Self {
            on,
            name,
            shape: Shape::Const(value),
        }
    }
}

/// Every row: the base list, then the network's, phase 3's and the web-component features'
/// (empty without them). A row's index is its `magic`.
const LISTS: [&[Member]; 13] = [
    MEMBERS,
    net::MEMBERS,
    net::readable::MEMBERS,
    web::MEMBERS,
    super::window::MEMBERS,
    super::cssom::MEMBERS,
    super::observe::MEMBERS,
    super::mutation::MEMBERS,
    super::encoding::MEMBERS,
    wc::CUSTOM,
    wc::TRAVERSAL,
    wc::SHADOW,
    wc::INTL,
];

const COUNT: usize = {
    let mut n = 0;
    let mut l = 0;
    while l < LISTS.len() {
        n += LISTS[l].len();
        l += 1;
    }
    n
};

const fn member(mut i: usize) -> &'static Member {
    let mut l = 0;
    while i >= LISTS[l].len() {
        i -= LISTS[l].len();
        l += 1;
    }
    &LISTS[l][i]
}

/// A row's name, for the census's host profile.
#[cfg(feature = "js-api-census")]
pub(crate) fn member_name(i: usize) -> Option<&'static CStr> {
    (i < COUNT).then(|| member(i).name)
}

/// QuickJS's rows for [`MEMBERS`], in the same order: the index is the `magic`.
struct Table<const N: usize>([qjs::JSCFunctionListEntry; N]);

// SAFETY: the rows are immutable and point only to static strings and functions.
unsafe impl<const N: usize> Sync for Table<N> {}

static TABLE: Table<COUNT> = Table::new();

impl<const N: usize> Table<N> {
    const fn new() -> Self {
        assert!(COUNT == N && N <= i16::MAX as usize);
        let mut rows = [qjs::JSCFunctionListEntry {
            name: std::ptr::null(),
            prop_flags: 0,
            def_type: 0,
            magic: 0,
            u: qjs::JSCFunctionListEntry__bindgen_ty_1 { i32_: 0 },
        }; N];
        let mut i = 0;
        while i < N {
            let m = member(i);
            // Built-ins are not enumerable; the DOM's members are.
            let enumerable = if m.on.enumerable() {
                qjs::JS_PROP_ENUMERABLE
            } else {
                0
            };
            let (def_type, prop_flags, u) = match m.shape {
                Shape::Const(v) => (
                    qjs::JS_DEF_PROP_INT32,
                    qjs::JS_PROP_ENUMERABLE,
                    qjs::JSCFunctionListEntry__bindgen_ty_1 { i32_: v },
                ),
                Shape::Ctor(_, length) => (
                    qjs::JS_DEF_CFUNC,
                    qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_WRITABLE,
                    qjs::JSCFunctionListEntry__bindgen_ty_1 {
                        func: qjs::JSCFunctionListEntry__bindgen_ty_1__bindgen_ty_1 {
                            length,
                            cproto: qjs::JSCFunctionEnum_JS_CFUNC_constructor_magic as u8,
                            cfunc: qjs::JSCFunctionType {
                                constructor_magic: Some(call),
                            },
                        },
                    },
                ),
                Shape::CtorOrFunc(_, length) => (
                    qjs::JS_DEF_CFUNC,
                    qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_WRITABLE,
                    qjs::JSCFunctionListEntry__bindgen_ty_1 {
                        func: qjs::JSCFunctionListEntry__bindgen_ty_1__bindgen_ty_1 {
                            length,
                            cproto: qjs::JSCFunctionEnum_JS_CFUNC_constructor_or_func_magic as u8,
                            cfunc: qjs::JSCFunctionType {
                                generic_magic: Some(call),
                            },
                        },
                    },
                ),
                Shape::Call(_, length) => (
                    qjs::JS_DEF_CFUNC,
                    qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_WRITABLE | enumerable,
                    qjs::JSCFunctionListEntry__bindgen_ty_1 {
                        func: qjs::JSCFunctionListEntry__bindgen_ty_1__bindgen_ty_1 {
                            length,
                            cproto: qjs::JSCFunctionEnum_JS_CFUNC_generic_magic as u8,
                            cfunc: qjs::JSCFunctionType {
                                generic_magic: Some(call),
                            },
                        },
                    },
                ),
                Shape::Prop(_, write) => (
                    qjs::JS_DEF_CGETSET_MAGIC,
                    qjs::JS_PROP_CONFIGURABLE | enumerable,
                    qjs::JSCFunctionListEntry__bindgen_ty_1 {
                        getset: qjs::JSCFunctionListEntry__bindgen_ty_1__bindgen_ty_2 {
                            get: qjs::JSCFunctionType {
                                getter_magic: Some(get),
                            },
                            set: match write {
                                Write::No => qjs::JSCFunctionType { generic: None },
                                _ => qjs::JSCFunctionType {
                                    setter_magic: Some(set),
                                },
                            },
                        },
                    },
                ),
            };
            rows[i] = qjs::JSCFunctionListEntry {
                name: m.name.as_ptr(),
                prop_flags: prop_flags as u8,
                def_type: def_type as u8,
                magic: i as i16,
                u,
            };
            i += 1;
        }
        Self(rows)
    }
}

/// Defines the members on `on` on `obj`. Each object's rows must be contiguous.
pub(crate) fn install(ctx: &Ctx, obj: &Object, on: On) -> Result<()> {
    let Some(start) = (0..COUNT).find(|&i| member(i).on == on) else {
        return Ok(());
    };
    let len = (start..COUNT).take_while(|&i| member(i).on == on).count();
    debug_assert!((start + len..COUNT).all(|i| member(i).on != on));
    // SAFETY: the rows are static (QuickJS keeps pointers to method rows for their lazy
    // creation) and `obj` is a live object of this context.
    let r = unsafe {
        qjs::JS_SetPropertyFunctionList(
            ctx.as_raw().as_ptr(),
            obj.as_raw(),
            TABLE.0.as_ptr().add(start),
            len as c_int,
        )
    };
    if r < 0 {
        return Err(Error::Exception);
    }
    Ok(())
}

/// A method's arguments, borrowed from QuickJS.
pub(crate) struct Argv<'a, 'js> {
    ctx: &'a Ctx<'js>,
    raw: &'a [qjs::JSValue],
}

impl<'a, 'js> Argv<'a, 'js> {
    /// The arguments QuickJS passed (`raw` live for the call).
    #[cfg_attr(not(feature = "js-intl"), allow(dead_code))]
    pub(super) fn new(ctx: &'a Ctx<'js>, raw: &'a [qjs::JSValue]) -> Self {
        Self { ctx, raw }
    }

    pub(crate) fn len(&self) -> usize {
        self.raw.len()
    }

    /// Argument `i`, `undefined` when missing.
    pub(crate) fn get(&self, i: usize) -> Value<'js> {
        match self.raw.get(i) {
            Some(&v) => borrowed(self.ctx, v),
            None => Value::new_undefined(self.ctx.clone()),
        }
    }

    /// Argument `i` as a string (`String(v)`); a TypeError when missing.
    pub(crate) fn string(&self, i: usize) -> Result<String> {
        if i >= self.raw.len() {
            return Err(Exception::throw_type(self.ctx, "missing argument"));
        }
        to_string(self.get(i))
    }

    /// Argument `i` as a number (`Number(v)`), `None` when missing.
    pub(crate) fn number(&self, i: usize) -> Result<Option<f64>> {
        if i >= self.raw.len() {
            return Ok(None);
        }
        self.get(i).get::<Coerced<f64>>().map(|n| Some(n.0))
    }

    /// Argument `i` as a WebIDL `unsigned long` (`None` when missing): `ToNumber`, NaN and
    /// the infinities are 0, truncated, modulo 2^32 (so -1 is 4294967295).
    pub(crate) fn unsigned_long(&self, i: usize) -> Result<Option<u32>> {
        Ok(self.number(i)?.map(|n| match n.is_finite() {
            true => n.trunc().rem_euclid(4_294_967_296.0) as u32,
            false => 0,
        }))
    }

    /// Argument `i` as a function; `None` when missing, `undefined` or `null`, a TypeError
    /// for anything else.
    #[allow(dead_code)]
    pub(crate) fn function(&self, i: usize) -> Result<Option<Function<'js>>> {
        let v = self.get(i);
        if v.is_undefined() || v.is_null() {
            return Ok(None);
        }
        v.as_function()
            .cloned()
            .map(Some)
            .ok_or_else(|| Exception::throw_type(self.ctx, "not a function"))
    }
}

/// `Boolean(v)`.
pub(crate) fn truthy(v: &Value) -> bool {
    // SAFETY: a live value of its context.
    unsafe { qjs::JS_ToBool(v.ctx().as_raw().as_ptr(), v.as_raw()) > 0 }
}

/// `String(v)`.
pub(crate) fn to_string(v: Value) -> Result<String> {
    v.get::<Coerced<String>>().map(|s| s.0)
}

/// `String(v)`, but `""` for `null` and `undefined`.
pub(crate) fn nullish_string(v: Value) -> Result<String> {
    match v.is_null() || v.is_undefined() {
        true => Ok(String::new()),
        false => to_string(v),
    }
}

/// The `prototype` of the constructor a native constructor was called with (`new.target`), if it
/// has an object there: a subclass's own prototype.
pub(crate) fn target_proto<'js>(target: &Value<'js>) -> Option<Object<'js>> {
    match target.as_object().map(|t| prop(t, "prototype")) {
        Some(Ok(p)) if p.is_object() => p.into_object(),
        _ => None,
    }
}

/// A JS string.
pub(crate) fn string<'js>(ctx: &Ctx<'js>, s: &str) -> Result<Value<'js>> {
    rquickjs::String::from_str(ctx.clone(), s).map(|s| s.into_value())
}

/// Calls `f` with `this` and `args` (one instance for every caller, unlike rquickjs's generic
/// `call`).
#[inline(never)]
pub(crate) fn call_fn<'js>(
    ctx: &Ctx<'js>,
    f: &Value<'js>,
    this: &Value<'js>,
    args: &[Value<'js>],
) -> Result<Value<'js>> {
    let mut raw: Vec<qjs::JSValue> = args.iter().map(|a| a.as_raw()).collect();
    // SAFETY: live values of this context; the result is owned and freed by Value.
    let v = unsafe {
        let r = qjs::JS_Call(
            ctx.as_raw().as_ptr(),
            f.as_raw(),
            this.as_raw(),
            raw.len() as c_int,
            raw.as_mut_ptr(),
        );
        Value::from_raw(ctx.clone(), r)
    };
    if v.is_exception() {
        Err(Error::Exception)
    } else {
        Ok(v)
    }
}

// One instance each of rquickjs's typed property access: member bodies use these, so each
// value type does not instantiate its own copy.

#[inline(never)]
pub(crate) fn prop<'js>(o: &Object<'js>, key: &str) -> Result<Value<'js>> {
    o.get(key)
}

/// Defines `key` on `o` as a plain data property. Not `o[key] = v`: a page's setter on
/// `Object.prototype` (or a read-only one there) must not run in the middle of a binding, which
/// may hold host state borrowed.
#[inline(never)]
pub(crate) fn put<'js>(o: &Object<'js>, key: &str, v: Value<'js>) -> Result<()> {
    o.prop(key, data_prop(v))
}

fn data_prop(v: Value) -> rquickjs::object::Property<Value> {
    rquickjs::object::Property::from(v)
        .writable()
        .enumerable()
        .configurable()
}

#[inline(never)]
pub(crate) fn item<'js>(a: &rquickjs::Array<'js>, i: usize) -> Result<Value<'js>> {
    a.get(i)
}

/// Defines item `i` of `a` (as [`put`]: an `Array.prototype` setter does not run).
#[inline(never)]
pub(crate) fn put_item<'js>(a: &rquickjs::Array<'js>, i: usize, v: Value<'js>) -> Result<()> {
    a.as_object().prop(i as u32, data_prop(v))
}

/// A borrowed value (`this`, an argument) as an owned `Value`.
pub(super) fn borrowed<'js>(ctx: &Ctx<'js>, v: qjs::JSValue) -> Value<'js> {
    // SAFETY: `v` is a live value of this context; the dup makes the reference ours.
    unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), v)) }
}

/// Runs a row for QuickJS: the context and `this` as rquickjs values, the result as an owned
/// `JSValue`, an error as a pending exception, a panic kept for the host to resume.
///
/// # Safety
///
/// `ctx` and `this` come from QuickJS, for a call on this thread.
pub(super) unsafe fn trampoline(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    f: impl for<'js> FnOnce(&Ctx<'js>, &Value<'js>) -> Result<Value<'js>>,
) -> qjs::JSValue {
    // SAFETY: QuickJS calls with a live context (never null).
    let ctx = unsafe { Ctx::from_raw(NonNull::new_unchecked(ctx)) };
    let this = borrowed(&ctx, this);
    // Custom element reactions the call queues run before it returns (`[CEReactions]`).
    let mark = wc::mark();
    match catch_unwind(AssertUnwindSafe(|| {
        wc::reactions(&ctx, mark, f(&ctx, &this))
    })) {
        Ok(Ok(v)) => {
            // SAFETY: an owned reference for QuickJS; `v` drops its own.
            unsafe { qjs::JS_DupValue(ctx.as_raw().as_ptr(), v.as_raw()) }
        }
        Ok(Err(e)) => raise(&ctx, e),
        Err(panic) => {
            bind::keep_panic(&ctx, panic);
            raise(&ctx, Exception::throw_internal(&ctx, "panic in a binding"))
        }
    }
}

/// The pending exception for an error, as rquickjs's own functions throw it.
fn raise(ctx: &Ctx, e: Error) -> qjs::JSValue {
    match e {
        Error::Exception => {}
        // SAFETY: a live context.
        Error::Allocation => unsafe {
            qjs::JS_ThrowOutOfMemory(ctx.as_raw().as_ptr());
        },
        e => {
            Exception::throw_type(ctx, &e.to_string());
        }
    }
    qjs::JS_EXCEPTION
}

fn shape(magic: c_int) -> Shape {
    member(magic as usize).shape
}

fn read<'js>(ctx: &Ctx<'js>, this: &Value<'js>, read: Read) -> Result<Value<'js>> {
    match read {
        Read::Js(f) => f(ctx, this),
        Read::Url(f) => string(ctx, &f(&web::current(ctx)?)),
        Read::Str(f) => string(
            ctx,
            &bind::on_node(ctx, this, |d, n| f(d, n))?.unwrap_or_default(),
        ),
        Read::Attr(attr) => {
            let v = bind::on_node(ctx, this, |d, n| d.attr(n, attr))?.flatten();
            string(ctx, v.as_deref().unwrap_or(""))
        }
        Read::Node(f) => {
            let node = bind::on_node(ctx, this, |d, n| f(d, n))?.flatten();
            bind::wrap_node(ctx, node)
        }
        Read::Int(f) => {
            let n = bind::on_node(ctx, this, |d, n| f(d, n))?.unwrap_or(0);
            Ok(Value::new_int(ctx.clone(), n))
        }
        Read::Bool(f) => {
            let b = bind::on_node(ctx, this, |d, n| f(d, n))?.unwrap_or(false);
            Ok(Value::new_bool(ctx.clone(), b))
        }
        Read::Flag(attr) => {
            let b = bind::on_node(ctx, this, |d, n| d.attr(n, attr).is_some())?;
            Ok(Value::new_bool(ctx.clone(), b.unwrap_or(false)))
        }
        Read::List(f) => {
            let nodes = bind::on_node(ctx, this, |d, n| f(d, n))?.unwrap_or_default();
            bind::wrap_list(ctx, nodes)
        }
        Read::Handler(kind) => crate::host::events::handler(ctx, this, kind),
        Read::Stub(name, stub) => crate::host::stubs::value(ctx, name, stub),
    }
}

/// A GC, paced: one per entry batch, then one each time the meter has grown half a slack
/// since the last one here. Shared by the refused-write retry and the registration caps.
pub(crate) fn collect_paced(ctx: &Ctx, s: &crate::host::Shared) -> bool {
    // One collection per entry batch, then one each time the heap has grown half a slack
    // since: a page catching refusals in a loop does not collect at each. Bytes freed without
    // a collection (reference counts) lower the mark too.
    let used = s.meter.used();
    let due = match s.retry_gc_at.get() {
        None => true,
        Some(at) => {
            let at = at.min(used);
            s.retry_gc_at.set(Some(at));
            used >= at + embedded_browser::js_slack(at) / 2
        }
    };
    if due {
        // SAFETY: the runtime is alive; a collection may run from inside a native function.
        unsafe { qjs::JS_RunGC(qjs::JS_GetRuntime(ctx.as_raw().as_ptr())) };
        s.retry_gc_at.set(Some(s.meter.used()));
        #[cfg(test)]
        COLLECTIONS.with(|r| r.set(r.get() + 1));
    }
    due
}

/// A facade write that the page's budget refused is retried once, after a sweep of the
/// detached trees no wrapper reaches and, paced, a GC: the JS heap may hold garbage the page
/// can use (the shared budget, docs/js/j2-design.md section 4). The collection runs here,
/// outside the core's call. A retry that succeeds withdraws the refusal's log line.
///
/// The collection is paced like QuickJS's own: only once the meter has grown by half the
/// scripts' slack (a sixteenth of the heap, at least 32 KB) since the last one here, so a
/// page that catches refused writes in a loop does not collect at every one.
pub(crate) fn retrying<T>(
    ctx: &Ctx,
    mut op: impl FnMut() -> Result<Option<DomResult<T>>>,
) -> Result<Option<DomResult<T>>> {
    let r = op()?;
    if !matches!(r, Some(Err(DomError::HeapExhausted))) {
        return Ok(r);
    }
    let s = bind::shared(ctx)?;
    let used = s.meter.used();
    // A refusal that was retried and refused again is refused again until the budget moves: a
    // write was made, a free in the core, or the scripts hold fewer bytes than then (a
    // collection might help). A collection that is due is still taken.
    if !collect_paced(ctx, &s) {
        let epoch = bind::dom(ctx, |cx| cx.dom.budget_epoch())?;
        if let (Some(e), Some((at, held))) = (epoch, s.retry_refused.get())
            && e == at
            && used >= held
        {
            return Ok(r);
        }
    }
    // The detached trees whose wrappers are gone give their charge back (after the records
    // of this call's changes named theirs).
    super::mutation::settle(ctx, &s);
    bind::sweep_now(ctx);
    #[cfg(test)]
    RETRIES.with(|r| r.set(r.get() + 1));
    let r = op()?;
    if matches!(r, Some(Ok(_))) {
        bind::dom(ctx, |cx| cx.dom.withdraw_refusal())?;
        s.retry_refused.set(None);
    } else if matches!(r, Some(Err(DomError::HeapExhausted))) {
        let epoch = bind::dom(ctx, |cx| cx.dom.budget_epoch())?;
        s.retry_refused.set(epoch.map(|e| (e, s.meter.used())));
    }
    Ok(r)
}

#[cfg(test)]
thread_local! {
    static RETRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COLLECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Writes retried on this thread, for tests.
#[cfg(test)]
pub(crate) fn retries() -> usize {
    RETRIES.with(|r| r.get())
}

/// Collections a retry ran on this thread, for tests.
#[cfg(test)]
pub(crate) fn retry_collections() -> usize {
    COLLECTIONS.with(|r| r.get())
}

fn write<'js>(ctx: &Ctx<'js>, this: &Value<'js>, write: Write, v: Value<'js>) -> Result<()> {
    let r = match write {
        Write::No => return Ok(()),
        Write::Str(f) => {
            let s = to_string(v)?;
            retrying(ctx, || bind::on_node_mut(ctx, this, |d, n| f(d, n, &s)))?
        }
        Write::Attr(attr) => {
            let s = to_string(v)?;
            let w = wc::watch_this(ctx, this, attr)?;
            let r = retrying(ctx, || {
                bind::on_node_mut(ctx, this, |d, n| d.set_attr(n, attr, &s))
            })?;
            // A refused write changed nothing.
            if !matches!(r, Some(Err(_))) {
                wc::changed_this(ctx, w)?;
            }
            r
        }
        Write::Js(f) => return f(ctx, this, v),
        // Handled by the setter, which knows the name.
        Write::Replace => return Ok(()),
        Write::Bool(f) => {
            let b = v.as_bool().unwrap_or_else(|| truthy(&v));
            bind::on_node_mut(ctx, this, |d, n| f(d, n, b))?;
            return Ok(());
        }
        Write::Flag(attr) => {
            let w = wc::watch_this(ctx, this, attr)?;
            let r = if truthy(&v) {
                retrying(ctx, || {
                    bind::on_node_mut(ctx, this, |d, n| d.set_attr(n, attr, ""))
                })?
            } else {
                bind::on_node_mut(ctx, this, |d, n| d.remove_attr(n, attr))?;
                None
            };
            // A refused write changed nothing.
            if !matches!(r, Some(Err(_))) {
                wc::changed_this(ctx, w)?;
            }
            r
        }
        Write::Handler(kind) => return crate::host::events::set_handler(ctx, this, kind, v),
    };
    r.transpose().map_err(|e| bind::dom_error(ctx, e)).map(drop)
}

unsafe extern "C" fn get(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    magic: c_int,
) -> qjs::JSValue {
    #[cfg(feature = "js-api-census")]
    let _span = super::profile::span(magic, 0);
    // SAFETY: called by QuickJS.
    unsafe {
        trampoline(ctx, this, |ctx, this| match shape(magic) {
            Shape::Prop(r, _) => read(ctx, this, r),
            _ => unreachable!("only a property row has a getter"),
        })
    }
}

unsafe extern "C" fn set(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    value: qjs::JSValue,
    magic: c_int,
) -> qjs::JSValue {
    #[cfg(feature = "js-api-census")]
    let _span = super::profile::span(magic, 1);
    // SAFETY: called by QuickJS.
    unsafe {
        trampoline(ctx, this, |ctx, this| {
            let Shape::Prop(_, w) = shape(magic) else {
                unreachable!("only a property row has a setter")
            };
            if let Write::Replace = w {
                let name = member(magic as usize).name.to_str().unwrap_or_default();
                if let Some(o) = this.as_object() {
                    o.prop(
                        name,
                        rquickjs::object::Property::from(borrowed(ctx, value))
                            .writable()
                            .configurable()
                            .enumerable(),
                    )?;
                }
                return Ok(Value::new_undefined(ctx.clone()));
            }
            write(ctx, this, w, borrowed(ctx, value))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
    }
}

unsafe extern "C" fn call(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    magic: c_int,
) -> qjs::JSValue {
    #[cfg(feature = "js-api-census")]
    let _span = super::profile::span(magic, 2);
    // SAFETY: QuickJS passes `argc` live values at `argv`.
    let raw = match argc {
        0 => &[][..],
        n => unsafe { std::slice::from_raw_parts(argv, n as usize) },
    };
    // SAFETY: called by QuickJS.
    unsafe {
        trampoline(ctx, this, |ctx, this| {
            let args = Argv { ctx, raw };
            match shape(magic) {
                Shape::Call(Method::Js(f), _) | Shape::Ctor(f, _) | Shape::CtorOrFunc(f, _) => {
                    f(ctx, this, &args)
                }
                Shape::Call(Method::StrToNode(f), _) => {
                    let s = args.string(0)?;
                    let node = bind::on_node(ctx, this, |d, n| f(d, n, &s))?
                        .transpose()
                        .map_err(|e| bind::dom_error(ctx, e))?
                        .flatten();
                    bind::wrap_node(ctx, node)
                }
                Shape::Call(Method::StrToList(f), _) => {
                    let s = args.string(0)?;
                    let nodes = bind::on_node(ctx, this, |d, n| f(d, n, &s))?
                        .transpose()
                        .map_err(|e| bind::dom_error(ctx, e))?
                        .unwrap_or_default();
                    bind::wrap_list(ctx, nodes)
                }
                Shape::Call(Method::StrToBool(f), _) => {
                    let s = args.string(0)?;
                    let b = bind::on_node(ctx, this, |d, n| f(d, n, &s))?
                        .transpose()
                        .map_err(|e| bind::dom_error(ctx, e))?
                        .unwrap_or(false);
                    Ok(Value::new_bool(ctx.clone(), b))
                }
                Shape::Call(Method::StrToStr(f), _) => {
                    let s = args.string(0)?;
                    match bind::on_node(ctx, this, |d, n| f(d, n, &s))?.flatten() {
                        Some(v) => string(ctx, &v),
                        None => Ok(Value::new_null(ctx.clone())),
                    }
                }
                Shape::Call(Method::Stub(name, stub), _) => {
                    crate::host::stubs::value(ctx, name, stub)
                }
                Shape::Prop(..) | Shape::Const(_) => unreachable!("not a method row"),
            }
        })
    }
}

/// An interface: its constructor and prototype, the prototype's parent and members. Rows of
/// [`IFACES`](super::bind::IFACES); the index is the constructor's `magic`.
pub(crate) struct Iface {
    pub(crate) name: &'static CStr,
    /// The prototype's prototype: another row's index, or `Object.prototype`.
    pub(crate) parent: Option<usize>,
    /// The members on the prototype.
    pub(crate) rows: Option<On>,
    /// `new Name(...)`; `None`: "Illegal constructor".
    pub(crate) ctor: Option<Construct>,
}

/// The constructor of interface `index`, with `proto` as its `prototype`.
pub(crate) fn constructor<'js>(
    ctx: &Ctx<'js>,
    index: usize,
    proto: &Object<'js>,
) -> Result<Object<'js>> {
    let row = &bind::IFACES[index];
    // SAFETY: the name is static; the function is owned by the returned value.
    unsafe {
        let ft = qjs::JSCFunctionType {
            generic_magic: Some(construct),
        };
        let raw = qjs::JS_NewCFunction2(
            ctx.as_raw().as_ptr(),
            ft.generic,
            row.name.as_ptr(),
            0,
            qjs::JSCFunctionEnum_JS_CFUNC_constructor_magic,
            index as c_int,
        );
        let f = Value::from_raw(ctx.clone(), raw);
        let f = f
            .into_object()
            .ok_or_else(|| Exception::throw_internal(ctx, "constructor"))?;
        qjs::JS_SetConstructor(ctx.as_raw().as_ptr(), f.as_raw(), proto.as_raw());
        Ok(f)
    }
}

unsafe extern "C" fn construct(
    ctx: *mut qjs::JSContext,
    new_target: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    magic: c_int,
) -> qjs::JSValue {
    // SAFETY: QuickJS passes `argc` live values at `argv`.
    let raw = match argc {
        0 => &[][..],
        n => unsafe { std::slice::from_raw_parts(argv, n as usize) },
    };
    // SAFETY: called by QuickJS.
    unsafe {
        trampoline(ctx, new_target, |ctx, target| {
            let args = Argv { ctx, raw };
            match bind::IFACES[magic as usize].ctor {
                Some(f) => f(ctx, target, &args),
                None => Err(Exception::throw_type(ctx, "Illegal constructor")),
            }
        })
    }
}
