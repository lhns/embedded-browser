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

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{
    BaseDocument, DocumentConfig, EventDriver, EventHandler, FontContext, Node, NodeId,
    StyleThreading,
};
use blitz_html::HtmlDocument;
use blitz_traits::events::{
    BlitzImeEvent, BlitzKeyEvent, BlitzPointerEvent, BlitzPointerId, DomEvent as BlitzDomEvent,
    DomEventData, EventState, KeyState, MouseEventButton, MouseEventButtons, PointerCoords,
    PointerDetails, UiEvent,
};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Body, Bytes, NetHandler, NetProvider, Request as BlitzRequest};
use blitz_traits::shell::{ColorScheme, Viewport};
use embedded_graphics_core::prelude::Point;
use keyboard_types::{Code, Key as KbKey, Location, Modifiers, NamedKey};
use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};

use crate::cost::{self, IMAGE_PIXEL, RULE_COST, count_rules};
use crate::dom::{self, DomFacade, EngineNet, HostIo, JsPage};
use crate::events::{DomEvent, EventKind, EventSink, Key, NodeHandle, TouchEvent};
use crate::net::{Method, Net, NetError, ReqId, Request, Response, StreamEvent};
use crate::phase::{Phase, timed};
use crate::script::{HostCx, JsMeter, LogLevel, LogLine, ScriptHost};
use crate::strips::Strips;
use crate::{Config, DamageRects, LoadStatus, Rect};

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

/// Each box's visual rect from the last resolve, indexed by the node's slot, and for the
/// boxes that paint outside their border box (shadows, outline) what they paint there.
#[derive(Default)]
struct Bounds(Vec<Option<(NodeId, PageRect)>>, HashMap<NodeId, u64>);

impl Bounds {
    fn slot(id: NodeId) -> usize {
        id.as_u64() as u32 as usize
    }

    fn get(&self, id: NodeId) -> Option<PageRect> {
        match self.0.get(Self::slot(id)) {
            Some(Some((i, r))) if *i == id => Some(*r),
            _ => None,
        }
    }

    /// What `id` paints outside its border box, as a hash; `None` for nothing.
    fn ink(&self, id: NodeId) -> Option<u64> {
        self.1.get(&id).copied()
    }

    fn insert(&mut self, id: NodeId, r: PageRect) {
        let s = Self::slot(id);
        if self.0.len() <= s {
            self.0.resize(s + 1, None);
        }
        self.0[s] = Some((id, r));
    }

    /// Rects of boxes that appeared, disappeared, moved or resized, with their node.
    fn diff(&self, new: &Bounds, out: &mut Vec<(NodeId, PageRect)>) {
        let n = self.0.len().max(new.0.len());
        for s in 0..n {
            let a = self.0.get(s).copied().flatten();
            let b = new.0.get(s).copied().flatten();
            match (a, b) {
                (Some((ia, ra)), Some((ib, rb))) if ia == ib => {
                    if ra != rb {
                        out.extend([(ia, ra), (ib, rb)]);
                    }
                }
                _ => out.extend(a.into_iter().chain(b)),
            }
        }
    }
}

/// A finger that is down: a tap until it moves more than `Config::tap_slop`, then a drag
/// that scrolls the page.
struct Touch {
    start: Point,
    last: Point,
    dragged: bool,
    /// Down while a fling was running: it stopped the fling, so it is not a tap.
    swallowed: bool,
    /// Recent `(ms, y)` positions, for the fling velocity.
    samples: Vec<(f64, i32)>,
}

/// Scrolling that goes on after the finger lifted.
struct Fling {
    /// Pixels per millisecond, positive scrolls down.
    velocity: f64,
    last_ms: f64,
}

/// Fling velocity decays by e every this many milliseconds.
const FLING_DECAY_MS: f64 = 325.0;
/// A fling slower than this (px/ms) stops.
const FLING_MIN: f64 = 0.02;
/// A drag whose last sample is older than this (ms) does not fling.
const FLING_WINDOW_MS: f64 = 100.0;

/// How long the first cut waits for the subresources still in flight once the page is styled
/// (ms after the first attempt, once the head's stylesheets are in). Until they are in, the cut must hold room for them: an image
/// still loading cost a test page a quarter of its text (docs/m1/truncate.md). Meanwhile nothing
/// is laid out or drawn, and the panel keeps its last frame.
const CUT_WAIT_MS: f64 = 2000.0;

/// What cutting a styled page needs from its parse (docs/m1/truncate.md).
struct PageCut {
    /// Nodes created and input bytes parsed, after each parse chunk.
    marks: Vec<(u32, u32)>,
    /// Input bytes parsed, if the parse stopped early.
    parsed: Option<usize>,
    /// Input bytes of the document.
    total: usize,
    /// Nodes the parse created: the node slab keeps their slots after a cut.
    nodes: usize,
    /// Whether the page was styled and cut once; until then images are held.
    styled: bool,
    /// When the first cut was first tried (`now_ms`).
    since: Option<f64>,
    /// Input bytes shown, once cut.
    shown: Option<usize>,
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

    /// Restyle and relayout, collecting damage unless a full redraw is due anyway.
    fn resolve(&mut self) {
        // Animation time, in seconds: the test clock when one is set.
        let now = self.now_ms() / 1000.0;
        let Some(doc) = self.doc.as_mut() else {
            self.dirty = false;
            return;
        };
        // `resolve()` would ingest loaded resources itself, after the point where damage
        // is read; ingest them first so their restyle is seen.
        doc.handle_messages();
        if doc.has_pending_critical_resources() {
            return;
        }
        if doc.root_node().first_element_child().is_some() {
            timed(Phase::Style, || doc.resolve_stylist(now));
        }
        // Styles can show what was hidden (a late stylesheet, `:hover`, `<details>`), so the
        // styled page is checked against the budget before every layout. Until the first cut,
        // nothing is laid out (`dirty` stays set, so the next tick tries again).
        if !timed(Phase::Cut, || self.fit_page()) {
            return;
        }
        let Some(doc) = self.doc.as_mut() else { return };
        let track = !self.full;
        let touched = std::mem::take(&mut self.touched);
        let fixed = fixed_boxes(doc);
        let mut restyled = Vec::new();
        if track {
            // Styles are resolved above. Only controls repaint without a restyle or resize
            // (caret, checkmark); a tap on the page itself must not damage the whole body.
            let mut candidates: Vec<NodeId> = touched
                .iter()
                .copied()
                .filter(|&id| is_control(doc, box_owner(doc, id)))
                .collect();
            candidates.extend(
                doc.tree()
                    .iter()
                    .filter(|(_, n)| n.damage().is_some_and(|d| !d.is_empty()))
                    .map(|(id, _)| id),
            );
            for id in candidates {
                if in_fixed(doc, &fixed, id) {
                    self.fixed_dirty = true;
                } else {
                    restyled.push(box_owner(doc, id));
                }
            }
        }
        let old: Vec<_> = restyled
            .iter()
            .map(|&id| (self.bounds.get(id), self.bounds.ink(id)))
            .collect();
        timed(Phase::Layout, || doc.resolve(now));
        let bounds = collect_bounds(doc);
        if track {
            for (&id, (was, ink)) in restyled.iter().zip(old) {
                let now = bounds.get(id);
                // A box with a shadow or outline that kept its place and what it paints
                // outside its border box (a background change, a transition frame) repaints
                // its border box only. Other boxes keep their visual rect, which is barely
                // larger, so their damage stays as it was.
                if was.is_some() && was == now && ink.is_some() && ink == bounds.ink(id) {
                    if let Some(node) = doc.get_node(id) {
                        self.damage.push(border_rect(node));
                    }
                } else {
                    self.damage.extend(was.into_iter().chain(now));
                }
            }
            let mut moved = Vec::new();
            self.bounds.diff(&bounds, &mut moved);
            for (id, r) in moved {
                if in_fixed(doc, &fixed, id) {
                    self.fixed_dirty = true;
                } else {
                    self.damage.push(r);
                }
            }
            self.damage.retain(|r| !r.is_empty());
        }
        self.bounds = bounds;
        self.dirty = doc.is_animating();
    }

