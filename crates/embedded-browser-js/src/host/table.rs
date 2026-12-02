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

/// What a facade call returns.
type DomResult<T> = std::result::Result<T, DomError>;

/// A getter over rquickjs values: `this` in, the value out.
pub(crate) type Get = for<'js> fn(&Ctx<'js>, &Value<'js>) -> Result<Value<'js>>;
/// A setter over rquickjs values: `this` and the value.
pub(crate) type Set = for<'js> fn(&Ctx<'js>, &Value<'js>, Value<'js>) -> Result<()>;
/// A method over rquickjs values: `this` and the arguments.
pub(crate) type Call = for<'js> fn(&Ctx<'js>, &Value<'js>, &Argv<'_, 'js>) -> Result<Value<'js>>;

/// How a property reads. The facade variants read `this`'s node; a wrapper without a live
/// node reads as `""`, `null` or `0`.
#[derive(Clone, Copy)]
pub(crate) enum Read {
    Js(Get),
    Str(fn(&dyn Dom, NodeHandle) -> String),
    Node(fn(&dyn Dom, NodeHandle) -> Option<NodeHandle>),
    Int(fn(&dyn Dom, NodeHandle) -> i32),
    /// A reflected content attribute: `""` when absent.
    Attr(&'static str),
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
}

/// How a method is called.
#[derive(Clone, Copy)]
pub(crate) enum Method {
    Js(Call),
    /// One string argument (`String(v)`, required), a node or `null` back.
    StrToNode(fn(&dyn Dom, NodeHandle, &str) -> DomResult<Option<NodeHandle>>),
}

#[derive(Clone, Copy)]
pub(crate) enum Shape {
    Prop(Read, Write),
    /// A method, with its `length` (the number of required arguments).
    Call(Method, u8),
    /// A constructor (`new X(...)`; `this` is `new.target`), with its `length`.
    Ctor(Call, u8),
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

    pub(crate) const fn konst(on: On, name: &'static CStr, value: i32) -> Self {
        Self {
            on,
            name,
            shape: Shape::Const(value),
        }
    }
}

/// Every row: the base list, then the network's. A row's index is its `magic`.
const COUNT: usize = MEMBERS.len() + net::MEMBERS.len();

const fn member(i: usize) -> &'static Member {
    if i < MEMBERS.len() {
        &MEMBERS[i]
    } else {
        &net::MEMBERS[i - MEMBERS.len()]
    }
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
                Shape::Call(_, length) => (
                    qjs::JS_DEF_CFUNC,
                    qjs::JS_PROP_C_W_E,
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
                    qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_ENUMERABLE,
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

impl<'js> Argv<'_, 'js> {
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

    /// Argument `i` as a function; `None` when missing, `undefined` or `null`, a TypeError
    /// for anything else.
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

/// `String(v)`.
pub(crate) fn to_string(v: Value) -> Result<String> {
    v.get::<Coerced<String>>().map(|s| s.0)
}

/// A JS string.
pub(crate) fn string<'js>(ctx: &Ctx<'js>, s: &str) -> Result<Value<'js>> {
    rquickjs::String::from_str(ctx.clone(), s).map(|s| s.into_value())
}

/// A borrowed value (`this`, an argument) as an owned `Value`.
fn borrowed<'js>(ctx: &Ctx<'js>, v: qjs::JSValue) -> Value<'js> {
    // SAFETY: `v` is a live value of this context; the dup makes the reference ours.
    unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), v)) }
}

/// Runs a row for QuickJS: the context and `this` as rquickjs values, the result as an owned
/// `JSValue`, an error as a pending exception, a panic kept for the host to resume.
///
/// # Safety
///
/// `ctx` and `this` come from QuickJS, for a call on this thread.
unsafe fn trampoline(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    f: impl for<'js> FnOnce(&Ctx<'js>, &Value<'js>) -> Result<Value<'js>>,
) -> qjs::JSValue {
    // SAFETY: QuickJS calls with a live context (never null).
    let ctx = unsafe { Ctx::from_raw(NonNull::new_unchecked(ctx)) };
    let this = borrowed(&ctx, this);
    match catch_unwind(AssertUnwindSafe(|| f(&ctx, &this))) {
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
    }
}

/// A facade write that the page's budget refused is retried once after a GC: the JS heap may
/// hold garbage the page can use (the shared budget, docs/js/j2-design.md section 4). The
/// collection runs here, outside the core's call.
fn retrying<T>(
    ctx: &Ctx,
    mut op: impl FnMut() -> Result<Option<DomResult<T>>>,
) -> Result<Option<DomResult<T>>> {
    let r = op()?;
    if !matches!(r, Some(Err(DomError::HeapExhausted))) {
        return Ok(r);
    }
    // SAFETY: the runtime is alive; a collection may run from inside a native function.
    unsafe { qjs::JS_RunGC(qjs::JS_GetRuntime(ctx.as_raw().as_ptr())) };
    #[cfg(test)]
    RETRIES.with(|r| r.set(r.get() + 1));
    op()
}

#[cfg(test)]
thread_local! {
    static RETRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Writes retried after a GC on this thread, for tests.
#[cfg(test)]
pub(crate) fn retries() -> usize {
    RETRIES.with(|r| r.get())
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
            retrying(ctx, || {
                bind::on_node_mut(ctx, this, |d, n| d.set_attr(n, attr, &s))
            })?
        }
        Write::Js(f) => return f(ctx, this, v),
    };
    r.transpose().map_err(|e| bind::dom_error(ctx, e)).map(drop)
}

unsafe extern "C" fn get(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    magic: c_int,
) -> qjs::JSValue {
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
    // SAFETY: called by QuickJS.
    unsafe {
        trampoline(ctx, this, |ctx, this| {
            let Shape::Prop(_, w) = shape(magic) else {
                unreachable!("only a property row has a setter")
            };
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
                Shape::Call(Method::Js(f), _) | Shape::Ctor(f, _) => f(ctx, this, &args),
                Shape::Call(Method::StrToNode(f), _) => {
                    let s = args.string(0)?;
                    let node = bind::on_node(ctx, this, |d, n| f(d, n, &s))?
                        .transpose()
                        .map_err(|e| bind::dom_error(ctx, e))?
                        .flatten();
                    bind::wrap_node(ctx, node)
                }
                Shape::Prop(..) | Shape::Const(_) => unreachable!("not a method row"),
            }
        })
    }
}
