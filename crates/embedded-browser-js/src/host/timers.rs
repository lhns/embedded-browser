//! Script timers on the engine clock (docs/js/j2-design.md, section 6): [`Timers`] is
//! engine-free, so a Rust engine would keep it; the bindings of `setTimeout` and the others
//! at the end of the file are QuickJS's. At most [`MAX_TIMERS`]; a linear scan finds the next
//! one, which at that size is cheaper than a heap with tombstones for cleared timers.

use std::collections::HashMap;

use embedded_browser::LogLevel;
use rquickjs::function::Args;
use rquickjs::{Array, Ctx, Exception, Function, Object, Persistent, Result, Value};

use super::Shared;
use super::bind::{shared, undefined};
use super::perf::perf_now;
use super::table::{self, Argv};

/// Timers per page; past it `setTimeout` returns 0 (section 4).
pub const MAX_TIMERS: usize = 256;
/// From this nesting level on, delays are at least [`NESTED_MIN_MS`], as in browsers.
const NESTING: u32 = 5;
const NESTED_MIN_MS: u64 = 4;
/// `setInterval`'s shortest period.
const INTERVAL_MIN_MS: u64 = 10;

struct Timer<T> {
    due: u64,
    /// Order among timers due at the same time: creation, then rescheduling.
    seq: u64,
    interval: Option<u64>,
    nesting: u32,
    payload: T,
}

pub struct Timers<T> {
    timers: HashMap<u32, Timer<T>>,
    next_id: u32,
    seq: u64,
}

impl<T> Default for Timers<T> {
    fn default() -> Self {
        Self {
            timers: HashMap::new(),
            next_id: 0,
            seq: 0,
        }
    }
}

/// A timer that is due, as [`Timers::take_due`] hands it out.
pub struct Due<'a, T> {
    /// The nesting level callbacks of this timer run at (for timers they create).
    pub nesting: u32,
    pub payload: &'a T,
}

impl<T> Timers<T> {
    /// A timer `delay_ms` from `now`, created at nesting level `nesting` (0 outside timer
    /// callbacks). Returns its id (never 0), or `None` when the page has [`MAX_TIMERS`].
    pub fn add(
        &mut self,
        now: u64,
        delay_ms: f64,
        repeat: bool,
        nesting: u32,
        payload: T,
    ) -> Option<u32> {
        if self.timers.len() >= MAX_TIMERS {
            return None;
        }
        // NaN and negative delays are 0; the cast saturates huge ones.
        let mut delay = if delay_ms > 0.0 { delay_ms as u64 } else { 0 };
        let nesting = nesting + 1;
        if nesting > NESTING {
            delay = delay.max(NESTED_MIN_MS);
        }
        if repeat {
            delay = delay.max(INTERVAL_MIN_MS);
        }
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        while self.timers.contains_key(&self.next_id) {
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        }
        self.seq += 1;
        let timer = Timer {
            due: now.saturating_add(delay),
            seq: self.seq,
            interval: repeat.then_some(delay),
            nesting,
            payload,
        };
        self.timers.insert(self.next_id, timer);
        Some(self.next_id)
    }

    pub fn clear(&mut self, id: u32) {
        self.timers.remove(&id);
    }

    /// When the next timer is due.
    pub fn next_due(&self) -> Option<u64> {
        self.timers.values().map(|t| t.due).min()
    }

