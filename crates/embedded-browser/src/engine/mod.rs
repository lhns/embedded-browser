//! The Blitz wrapper. Nothing from Blitz or Stylo leaves this module (ADR 0002); anyrender is
//! used here for the page and in `keyboard.rs` for the on-screen keyboard.
//!
//! - **Net:** Blitz's `NetProvider` only queues `(request, handler)`. `tick` forwards the
//!   queue to the public [`Net`], keeps the handlers by [`ReqId`], and ends every handler
//!   in `bytes` or `error`; a dropped handler would leave a render-blocking stylesheet
//!   pending forever.
//! - **Damage:** Stylo's restyle damage is readable between `resolve_stylist()` and
//!   `resolve()`, which clears it. Relayout side effects carry no damage, so every
//!   resolve also diffs each box's absolute bounds against the previous resolve.
//! - **Raster:** each band is painted by scrolling the viewport to the band and painting
//!   a band-sized scene (`paint_scene`'s offsets only add, see docs/m0/host-results.md).
//!   Blitz culls to the band. Bands are page-aligned and kept in the strip cache; scrolling
//!   copies rows from it.
//! - **Fixed:** `position: fixed` boxes cancel the viewport scroll, so a band scene would
//!   paint them at the same place in every band. Strips are painted with them moved out of
//!   the scene, and each render paints them again in screen space, on top of the blit
//!   (their layout offset is shifted so that the band canvas origin lands on the screen
//!   region).
//! - **Viewport:** `set_view_height` shortens the viewport while an overlay (the keyboard)
//!   covers the bottom of the screen; the page never writes rows below it.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig, FontContext, Node, NodeId, StyleThreading};
use blitz_html::HtmlDocument;
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Body, Bytes, NetHandler, NetProvider, Request as BlitzRequest};
use blitz_traits::shell::{ColorScheme, Viewport};
#[cfg(test)]
use embedded_graphics_core::prelude::Point;
use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};

use self::cut::PageCut;
use self::damage::Bounds;
use self::input::{Fling, Touch};
use crate::cost::{self, IMAGE_PIXEL, RULE_COST, count_rules};
use crate::dom::{self, EngineNet, JsPage};
use crate::events::NodeHandle;
use crate::net::{Method, Net, NetError, ReqId, Request, Response};
use crate::phase::{Phase, timed};
use crate::script::{JsMeter, LogLevel, LogLine, ScriptHost};
use crate::strips::Strips;
use crate::{Config, LoadStatus, Rect};

mod host;

mod input;

mod cut;

mod damage;

mod render;

pub(crate) use self::render::{BAYER, new_renderer, to_rgb565};
#[cfg(test)]
pub(crate) use self::render::{RASTERS, convert_row};

pub(crate) type Queue = Arc<Mutex<Vec<(BlitzRequest, Box<dyn NetHandler>)>>>;

/// Blitz's side of the net seam: queue only, never block.
struct QueueNet(Queue);

impl NetProvider for QueueNet {
    fn fetch(&self, _doc_id: usize, request: BlitzRequest, handler: Box<dyn NetHandler>) {
        lock(&self.0).push((request, handler));
    }
}

/// Blitz's side of link clicks and form submits: queue only; the engine navigates through
/// the [`Net`] once event dispatch is over.
struct QueueNav(Arc<Mutex<Vec<NavigationOptions>>>);

