//! Measurement only (`js-api-census`, active when `EB_HOST_PROFILE` is set): calls and time
//! per bound member, printed to stderr when the page ends. Time is exclusive of nested
//! bound calls, but includes JS that a member runs (a listener inside `dispatchEvent`).

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

thread_local! {
    static ON: Cell<Option<bool>> = const { Cell::new(None) };
    static ROWS: RefCell<Vec<(u64, Duration)>> = const { RefCell::new(Vec::new()) };
    static STACK: RefCell<Vec<Duration>> = const { RefCell::new(Vec::new()) };
}

fn on() -> bool {
    ON.with(|o| match o.get() {
        Some(b) => b,
        None => {
            let b = std::env::var_os("EB_HOST_PROFILE").is_some();
            o.set(Some(b));
            b
        }
    })
}

/// A bound call in progress: row `magic`, shape `kind` (0 get, 1 set, 2 call).
pub(crate) struct Span(Option<(usize, Instant)>);

pub(crate) fn span(magic: i32, kind: usize) -> Span {
    if !on() {
        return Span(None);
    }
    STACK.with(|s| s.borrow_mut().push(Duration::ZERO));
    Span(Some((magic as usize * 3 + kind, Instant::now())))
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some((row, t0)) = self.0 else { return };
        let total = t0.elapsed();
        let child = STACK.with(|s| {
            let mut s = s.borrow_mut();
            let c = s.pop().unwrap_or_default();
            if let Some(p) = s.last_mut() {
                *p += total;
            }
            c
        });
        ROWS.with(|r| {
            let mut r = r.borrow_mut();
            if r.len() <= row {
                r.resize(row + 1, (0, Duration::ZERO));
            }
            r[row].0 += 1;
            r[row].1 += total.saturating_sub(child);
        });
    }
}

/// Prints the members by time, then resets.
pub(crate) fn dump() {
    if !on() {
        return;
    }
    let rows = ROWS.with(|r| std::mem::take(&mut *r.borrow_mut()));
    let mut v: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, (n, _))| *n > 0)
        .map(|(i, &(n, t))| (i, n, t))
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.2));
    let total: Duration = v.iter().map(|x| x.2).sum();
    let calls: u64 = v.iter().map(|x| x.1).sum();
    eprintln!(
        "host-profile: {calls} calls, {} ms in bound members",
        total.as_millis()
    );
    for (i, n, t) in v.iter().take(40) {
        let name = super::table::member_name(i / 3).map_or("?", |m| m.to_str().unwrap_or("?"));
        let kind = ["get", "set", "call"][i % 3];
        eprintln!(
            "host-profile: {:>8.1} ms {:>8} {kind} {name}",
            t.as_secs_f64() * 1e3,
            n
        );
    }
}
