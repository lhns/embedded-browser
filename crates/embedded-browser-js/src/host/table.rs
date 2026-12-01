//! Table-driven bindings (docs/js/j2-design.md, section 12): every bound member is a row of a
//! static table, and three native trampolines, one per shape (getter, setter, method), serve
//! them all by the row's index, which QuickJS passes back as the function's `magic`.
//!
//! The rows are QuickJS's own `JSCFunctionListEntry`s, registered with one
//! `JS_SetPropertyFunctionList` call per object, so a member costs a table row and its body,
//! not a generic rquickjs function and registration of its own (1.35 KB each in chunk 3).
//! Methods are made lazily, when a script first reads them.

use std::any::Any;
use std::ffi::{CStr, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;

use rquickjs::convert::Coerced;
use rquickjs::{Ctx, Error, Exception, Function, Object, Result, Value, qjs};

/// A getter's body: `this` in, the value out.
pub(crate) type Get = for<'js> fn(&Ctx<'js>, &Value<'js>) -> Result<Value<'js>>;
/// A setter's body: `this` and the assigned value.
pub(crate) type Set = for<'js> fn(&Ctx<'js>, &Value<'js>, Value<'js>) -> Result<()>;
/// A method's body: `this` and the arguments.
pub(crate) type Call = for<'js> fn(&Ctx<'js>, &Value<'js>, &Argv<'_, 'js>) -> Result<Value<'js>>;

/// How a member is called.
#[derive(Clone, Copy)]
pub(crate) enum Shape {
    Get(Get),
    GetSet(Get, Set),
    /// A method, with its `length` (the number of required arguments).
    Call(Call, u8),
    /// A reflected content attribute: reads `""` when absent, writes `setAttribute`. The
    /// bodies are shared, the attribute name is the row's data.
    Reflect(&'static str),
}

/// One bound member: the object it is defined on, its name and how it is called.
pub(crate) struct Member<On> {
    pub(crate) on: On,
    pub(crate) name: &'static CStr,
    pub(crate) shape: Shape,
}

impl<On> Member<On> {
    pub(crate) const fn get(on: On, name: &'static CStr, f: Get) -> Self {
        Self {
            on,
            name,
            shape: Shape::Get(f),
        }
    }

    pub(crate) const fn get_set(on: On, name: &'static CStr, get: Get, set: Set) -> Self {
        Self {
            on,
            name,
            shape: Shape::GetSet(get, set),
        }
    }

    pub(crate) const fn call(on: On, name: &'static CStr, length: u8, f: Call) -> Self {
        Self {
            on,
            name,
            shape: Shape::Call(f, length),
        }
    }

    pub(crate) const fn reflect(on: On, name: &'static CStr, attr: &'static str) -> Self {
        Self {
            on,
            name,
            shape: Shape::Reflect(attr),
        }
    }
}

/// What the shared shapes need from the bindings: the members, and the attribute access
/// behind [`Shape::Reflect`].
pub(crate) trait Members: 'static {
    type On: Copy + 'static;
    const MEMBERS: &'static [Member<Self::On>];
    fn reflect_get<'js>(ctx: &Ctx<'js>, this: &Value<'js>, attr: &str) -> Result<Value<'js>>;
    fn reflect_set<'js>(ctx: &Ctx<'js>, this: &Value<'js>, attr: &str, v: Value<'js>)
    -> Result<()>;
    /// Keeps a panic of a member body until the host is back in Rust.
    fn keep_panic(ctx: &Ctx, panic: Box<dyn Any + Send>);
}

/// QuickJS's rows for a member table, in the same order: the index is the `magic`.
pub(crate) struct Table<const N: usize>([qjs::JSCFunctionListEntry; N]);

// SAFETY: the rows are immutable and point only to static strings and functions.
unsafe impl<const N: usize> Sync for Table<N> {}