impl NavigationProvider for QueueNav {
    fn navigate_to(&self, options: NavigationOptions) {
        lock(&self.0).push(options);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

enum Pending {
    /// The main document. `push_from` is the page to put on the history stack when the
    /// new document commits.
    Document {
        push_from: Option<String>,
    },
    Resource(String, Box<dyn NetHandler>),
}

/// A rectangle in page coordinates (CSS px), half-open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PageRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl PageRect {
    fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
}

pub(crate) struct Engine {
    config: Config,
    doc: Option<BaseDocument>,
    /// The URL of the document being loaded, else of the current one.
    url: Option<String>,
    /// The URL of the installed document.
    current: Option<String>,
    history: Vec<String>,
    nav: Arc<Mutex<Vec<NavigationOptions>>>,
    touch: Option<Touch>,
    fling: Option<Fling>,
    strips: Strips,
    /// The scroll row the panel shows after the last render.
    shown_scroll: i64,
    /// Visible bands that tick rasterized while scrolling; the next render blits them.
    ready: Vec<u32>,
    /// A fixed box changed: redraw the fixed overlay.
    fixed_dirty: bool,
    /// Where the fixed boxes were painted by the last render.
    fixed_prev: Vec<Rect>,
    /// Direction of the last scroll, for choosing what to prefetch.
    scroll_dir: f64,
    /// The scroll offset at the last prefetch: a tick that finds it moved by the finger is a
    /// drag frame, which only blits (see [`Config::scroll_raster_budget_us`]).
    prefetch_scroll: f64,
    /// How long the last full band took to rasterize, in microseconds.
    band_us: u64,
    /// Scroll the focused field into view at the next tick, once layout is current.
    reveal: bool,
    #[cfg(any(test, feature = "test-clock"))]
    clock: Option<f64>,
    /// Cut checks that walked the tree (`count_cut_walks`).
    #[cfg(test)]
    cut_walks: usize,
    /// Targets of events since the last resolve. Those that are form controls are damaged
    /// because input can repaint a control (caret, checkmark) without restyling or
    /// resizing it.
    touched: Vec<NodeId>,
    queue: Queue,
    pending: HashMap<ReqId, Pending>,
    load_status: LoadStatus,
    /// The document is a stored copy served after a network error.
    stale: bool,
    /// Subresource requests issued for the current document.
    subresources: usize,
    /// Estimated heap of the current page (docs/m1/truncate.md): until the page is styled, the
    /// parse's cost and the bytes of the images held; then the styled page's layout cost.
    /// Plus the stylesheets and images delivered. Capped by `Limits::page_heap`.
    ledger: usize,
    /// Heap still held back for the page's linked stylesheets.
    css_reserve: usize,
    /// Of the ledger: CSS rules, inline and linked.
    rules: usize,
    /// Of the ledger: decoded images.
    images: usize,
    /// Images shown and images that got the placeholder, for measurement.
    image_counts: (usize, usize),
    /// For a parsed page: where to cut it once styled.
    cut: Option<PageCut>,
    /// Images that arrived before the cut, delivered after it.
    held: Vec<(String, Box<dyn NetHandler>, Response)>,
    /// Restyle/relayout needed.
    dirty: bool,
    /// The next render redraws the whole screen.
    full: bool,
    /// Damaged page rects since the last render.
    damage: Vec<PageRect>,
    bounds: Bounds,
    /// A script host runs (`ScriptHost::enabled`); without one, no script code runs.
    scripts_on: bool,
    /// The current document's scripts (docs/js/j2-design.md).
    js: JsPage,
    /// Lines for the board's log, drained by `Browser`.
    logs: Vec<LogLine>,
    /// Milliseconds spent in host calls in this tick, against `TICK_JS_MS`.
    js_ms: f64,
    /// The script engine's heap, from the host: its live bytes share the page budget.
    meter: JsMeter,
    /// The cut check wants the host to collect garbage before it cuts for live JS bytes; and
    /// it did already in this tick.
    gc_wanted: bool,
    gc_tried: bool,
    start: Instant,
    renderer: Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: Vec<u8>,
    px: Vec<u16>,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Self {
            config: config.clone(),
            doc: None,
            url: None,
            current: None,
            history: Vec::new(),
            nav: Arc::default(),
            touch: None,
            fling: None,
            strips: Strips::new(
                usize::from(config.width),
                usize::from(config.band_height.max(1)),
            ),
            shown_scroll: 0,
            ready: Vec::new(),
            fixed_dirty: false,
            fixed_prev: Vec::new(),
            scroll_dir: 1.0,
            prefetch_scroll: 0.0,
            band_us: u64::MAX,
            reveal: false,
            #[cfg(any(test, feature = "test-clock"))]
            clock: None,
            #[cfg(test)]
            cut_walks: 0,
            touched: Vec::new(),
            queue: Arc::default(),
            pending: HashMap::new(),
            load_status: LoadStatus::Idle,
            stale: false,
            subresources: 0,
            ledger: 0,
            css_reserve: 0,
            rules: 0,
            images: 0,
            image_counts: (0, 0),
            cut: None,
            held: Vec::new(),
            dirty: false,
            full: true,
            damage: Vec::new(),
            bounds: Bounds::default(),
            scripts_on: false,
            js: JsPage::default(),
            logs: Vec::new(),
            js_ms: 0.0,
            meter: JsMeter::default(),
            gc_wanted: false,
            gc_tried: false,
            start: Instant::now(),
            renderer: None,
            rgba: Vec::new(),
            px: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    pub fn is_idle(&self) -> bool {
        // A page held for its first cut is not laid out yet (`fit_page`).
        self.pending.is_empty()
            && self.cut.as_ref().is_none_or(|c| c.styled)
            && lock(&self.queue).is_empty()
            && !self.dirty
            && !self.reveal
            && self.fling.is_none()
            && self.js.script_reqs.is_empty()
            && !matches!(
                self.js.phase,
                dom::Phase::Collect | dom::Phase::Fetching | dom::Phase::Started
            )
    }

    pub fn invalidate(&mut self) {
        self.full = true;
    }

    pub fn load<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H, url: &str) {
        self.history.clear();
        let request = Request::get(url, self.config.limits.document_bytes);
        self.start_document(net, host, request, None);
    }

