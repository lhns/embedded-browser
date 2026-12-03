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
    /// Collects, then describes the page's JS heap: the host's counts and QuickJS's own
    /// breakdown (objects, strings, functions, shapes...). For measurement tools (the
    /// simulator's `--stats`); QuickJS computes the breakdown only in host builds.
    #[doc(hidden)]
    #[cfg(not(target_os = "espidf"))]
    pub fn memory_report(&mut self) -> Option<String> {
        let st = self.stats()?;
        let page = self.page.as_ref()?;
        let m = page.engine.runtime().memory_usage();
        let mb = |n: i64| n as f64 / (1 << 20) as f64;
        Some(format!(
            "after a GC: heap {:.2} MB, meter {:.2} MB; wrappers {}, listeners {}, detached \
             roots {}; QuickJS: malloc {:.2} MB, objects {} ({:.2} MB), properties {} \
             ({:.2} MB), shapes {} ({:.2} MB), strings {} ({:.2} MB), atoms {} ({:.2} MB), \
             functions {} ({:.2} MB, code {:.2} MB, line tables {:.2} MB), arrays {} (fast \
             {}, {} elements), binary objects {} ({:.2} MB)",
            st.heap as f64 / (1 << 20) as f64,
            st.meter as f64 / (1 << 20) as f64,
            st.wrappers,
            st.listeners,
            st.roots,
            mb(m.malloc_size),
            m.obj_count,
            mb(m.obj_size),
            m.prop_count,
            mb(m.prop_size),
            m.shape_count,
            mb(m.shape_size),
            m.str_count,
            mb(m.str_size),
            m.atom_count,
            mb(m.atom_size),
            m.js_func_count,
            mb(m.js_func_size),
            mb(m.js_func_code_size),
            mb(m.js_func_pc2line_size),
            m.array_count,
            m.fast_array_count,
            m.fast_array_elements,
            m.binary_object_count,
            mb(m.binary_object_size),
        ))
    }

    /// Collects, then counts.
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
