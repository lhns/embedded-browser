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
    /// Evicts every idle function body (lazy builds), collects, then describes the page's JS
    /// heap by category: the meter's terms (the QuickJS heap with the lazy blobs, node
    /// wrappers, the module map's texts, the rest: response bodies held for scripts), the
    /// shim's styles, and QuickJS's own breakdown. For measurement tools (the simulator's
    /// `--heap-report`); QuickJS computes the breakdown only in host builds.
    #[doc(hidden)]
    #[cfg(not(target_os = "espidf"))]
    pub fn memory_report(&mut self) -> Option<String> {
        #[cfg(feature = "js-lazy-functions")]
        if let Some(p) = &self.page {
            p.engine.evict(true);
        }
        let st = self.stats()?;
        crate::alloc::trace::mark();
        let page = self.page.as_ref()?;
        let m = page.engine.runtime().memory_usage();
        let d = page.engine.memory_detail();
        let mb = |n: i64| n as f64 / (1 << 20) as f64;
        let mbu = |n: usize| n as f64 / (1 << 20) as f64;
        #[cfg(feature = "js-lazy-functions")]
        let blobs = page.engine.lazy().resident();
        #[cfg(not(feature = "js-lazy-functions"))]
        let blobs = 0;
        #[cfg(feature = "js-modules")]
        let mods = page.shared.modules.borrow().census();
        #[cfg(not(feature = "js-modules"))]
        let mods = [0; 6];
        // The engine's Shadow DOM keeps no shim styles.
        #[cfg(all(feature = "js-shadow-shim", not(feature = "js-shadow-dom")))]
        let shim = page
            .engine
            .context()
            .with(|ctx| super::shadow::census(&ctx, &page.shared))
            .unwrap_or_default();
        #[cfg(any(not(feature = "js-shadow-shim"), feature = "js-shadow-dom"))]
        let shim = (0, 0);
        let wrappers = st.wrappers * super::node::WRAPPER_BYTES;
        let rest = st
            .meter
            .saturating_sub(st.heap + wrappers + mods[2] + mods[5]);
        Some(format!(
            "after evicting idle bodies and a GC: meter {:.2} MB of limit {:.2} MB = heap \
             {:.2} MB (of which blobs {:.2}) + wrappers {:.2} MB ({}) + module texts {:.2} MB \
             + classic texts {:.2} MB + rest {:.2} MB; modules {} ({} waiting as text, {} \
             compiled, {} failed); shim styles {} (keys {:.2} MB); listeners {}, detached \
             roots {}; QuickJS: malloc {:.2} MB, objects {} ({:.2} MB), properties {} ({:.2} \
             MB), shapes {} ({:.2} MB), strings {} ({:.2} MB), atoms {} ({:.2} MB), functions \
             {} ({:.2} MB, code {:.2} MB, line tables {:.2} MB), closure variables {} \
             ({:.2} MB, of which var_refs arrays {:.2} MB), Map/Set {} ({} records, {:.2} \
             MB), arrays {} (fast {}, {} elements, {:.2} MB), binary objects {} ({:.2} MB), \
             C functions {}, memory blocks {} ({:.2} MB)",
            mbu(st.meter),
            mbu(page.meter.limit()),
            mbu(st.heap),
            mbu(blobs),
            mbu(wrappers),
            st.wrappers,
            mbu(mods[2]),
            mbu(mods[5]),
            mbu(rest),
            mods[0],
            mods[1],
            mods[3],
            mods[4],
            shim.0,
            mbu(shim.1),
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
            // the fork counts the closures' variables in js_func_size; shown apart
            mb(m.js_func_size - d.var_ref_size - d.closure_var_size),
            mb(m.js_func_code_size),
            mb(m.js_func_pc2line_size),
            d.var_ref_count,
            mb(d.var_ref_size + d.closure_var_size),
            mb(d.closure_var_size),
            d.map_count,
            d.map_record_count,
            mb(d.map_size),
            m.array_count,
            m.fast_array_count,
            m.fast_array_elements,
            mb(m.fast_array_elements * std::mem::size_of::<rquickjs::qjs::JSValue>() as i64),
            m.binary_object_count,
            mb(m.binary_object_size),
            m.c_func_count,
            m.memory_used_count,
            mb(m.memory_used_size),
        ))
    }

    /// The heap's pressure so far (measurement): the meter's limit, collections (and those the
    /// pacer brought forward), blocks refused, eviction passes and bodies.
    #[doc(hidden)]
    pub fn pressure(&self) -> Option<String> {
        let p = self.page.as_ref()?;
        let (paced, refused) = p.engine.pacing();
        #[cfg(feature = "js-lazy-functions")]
        let lazy = {
            let l = p.engine.lazy_stats();
            format!(
                "; evict passes {}, evict-alls on OOM {}, scripts kept eager {}, headers {}, \
                 bodies read {}, evicted {}, store hits {}",
                p.cold_passes.get(),
                p.oom_evicts,
                p.engine.lazy().refused(),
                l.stubs,
                l.loads,
                l.evictions,
                p.engine.lazy().hits()
            )
        };
        #[cfg(not(feature = "js-lazy-functions"))]
        let lazy = String::new();
        Some(format!(
            "meter limit {:.2} MB, used {:.2} MB; gcs {}, paced {}, refused blocks {}{lazy}; {}",
            p.meter.limit() as f64 / (1 << 20) as f64,
            p.meter.used() as f64 / (1 << 20) as f64,
            p.engine.gc_count(),
            paced,
            refused,
            p.shared.mutations.borrow().summary(),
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
