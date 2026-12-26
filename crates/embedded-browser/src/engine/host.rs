//! Scripts: the host calls, their per-tick time budget and what they charge to the page
//! budget (docs/js/j2-design.md).

use std::sync::{Arc, Mutex};
use std::time::Instant;

use blitz_dom::{BaseDocument, NodeId};

use super::input::{path_of, synthetic};
use super::load::decode_data_url;
use super::{Engine, NavQueue, Queue, lock};
use crate::cost;
use crate::dom::{self, DomFacade, HostIo, JsPage};
use crate::events::{DomEvent, EventKind, NodeHandle};
use crate::net::{EngineNet, Net, NetError, ReqId, Request, Response, StreamEvent};
use crate::script::{HostCx, JsMeter, LogLevel, LogLine, ScriptHost};

/// What a host call needs besides the document: built per call, and inside event dispatch,
/// where Blitz's driver holds the document and hands it to the handler.
pub(super) struct HostEnv<'a, H> {
    pub(super) host: &'a mut H,
    pub(super) js: &'a mut JsPage,
    pub(super) net: &'a mut dyn EngineNet,
    pub(super) logs: &'a mut Vec<LogLine>,
    pub(super) loads: &'a Queue,
    pub(super) nav: &'a Arc<Mutex<NavQueue>>,
    pub(super) meter: &'a JsMeter,
    pub(super) now_ms: u64,
    pub(super) room: usize,
    pub(super) script_bytes: usize,
    pub(super) store_secret: Option<crate::StoreSecret>,
    pub(super) user_agent: &'a str,
    pub(super) time_zone: &'a str,
}

impl<H: ScriptHost> HostEnv<'_, H> {
    fn call<R>(&mut self, doc: &mut BaseDocument, f: impl FnOnce(&mut H, &mut HostCx) -> R) -> R {
        let js = &mut *self.js;
        js.dom.room = self.room;
        js.dom.script_bytes = self.script_bytes;
        js.dom.meter = self.meter.clone();
        js.dom.now_ms = self.now_ms;
        js.dom.invalidate_style();
        // The slab's top, with the nodes layout made (`room_for_nodes`).
        js.dom.top = js.dom.top.max(dom::slab_top(doc));
        js.dom.sync();
        let mut dom = DomFacade {
            doc,
            st: &mut js.dom,
            loads: self.loads,
        };
        let mut io = HostIo {
            net: &mut *self.net,
            streams: &mut js.streams,
            #[cfg(feature = "js-modules")]
            scripts: &mut js.host_scripts,
            page: &js.url,
            script_bytes: self.script_bytes,
            back: &mut js.back,
            queue: self.nav,
            store_secret: self.store_secret,
        };
        let logs = &mut *self.logs;
        let mut log = |line: LogLine| logs.push(line);
        let mut cx = HostCx {
            dom: &mut dom,
            net: &mut io,
            now_ms: self.now_ms,
            user_agent: self.user_agent,
            time_zone: self.time_zone,
            log: &mut log,
        };
        // What the call queues (`form.submit()`) is the page's doing.
        lock(self.nav).in_script = true;
        let r = f(self.host, &mut cx);
        lock(self.nav).in_script = false;
        r
    }

    pub(super) fn dispatch(
        &mut self,
        doc: &mut BaseDocument,
        ev: &DomEvent,
        path: &[NodeHandle],
    ) -> bool {
        self.call(doc, |h, cx| h.dispatch(cx, ev, path))
            .default_prevented
    }
}

impl Engine {
    /// Room for the script charge and the live JS bytes together: the page budget less the
    /// rest of the ledger and the reserves (the JS hold-back only until the scripts start).
    pub(super) fn script_room(&mut self) -> usize {
        let rest = self.ledger.saturating_sub(self.js.charged);
        // Room for the note a later cut appends, unless `rest` holds it already.
        let note = if self.cut.as_ref().is_some_and(|c| c.noted) {
            0
        } else {
            cost::note_room(self.js.dom.laid_glyphs)
        };
        let page_heap = self.config.limits.page_heap;
        let room = page_heap.saturating_sub(
            self.css_reserve
                + self.js.reserve
                + rest
                + note
                + self.typed
                + self.connection_charge(),
        );
        // The measured check (ADR 0030): what the page holds beyond what the estimate says it
        // made comes off the room, as of the last settled reading, so a transient never refuses
        // a write; and while the board's alarm is below a line, no write is taken.
        let under = self.measure().map_or(0, |r| r.under);
        if under > 0 && !self.measured.clamped {
            self.measured.clamped = true;
            self.logs.push(LogLine::new(
                LogLevel::Warn,
                format!(
                    "script room bound by measurement: {} KB under-counted",
                    under >> 10
                ),
            ));
        }
        if self.growth_refused() {
            return 0;
        }
        room.saturating_sub(under)
    }

