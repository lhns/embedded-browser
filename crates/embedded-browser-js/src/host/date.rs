//! `Date`'s local time zone: the hook our QuickJS-ng fork calls for each local-time
//! conversion (ADR 0032). The zone math is `crate::zone`, which holds no host state.

use std::ffi::c_int;

use rquickjs::Ctx;

use super::bind::HostData;

unsafe extern "C" {
    /// Our QuickJS-ng fork's `Date` zone hook (`quickjs.h`, ADR 0032); rquickjs-sys's
    /// pre-generated bindings predate it.
    fn JS_SetTimezoneOffsetFunc(rt: *mut rquickjs::qjs::JSRuntime, func: Option<TimezoneOffset>);
}

type TimezoneOffset =
    unsafe extern "C" fn(ctx: *mut rquickjs::qjs::JSContext, ms: i64, is_local: bool) -> c_int;

/// `Date`'s local time: UTC minus local time in minutes at `ms` (a UTC time, or with `is_local`
/// a local one), in `Config::time_zone`, the zone `Intl` defaults to (`crate::zone`). The zone
/// is resolved once per name and kept on the page; outside a host call (which runs no page JS)
/// the last one answers, UTC before any.
unsafe extern "C" fn timezone_offset(
    ctx: *mut rquickjs::qjs::JSContext,
    ms: i64,
    is_local: bool,
) -> c_int {
    let Some(raw) = std::ptr::NonNull::new(ctx) else {
        return 0;
    };
    // SAFETY: QuickJS calls this from a `Date` method, on this thread, with its live context.
    let ctx = unsafe { Ctx::from_raw(raw) };
    let Some(s) = ctx.userdata::<HostData>().map(|d| d.0.clone()) else {
        return 0;
    };
    let Ok(mut zone) = s.zone.try_borrow_mut() else {
        return 0;
    };
    s.with_cx(|cx| {
        if zone.as_ref().is_none_or(|z| z.name() != cx.time_zone) {
            *zone = Some(crate::zone::ZoneCache::new(cx.time_zone));
        }
    });
    zone.as_ref().map_or(0, |z| z.minutes_behind(ms, is_local))
}

/// Installs [`timezone_offset`] on `ctx`'s runtime.
pub(super) fn install_timezone_hook(ctx: &Ctx) {
    // SAFETY: the context's runtime; the hook is a plain function.
    unsafe {
        JS_SetTimezoneOffsetFunc(
            rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr()),
            Some(timezone_offset),
        );
    }
}