    /// Cut the styled page where its layout would pass the budget, and update the ledger. The
    /// first time, also deliver the images held until then. Returns false while the first cut
    /// waits for subresources (`CUT_WAIT_MS`).
    fn fit_page(&mut self) -> bool {
        let now = self.now_ms();
        let (Some(doc), Some(cut)) = (self.doc.as_mut(), self.cut.as_mut()) else {
            return true;
        };
        let first = !cut.styled;
        // What is shown changes only with layout-relevant damage (a display, text or tree change,
        // a late stylesheet) or a delivery (which sets `full`): skip the walk otherwise.
        if !first && !self.full && !cost::layout_may_change(doc) {
            return true;
        }
        #[cfg(test)]
        {
            self.cut_walks += 1;
        }
        // The first cut holds room back for what is still to come, so text wins: the image
        // reserve, and what is left of the stylesheet reserve. With every subresource in, only
        // the held images need room, up to the image reserve.
        let idle = self.pending.is_empty() && lock(&self.queue).is_empty();
        if idle {
            self.css_reserve = 0;
        }
        let reserve = if !first {
            self.css_reserve
        } else if idle {
            let held: usize = (self.held.iter())
                .filter_map(|(_, _, r)| image_pixels(&r.body))
                .map(|px| IMAGE_PIXEL * px as usize)
                .sum();
            held.min(cost::image_reserve(self.config.limits.page_heap))
        } else {
            self.css_reserve + cost::image_reserve(self.config.limits.page_heap)
        };
        // Scripts (docs/js/j2-design.md, sections 2-4): what they made and wrote is charged,
        // and a page whose scripts may run is cut with `js_heap` held back.
        let charge = if self.js.phase == dom::Phase::Off && self.js.dom.roots.is_empty() {
            0
        } else {
            self.js.dom.recount(doc);
            self.js.dom.charge()
        };
        let js_live = if self.js.ran { self.meter.used() } else { 0 };
        let fixed = self.rules + self.images + reserve + self.js.reserve + js_live + charge;
        let budget = self.config.limits.page_heap.saturating_sub(fixed);
        // Room for the note a cut appends, so that the next check does not cut the note itself.
        let room = budget.saturating_sub(cost::NOTE);
        // Node slots: the parse's, plus those scripts' nodes took beyond it.
        let slots = cut.nodes + self.js.dom.slab_extra;
        let cost = cost::layout_cost(doc) + cost::slab_cost(slots, doc);
        let js_try = first && self.js.phase == dom::Phase::Pending && dom::scan(doc, None).kept;
        let js_room = room.saturating_sub(self.config.limits.js_heap);
        // A page that loses content to the cut waits for its subresources, up to a point: past
        // it, a request that hangs costs content, not memory.
        let since = *cut.since.get_or_insert(now);
        let wait_room = if js_try { js_room } else { room };
        if first && !idle && now - since < CUT_WAIT_MS && (cut.parsed.is_some() || cost > wait_room)
        {
            return false;
        }
        #[cfg(feature = "alloc-tag")]
        if first && let Some(f) = crate::strips::ON_STYLED.get() {
            f();
        }
        let parse_stopped = first.then_some(cut.parsed).flatten();
        // A page that fits but whose parse stopped ends on the block the parse stopped in.
        let ends = |at: Option<cost::Cut>| {
            at.or_else(|| parse_stopped.and_then(|_| cost::last_block(doc)))
        };
        let mut at = None;
        let mut js_on = false;
        if js_try {
            // Cut with the reservation; the scripts run only if that keeps all of them. Else
            // the page is cut as if it had none (the tree is not trimmed yet).
            let with = ends(cost::find_cut(doc, js_room, slots));
            let scan = dom::scan(doc, with.as_ref().map(|c| c.node));
            js_on = scan.kept && !scan.dropped;
            if js_on {
                at = with;
            } else if scan.dropped {
                self.logs.push(LogLine::new(
                    LogLevel::Warn,
                    "page cut short before a script: scripts off",
                ));
            }
        }
        if first && self.js.phase == dom::Phase::Pending {
            self.js.phase = if js_on {
                self.js.reserve = self.config.limits.js_heap;
                dom::Phase::Collect
            } else {
                dom::Phase::Off
            };
        }
        // Live JS bytes would cost the page content: let the host collect first (`tick` does,
        // then resolves again), once per tick.
        if !first && cost > budget && js_live > 0 && !self.gc_tried {
            self.gc_wanted = true;
            return false;
        }
        if !js_on {
            at = ends(
                (first || cost > budget)
                    .then(|| cost::find_cut(doc, room, slots))
                    .flatten(),
            );
        }
        // The note: with the input bytes shown, unless scripts ran (their nodes take slots in
        // any order, so a slot no longer maps to the bytes parsed before it).
        let mut note = parse_stopped.map(Some);
        if let Some(at) = &at {
            let figure = (!self.js.ran).then(|| {
                // Input bytes before the chunk that created the node: slab slots follow
                // creation, counted from the document node's.
                let created = Bounds::slot(at.node) - Bounds::slot(doc.root_node().id);
                let i = cut
                    .marks
                    .partition_point(|&(nodes, _)| (nodes as usize) < created);
                let before = i.checked_sub(1).map_or(0, |i| cut.marks[i].1 as usize);
                // A later cut only drops more; a node created after the parse (in a reused
                // slot) must not make it claim more.
                let at_bytes = before + at.keep_text.unwrap_or(0);
                cut.shown.map_or(at_bytes, |s| s.min(at_bytes))
            });
            note = Some(figure);
            cost::trim(doc, at);
            self.full = true;
        }
        self.ledger = self.rules + self.images + charge;
        self.js.charged = charge;
        if let Some(figure) = note {
            if figure.is_some() {
                cut.shown = figure;
            }
            cut_short_note(doc, figure, cut.total);
            self.ledger += cost::layout_cost(doc) + cost::slab_cost(slots, doc);
        } else {
            self.ledger += cost;
        }
        if first {
            cut.styled = true;
            for (url, handler, response) in std::mem::take(&mut self.held) {
                self.deliver(&url, handler, Ok(response));
            }
        }
        true
    }

    // ---- input ----