impl<const N: usize> Table<N> {
    /// The rows for `M::MEMBERS` (`N` must be its length).
    pub(crate) const fn new<M: Members>() -> Self {
        let members = M::MEMBERS;
        assert!(members.len() == N && N <= i16::MAX as usize);
        let empty = qjs::JSCFunctionType { generic: None };
        let mut rows = [qjs::JSCFunctionListEntry {
            name: std::ptr::null(),
            prop_flags: 0,
            def_type: 0,
            magic: 0,
            u: qjs::JSCFunctionListEntry__bindgen_ty_1 { i32_: 0 },
        }; N];
        let mut i = 0;
        while i < N {
            let m = &members[i];
            let (def_type, prop_flags, u) = match m.shape {
                Shape::Call(_, length) => (
                    qjs::JS_DEF_CFUNC,
                    qjs::JS_PROP_C_W_E,
                    qjs::JSCFunctionListEntry__bindgen_ty_1 {
                        func: qjs::JSCFunctionListEntry__bindgen_ty_1__bindgen_ty_1 {
                            length,
                            cproto: qjs::JSCFunctionEnum_JS_CFUNC_generic_magic as u8,
                            cfunc: qjs::JSCFunctionType {
                                generic_magic: Some(call::<M>),
                            },
                        },
                    },
                ),
                Shape::Get(_) | Shape::GetSet(..) | Shape::Reflect(_) => (
                    qjs::JS_DEF_CGETSET_MAGIC,
                    qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_ENUMERABLE,
                    qjs::JSCFunctionListEntry__bindgen_ty_1 {
                        getset: qjs::JSCFunctionListEntry__bindgen_ty_1__bindgen_ty_2 {
                            get: qjs::JSCFunctionType {
                                getter_magic: Some(get::<M>),
                            },
                            set: match m.shape {
                                Shape::Get(_) => empty,
                                _ => qjs::JSCFunctionType {
                                    setter_magic: Some(set::<M>),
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

    /// Defines the members whose `on` is `which` on `obj`. Each object's rows must be
    /// contiguous in the table.
    pub(crate) fn install<M: Members>(
        &'static self,
        ctx: &Ctx,
        obj: &Object,
        which: impl Fn(M::On) -> bool,
    ) -> Result<()> {
        let members = M::MEMBERS;
        let Some(start) = members.iter().position(|m| which(m.on)) else {
            return Ok(());
        };
        let len = members[start..].iter().take_while(|m| which(m.on)).count();
        // SAFETY: the rows are static (QuickJS keeps pointers to method rows for their lazy
        // creation) and `obj` is a live object of this context.
        let r = unsafe {
            qjs::JS_SetPropertyFunctionList(
                ctx.as_raw().as_ptr(),
                obj.as_raw(),
                self.0.as_ptr().add(start),
                len as c_int,
            )
        };
        if r < 0 {
            return Err(Error::Exception);
        }
        Ok(())
    }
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

/// Runs a member body for QuickJS: the context and `this` as rquickjs values, the result as
/// an owned `JSValue`, an error as a pending exception, a panic kept for the host.
///
/// # Safety
///
/// `ctx` and `this` come from QuickJS, for a call on this thread.
unsafe fn trampoline<M: Members>(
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
            M::keep_panic(&ctx, panic);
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

/// The member a trampoline was called for.
fn member<M: Members>(magic: c_int) -> &'static Member<M::On> {
    &M::MEMBERS[magic as usize]
}

unsafe extern "C" fn get<M: Members>(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    magic: c_int,
) -> qjs::JSValue {
    // SAFETY: called by QuickJS.
    unsafe {
        trampoline::<M>(ctx, this, |ctx, this| match member::<M>(magic).shape {
            Shape::Get(f) | Shape::GetSet(f, _) => f(ctx, this),
            Shape::Reflect(attr) => M::reflect_get(ctx, this, attr),
            Shape::Call(..) => unreachable!("a method row has no getter"),
        })
    }
}

unsafe extern "C" fn set<M: Members>(
    ctx: *mut qjs::JSContext,
    this: qjs::JSValue,
    value: qjs::JSValue,
    magic: c_int,
) -> qjs::JSValue {
    // SAFETY: called by QuickJS.
    unsafe {
        trampoline::<M>(ctx, this, |ctx, this| {
            let value = borrowed(ctx, value);
            match member::<M>(magic).shape {
                Shape::GetSet(_, f) => f(ctx, this, value)?,
                Shape::Reflect(attr) => M::reflect_set(ctx, this, attr, value)?,
                Shape::Get(_) | Shape::Call(..) => unreachable!("no setter in this row"),
            }
            Ok(Value::new_undefined(ctx.clone()))
        })
    }
}

unsafe extern "C" fn call<M: Members>(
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
        trampoline::<M>(ctx, this, |ctx, this| match member::<M>(magic).shape {
            Shape::Call(f, _) => f(ctx, this, &Argv { ctx, raw }),
            _ => unreachable!("not a method row"),
        })
    }
}