    /// The earliest timer due at `now`. A one-shot timer is removed (its payload is
    /// returned owned); an interval is rescheduled one period after `now` and stays, so its
    /// callback can clear it.
    pub fn take_due(&mut self, now: u64) -> Option<Fired<'_, T>> {
        let (&id, _) = self
            .timers
            .iter()
            .filter(|(_, t)| t.due <= now)
            .min_by_key(|(_, t)| (t.due, t.seq))?;
        let interval = self.timers[&id].interval;
        match interval {
            None => {
                let t = self.timers.remove(&id)?;
                Some(Fired::Once {
                    nesting: t.nesting,
                    payload: t.payload,
                })
            }
            Some(period) => {
                self.seq += 1;
                let seq = self.seq;
                let t = self.timers.get_mut(&id)?;
                t.due = now.saturating_add(period);
                t.seq = seq;
                Some(Fired::Repeat(Due {
                    nesting: t.nesting,
                    payload: &t.payload,
                }))
            }
        }
    }

    #[cfg(any(test, not(target_os = "espidf")))]
    pub fn len(&self) -> usize {
        self.timers.len()
    }

    /// Drops every timer (and so every payload).
    pub fn clear_all(&mut self) {
        self.timers.clear();
    }
}

pub enum Fired<'a, T> {
    Once { nesting: u32, payload: T },
    Repeat(Due<'a, T>),
}

// ---- timers ----

pub(super) fn set_timeout<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    add_timer(ctx, args, false)
}

pub(super) fn set_interval<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    add_timer(ctx, args, true)
}

pub(crate) fn clear_timer<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    if let Some(id) = args.number(0)? {
        shared(ctx)?.timers.borrow_mut().clear(id as u32);
    }
    undefined(ctx)
}

fn add_timer<'js>(ctx: &Ctx<'js>, args: &Argv<'_, 'js>, repeat: bool) -> Result<Value<'js>> {
    let s = shared(ctx)?;
    let callback = args.get(0);
    let Some(f) = callback.as_function() else {
        s.log(
            LogLevel::Warn,
            "js: a timer with a string instead of a function is not supported".into(),
        );
        return Ok(Value::new_int(ctx.clone(), 0));
    };
    let entry = Array::new(ctx.clone())?;
    table::put_item(&entry, 0, f.clone().into_value())?;
    for i in 2..args.len() {
        table::put_item(&entry, i - 1, args.get(i))?;
    }
    schedule(ctx, &s, entry, args.number(1)?.unwrap_or(0.0), repeat)
}

/// `requestAnimationFrame(callback)`: a timer of 16 ms.
pub(crate) fn request_frame<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let entry = Array::new(ctx.clone())?;
    table::put_item(&entry, 0, args.get(0))?;
    // `call_timer` passes the frame's time to a frame entry.
    entry.as_object().set("frame", true)?;
    schedule(ctx, &*shared(ctx)?, entry, 16.0, false)
}

/// `requestIdleCallback(callback)`: a 1 ms timer that calls `callback` with a deadline whose
/// `timeRemaining()` is what is left of a 50 ms idle period (the spec's most), by the host's
/// clock, so a page that replaces `performance.now` cannot move it.
pub(super) fn request_idle<'js>(
    ctx: &Ctx<'js>,
    _this: &Value<'js>,
    args: &Argv<'_, 'js>,
) -> Result<Value<'js>> {
    let Some(f) = args.function(0)? else {
        return Err(Exception::throw_type(ctx, "not a function"));
    };
    let end = perf_now(ctx)? + 50.0;
    let deadline = Object::new(ctx.clone())?;
    table::put(&deadline, "didTimeout", Value::new_bool(ctx.clone(), false))?;
    let remaining = Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> Result<f64> {
        Ok((end - perf_now(&ctx)?).max(0.0))
    })?;
    table::put(&deadline, "timeRemaining", remaining.into_value())?;
    let entry = rquickjs::Array::new(ctx.clone())?;
    table::put_item(&entry, 0, f.into_value())?;
    table::put_item(&entry, 1, deadline.into_value())?;
    schedule(ctx, &*shared(ctx)?, entry, 1.0, false)
}

pub(crate) fn schedule<'js>(
    ctx: &Ctx<'js>,
    s: &Shared,
    entry: Array<'js>,
    delay: f64,
    repeat: bool,
) -> Result<Value<'js>> {
    let id = s.timers.borrow_mut().add(
        s.now.get(),
        delay,
        repeat,
        s.nesting.get(),
        Persistent::save(ctx, entry),
    );
    let id = id.unwrap_or_else(|| {
        s.log(
            LogLevel::Warn,
            format!("js: timer refused: {} already", MAX_TIMERS),
        );
        0
    });
    Ok(Value::new_number(ctx.clone(), id.into()))
}

