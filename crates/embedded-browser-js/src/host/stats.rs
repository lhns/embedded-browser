//! What a page's host holds, for the soak (docs/js/j2-design.md section 9): counts that must
//! stay flat over a simulated day.

use rquickjs::Array;

use super::QuickJsHost;
use super::table;
use crate::Engine;

/// The host's live counts after a collection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    /// Live node wrappers.
    pub wrappers: usize,
    /// Detached roots the sweep keeps.
    pub roots: usize,
    /// Listeners on all wrappers and the window (removed ones excluded).
    pub listeners: usize,
    pub timers: usize,
    /// Requests and streams the page has open.
    pub requests: usize,
    pub streams: usize,
    /// JS heap bytes by the engine's count, after a full collection.
    pub heap: usize,
    /// The meter: the heap plus what the host counts beside it (wrappers, bodies).
    pub meter: usize,
}

impl QuickJsHost {
    /// Collects, then counts (tests).
    pub(crate) fn stats(&mut self) -> Option<Stats> {
        let page = self.page.as_mut()?;
        page.engine.gc();
        let shared = page.shared.clone();
        let listeners = page.engine.context().with(|ctx| {
            let mut all = shared.dom.borrow().live(&ctx);
            if let Ok(w) = super::bind::window(&ctx, &shared) {
                all.push(w);
            }
            let mut n = 0;
            for w in all {
                let d = w.borrow().data.clone();
                let Some(d) = d else { continue };
                let Ok(l) = table::prop(&d, "l") else {
                    continue;
                };
                let Some(list) = l.into_array() else { continue };
                n += live_entries(&list);
            }
            n
        });
        let net = shared.net.borrow();
        Some(Stats {
            wrappers: shared.dom.borrow().count(),
            roots: shared.dom.borrow().roots.borrow().len(),
            listeners,
            timers: shared.timers.borrow().len(),
            requests: net.reqs.keys().count(),
            streams: net.streams.keys().count(),
            heap: page.engine.heap().current,
            meter: shared.meter.used(),
        })
    }
}

fn live_entries(list: &Array) -> usize {
    (0..list.len())
        .filter(|&i| {
            table::item(list, i)
                .ok()
                .and_then(|e| e.into_array())
                .is_some_and(|e| table::item(&e, 4).is_ok_and(|v| !table::truthy(&v)))
        })
        .count()
}