    pub fn load_status(&self) -> &LoadStatus {
        &self.load_status
    }

    pub fn is_stale(&self) -> bool {
        self.stale
    }

    pub fn can_go_back(&self) -> bool {
        !self.history.is_empty()
    }

    /// Reload the previous page (a GET of its URL, even if it was a POST result).
    pub fn back<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) -> bool {
        let Some(url) = self.history.pop() else {
            return false;
        };
        let mut request = Request::get(url, self.config.limits.document_bytes);
        request.allow_stale = true;
        self.start_document(net, host, request, None);
        true
    }

    /// Replace the document by the response to `request`. The old document is freed now; the
    /// panel keeps its last frame until the response is parsed.
    fn start_document<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        request: Request,
        push_from: Option<String>,
    ) {
        // Kept until the parse, the old page overlapped the new document's bytes (ESP32 then
        // Einstein's 1.8 MB of HTML: 11.63 MB against 10.53 fresh; docs/m1/truncate.md). The
        // renderer goes too: it keeps the scene and scratch of the largest page it painted
        // (about 2.7 MB after a long `<pre>`).
        self.doc = None;
        self.renderer = None;
        // Responses for the old document are no longer wanted. Dropping a handler
        // uncalled is fine here: its document goes away with it.
        for (id, _) in self.pending.drain() {
            net.cancel(id);
        }
        // The page's scripts go with it: their context first, then their requests.
        if self.js.ran {
            host.unload();
        }
        let js = std::mem::take(&mut self.js);
        for id in js.script_reqs.keys() {
            net.cancel(*id);
        }
        net.clear_host();
        for id in js.streams.keys() {
            net.close(*id, 1001);
        }
        lock(&self.queue).clear();
        self.held.clear();
        self.cut = None;
        let url = request.url.clone();
        self.url = Some(url.clone());
        self.load_status = LoadStatus::Loading;
        self.stale = false;
        if url.starts_with("data:") {
            match decode_data_url(&url) {
                Some(body) => {
                    self.load_status = self.document_status(body.len());
                    self.open_document(&url, &body);
                }
                None => {
                    let msg = "This data: URL could not be decoded.";
                    self.load_status = LoadStatus::Failed(msg.into());
                    self.open_placeholder(&url, msg);
                }
            }
            self.commit_history(push_from);
        } else {
            let id = net.fetch(request);
            self.pending.insert(id, Pending::Document { push_from });
        }
    }

    fn commit_history(&mut self, push_from: Option<String>) {
        if let Some(prev) = push_from {
            self.history.push(prev);
        }
    }

    /// Run the navigation a link click or form submit asked for.
    fn navigate<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        options: NavigationOptions,
    ) {
        let mut request = Request::get(options.url.to_string(), self.config.limits.document_bytes);
        if options.method == blitz_traits::net::Method::POST {
            request.method = Method::Post;
        }
        match options.document_resource {
            Body::Form(form) => {
                let mut body = url::form_urlencoded::Serializer::new(String::new());
                for entry in &form.0 {
                    body.append_pair(&entry.name, entry.value.as_ref());
                }
                request.body = body.finish().into_bytes();
                request.headers.push((
                    "Content-Type".into(),
                    "application/x-www-form-urlencoded".into(),
                ));
            }
            Body::Bytes(bytes) => request.body = bytes.to_vec(),
            Body::Empty => {}
        }
        let from = self.current.clone();
        self.start_document(net, host, request, from);
    }

    pub fn tick<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) -> bool {
        self.js_ms = 0.0;
        self.step_fling();
        let mut delivered = false;
        while let Some((id, result)) = net.poll() {
            match self.pending.remove(&id) {
                Some(Pending::Document { push_from }) => {
                    timed(Phase::Parse, || self.on_document(result));
                    #[cfg(feature = "alloc-tag")]
                    if let Some(f) = crate::strips::ON_PARSED.get() {
                        f();
                    }
                    self.commit_history(push_from);
                }
                Some(Pending::Resource(url, handler)) => {
                    self.deliver(&url, handler, result);
                    delivered = true;
                }
                None => self.script_response(net, host, id, result),
            }
        }
        while let Some((id, result)) = net.next_host() {
            self.script_response(net, host, id, result);
        }
        // Streams after the requests: an event is for a stream of the page that is current.
        while let Some((id, event)) = net.poll_stream() {
            self.stream_event(net, host, id, event);
        }
        delivered |= self.forward_requests(net);
        if delivered {
            // M0 never tested what damage an image or stylesheet load marks; redraw all.
            self.full = true;
            self.dirty = true;
        }
        self.gc_tried = false;
        if self.dirty {
            self.resolve();
        }
        if std::mem::take(&mut self.gc_wanted) {
            // The cut check found the live JS bytes in the page's way: collect, check again.
            let t0 = Instant::now();
            host.gc();
            self.js_ms += t0.elapsed().as_secs_f64() * 1000.0;
            self.gc_tried = true;
            self.resolve();
        }
        if self.scripts_on {
            self.run_scripts(net, host);
        }
        if std::mem::take(&mut self.reveal) {
            self.scroll_focus_into_view();
        }
        self.prefetch();
        self.has_damage()
    }

    fn has_damage(&self) -> bool {
        let Some(doc) = &self.doc else { return false };
        !doc.has_pending_critical_resources()
            && self.cut.as_ref().is_none_or(|c| c.styled)
            && (self.full
                || !self.damage.is_empty()
                || self.fixed_dirty
                || !self.ready.is_empty()
                || self.scroll_row(doc) != self.shown_scroll)
    }

    /// Hand Blitz's queued requests to the `Net`. Returns whether any completed inline
    /// (`data:` URLs, limit rejections).
    fn forward_requests(&mut self, net: &mut dyn Net) -> bool {
        let queued = std::mem::take(&mut *lock(&self.queue));
        let mut delivered = false;
        let limits = self.config.limits.clone();
        for (request, handler) in queued {
            let url = request.url.as_str();
            if url.starts_with("data:") {
                let result = decode_data_url(url)
                    .map(|body| Response::new(url, 200, body))
                    .ok_or_else(|| NetError::Failed("bad data: URL".into()));
                self.deliver(url, handler, result);
                delivered = true;
            } else if self.subresources >= limits.subresources {
                handler.error(url.to_owned(), "subresource limit reached".into());
                delivered = true;
            } else {
                self.subresources += 1;
                let max = limits.subresource_bytes.max(limits.image_bytes);
                let id = net.fetch(Request::get(url, max));
                self.pending
                    .insert(id, Pending::Resource(url.to_owned(), handler));
            }
        }
        delivered
    }

    /// Pass a subresource to Blitz, applying the size caps. Images over a cap become a
    /// grey placeholder; anything else over its cap is dropped.
    fn deliver(
        &mut self,
        url: &str,
        handler: Box<dyn NetHandler>,
        result: Result<Response, NetError>,
    ) {
        let limits = &self.config.limits;
        let response = match result {
            Ok(r) if r.status < 400 => r,
            Ok(r) => return handler.error(r.url, format!("HTTP {}", r.status)),
            Err(e) => return handler.error(url.to_owned(), e.to_string()),
        };
        let body = response.body;
        if is_image(&body) && self.cut.as_ref().is_some_and(|c| !c.styled) {
            // The cut decides how much is left for images: hold them until then. Their
            // encoded bytes are live meanwhile.
            if self.ledger + body.len() > limits.page_heap {
                self.image_counts.1 += 1;
                return handler.bytes(response.url, Bytes::from(placeholder_image()));
            }
            self.ledger += body.len();
            self.held
                .push((url.to_owned(), handler, Response { body, ..response }));
        } else if is_image(&body) {
            let px = image_pixels(&body);
            let cost = px.map_or(0, |px| IMAGE_PIXEL * px as usize);
            let too_big = body.len() > limits.image_bytes
                || px.is_none_or(|px| px > limits.image_pixels)
                || self.ledger + self.css_reserve + self.js_held() + cost > limits.page_heap;
            if too_big {
                self.image_counts.1 += 1;
            } else {
                self.ledger += cost;
                self.images += cost;
                self.image_counts.0 += 1;
            }
            let body = if too_big { placeholder_image() } else { body };
            handler.bytes(response.url, Bytes::from(body));
        } else {
            let cost = RULE_COST * count_rules(&body);
            if body.len() > limits.subresource_bytes
                || self.ledger + self.js_held() + cost > limits.page_heap
            {
                handler.error(response.url, "over the subresource size limit".into());
            } else {
                self.ledger += cost;
                self.rules += cost;
                self.css_reserve = self.css_reserve.saturating_sub(cost);
                handler.bytes(response.url, Bytes::from(body));
            }
        }
    }

    fn on_document(&mut self, result: Result<Response, NetError>) {
        let url = self.url.clone().unwrap_or_default();
        match result {
            Ok(r) => {
                self.url = Some(r.url.clone());
                self.stale = r.stale;
                self.load_status = if r.status >= 400 {
                    LoadStatus::Failed(format!("HTTP {}", r.status))
                } else {
                    self.document_status(r.body.len())
                };
                self.open_document(&r.url, &r.body);
            }
            Err(NetError::TooLarge) => {
                self.load_status = LoadStatus::Failed(NetError::TooLarge.to_string());
                self.open_placeholder(
                    &url,
                    &format!(
                        "The page is larger than the {} KB limit.",
                        self.config.limits.document_bytes >> 10
                    ),
                );
            }
            Err(e) => {
                self.load_status = LoadStatus::Failed(e.to_string());
                self.open_placeholder(&url, &format!("The page could not be loaded ({e})."));
            }
        }
    }

    /// The status of a document of `len` bytes that arrived without an error.
    fn document_status(&self, len: usize) -> LoadStatus {
        if len > self.config.limits.document_bytes {
            LoadStatus::Failed(NetError::TooLarge.to_string())
        } else {
            LoadStatus::Loaded
        }
    }

    fn open_document(&mut self, url: &str, body: &[u8]) {
        if body.len() > self.config.limits.document_bytes {
            let msg = format!(
                "The page is larger than the {} KB limit.",
                self.config.limits.document_bytes >> 10
            );
            return self.open_placeholder(url, &msg);
        }
        // A page too big for the heap is cut in two steps (docs/m1/truncate.md): the parse
        // stops when the parsed and styled tree would pass the budget, and the first resolve
        // cuts the styled tree where its layout would. `dom_nodes` is a backstop.
        let html = String::from_utf8_lossy(body);
        let (page_heap, dom_nodes) = (self.config.limits.page_heap, self.config.limits.dom_nodes);
        let (mut cost, mut reserve, mut rules) = (0, 0, 0);
        let (mut marks, mut nodes) = (Vec::new(), 0);
        let (doc, parsed) = self.parse_until(url, &html, |p| {
            marks.push((p.nodes as u32, p.input_bytes as u32));
            nodes = p.nodes;
            // Stop before a chunk like the last one would pass the budget, not after.
            let next = cost::style_cost(p);
            let step = next - cost;
            cost = next;
            rules = RULE_COST * p.style_rules;
            reserve = if p.stylesheet_links > 0 {
                cost::css_reserve(page_heap)
            } else {
                0
            };
            // The document's bytes are freed before the linked sheets arrive and the tree is
            // styled, so the larger of the two is held back. Past what the page could show,
            // parsing on only fills node slots the cut empties again.
            p.nodes >= dom_nodes
                || cost + step + reserve.max(html.len()) >= page_heap
                || cost::parse_ahead(p) >= page_heap
        });
        self.ledger = cost;
        self.rules = rules;
        self.images = 0;
        self.image_counts = (0, 0);
        self.css_reserve = reserve;
        // Scripts may run here (docs/js/j2-design.md, section 0). A parse that stopped before
        // a `<script` runs none: the rest of the bytes are scanned while they are in memory.
        if self.scripts_on && self.config.scripts.allows(url) {
            let dropped = parsed.is_some_and(|p| dom::has_script_tag(&html.as_bytes()[p..]));
            self.js.url = url.to_owned();
            self.js.dom.slab_top = dom::slab_top(&doc);
            self.js.phase = if dropped {
                self.log(
                    LogLevel::Warn,
                    "page cut short before a script: scripts off",
                );
                dom::Phase::Off
            } else {
                dom::Phase::Pending
            };
        }
        self.install(url, doc);
        self.cut = Some(PageCut {
            marks,
            parsed,
            total: html.len(),
            nodes,
            styled: false,
            since: None,
            shown: None,
        });
    }

    fn open_placeholder(&mut self, url: &str, message: &str) {
        let html = format!(
            "<!doctype html><html><body style=\"font-family:sans-serif;margin:32px;color:#333\">\
             <h2>Page not shown</h2><p>{}</p><p style=\"color:#777\">{}</p></body></html>",
            escape(message),
            escape(url)
        );
        let (doc, _) = self.parse_until(url, &html, |_| false);
        self.ledger = 0;
        self.css_reserve = 0;
        self.rules = 0;
        self.images = 0;
        self.image_counts = (0, 0);
        self.install(url, doc);
    }

    /// Parse until `stop` says so. Returns the input bytes parsed if it stopped early.
    fn parse_until(
        &mut self,
        url: &str,
        html: &str,
        mut stop: impl FnMut(&blitz_html::ParseProgress) -> bool,
    ) -> (BaseDocument, Option<usize>) {
        // Requests queued by an earlier document are stale.
        lock(&self.queue).clear();
        let config = DocumentConfig {
            viewport: Some(Viewport::new(
                self.config.width.into(),
                self.config.height.into(),
                1.0,
                ColorScheme::Light,
            )),
            base_url: Some(url.to_owned()),
            net_provider: Some(Arc::new(QueueNet(self.queue.clone()))),
            navigation_provider: Some(Arc::new(QueueNav(self.nav.clone()))),
            font_ctx: Some(font_ctx()),
            style_threading: StyleThreading::Sequential,
            ua_stylesheets: ua_sheets(self.config.paint_quality),
            ..Default::default()
        };
        let mut parsed = 0;
        let (doc, cut) = HtmlDocument::from_html_until(html, config, |p| {
            parsed = p.input_bytes;
            stop(p)
        });
        (doc.into_inner(), cut.then_some(parsed))
    }

    fn install(&mut self, url: &str, doc: BaseDocument) {
        self.doc = Some(doc);
        self.current = Some(url.to_owned());
        self.touch = None;
        self.fling = None;
        self.touched.clear();
        self.strips.clear();
        self.shown_scroll = 0;
        self.ready.clear();
        self.fixed_dirty = false;
        self.fixed_prev.clear();
        lock(&self.nav).clear();
        self.subresources = 0;
        self.dirty = true;
        self.full = true;
        self.damage.clear();
        self.bounds = Bounds::default();
    }

    pub(crate) fn now_ms(&self) -> f64 {
        #[cfg(any(test, feature = "test-clock"))]
        if let Some(t) = self.clock {
            return t;
        }
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn node(&self, h: NodeHandle) -> Option<&Node> {
        self.doc.as_ref()?.get_node(NodeId::from_u64(h.raw()))
    }

    pub fn element_by_id(&self, id: &str) -> Option<NodeHandle> {
        let doc = self.doc.as_ref()?;
        doc.get_element_by_id(id)
            .map(|n| NodeHandle::from_raw(n.as_u64()))
    }

    pub fn tag(&self, h: NodeHandle) -> Option<String> {
        Some(self.node(h)?.element_data()?.name.local.to_string())
    }

    pub fn attr(&self, h: NodeHandle, name: &str) -> Option<String> {
        let el = self.node(h)?.element_data()?;
        el.attr(blitz_dom::LocalName::from(name)).map(str::to_owned)
    }

    /// A text input's current text, else the `value` attribute.
    pub fn value(&self, h: NodeHandle) -> Option<String> {
        let el = self.node(h)?.element_data()?;
        match el.text_input_data() {
            Some(t) => Some(t.editor.text().to_string()),
            None => el
                .attr(blitz_dom::LocalName::from("value"))
                .map(str::to_owned),
        }
    }

    pub fn checked(&self, h: NodeHandle) -> Option<bool> {
        self.node(h)?.element_data()?.checkbox_input_checked()
    }

    #[cfg(any(test, feature = "test-clock"))]
    pub fn set_clock(&mut self, ms: f64) {
        self.clock = Some(ms);
    }

    #[cfg(test)]
    pub fn doc_mut(&mut self) -> &mut BaseDocument {
        self.dirty = true;
        self.doc.as_mut().expect("document loaded")
    }

    /// The document, for the speed suite's and the tests' tap points.
    #[cfg(any(test, feature = "bench"))]
    pub fn doc(&self) -> Option<&BaseDocument> {
        self.doc.as_ref()
    }

    pub fn page_counts(&self) -> Option<crate::cost::PageCounts> {
        self.doc.as_ref().map(crate::cost::page_counts)
    }

    #[cfg(test)]
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    #[cfg(test)]
    pub fn ledger(&self) -> usize {
        self.ledger
    }

    #[cfg(test)]
    pub fn has_document(&self) -> bool {
        self.doc.is_some()
    }

    #[cfg(test)]
    pub fn script_charge(&self) -> usize {
        self.js.dom.charge()
    }

    #[cfg(test)]
    pub fn script_room_for_test(&self) -> usize {
        self.script_room()
    }

    /// Images shown and images that got the placeholder on this page.
    pub fn image_counts(&self) -> (usize, usize) {
        self.image_counts
    }

    #[cfg(test)]
    pub fn image_bytes(&self) -> usize {
        self.images
    }

    #[cfg(test)]
    pub fn js_reserve(&self) -> usize {
        self.js.reserve
    }

    #[cfg(test)]
    pub fn slab_extra(&self) -> usize {
        self.js.dom.slab_extra
    }

    /// Node slots the cut counts as emptied.
    #[cfg(test)]
    pub fn emptied_slots(&self) -> usize {
        let (Some(doc), Some(cut)) = (self.doc.as_ref(), self.cut.as_ref()) else {
            return 0;
        };
        (cut.nodes + self.js.dom.slab_extra).saturating_sub(doc.tree().len())
    }

    /// Whether the cut check walked the tree since the last call; `reset` starts counting.
    #[cfg(test)]
    pub fn count_cut_walks(&mut self, reset: bool) -> bool {
        let walked = self.cut_walks > 0;
        if reset {
            self.cut_walks = 0;
        }
        walked
    }

    /// The centre of a node's box on the screen.
    #[cfg(test)]
    pub fn center(&self, h: NodeHandle) -> Point {
        let doc = self.doc.as_ref().expect("document");
        let node = doc.get_node(NodeId::from_u64(h.raw())).expect("node");
        let p = node.absolute_position(0.0, 0.0);
        let s = node.final_layout().size;
        let y = f64::from(p.y + s.height / 2.0) - doc.viewport_scroll().y;
        Point::new((p.x + s.width / 2.0) as i32, y as i32)
    }
}