/// Runs a timer's `[callback, ...arguments]` with the window as `this`; an animation frame's
/// callback gets the time it fires (`performance.now()`).
pub(crate) fn call_timer(ctx: &Ctx, entry: Persistent<Array<'static>>) -> Result<()> {
    let entry = entry.restore(ctx)?;
    let f: Function = entry.get(0)?;
    let frame = entry.as_object().get::<_, bool>("frame").unwrap_or(false);
    let mut args = Args::new(
        ctx.clone(),
        entry.len().saturating_sub(1) + usize::from(frame),
    );
    args.this(ctx.globals())?;
    if frame {
        args.push_arg(perf_now(ctx)?)?;
    }
    for i in 1..entry.len() {
        args.push_arg(entry.get::<Value>(i)?)?;
    }
    f.call_arg::<Value>(args).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fire(t: &mut Timers<&'static str>, now: u64) -> Option<&'static str> {
        t.take_due(now).map(|f| match f {
            Fired::Once { payload, .. } => payload,
            Fired::Repeat(d) => *d.payload,
        })
    }

    #[test]
    fn timers_fire_in_due_order_then_creation_order() {
        let mut t = Timers::default();
        t.add(0, 20.0, false, 0, "b").unwrap();
        t.add(0, 10.0, false, 0, "a").unwrap();
        t.add(0, 20.0, false, 0, "c").unwrap();
        assert_eq!(t.next_due(), Some(10));
        assert_eq!(fire(&mut t, 5), None);
        assert_eq!(fire(&mut t, 25), Some("a"));
        assert_eq!(fire(&mut t, 25), Some("b"));
        assert_eq!(fire(&mut t, 25), Some("c"));
        assert_eq!(fire(&mut t, 25), None);
        assert_eq!(t.next_due(), None);
    }

    #[test]
    fn intervals_reschedule_from_now_and_stop_when_cleared() {
        let mut t = Timers::default();
        let id = t.add(0, 1.0, true, 0, "i").unwrap();
        assert_eq!(t.next_due(), Some(10), "intervals are at least 10 ms");
        assert_eq!(fire(&mut t, 35), Some("i"));
        assert_eq!(
            t.next_due(),
            Some(45),
            "one period after the late run, no catch-up"
        );
        t.clear(id);
        assert_eq!(fire(&mut t, 100), None);
    }

    #[test]
    fn delays_are_clamped() {
        let mut t = Timers::default();
        t.add(100, -5.0, false, 0, "neg").unwrap();
        t.add(100, f64::NAN, false, 0, "nan").unwrap();
        assert_eq!(t.next_due(), Some(100));
        t.clear_all();
        // Nested past level 5: at least 4 ms.
        t.add(100, 0.0, false, 4, "level 5").unwrap();
        assert_eq!(t.next_due(), Some(100));
        t.clear_all();
        t.add(100, 0.0, false, 5, "level 6").unwrap();
        assert_eq!(t.next_due(), Some(104));
        let Some(Fired::Once { nesting, .. }) = t.take_due(104) else {
            panic!("due")
        };
        assert_eq!(nesting, 6);
        t.add(0, f64::INFINITY, false, 0, "never").unwrap();
        assert_eq!(t.next_due(), Some(u64::MAX));
    }

    #[test]
    fn at_most_max_timers() {
        let mut t = Timers::default();
        for _ in 0..MAX_TIMERS {
            assert!(t.add(0, 1.0, false, 0, "x").is_some());
        }
        assert_eq!(t.add(0, 1.0, false, 0, "over"), None);
        assert_eq!(t.len(), MAX_TIMERS);
    }
}