    /// Feed one touch event. A touch that stays within `Config::tap_slop` of where it went
    /// down is a tap: Blitz sees pointer down and up and the click follows. Once it
    /// leaves the slop it is a drag: Blitz gets a pointer cancel (ending :active and the
    /// click), and the engine owns the finger from then on (Blitz would pan on its own).
    pub fn touch<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        event: TouchEvent,
    ) {
        let Some(doc) = self.doc.as_ref() else { return };
        let (TouchEvent::Down(at) | TouchEvent::Move(at) | TouchEvent::Up(at)) = event;
        // A fixed box does not scroll, but Blitz hit-tests it at its scrolled position:
        // a touch on one is a touch on the unscrolled page.
        let over_fixed = fixed_rects(
            doc,
            &fixed_boxes(doc),
            self.config.width,
            self.config.height,
        )
        .iter()
        .any(|r| {
            (r.x..r.x.saturating_add(r.width)).contains(&(at.x as u16))
                && (r.y..r.y.saturating_add(r.height)).contains(&(at.y as u16))
        });
        let scroll = if over_fixed && at.x >= 0 && at.y >= 0 {
            blitz_dom::Point { x: 0.0, y: 0.0 }
        } else {
            doc.viewport_scroll()
        };
        let now = self.now_ms();
        match event {
            TouchEvent::Down(p) => {
                let swallowed = self.fling.take().is_some();
                self.touch = Some(Touch {
                    start: p,
                    last: p,
                    dragged: false,
                    swallowed,
                    samples: vec![(now, p.y)],
                });
                if !swallowed {
                    let ev = UiEvent::PointerDown(pointer(p, scroll, true));
                    self.send(net, sink, host, ev, None);
                }
            }
            TouchEvent::Move(p) => {
                let slop = i32::from(self.config.tap_slop);
                let Some(t) = self.touch.as_mut() else { return };
                let mut cancel = false;
                if !t.dragged {
                    let (dx, dy) = (p.x - t.start.x, p.y - t.start.y);
                    if dx * dx + dy * dy <= slop * slop {
                        return;
                    }
                    t.dragged = true;
                    cancel = !t.swallowed;
                }
                let dy = t.last.y - p.y;
                t.last = p;
                t.samples.push((now, p.y));
                if t.samples.len() > 8 {
                    t.samples.remove(0);
                }
                if cancel {
                    let ev = UiEvent::PointerCancel(pointer(p, scroll, false));
                    self.send(net, sink, host, ev, None);
                }
                self.scroll_by(f64::from(dy));
            }
            TouchEvent::Up(p) => {
                let Some(t) = self.touch.take() else { return };
                if t.dragged {
                    self.start_fling(&t.samples, now);
                } else if !t.swallowed {
                    let ev = UiEvent::PointerUp(pointer(p, scroll, false));
                    self.send(net, sink, host, ev, None);
                }
            }
        }
    }

    /// Whether a finger is dragging the page or a fling is running.
    fn scrolling(&self) -> bool {
        self.fling.is_some() || self.touch.as_ref().is_some_and(|t| t.dragged)
    }

    pub(crate) fn now_ms(&self) -> f64 {
        #[cfg(any(test, feature = "test-clock"))]
        if let Some(t) = self.clock {
            return t;
        }
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn start_fling(&mut self, samples: &[(f64, i32)], now: f64) {
        let Some(&(t1, y1)) = samples.last() else {
            return;
        };
        // A finger that rested before lifting does not fling.
        if now - t1 > FLING_WINDOW_MS {
            return;
        }
        let Some(&(t0, y0)) = samples.iter().find(|s| t1 - s.0 <= FLING_WINDOW_MS) else {
            return;
        };
        if t1 <= t0 {
            return;
        }
        let velocity = (f64::from(y0 - y1) / (t1 - t0)).clamp(-5.0, 5.0);
        if velocity.abs() >= 0.05 {
            self.fling = Some(Fling {
                velocity,
                last_ms: now,
            });
        }
    }

    fn step_fling(&mut self) {
        let now = self.now_ms();
        let Some(f) = self.fling.as_mut() else { return };
        let dt = (now - f.last_ms).clamp(0.0, 100.0);
        f.last_ms = now;
        let step = f.velocity * dt;
        f.velocity *= (-dt / FLING_DECAY_MS).exp();
        let slow = f.velocity.abs() < FLING_MIN;
        let moved = self.scroll_by(step);
        if slow || !moved && step != 0.0 {
            self.fling = None;
        }
    }

    /// The largest scroll offset: content height less the screen, never negative.
    fn max_scroll(&self, doc: &BaseDocument) -> f64 {
        f64::from((content_height(doc) - f32::from(self.config.height)).max(0.0))
    }

    /// The row of the page at the top of the screen.
    fn scroll_row(&self, doc: &BaseDocument) -> i64 {
        scroll_row_of(&self.config, doc)
    }

    /// Scroll the page by `dy` pixels (positive moves the content up), within the page.
    /// Returns whether the position changed.
    pub fn scroll_by(&mut self, dy: f64) -> bool {
        let Some(doc) = self.doc.as_ref() else {
            return false;
        };
        let max = self.max_scroll(doc);
        let scroll = doc.viewport_scroll();
        let y = (scroll.y + dy).clamp(0.0, max);
        if y == scroll.y {
            return false;
        }
        if dy != 0.0 {
            self.scroll_dir = dy.signum();
        }
        if let Some(doc) = self.doc.as_mut() {
            doc.set_viewport_scroll(blitz_dom::Point { x: scroll.x, y });
        }
        true
    }

    /// Change the height of the page's viewport: the screen less whatever overlay the
    /// caller draws at the bottom. Scrolling, the strip window and the fixed boxes follow
    /// it; rows a taller viewport exposes are damaged so the next render paints them.
    pub fn set_view_height(&mut self, height: u16) {
        let old = self.config.height;
        if height == old {
            return;
        }
        self.config.height = height;
        let Some(doc) = self.doc.as_mut() else { return };
        doc.set_viewport(Viewport::new(
            self.config.width.into(),
            height.into(),
            1.0,
            ColorScheme::Light,
        ));
        self.dirty = true;
        // The scroll limit moved with the height.
        self.scroll_by(0.0);
        if height > old
            && let Some(doc) = self.doc.as_ref()
        {
            let top = self.scroll_row(doc) as f32;
            self.damage.push(PageRect {
                x0: 0.0,
                y0: top + f32::from(old),
                x1: f32::from(self.config.width),
                y1: top + f32::from(height),
            });
        }
    }

    /// The focused text field, if any, and whether it takes digits only (`number`, `tel`).
    pub fn focused_input(&self) -> Option<(NodeHandle, bool)> {
        let doc = self.doc.as_ref()?;
        let id = doc.get_focussed_node_id()?;
        let el = doc.get_node(id)?.element_data()?;
        el.text_input_data()?;
        let numeric = matches!(
            el.attr(blitz_dom::local_name!("type")),
            Some("number" | "tel")
        );
        Some((NodeHandle::from_raw(id.as_u64()), numeric))
    }

    /// Take focus off the focused element.
    pub fn blur(&mut self) {
        if let Some(doc) = self.doc.as_mut() {
            self.touched.extend(doc.get_focussed_node_id());
            doc.clear_focus();
            self.dirty = true;
        }
    }

    /// Scroll the focused field into the viewport at the next tick.
    pub fn reveal_focus(&mut self) {
        self.reveal = true;
    }

    fn scroll_focus_into_view(&mut self) {
        const MARGIN: f64 = 12.0;
        let Some(doc) = self.doc.as_ref() else { return };
        let Some(node) = doc.get_focussed_node_id().and_then(|id| doc.get_node(id)) else {
            return;
        };
        let top = f64::from(node.absolute_position(0.0, 0.0).y);
        let bottom = top + f64::from(node.final_layout().size.height);
        let (scroll, view) = (doc.viewport_scroll().y, f64::from(self.config.height));
        if top - MARGIN < scroll || bottom - top + 2.0 * MARGIN > view {
            self.scroll_by(top - MARGIN - scroll);
        } else if bottom + MARGIN > scroll + view {
            self.scroll_by(bottom + MARGIN - scroll - view);
        }
    }

    pub fn scroll_y(&self) -> u32 {
        self.doc
            .as_ref()
            .map_or(0, |doc| self.scroll_row(doc).max(0) as u32)
    }

    pub fn text_input<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        text: &str,
    ) {
        self.send(
            net,
            sink,
            host,
            UiEvent::Ime(BlitzImeEvent::Commit(text.to_owned())),
            None,
        );
    }

    pub fn key<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        key: Key,
    ) {
        let (named, code) = match key {
            Key::Enter => (NamedKey::Enter, Code::Enter),
            Key::Backspace => (NamedKey::Backspace, Code::Backspace),
            Key::Delete => (NamedKey::Delete, Code::Delete),
            Key::Left => (NamedKey::ArrowLeft, Code::ArrowLeft),
            Key::Right => (NamedKey::ArrowRight, Code::ArrowRight),
            Key::Up => (NamedKey::ArrowUp, Code::ArrowUp),
            Key::Down => (NamedKey::ArrowDown, Code::ArrowDown),
            Key::Home => (NamedKey::Home, Code::Home),
            Key::End => (NamedKey::End, Code::End),
            Key::Tab => (NamedKey::Tab, Code::Tab),
        };
        let event = BlitzKeyEvent {
            key: KbKey::Named(named),
            code,
            modifiers: Modifiers::empty(),
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        };
        let implicit = (key == Key::Enter)
            .then(|| self.doc.as_ref().and_then(implicit_submission))
            .flatten();
        self.send(net, sink, host, UiEvent::KeyDown(event), implicit);
    }

    /// Dispatch a UI event through the sink, then Blitz's default actions, then perform
    /// the navigation they asked for.
    ///
    /// `implicit` is the form and button an Enter press submits through, see
    /// [`implicit_submission`].
    fn send<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        sink: Option<&mut dyn EventSink>,
        host: &mut H,
        event: UiEvent,
        implicit: Option<(NodeId, Option<NodeId>)>,
    ) {
        let scripts = self.scripts_on && self.js.running();
        let (now, room) = (self.now_ms() as u64, self.script_room());
        let script_bytes = self.config.limits.script_bytes;
        let Some(doc) = self.doc.as_mut() else { return };
        let mut key_prevented = false;
        // Nodes a handler releases are freed after the driver is done with the event.
        self.js.dom.defer_release = true;
        let handler = Adapter {
            sink,
            touched: &mut self.touched,
            key_prevented: &mut key_prevented,
            host: scripts.then_some(HostEnv {
                host: &mut *host,
                js: &mut self.js,
                net: &mut *net,
                logs: &mut self.logs,
                loads: &self.queue,
                meter: &self.meter,
                now_ms: now,
                room,
                script_bytes,
            }),
        };
        EventDriver::new(doc, handler).handle_ui_event(event);
        self.js.dom.defer_release = false;
        self.after_host();
        // Blitz's `request_redraw` goes nowhere here: restyle on the next tick. A scroll
        // (a fragment link) shows up as a changed scroll row at the next render.
        self.dirty = true;
        if scripts {
            self.toggled(net, host);
        }
        let Some(doc) = self.doc.as_mut() else { return };
        let peers: Vec<NodeId> = self
            .touched
            .iter()
            .flat_map(|&id| radio_peers(doc, id))
            .collect();
        self.touched.extend(peers);
        if let Some((form, submitter)) = implicit {
            // Blitz's own implicit submission skips forms with several text fields and never
            // names the button, so replace what it queued with the HTML rule. A prevented Enter
            // submits nothing.
            lock(&self.nav).clear();
            let submitter = match submitter {
                Some(s) => Some(s),
                None => (blockers(doc, form) <= 1).then_some(form),
            };
            if let Some(submitter) = submitter.filter(|_| !key_prevented)
                && !(scripts && self.synth(net, host, EventKind::Submit, form, true))
                && let Some(doc) = self.doc.as_mut()
            {
                doc.submit_form(form, submitter);
            }
        }
        let navigation = std::mem::take(&mut *lock(&self.nav)).into_iter().next();
        if let Some(options) = navigation {
            self.navigate(net, host, options);
        }
    }

    // ---- scripts (docs/js/j2-design.md) ----

    /// Room for the script charge and the live JS bytes together: the page budget less the
    /// rest of the ledger and the reserves (the JS hold-back only until the scripts start).
    fn script_room(&self) -> usize {
        let rest = self.ledger.saturating_sub(self.js.charged);
        self.config
            .limits
            .page_heap
            .saturating_sub(self.css_reserve + self.js.reserve + rest + cost::NOTE)
    }

    /// Call the host with the document. Returns `None` without a document.
    fn call_host<H: ScriptHost, R>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        f: impl FnOnce(&mut H, &mut HostCx) -> R,
    ) -> Option<R> {
        let (now, room) = (self.now_ms() as u64, self.script_room());
        let doc = self.doc.as_mut()?;
        let mut env = HostEnv {
            host,
            js: &mut self.js,
            net,
            logs: &mut self.logs,
            loads: &self.queue,
            meter: &self.meter,
            now_ms: now,
            room,
            script_bytes: self.config.limits.script_bytes,
        };
        let t0 = Instant::now();
        let r = env.call(doc, f);
        self.js_ms += t0.elapsed().as_secs_f64() * 1000.0;
        self.after_host();
        Some(r)
    }

    /// After a host call: what the facade changed reaches the next resolve and render, and
    /// deferred releases are done.
    fn after_host(&mut self) {
        if std::mem::take(&mut self.js.dom.mutated) {
            self.dirty = true;
        }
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
    fn synth<H: ScriptHost>(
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

    /// `change` for the checkboxes and radio buttons a click toggled.
    fn toggled<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) {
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
    fn script_response<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        id: ReqId,
        result: Result<Response, NetError>,
    ) {
        if let Some(slot) = self.js.script_reqs.remove(&id) {
            let src = self.js.scripts[slot].src.clone().unwrap_or_default();
            let source = match result {
                Ok(r) if r.status < 400 => Ok(String::from_utf8_lossy(&r.body).into_owned()),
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
    fn stream_event<H: ScriptHost>(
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

    fn log(&mut self, level: LogLevel, message: &str) {
        self.logs.push(LogLine::new(level, message));
    }

    /// The page's scripts after a resolve: collect them after the first cut, start them once
    /// they are in, then run the host's tasks and fire `load`. Resolves again if JS changed
    /// the page, so the frame shows it.
    fn run_scripts<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) {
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
            let left = (f64::from(TICK_JS_MS) - self.js_ms).max(0.0) as u32;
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
            self.resolve();
        }
    }

    /// Collect the kept tree's scripts and fetch the external ones through the subresource
    /// path (they count in `Limits::subresources`, each capped at `script_bytes`).
    fn collect_scripts(&mut self, net: &mut dyn Net) {
        let Some(doc) = self.doc.as_ref() else { return };
        let mut notes = Vec::new();
        let mut slots = dom::collect(doc, &self.js.url, &mut notes);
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
                    let id = net.fetch(Request::get(src.clone(), limits.script_bytes));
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

    pub fn set_scripts(&mut self, on: bool, meter: Option<JsMeter>) {
        self.scripts_on = on;
        self.meter = meter.unwrap_or_default();
    }

    /// What the page's scripts hold of the budget: the first cut's hold-back until they
    /// start, their live bytes after.
    fn js_held(&self) -> usize {
        self.js.reserve + self.js_live()
    }

    /// The live JS bytes once the page's scripts started (before, the cut holds `js_heap`
    /// back instead).
    fn js_live(&self) -> usize {
        if self.js.ran { self.meter.used() } else { 0 }
    }

    pub fn take_logs(&mut self) -> Vec<LogLine> {
        std::mem::take(&mut self.logs)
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

    /// Rasterize one missing band of the cache window: a visible one first, then the
    /// nearest, ahead of the scroll direction before behind. One band per tick keeps a
    /// tick short. A tick in which the finger moved the page is a drag frame that only
    /// blits: it rasterizes a band only if the last one fitted the scroll budget. A fling
    /// keeps one band per tick, or a long flick would leave the whole screen to the first
    /// render at rest.
    fn prefetch(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        let at = doc.viewport_scroll().y;
        let dragging = self.touch.as_ref().is_some_and(|t| t.dragged);
        let moved = std::mem::replace(&mut self.prefetch_scroll, at) != at && dragging;
        if self.dirty || self.full || doc.has_pending_critical_resources() {
            return;
        }
        if moved && self.band_us > u64::from(self.config.scroll_raster_budget_us) {
            return;
        }
        let scroll = scroll_row_of(&self.config, doc);
        let (lo, hi) = window(&self.config, scroll);
        let (vlo, vhi) = visible(&self.config, scroll);
        self.strips.retain_window(lo, hi);
        let bh = u32::from(self.config.band_height.max(1));
        let content = content_height(doc).ceil() as u32;
        let limit = hi.min(content.div_ceil(bh).max(vhi));
        let down = self.scroll_dir > 0.0;
        let next = (lo..limit)
            .filter(|b| !self.strips.contains(*b))
            .min_by_key(|&b| {
                let dist = if b < vlo {
                    vlo - b
                } else if b >= vhi {
                    b - vhi + 1
                } else {
                    0
                };
                (dist > 0, (b < vlo) == down, dist)
            });
        let Some(band) = next else { return };
        let fixed = fixed_boxes(doc);
        let r = PRect {
            x: 0,
            y: band * bh,
            w: self.config.width,
            h: bh as u16,
        };
        let t = Instant::now();
        raster(
            doc,
            &mut self.renderer,
            &mut self.rgba,
            &mut self.px,
            &fixed,
            r,
        );
        self.band_us = t.elapsed().as_micros() as u64;
        self.strips.insert(band, &self.px);
        if (vlo..vhi).contains(&band) {
            self.ready.push(band);
        }
    }

    /// Bring the screen up to date, writing only what changed to `sink` as screen
    /// rects with their RGB565 pixels (row-major, `rect.width` per row).
    ///
    /// - Damage re-rasters the damaged part of each cached band and writes that.
    /// - A scroll (or a full redraw) writes the whole screen, copied from the strips.
    ///   Strips that are not ready show the background while scrolling, and are
    ///   rasterized here when the page is at rest.
    /// - Fixed boxes are painted last, over whatever was written.
    pub fn render<E>(
        &mut self,
        mut sink: impl FnMut(Rect, &[u16]) -> Result<(), E>,
    ) -> Result<DamageRects, E> {
        let mut out = DamageRects::default();
        let scrolling = self.scrolling();
        let held = self.cut.as_ref().is_some_and(|c| !c.styled);
        let Some(doc) = self.doc.as_mut() else {
            return Ok(out);
        };
        if doc.has_pending_critical_resources() || held {
            return Ok(out);
        }
        let (w, h) = (
            usize::from(self.config.width),
            usize::from(self.config.height),
        );
        let bh = usize::from(self.config.band_height.max(1));
        let scroll = scroll_row_of(&self.config, doc);
        let full_out = self.full || scroll != self.shown_scroll;
        if self.full {
            self.strips.clear();
            self.damage.clear();
        }
        let (lo, hi) = window(&self.config, scroll);
        let (vlo, vhi) = visible(&self.config, scroll);
        self.strips.retain_window(lo, hi);
        let fixed = fixed_boxes(doc);
        let regions = std::mem::take(&mut self.damage);
        let fixed_dirty = std::mem::take(&mut self.fixed_dirty);
        let ready = std::mem::take(&mut self.ready);

        // Screen rows of band `b`: (first row in the band, one past the last, screen y).
        let rows = |b: u32| -> Option<(usize, usize, usize)> {
            let top = b as i64 * bh as i64;
            let (a, z) = (top.max(scroll), (top + bh as i64).min(scroll + h as i64));
            (z > a).then(|| {
                (
                    (a - top) as usize,
                    (z - top) as usize,
                    (a - scroll) as usize,
                )
            })
        };

        let result: Result<(), E> = (|| {
            // 1. Damage: re-raster inside the cached bands.
            if !regions.is_empty() {
                for b in lo..hi {
                    let top = b as usize * bh;
                    let Some(r) = band_span(&regions, top, top + bh, self.config.width) else {
                        continue;
                    };
                    if !self.strips.contains(b) {
                        continue;
                    }
                    if !(vlo..vhi).contains(&b) {
                        self.strips.remove(b);
                        continue;
                    }
                    raster(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        &mut self.px,
                        &fixed,
                        r,
                    );
                    let strip = self.strips.get_mut(b).expect("cached");
                    let (rx, rw) = (usize::from(r.x), usize::from(r.w));
                    for (i, src) in self.px.chunks_exact(rw).enumerate() {
                        let row = r.y as usize - top + i;
                        strip[row * w + rx..row * w + rx + rw].copy_from_slice(src);
                    }
                    if !full_out {
                        // Visible rows of the rect only.
                        let (y0, y1) = (r.y as i64, r.y as i64 + i64::from(r.h));
                        let (a, z) = (y0.max(scroll), y1.min(scroll + h as i64));
                        if z > a {
                            let rect = Rect {
                                x: r.x,
                                y: (a - scroll) as u16,
                                width: r.w,
                                height: (z - a) as u16,
                            };
                            let px = &self.px[(a - y0) as usize * rw..(z - y0) as usize * rw];
                            sink(rect, px)?;
                            out.push(rect);
                        }
                    }
                }
            }
            // 2. Visible bands that are missing: rasterize them now unless the page is
            //    being scrolled, in which case `tick` fills them one at a time.
            if !scrolling {
                for b in vlo..vhi {
                    if self.strips.contains(b) {
                        continue;
                    }
                    let r = PRect {
                        x: 0,
                        y: b * bh as u32,
                        w: self.config.width,
                        h: bh as u16,
                    };
                    let t = Instant::now();
                    raster(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        &mut self.px,
                        &fixed,
                        r,
                    );
                    self.band_us = t.elapsed().as_micros() as u64;
                    self.strips.insert(b, &self.px);
                    if !full_out && let Some((r0, r1, y)) = rows(b) {
                        let rect = Rect {
                            x: 0,
                            y: y as u16,
                            width: self.config.width,
                            height: (r1 - r0) as u16,
                        };
                        sink(rect, &self.px[r0 * w..r1 * w])?;
                        out.push(rect);
                    }
                }
            }
            // 3. Bands that tick finished while scrolling.
            if !full_out {
                for b in ready {
                    if let (Some(strip), Some((r0, r1, y))) = (self.strips.get(b), rows(b)) {
                        let rect = Rect {
                            x: 0,
                            y: y as u16,
                            width: self.config.width,
                            height: (r1 - r0) as u16,
                        };
                        sink(rect, &strip[r0 * w..r1 * w])?;
                        out.push(rect);
                    }
                }
            }
            // 4. The whole screen from the strips.
            if full_out {
                for b in vlo..vhi {
                    let Some((r0, r1, y)) = rows(b) else { continue };
                    let rect = Rect {
                        x: 0,
                        y: y as u16,
                        width: self.config.width,
                        height: (r1 - r0) as u16,
                    };
                    match self.strips.get(b) {
                        Some(strip) => sink(rect, &strip[r0 * w..r1 * w])?,
                        None => {
                            self.px.clear();
                            self.px.resize((r1 - r0) * w, BACKGROUND);
                            sink(rect, &self.px)?;
                        }
                    }
                    out.push(rect);
                }
            }
            // 5. Fixed boxes, painted in screen space over the strips. When they changed
            //    (shrunk, moved, removed), what they covered comes back from the strips.
            let rects = fixed_rects(doc, &fixed, self.config.width, self.config.height);
            let changed = rects != self.fixed_prev;
            if full_out || fixed_dirty || changed || (!rects.is_empty() && !out.is_empty()) {
                if !full_out {
                    for old in std::mem::take(&mut self.fixed_prev) {
                        gather(&self.strips, scroll, old, (w, bh), &mut self.px);
                        sink(old, &self.px)?;
                        out.push(old);
                    }
                }
                for &rect in &rects {
                    let (x, y) = (f64::from(rect.x), f64::from(rect.y));
                    let at = blitz_dom::Point {
                        x,
                        y: scroll as f64 + y,
                    };
                    raster_at(
                        doc,
                        &mut self.renderer,
                        &mut self.rgba,
                        &mut self.px,
                        &fixed,
                        (-(rect.x as f32), -(rect.y as f32)),
                        at,
                        (u32::from(rect.x), u32::from(rect.y)),
                        (rect.width, rect.height),
                    );
                    sink(rect, &self.px)?;
                    out.push(rect);
                }
            }
            self.fixed_prev = rects;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.full = false;
                self.shown_scroll = scroll;
                Ok(out)
            }
            Err(e) => {
                // The target is now partly stale; redraw everything next time.
                self.full = true;
                Err(e)
            }
        }
    }

    /// Bytes held by the strip cache.
    pub fn cache_bytes(&self) -> usize {
        self.strips.allocated_bytes()
    }

    #[cfg(any(test, feature = "bench"))]
    pub fn cached_bands(&self) -> usize {
        self.strips.len()
    }

    #[cfg(any(test, feature = "test-clock"))]
    pub fn set_clock(&mut self, ms: f64) {
        self.clock = Some(ms);
    }

    /// A full-screen paint at the current scroll in one canvas, which Blitz gets right
    /// for fixed boxes; the reference for the strip composite.
    #[cfg(test)]
    pub fn reference_frame(&mut self) -> Vec<u16> {
        let doc = self.doc.as_mut().expect("document");
        let scroll = doc.viewport_scroll();
        let scroll = blitz_dom::Point {
            x: scroll.x,
            y: scroll.y.round(),
        };
        let (w, h) = (self.config.width, self.config.height);
        raster_at(
            doc,
            &mut self.renderer,
            &mut self.rgba,
            &mut self.px,
            &[],
            (0.0, 0.0),
            scroll,
            (0, scroll.y as u32),
            (w, h),
        );
        let mut frame = self.px.clone();
        // Fixed boxes are dithered in screen coordinates (they do not move with the page),
        // as their overlays are: take their rects from a second paint keyed that way.
        let fixed = fixed_boxes(doc);
        let rects = fixed_rects(doc, &fixed, w, h);
        if !rects.is_empty() {
            raster_at(
                doc,
                &mut self.renderer,
                &mut self.rgba,
                &mut self.px,
                &[],
                (0.0, 0.0),
                scroll,
                (0, 0),
                (w, h),
            );
            for r in rects {
                for y in usize::from(r.y)..usize::from(r.y) + usize::from(r.height) {
                    let i = y * usize::from(w) + usize::from(r.x);
                    let n = usize::from(r.width);
                    frame[i..i + n].copy_from_slice(&self.px[i..i + n]);
                }
            }
        }
        frame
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

/// The bands of the cache window around `scroll`: one screen above to one below.
fn window(config: &Config, scroll: i64) -> (u32, u32) {
    let (h, bh) = (
        i64::from(config.height),
        i64::from(config.band_height.max(1)),
    );
    let m = i64::from(config.strip_margin);
    let lo = (scroll - m).max(0) / bh;
    let hi = (scroll + h + m + bh - 1) / bh;
    (lo as u32, hi as u32)
}

/// The bands that intersect the screen.
fn visible(config: &Config, scroll: i64) -> (u32, u32) {
    let (h, bh) = (
        i64::from(config.height),
        i64::from(config.band_height.max(1)),
    );
    ((scroll / bh) as u32, ((scroll + h + bh - 1) / bh) as u32)
}

/// A rectangle in page pixels. `y` can pass `u16::MAX` on a long page.
#[derive(Clone, Copy, Debug)]
struct PRect {
    x: u16,
    y: u32,
    w: u16,
    h: u16,
}

/// What a band shows where the strip is not ready: white, as rasters composite over white.
const BACKGROUND: u16 = 0xffff;

/// The part of band `y0..y1` (page rows) covered by `regions`: one rect spanning the
/// union of their x ranges, clipped to the band and the page width.
fn band_span(regions: &[PageRect], y0: usize, y1: usize, width: u16) -> Option<PRect> {
    let (fy0, fy1) = (y0 as f32, y1 as f32);
    let mut span: Option<(f32, f32, f32, f32)> = None;
    for r in regions {
        if r.y1 <= fy0 || r.y0 >= fy1 || r.x1 <= 0.0 || r.x0 >= f32::from(width) {
            continue;
        }
        let s = (r.x0.max(0.0), r.y0.max(fy0), r.x1, r.y1.min(fy1));
        span = Some(match span {
            None => s,
            Some(a) => (a.0.min(s.0), a.1.min(s.1), a.2.max(s.2), a.3.max(s.3)),
        });
    }
    let (x0, sy0, x1, sy1) = span?;
    let x0 = x0.floor() as u16;
    let x1 = (x1.ceil() as u16).min(width);
    let sy0 = sy0.floor() as u32;
    let sy1 = (sy1.ceil() as u32).min(y1 as u32);
    (x1 > x0 && sy1 > sy0).then_some(PRect {
        x: x0,
        y: sy0,
        w: x1 - x0,
        h: (sy1 - sy0) as u16,
    })
}

/// Paint page rect `r` into `px` as RGB565, composited over white, with the fixed boxes
/// moved out of the scene (they are painted in screen space, see the module docs).
fn raster(
    doc: &mut BaseDocument,
    renderer: &mut Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: &mut Vec<u8>,
    px: &mut Vec<u16>,
    fixed: &[NodeId],
    r: PRect,
) {
    #[cfg(test)]
    RASTERS.with(|c| c.set(c.get() + 1));
    let base = doc.viewport_scroll();
    let at = blitz_dom::Point {
        x: base.x + f64::from(r.x),
        y: f64::from(r.y),
    };
    raster_at(
        doc,
        renderer,
        rgba,
        px,
        fixed,
        (0.0, HIDDEN),
        at,
        (u32::from(r.x), r.y),
        (r.w, r.h),
    );
}

// Strip rasters on this thread (not fixed overlays), for tests of the cache.
#[cfg(test)]
thread_local! {
    pub(crate) static RASTERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where fixed boxes go to be culled.
const HIDDEN: f32 = -1.0e6;

/// Paint a `size` canvas with the viewport scrolled to `scroll`, after moving the fixed
/// boxes by `shift`. A fixed box lands at its layout position in the canvas whatever the
/// scroll is, so shifting it by minus the canvas origin puts it right.
#[allow(clippy::too_many_arguments)]
fn raster_at(
    doc: &mut BaseDocument,
    renderer: &mut Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: &mut Vec<u8>,
    px: &mut Vec<u16>,
    fixed: &[NodeId],
    shift: (f32, f32),
    scroll: blitz_dom::Point<f64>,
    dither: (u32, u32),
    (w, h): (u16, u16),
) {
    let saved_scroll = doc.viewport_scroll();
    let saved: Vec<(NodeId, f32, f32)> = fixed
        .iter()
        .filter_map(|&id| {
            let layout = doc.get_node_mut(id)?.final_layout_mut();
            let (x, y) = (layout.location.x, layout.location.y);
            layout.location.x = x + shift.0;
            layout.location.y = y + shift.1;
            Some((id, x, y))
        })
        .collect();
    doc.set_viewport_scroll(scroll);
    // One renderer for every canvas size: resizing keeps its glyph outline and hinting caches,
    // which a new renderer would rebuild (a damage rect or fixed box has its own size).
    let renderer = match renderer {
        Some((rw, rh, rend)) => {
            if (*rw, *rh) != (w, h) {
                ImageRenderer::resize(rend, w.into(), h.into());
                (*rw, *rh) = (w, h);
            }
            rend
        }
        slot => &mut slot.insert((w, h, new_renderer(w, h))).2,
    };
    ImageRenderer::reset(renderer);
    let n = usize::from(w) * usize::from(h);
    // vello_cpu clears or packs every byte of the canvas, so the old contents need no clear.
    rgba.resize(n * 4, 0);
    timed(Phase::Fine, || {
        renderer.render(
            |scene| {
                timed(Phase::Scene, || {
                    blitz_paint::paint_scene(scene, doc, 1.0, w.into(), h.into(), 0, 0)
                })
            },
            rgba,
        )
    });
    timed(Phase::Convert, || {
        px.clear();
        for (row, line) in rgba.chunks_exact(usize::from(w) * 4).enumerate() {
            convert_row(line, dither.0, dither.1.wrapping_add(row as u32), px);
        }
    });
    for (id, x, y) in saved {
        if let Some(node) = doc.get_node_mut(id) {
            let layout = node.final_layout_mut();
            layout.location.x = x;
            layout.location.y = y;
        }
    }
    doc.set_viewport_scroll(saved_scroll);
}

/// The page height in pixels.
fn content_height(doc: &BaseDocument) -> f32 {
    doc.try_root_element().map_or(0.0, |root| {
        root.final_layout().size.height.max(root.scroll_height())
    })
}

fn scroll_row_of(config: &Config, doc: &BaseDocument) -> i64 {
    let max = (content_height(doc) - f32::from(config.height)).max(0.0);
    doc.viewport_scroll().y.clamp(0.0, f64::from(max)).round() as i64
}

/// The fixed boxes that cancel the viewport scroll: those Blitz paints from the root.
fn fixed_boxes(doc: &BaseDocument) -> Vec<NodeId> {
    let Some(root) = doc.try_root_element() else {
        return Vec::new();
    };
    let children = root.paint_children.borrow();
    let Some(children) = children.as_ref() else {
        return Vec::new();
    };
    children
        .iter()
        .copied()
        .filter(|&id| {
            doc.get_node(id)
                .is_some_and(|n| n.taffy_position() == taffy::Position::Fixed)
        })
        .collect()
}

/// Whether `id` is a fixed box or inside one.
fn in_fixed(doc: &BaseDocument, fixed: &[NodeId], mut id: NodeId) -> bool {
    if fixed.is_empty() {
        return false;
    }
    loop {
        if fixed.contains(&id) {
            return true;
        }
        match doc.get_node(id).and_then(|n| n.parent) {
            Some(p) => id = p,
            None => return false,
        }
    }
}

/// Copy screen `rect` from the strips into `px` (background where a strip is missing).
fn gather(strips: &Strips, scroll: i64, rect: Rect, (w, bh): (usize, usize), px: &mut Vec<u16>) {
    let (rw, rh, rx) = (
        usize::from(rect.width),
        usize::from(rect.height),
        usize::from(rect.x),
    );
    px.clear();
    px.resize(rw * rh, BACKGROUND);
    for row in 0..rh {
        let page = scroll + i64::from(rect.y) + row as i64;
        let (band, in_band) = ((page / bh as i64) as u32, (page % bh as i64) as usize);
        if let Some(strip) = strips.get(band) {
            let at = in_band * w + rx;
            px[row * rw..(row + 1) * rw].copy_from_slice(&strip[at..at + rw]);
        }
    }
}

/// Screen rects of the fixed boxes, clipped to the screen.
fn fixed_rects(doc: &BaseDocument, fixed: &[NodeId], width: u16, height: u16) -> Vec<Rect> {
    fixed
        .iter()
        .filter_map(|&id| {
            let r = visual_rect(doc.get_node(id)?);
            let x0 = r.x0.max(0.0).floor();
            let y0 = r.y0.max(0.0).floor();
            let x1 = r.x1.min(f32::from(width)).ceil();
            let y1 = r.y1.min(f32::from(height)).ceil();
            (x1 > x0 && y1 > y0).then_some(Rect {
                x: x0 as u16,
                y: y0 as u16,
                width: (x1 - x0) as u16,
                height: (y1 - y0) as u16,
            })
        })
        .collect()
}

/// vello_cpu keeps a premultiplied copy of every image it draws, by default up to 64 MB
/// for 64 frames (each band is a frame). With no byte budget it keeps only the images the
/// last band used; others are converted again when next drawn (docs/m1/heap.md).
pub(crate) fn new_renderer(w: u16, h: u16) -> VelloCpuImageRenderer {
    let cache = anyrender_vello_cpu::ImageCacheConfig {
        max_bytes: 0,
        ..Default::default()
    };
    VelloCpuImageRenderer::with_image_cache_config(w.into(), h.into(), cache)
}

/// 4x4 Bayer matrix. The threshold depends on the page position of a pixel only, so a strip,
/// a damage rect and a blit of the same page point agree.
pub(crate) const BAYER: [[u32; 4]; 4] =
    [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// RGB888 to RGB565 with ordered dithering: threshold `t` (0..16) shifts the rounding point
/// of each channel. 0 and 255 stay exact (white is `0xFFFF`, the not-ready background).
pub(crate) fn to_rgb565(r: u32, g: u32, b: u32, t: u32) -> u16 {
    let offset = (2 * t + 1) * 255 / 32;
    let q = |c: u32, max: u32| (c.min(255) * max + offset) / 255;
    ((q(r, 31) << 11) | (q(g, 63) << 5) | q(b, 31)) as u16
}

/// [`to_rgb565`]'s channel levels per threshold: `[t][c]` for 5 and 6 bits (8 KB of flash).
static LEVELS5: [[u8; 256]; 16] = levels(31);
static LEVELS6: [[u8; 256]; 16] = levels(63);

const fn levels(max: u32) -> [[u8; 256]; 16] {
    let mut out = [[0; 256]; 16];
    let mut t = 0;
    while t < 16 {
        let offset = (2 * t as u32 + 1) * 255 / 32;
        let mut c = 0;
        while c < 256 {
            out[t][c] = ((c as u32 * max + offset) / 255) as u8;
            c += 1;
        }
        t += 1;
    }
    out
}

/// One row of premultiplied RGBA over an opaque white canvas, as dithered RGB565 appended to
/// `out`: [`to_rgb565`] with the [`BAYER`] threshold of page point `(x0 + col, y)`, by table.
pub(crate) fn convert_row(line: &[u8], x0: u32, y: u32, out: &mut Vec<u16>) {
    let row = BAYER[(y & 3) as usize];
    // The thresholds repeat every 4 columns: one pair of tables per column of a group.
    let tables: [(&[u8; 256], &[u8; 256]); 4] = std::array::from_fn(|k| {
        let t = row[(x0 as usize + k) & 3] as usize;
        (&LEVELS5[t], &LEVELS6[t])
    });
    out.extend(
        line.chunks_exact(4)
            .enumerate()
            .map(|(col, p)| pixel(p, tables[col & 3])),
    );
}

#[inline]
fn pixel(p: &[u8], (l5, l6): (&[u8; 256], &[u8; 256])) -> u16 {
    if p[3] == 0 {
        // Transparent: white, exact at every threshold.
        return 0xffff;
    }
    let a = 255 - p[3];
    // `c <= alpha` in premultiplied RGBA, so `c + 255 - alpha` stays within a byte; saturating
    // is `to_rgb565`'s clamp otherwise.
    let c = |v: u8| usize::from(v.saturating_add(a));
    (u16::from(l5[c(p[0])]) << 11) | (u16::from(l6[c(p[1])]) << 5) | u16::from(l5[c(p[2])])
}

/// The node whose box carries `id`'s paint: inline spans and text have no box of their
/// own; their inline root does.
fn box_owner(doc: &BaseDocument, mut id: NodeId) -> NodeId {
    while let Some(node) = doc.get_node(id) {
        if !(node.is_text_node() || node.is_non_atomic_inline()) {
            break;
        }
        match node.parent {
            Some(p) => id = p,
            None => break,
        }
    }
    id
}

/// Append the "page cut short" note at the end of the body.
fn cut_short_note(doc: &mut BaseDocument, parsed: Option<usize>, total: usize) {
    use blitz_dom::node::Attribute;
    use blitz_dom::{QualName, local_name, ns};
    let Some(body) = doc.query_selector("body").ok().flatten() else {
        return;
    };
    let mut m = doc.mutate();
    let style = "clear:both;margin:16px;padding:8px;border-top:1px solid #999;                 color:#555;font:14px sans-serif";
    let attr = |name: &str, value: String| Attribute {
        name: QualName::new(None, ns!(), name.into()),
        value,
    };
    // For hosts and tools: `Browser::element_by_id(CUT_SHORT_ID)` finds the note, and its
    // `data-shown` is the input bytes shown. Without a figure (scripts ran) the note says only
    // that the page was cut.
    let mut attrs = vec![
        attr("style", style.into()),
        attr("id", crate::CUT_SHORT_ID.into()),
    ];
    let text = match parsed {
        Some(parsed) => {
            attrs.push(attr("data-shown", parsed.to_string()));
            format!(
                "Page cut short — showing the first {} KB of {} KB.",
                parsed >> 10,
                total >> 10
            )
        }
        None => "Page cut short.".to_owned(),
    };
    let p = m.create_element(QualName::new(None, ns!(html), local_name!("p")), attrs);
    let text = m.create_text_node(&text);
    m.append_children(p, &[text]);
    m.append_children(body, &[p]);
}

fn has_box(node: &Node) -> bool {
    (node.is_element() || node.is_anonymous()) && !node.is_non_atomic_inline()
}

fn collect_bounds(doc: &BaseDocument) -> Bounds {
    let mut bounds = Bounds::default();
    for (id, node) in doc.tree().iter() {
        if has_box(node) {
            bounds.insert(id, visual_rect(node));
            if let Some(ink) = outside_ink(node) {
                bounds.1.insert(id, ink);
            }
        }
    }
    bounds
}

/// A hash of the styles that paint outside a box's border box: its outset shadows and
/// outline, with the colour they may take as `currentColor`. `None` when it has none.
fn outside_ink(node: &Node) -> Option<u64> {
    use std::fmt::Write as _;
    use std::hash::{Hash as _, Hasher as _};
    struct Feed<'a>(&'a mut std::collections::hash_map::DefaultHasher);
    impl std::fmt::Write for Feed<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            s.hash(self.0);
            Ok(())
        }
    }
    let style = node.primary_styles()?;
    let shadows = &style.get_effects().box_shadow.0;
    let outline = style.get_outline();
    if shadows.is_empty() && outline.outline_style.none_or_hidden() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    write!(
        Feed(&mut h),
        "{shadows:?}{:?}{:?}{:?}{:?}",
        outline.outline_width,
        outline.outline_offset,
        outline.outline_style,
        outline.outline_color,
    )
    .ok()?;
    write!(Feed(&mut h), "{:?}", style.get_inherited_text().color).ok()?;
    Some(h.finish())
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

/// Border box in page coordinates, grown by a pixel for its antialiased edges.
fn border_rect(node: &Node) -> PageRect {
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    PageRect {
        x0: p.x - 1.0,
        y0: p.y - 1.0,
        x1: p.x + s.width + 1.0,
        y1: p.y + s.height + 1.0,
    }
}

/// Border box in page coordinates, grown by outset shadows and the outline.
fn visual_rect(node: &Node) -> PageRect {
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    let mut r = PageRect {
        x0: p.x,
        y0: p.y,
        x1: p.x + s.width,
        y1: p.y + s.height,
    };
    if r.is_empty() {
        return r;
    }
    let mut grow = 1.0f32; // antialiased edges
    if let Some(style) = node.primary_styles() {
        for shadow in style.get_effects().box_shadow.0.iter() {
            let b = &shadow.base;
            // A gaussian with std dev blur/2 is visible to about 3 std devs.
            let reach = b.horizontal.px().abs().max(b.vertical.px().abs())
                + shadow.spread.px().max(0.0)
                + 1.5 * b.blur.px();
            grow = grow.max(reach + 1.0);
        }
        let outline = style.get_outline();
        let reach =
            outline.outline_width.0.to_f32_px() + outline.outline_offset.to_f32_px().max(0.0);
        grow = grow.max(reach + 1.0);
    }
    r.x0 -= grow;
    r.y0 -= grow;
    r.x1 += grow;
    r.y1 += grow;
    r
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

/// What a host call needs besides the document: built per call, and inside event dispatch,
/// where Blitz's driver holds the document and hands it to the handler.
struct HostEnv<'a, H> {
    host: &'a mut H,
    js: &'a mut JsPage,
    net: &'a mut dyn EngineNet,
    logs: &'a mut Vec<LogLine>,
    loads: &'a Queue,
    meter: &'a JsMeter,
    now_ms: u64,
    room: usize,
    script_bytes: usize,
}

impl<H: ScriptHost> HostEnv<'_, H> {
    fn call<R>(&mut self, doc: &mut BaseDocument, f: impl FnOnce(&mut H, &mut HostCx) -> R) -> R {
        let js = &mut *self.js;
        js.dom.room = self.room;
        js.dom.script_bytes = self.script_bytes;
        js.dom.meter = self.meter.clone();
        js.dom.sync();
        let mut dom = DomFacade {
            doc,
            st: &mut js.dom,
            loads: self.loads,
        };
        let mut io = HostIo {
            net: &mut *self.net,
            streams: &mut js.streams,
            page: &js.url,
            script_bytes: self.script_bytes,
        };
        let logs = &mut *self.logs;
        let mut log = |line: LogLine| logs.push(line);
        let mut cx = HostCx {
            dom: &mut dom,
            net: &mut io,
            now_ms: self.now_ms,
            log: &mut log,
        };
        f(self.host, &mut cx)
    }

    fn dispatch(&mut self, doc: &mut BaseDocument, ev: &DomEvent, path: &[NodeHandle]) -> bool {
        self.call(doc, |h, cx| h.dispatch(cx, ev, path))
            .default_prevented
    }
}

/// How often the host's tasks may run per tick, in ms (docs/js/j2-design.md, section 1).
const TICK_JS_MS: u32 = 30;

/// The propagation path to `target`: the root first.
fn path_of(doc: &BaseDocument, target: NodeId) -> Vec<NodeHandle> {
    let mut path = Vec::new();
    let mut at = Some(target);
    while let Some(id) = at {
        path.push(dom::handle(id));
        at = doc.get_node(id).and_then(|n| n.parent);
    }
    path.reverse();
    path
}

fn synthetic(kind: EventKind, target: NodeId, cancelable: bool) -> DomEvent {
    DomEvent {
        kind,
        target: dom::handle(target),
        point: None,
        cancelable,
        key: None,
    }
}

/// The text of a text field.
fn field_value(doc: &BaseDocument, id: NodeId) -> Option<String> {
    let el = doc.get_node(id)?.element_data()?;
    Some(el.text_input_data()?.editor.text().to_string())
}

/// The checkbox or radio button a click on `target` toggles: the target or its ancestor, or
/// a label's control.
fn toggle_of(doc: &BaseDocument, target: NodeId) -> Option<NodeId> {
    use blitz_dom::local_name;
    let toggle = |id: NodeId| {
        let el = doc.get_node(id)?.element_data()?;
        (el.name.local == local_name!("input") && el.checkbox_input_checked().is_some())
            .then_some(id)
    };
    let mut at = Some(target);
    while let Some(id) = at {
        if let Some(t) = toggle(id) {
            return Some(t);
        }
        let node = doc.get_node(id)?;
        if let Some(el) = node.element_data()
            && el.name.local == local_name!("label")
        {
            if let Some(f) = el.attr(local_name!("for")) {
                return doc.get_element_by_id(f).and_then(toggle);
            }
            let mut ids = Vec::new();
            let mut stack = vec![id];
            while let Some(i) = stack.pop() {
                ids.push(i);
                stack.extend(
                    doc.get_node(i)
                        .into_iter()
                        .flat_map(|n| n.children.iter().rev()),
                );
            }
            return ids.into_iter().find_map(toggle);
        }
        at = node.parent;
    }
    None
}

/// The form a click on `target` submits: the target's submit button's form.
fn submitted_form(doc: &BaseDocument, target: NodeId) -> Option<NodeId> {
    let mut at = Some(target);
    while let Some(id) = at {
        let node = doc.get_node(id)?;
        if node.element_data().is_some_and(is_submit_button) {
            return form_owner(doc, id);
        }
        at = node.parent;
    }
    None
}

/// The form that owns the control `id`: the form its `form` attribute names, else the
/// nearest ancestor form. Blitz's own owner map is private, and its submission uses it.
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner>
fn form_owner(doc: &BaseDocument, id: NodeId) -> Option<NodeId> {
    use blitz_dom::local_name;
    let is_form = |id: NodeId| {
        doc.get_node(id)
            .and_then(Node::element_data)
            .is_some_and(|el| el.name.local == local_name!("form"))
    };
    let named = doc
        .get_node(id)?
        .element_data()?
        .attr(local_name!("form"))
        .and_then(|name| doc.get_element_by_id(name))
        .filter(|&form| is_form(form));
    named.or_else(|| {
        let mut at = doc.get_node(id)?.parent;
        while let Some(a) = at {
            if is_form(a) {
                return Some(a);
            }
            at = doc.get_node(a)?.parent;
        }
        None
    })
}

/// Event targets are reported to the script host and the sink, and remembered for damage.
struct Adapter<'s, 't, H> {
    sink: Option<&'s mut (dyn EventSink + 's)>,
    touched: &'t mut Vec<NodeId>,
    /// Whether a key event was prevented (an Enter then submits nothing).
    key_prevented: &'t mut bool,
    /// The script host, while the page's scripts run.
    host: Option<HostEnv<'t, H>>,
}

impl<H: ScriptHost> EventHandler for Adapter<'_, '_, H> {
    fn handle_event(
        &mut self,
        chain: &[NodeId],
        event: &mut BlitzDomEvent,
        doc: &mut dyn blitz_dom::Document,
        state: &mut EventState,
    ) {
        // Enter and leave reach every ancestor; a state change there is restyle damage.
        if !matches!(
            event.data,
            DomEventData::PointerEnter(_)
                | DomEventData::PointerLeave(_)
                | DomEventData::MouseEnter(_)
                | DomEventData::MouseLeave(_)
        ) {
            self.touched.push(event.target);
        }
        if self.sink.is_none() && self.host.is_none() {
            return;
        }
        let (kind, point) = match &event.data {
            DomEventData::PointerDown(p) => (EventKind::PointerDown, Some(p)),
            DomEventData::PointerUp(p) => (EventKind::PointerUp, Some(p)),
            DomEventData::PointerCancel(p) => (EventKind::PointerCancel, Some(p)),
            DomEventData::Click(p) => (EventKind::Click, Some(p)),
            DomEventData::KeyDown(_) => (EventKind::KeyDown, None),
            DomEventData::Input(_) => (EventKind::Input, None),
            DomEventData::Focus(_) => (EventKind::Focus, None),
            DomEventData::Blur(_) => (EventKind::Blur, None),
            _ => return,
        };
        let key = match &event.data {
            DomEventData::KeyDown(k) => Some(k.key.to_string()),
            _ => None,
        };
        let ev = DomEvent {
            kind,
            target: NodeHandle::from_raw(event.target.as_u64()),
            point: point.map(|p| Point::new(p.page_x() as i32, p.page_y() as i32)),
            cancelable: event.cancelable,
            key,
        };
        // Blitz's chain is target first; the sink gets root first.
        let path: Vec<NodeHandle> = chain
            .iter()
            .rev()
            .map(|id| NodeHandle::from_raw(id.as_u64()))
            .collect();
        let mut prevented = false;
        let target = event.target;
        if let Some(env) = self.host.as_mut() {
            let mut guard = doc.inner_mut();
            let base: &mut BaseDocument = &mut guard;
            match kind {
                // `change` on a text field that lost focus with another value, before `blur`.
                EventKind::Blur => {
                    if let Some((id, before)) = env.js.focus_value.take()
                        && id == target
                        && field_value(base, id).is_some_and(|v| v != before)
                    {
                        let change = synthetic(EventKind::Change, id, false);
                        env.dispatch(base, &change, &path);
                    }
                }
                EventKind::Focus => {
                    env.js.focus_value = field_value(base, target).map(|v| (target, v));
                }
                // The control a click toggles, to fire `change` once Blitz toggled it.
                EventKind::Click => {
                    env.js.toggles.extend(toggle_of(base, target).and_then(|t| {
                        let c = base.get_node(t)?.element_data()?.checkbox_input_checked()?;
                        Some((t, c))
                    }));
                }
                _ => {}
            }
            prevented |= env.dispatch(base, &ev, &path);
        }
        if let Some(sink) = self.sink.as_mut() {
            prevented |= sink.dispatch(&ev, &path).default_prevented;
        }
        // `submit` at the form a submit button's click submits: preventing it prevents the
        // click's default action, Blitz's `submit_form`.
        if kind == EventKind::Click
            && !prevented
            && let Some(env) = self.host.as_mut()
        {
            let mut guard = doc.inner_mut();
            let base: &mut BaseDocument = &mut guard;
            if let Some(form) = submitted_form(base, target) {
                let submit = synthetic(EventKind::Submit, form, true);
                prevented = env.dispatch(base, &submit, &path_of(base, form));
            }
        }
        if kind == EventKind::KeyDown {
            *self.key_prevented |= prevented;
        }
        if prevented {
            state.prevent_default();
        }
    }
}

fn pointer(p: Point, scroll: blitz_dom::Point<f64>, down: bool) -> BlitzPointerEvent {
    let (x, y) = (p.x as f32, p.y as f32);
    BlitzPointerEvent {
        id: BlitzPointerId::finger(0),
        is_primary: true,
        coords: PointerCoords {
            page_x: x + scroll.x as f32,
            page_y: y + scroll.y as f32,
            screen_x: x,
            screen_y: y,
            client_x: x,
            client_y: y,
        },
        button: MouseEventButton::Main,
        buttons: if down {
            MouseEventButtons::Primary
        } else {
            MouseEventButtons::None
        },
        mods: Modifiers::empty(),
        details: PointerDetails {
            pressure: if down { 0.5 } else { 0.0 },
            ..Default::default()
        },
        element: Default::default(),
        active_pointers: Default::default(),
    }
}

/// Form controls, whose state is painted by the engine rather than by styles.
fn is_control(doc: &BaseDocument, id: NodeId) -> bool {
    use blitz_dom::local_name;
    doc.get_node(id)
        .and_then(Node::element_data)
        .is_some_and(|el| {
            [
                local_name!("input"),
                local_name!("textarea"),
                local_name!("select"),
                local_name!("button"),
            ]
            .contains(&el.name.local)
        })
}

/// The other radio buttons of `id`'s group when `id` is a named radio button: toggling one
/// repaints them all.
fn radio_peers(doc: &BaseDocument, id: NodeId) -> Vec<NodeId> {
    let radio = |node: &Node| {
        let el = node.element_data()?;
        let is_radio = el.name.local == blitz_dom::local_name!("input")
            && el.attr(blitz_dom::local_name!("type")) == Some("radio");
        let name = el.attr(blitz_dom::local_name!("name"))?;
        is_radio.then(|| name.to_owned())
    };
    let Some(group) = doc.get_node(id).and_then(radio) else {
        return Vec::new();
    };
    doc.tree()
        .iter()
        .filter(|(_, n)| radio(n).is_some_and(|g| g == group))
        .map(|(i, _)| i)
        .collect()
}

/// The form and the button Enter in the focused text field submits through (the form's
/// first submit button), if the focus is a single-line field of a form. The rule is
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission>.
fn implicit_submission(doc: &BaseDocument) -> Option<(NodeId, Option<NodeId>)> {
    let focus = doc.get_focussed_node_id()?;
    let field = doc.get_node(focus)?;
    if !field.element_data().is_some_and(blocks_implicit_submission) {
        return None;
    }
    let form = form_owner(doc, focus)?;
    let button = form_controls(doc, form).into_iter().find(|&id| {
        doc.get_node(id)
            .and_then(Node::element_data)
            .is_some_and(is_submit_button)
    });
    Some((form, button))
}

/// The form's controls in tree order: those it owns, inside it or tied to it by `form`.
fn form_controls(doc: &BaseDocument, form: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![doc.root_node().id];
    while let Some(id) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if is_control(doc, id) && form_owner(doc, id) == Some(form) {
            out.push(id);
        }
        stack.extend(node.children.iter().rev());
    }
    out
}

/// Fields of the form that stop Enter from submitting it when there are several.
fn blockers(doc: &BaseDocument, form: NodeId) -> usize {
    form_controls(doc, form)
        .into_iter()
        .filter(|&id| {
            doc.get_node(id)
                .and_then(Node::element_data)
                .is_some_and(blocks_implicit_submission)
        })
        .count()
}

fn blocks_implicit_submission(el: &blitz_dom::node::ElementData) -> bool {
    use blitz_dom::local_name;
    el.name.local == local_name!("input")
        && matches!(
            el.attr(local_name!("type")).unwrap_or("text"),
            "text"
                | "search"
                | "email"
                | "url"
                | "tel"
                | "password"
                | "date"
                | "month"
                | "week"
                | "time"
                | "datetime-local"
                | "number"
        )
}

pub(crate) fn is_submit_button(el: &blitz_dom::node::ElementData) -> bool {
    use blitz_dom::local_name;
    if el.attr(local_name!("disabled")).is_some() {
        return false;
    }
    let kind = el.attr(local_name!("type"));
    if el.name.local == local_name!("button") {
        matches!(kind, None | Some("submit"))
    } else {
        el.name.local == local_name!("input") && matches!(kind, Some("submit" | "image"))
    }
}