/// The user-agent sheets: Blitz's, plus for [`PaintQuality::Simplified`] one that drops the
/// effects that cost most to paint (shadows) or repaint (transitions and animations).
fn ua_sheets(quality: crate::PaintQuality) -> Vec<blitz_dom::UserAgentStylesheet> {
    let mut sheets = vec![blitz_dom::UserAgentStylesheet::default_sheet()];
    if quality == crate::PaintQuality::Simplified {
        sheets.push(blitz_dom::UserAgentStylesheet::parse(
            "*, *::before, *::after { box-shadow: none !important; text-shadow: none !important; \
             transition: none !important; animation: none !important; }",
        ));
    }
    sheets
}

pub(crate) fn font_ctx() -> FontContext {
    let mut ctx = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        }),
    };
    let mut families = Vec::new();
    for bytes in embedded_browser_assets::FONTS {
        let registered = ctx
            .collection
            .register_fonts(Blob::new(Arc::new(*bytes) as _), None);
        families.extend(registered.iter().map(|(id, _)| *id));
    }
    families.dedup();
    for generic in [
        GenericFamily::SansSerif,
        GenericFamily::Serif,
        GenericFamily::Monospace,
        GenericFamily::SystemUi,
    ] {
        ctx.collection
            .append_generic_families(generic, families.iter().copied());
    }
    ctx
}

fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    data_url::DataUrl::process(url)
        .ok()?
        .decode_to_vec()
        .ok()
        .map(|(body, _)| body)
}

fn is_image(bytes: &[u8]) -> bool {
    const MAGIC: [&[u8]; 4] = [b"\x89PNG", b"\xff\xd8\xff", b"GIF8", b"RIFF"];
    MAGIC.iter().any(|m| bytes.starts_with(m))
}

/// Width times height from the image header, without decoding.
fn image_pixels(bytes: &[u8]) -> Option<u64> {
    let (w, h) = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    Some(u64::from(w) * u64::from(h))
}

/// A 1x1 light grey PNG that stands in for an image over the caps.
fn placeholder_image() -> Vec<u8> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&[0xd0, 0xd0, 0xd0], 1, 1, image::ExtendedColorType::Rgb8)
        .expect("encode placeholder");
    out
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