    /// Call the host with the document. Returns `None` without a document.
    fn call_host<H: ScriptHost, R>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        f: impl FnOnce(&mut H, &mut HostCx) -> R,
    ) -> Option<R> {
        self.sample_held(net);
        let (now, room) = (self.now_ms() as u64, self.script_room());
        let doc = self.doc.as_mut()?;
        let mut env = HostEnv {
            host,
            js: &mut self.js,
            net,
            logs: &mut self.logs,
            loads: &self.queue,
            nav: &self.nav,
            meter: &self.meter,
            now_ms: now,
            room,
            script_bytes: self.config.limits.script_bytes,
            store_secret: self.config.store_secret,
            user_agent: &self.config.user_agent,
            time_zone: &self.config.time_zone,
        };
        let t0 = Instant::now();
        let r = env.call(doc, f);
        self.js_ms += t0.elapsed().as_secs_f64() * 1000.0;
        self.after_host();
        Some(r)
    }

    /// After a host call: what the facade changed reaches the next resolve and render, and
    /// deferred releases are done.
    pub(super) fn after_host(&mut self) {
        if std::mem::take(&mut self.js.dom.mutated) {
            self.dirty = true;
        }
        // A recount during the call (`DomFacade::settle`) replaces the cut check's terms.
        let st = &mut self.js.dom;
        if st.laid != st.laid_at_call {
            let rest =
                (self.ledger.saturating_sub(self.js.charged)).saturating_sub(st.laid_at_call);
            self.js.charged = st.charge();
            self.ledger = rest + st.laid + self.js.charged;
            st.laid_at_call = st.laid;
            st.frees += 1;
        }
        #[cfg(test)]
        {
            let st = &self.js.dom;
            self.held_at_host = self.rules + self.images + st.laid + st.charge();
        }
        let refused = self.js.dom.refusals.get_mut().take();
        self.logs.extend(refused);
        self.touched.append(&mut self.js.dom.touched);
        let released = std::mem::take(&mut self.js.dom.released);
        if let Some(doc) = self.doc.as_mut() {
            for id in released {
                dom::release_now(doc, &mut self.js.dom, id);
            }
        }
    }

    /// Dispatch an event the core makes (`submit`, `change`, `load`) to the host. Returns
    /// whether it was prevented.
    pub(super) fn synth<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        kind: EventKind,
        target: NodeId,
        cancelable: bool,
    ) -> bool {
        let Some(doc) = self.doc.as_ref() else {
            return false;
        };
        let path = path_of(doc, target);
        let ev = synthetic(kind, target, cancelable);
        self.call_host(net, host, |h, cx| h.dispatch(cx, &ev, &path))
            .is_some_and(|o| o.default_prevented && cancelable)
    }

    /// `submit` at `form`, with `button` as its submitter. Returns whether it was prevented.
    pub(super) fn synth_submit<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        form: NodeId,
        button: Option<NodeId>,
    ) -> bool {
        let Some(doc) = self.doc.as_ref() else {
            return false;
        };
        let path = path_of(doc, form);
        let ev = DomEvent {
            submitter: button.map(dom::handle),
            ..synthetic(EventKind::Submit, form, true)
        };
        self.call_host(net, host, |h, cx| h.dispatch(cx, &ev, &path))
            .is_some_and(|o| o.default_prevented)
    }

    /// `change` for the checkboxes and radio buttons a click toggled.
    pub(super) fn toggled<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) {
        for (id, before) in std::mem::take(&mut self.js.toggles) {
            let now = self
                .doc
                .as_ref()
                .and_then(|d| d.get_node(id))
                .and_then(|n| {
                    let el = n.element_data()?;
                    let radio = el.attr(blitz_dom::local_name!("type")) == Some("radio");
                    Some((el.checkbox_input_checked()?, radio))
                });
            if let Some((checked, radio)) = now
                && checked != before
                && (checked || !radio)
            {
                self.synth(net, host, EventKind::Change, id, false);
            }
        }
    }

    /// A response for the page's scripts: a `src` script, or a request the host made.
    pub(super) fn script_response<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        id: ReqId,
        result: Result<Response, NetError>,
    ) {
        if let Some(slot) = self.js.script_reqs.remove(&id) {
            let src = self.js.scripts[slot].src.clone().unwrap_or_default();
            let module = self.js.scripts[slot].module;
            let source = match result {
                // Module code must be JavaScript when the server says what it is (a JSON or
                // HTML answer is not run), as for the host's fetches.
                Ok(r)
                    if module
                        && r.status < 400
                        && r.content_type.as_deref().is_some_and(|t| {
                            let t = t.to_ascii_lowercase();
                            !(t.contains("javascript") || t.contains("ecmascript"))
                        }) =>
                {
                    Err(format!(
                        "not JavaScript ({})",
                        r.content_type.unwrap_or_default()
                    ))
                }
                Ok(r) if r.status < 400 => {
                    // A module's imports resolve against where redirects led.
                    if self.js.scripts[slot].module && !r.url.is_empty() {
                        self.js.scripts[slot].src = Some(r.url.clone());
                    }
                    Ok(String::from_utf8_lossy(&r.body).into_owned())
                }
                Ok(r) => Err(format!("HTTP {}", r.status)),
                Err(e) => Err(e.to_string()),
            };
            let source = source.and_then(|s| self.take_source(s));
            if let Err(e) = &source {
                self.log(LogLevel::Error, &format!("script {src} failed: {e}"));
            }
            self.js.scripts[slot].source = Some(source.ok());
            return;
        }
        if !self.js.running() {
            return;
        }
        // Script code follows the `src` rule (any origin, as stored): only its own fetches.
        if let Some(i) = self.js.host_scripts.iter().position(|&s| s == id) {
            self.js.host_scripts.swap_remove(i);
            let max = self.config.limits.script_bytes;
            let result = match result {
                Ok(r) if r.body.len() > max => Err(NetError::TooLarge),
                r => r,
            };
            self.call_host(net, host, |h, cx| h.on_response(cx, id, result));
            return;
        }
        // Scripts see the network as it is: no stored copy for a failed request, and no
        // answer from another origin (redirects are followed in the core).
        let result = match result {
            Ok(r) if r.stale => Err(NetError::Failed("network failed".into())),
            Ok(r) if !dom::same_origin_str(&self.js.url, &r.url) => Err(NetError::Failed(format!(
                "redirected to another origin: {}",
                r.url
            ))),
            r => r,
        };
        self.call_host(net, host, |h, cx| h.on_response(cx, id, result));
    }

    /// An event of a stream the page's scripts opened; others (a closed WebSocket's last
    /// `Closed`, a stream of the previous page) are dropped.
    pub(super) fn stream_event<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        id: ReqId,
        event: StreamEvent,
    ) {
        if !self.js.running() || !self.js.streams.contains_key(&id) {
            return;
        }
        if matches!(event, StreamEvent::Closed(_)) {
            self.js.streams.remove(&id);
        }
        // A stream answers within its own origin: the wire layer checked every hop.
        self.call_host(net, host, |h, cx| h.on_stream(cx, id, event));
    }

    /// Count a script's source against `js_heap`.
    fn take_source(&mut self, s: String) -> Result<String, String> {
        if self.js.source_bytes + s.len() > self.config.limits.js_heap {
            return Err("the page's script sources are over js_heap".into());
        }
        self.js.source_bytes += s.len();
        Ok(s)
    }

    pub(super) fn log(&mut self, level: LogLevel, message: &str) {
        self.logs.push(LogLine::new(level, message));
    }

    /// The page's scripts after a resolve: collect them after the first cut, start them once
    /// they are in, then run the host's tasks and fire `load`. Resolves again if JS changed
    /// the page, so the frame shows it.
    pub(super) fn run_scripts<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) {
        if self.js.phase == dom::Phase::Collect {
            self.collect_scripts(net);
        }
        let mut started = false;
        if self.js.phase == dom::Phase::Fetching
            && self.js.scripts.iter().all(|s| s.source.is_some())
        {
            let slots = std::mem::take(&mut self.js.scripts);
            // A later cut may have dropped a script since they were collected: then none runs.
            let doc = self.doc.as_ref();
            let lost = slots
                .iter()
                .any(|s| doc.and_then(|d| d.get_node(s.node)).is_none());
            if lost {
                self.log(
                    LogLevel::Warn,
                    "a script was cut before it ran: scripts off",
                );
                self.js.phase = dom::Phase::Off;
                self.js.reserve = 0;
                return;
            }
            let scripts = dom::page_scripts(&slots);
            // From here the page and its scripts share the budget: the hold-back goes, and the
            // live JS bytes count instead (docs/js/j2-design.md, section 4).
            self.js.reserve = 0;
            self.js.phase = dom::Phase::Started;
            self.js.ran = true;
            started = true;
            self.call_host(net, host, |h, cx| h.start(cx, &scripts));
        }
        if self.js.running() {
            // What the tick's other JS entries (responses, the page scripts) took counts too.
            let left = (f64::from(self.config.limits.js_tick_ms) - self.js_ms).max(0.0) as u32;
            self.call_host(net, host, |h, cx| h.run_tasks(cx, left));
        }
        let quiet = self.pending.is_empty() && lock(&self.queue).is_empty();
        if self.js.phase == dom::Phase::Started && !started && quiet {
            self.js.phase = dom::Phase::Loaded;
            if let Some(root) = self.doc.as_ref().map(|d| d.root_node().id) {
                self.synth(net, host, EventKind::Load, root, false);
            }
        }
        if self.dirty {
            self.sample_held(net);
            self.resolve();
        }
        // A navigation the page asked for (`location.href = ...`, `form.submit()`), after the
        // entry that did: the newest of them (the queue holds one; `history.back()` empties
        // it and a later one replaces `back`).
        let queued = lock(&self.nav).take();
        if let Some((options, scripted)) = queued {
            // A script's navigation has the page as its initiator (private targets, SameSite).
            let page = scripted.then(|| self.js.url.clone());
            self.navigate(net, host, options, page.as_deref());
            return;
        }
        if std::mem::take(&mut self.js.back) {
            // `history.back()` is the page's doing: as for its other navigations, not into a
            // local file from a web page.
            if self
                .back_target()
                .is_some_and(|t| super::load::is_file_url(&t))
                && !super::load::is_file_url(&self.js.url)
            {
                self.log(
                    LogLevel::Warn,
                    "history.back() to a file: page from a non-file page refused",
                );
            } else {
                self.back(net, host);
            }
        }
    }

    /// Collect the kept tree's scripts and fetch the external ones through the subresource
    /// path (they count in `Limits::subresources`, each capped at `script_bytes`).
    fn collect_scripts(&mut self, net: &mut dyn Net) {
        let Some(doc) = self.doc.as_ref() else { return };
        let mut notes = Vec::new();
        let mut slots = dom::collect(doc, &self.js.url, &mut notes, self.script_modules);
        for n in notes {
            self.log(LogLevel::Warn, &n);
        }
        let limits = self.config.limits.clone();
        for (i, slot) in slots.iter_mut().enumerate() {
            let source = match (&slot.src, slot.source.take()) {
                (_, Some(Some(inline))) => Some(self.take_source(inline)),
                (_, Some(None)) => Some(Err("bad URL".to_owned())),
                (Some(src), None) if src.starts_with("data:") => Some(
                    decode_data_url(src)
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .ok_or_else(|| "bad data: URL".to_owned())
                        .and_then(|s| self.take_source(s)),
                ),
                (Some(src), None) if self.subresources < limits.subresources => {
                    self.subresources += 1;
                    let request = Request::get(src.clone(), limits.script_bytes);
                    let id = net.fetch(request.from_page(&self.js.url));
                    self.js.script_reqs.insert(id, i);
                    None
                }
                (_, None) => Some(Err("subresource limit reached".to_owned())),
            };
            if let Some(source) = source {
                if let Err(e) = &source {
                    let what = slot.src.as_deref().unwrap_or("inline");
                    self.logs.push(LogLine::new(
                        LogLevel::Error,
                        format!("script {what} failed: {e}"),
                    ));
                }
                slot.source = Some(source.ok());
            }
        }
        self.js.scripts = slots;
        self.js.phase = dom::Phase::Fetching;
    }

    /// Whether the page's scripts run (the host has started on it).
    pub fn scripts_running(&self) -> bool {
        self.js.running()
    }

    pub fn set_scripts(&mut self, on: bool, meter: Option<JsMeter>, modules: bool) {
        self.scripts_on = on;
        self.script_modules = on && modules && cfg!(feature = "js-modules");
        self.meter = meter.unwrap_or_default();
    }

    /// What the page's scripts hold of the budget: the first cut's hold-back until they
    /// start, their live bytes and their slack (`DomState::claim`) after.
    pub(super) fn js_held(&self) -> usize {
        let live = self.js_live();
        self.js.reserve
            + if self.js.ran {
                self.js.dom.claim(live)
            } else {
                0
            }
    }

    /// The live JS bytes once the page's scripts started (before, the cut holds `js_heap`
    /// back instead).
    fn js_live(&self) -> usize {
        if self.js.ran { self.meter.used() } else { 0 }
    }

    pub fn take_logs(&mut self) -> Vec<LogLine> {
        std::mem::take(&mut self.logs)
    }
}
