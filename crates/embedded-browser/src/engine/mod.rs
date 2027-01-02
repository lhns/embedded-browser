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
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, Node, NodeId};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{NetHandler, NetProvider, Request as BlitzRequest};
#[cfg(test)]
use embedded_graphics_core::prelude::Point;

use self::cut::PageCut;
use self::damage::Bounds;
use self::images::Held;
use self::input::{Fling, Touch};
use crate::dom::{self, JsPage};
use crate::events::NodeHandle;
use crate::net::{EngineNet, ReqId};
use crate::phase::{Phase, timed};
use crate::pixel::PanelPixel;
use crate::script::{JsMeter, LogLine, ScriptHost};
use crate::{Config, LoadStatus, Rect};

/// The least clock between two resolves of a document that only animates: a 60 Hz frame. A
/// board ticks faster than it draws, and each resolve restyles, checks the cut and lays out.
const FRAME_MS: f64 = 16.0;

mod alarm;
mod cut;
mod damage;
mod host;
pub(crate) mod images;
mod input;
pub(crate) mod load;
mod measured;
mod render;
mod resolve;

#[cfg(any(test, feature = "alloc-tag"))]
pub use self::cut::CUT_SHORT_ID;

pub(crate) use self::damage::page_position;
pub(crate) use self::load::font_ctx;
#[cfg(test)]
pub(crate) use self::measured::{DOC_FIXED, HEADROOM};
#[cfg(test)]
pub(crate) use self::render::RASTERS;
pub(crate) use self::render::{Raster, new_renderer};

pub(crate) type Queue = Arc<Mutex<Vec<(BlitzRequest, Box<dyn NetHandler>)>>>;

/// Blitz's side of the net seam: queue only, never block.
struct QueueNet(Queue);

impl NetProvider for QueueNet {
    fn fetch(&self, _doc_id: usize, request: BlitzRequest, handler: Box<dyn NetHandler>) {
        lock(&self.0).push((request, handler));
    }
}

/// The navigation the page or the user asked for, until the engine runs it. One slot, and
/// the newest request wins (the last navigation of a script is the one that happens); so a
/// script that submits in a loop (`for (;;) form.submit()`) holds one, not millions.
#[derive(Default)]
pub(crate) struct NavQueue {
    entry: Option<(NavigationOptions, bool)>,
    /// The script's entry the user's newer one replaced (Blitz queues its own after a keydown
    /// handler ran): [`clear_user`](Self::clear_user) brings it back.
    shadowed: Option<NavigationOptions>,
    /// A host call is running: what is queued meanwhile is the page's doing.
    in_script: bool,
}

impl NavQueue {
    /// Marks a host call running until the returned guard drops, which restores the previous
    /// mark (a call nested in another must not end the outer one's), on panics too.
    pub(crate) fn enter_script(q: &Arc<Mutex<Self>>) -> ScriptScope {
        let prev = std::mem::replace(&mut lock(q).in_script, true);
        ScriptScope { q: q.clone(), prev }
    }

    fn push(&mut self, options: NavigationOptions) {
        let old = self.entry.replace((options, self.in_script));
        self.shadowed = old
            .filter(|&(_, scripted)| scripted && !self.in_script)
            .map(|e| e.0);
    }

    pub(crate) fn clear(&mut self) {
        self.entry = None;
        self.shadowed = None;
    }

    /// Drops what the engine's own input queued (Blitz's implicit submit), keeping the page's.
    pub(crate) fn clear_user(&mut self) {
        if let Some((_, false)) = self.entry {
            self.entry = self.shadowed.take().map(|o| (o, true));
        }
        self.shadowed = None;
    }

    /// The queued navigation, and whether a script asked for it (so the page is its
    /// initiator).
    fn take(&mut self) -> Option<(NavigationOptions, bool)> {
        self.shadowed = None;
        self.entry.take()
    }

    /// `location.href = url`, from the host: the same slot as a script's form submit.
    pub(crate) fn go(&mut self, url: url::Url) {
        self.shadowed = None;
        self.entry = Some((NavigationOptions::new(url, None, 0), true));
    }
}

/// Guard from [`NavQueue::enter_script`].
pub(crate) struct ScriptScope {
    q: Arc<Mutex<NavQueue>>,
    prev: bool,
}

impl Drop for ScriptScope {
    fn drop(&mut self) {
        lock(&self.q).in_script = self.prev;
    }
}

/// Blitz's side of link clicks and form submits: queue only; the engine navigates through
/// the [`Net`] once event dispatch is over.
struct QueueNav(Arc<Mutex<NavQueue>>);

impl NavigationProvider for QueueNav {
    fn navigate_to(&self, options: NavigationOptions) {
        lock(&self.0).push(options);
    }
}

#[cfg(test)]
#[test]
fn a_nested_host_call_leaves_the_outer_one_marked_as_the_pages() {
    let q = Arc::new(Mutex::new(NavQueue::default()));
    let nav = QueueNav(q.clone());
    let go =
        |u: &str| nav.navigate_to(NavigationOptions::new(url::Url::parse(u).unwrap(), None, 0));
    let outer = NavQueue::enter_script(&q);
    {
        let _inner = NavQueue::enter_script(&q);
    }
    go("http://10.0.0.1/");
    assert!(
        lock(&q).take().unwrap().1,
        "the outer call's navigation is the script's"
    );
    // A panic inside a nested call restores too.
    let q2 = q.clone();
    let _ = std::thread::spawn(move || {
        let _inner = NavQueue::enter_script(&q2);
        panic!("script");
    })
    .join();
    go("http://10.0.0.2/");
    assert!(lock(&q).take().unwrap().1);
    drop(outer);
    go("http://t/");
    assert!(
        !lock(&q).take().unwrap().1,
        "outside any call it is the user's"
    );
}

#[cfg(test)]
#[test]
fn the_navigation_queue_keeps_the_newest_only() {
    let q = Arc::new(Mutex::new(NavQueue::default()));
    let nav = QueueNav(q.clone());
    for i in 0..10_000 {
        let url = url::Url::parse(&format!("http://t/{i}")).unwrap();
        nav.navigate_to(NavigationOptions::new(url, None, 0));
    }
    let (options, scripted) = lock(&q).take().unwrap();
    assert_eq!(options.url.as_str(), "http://t/9999");
    assert!(!scripted);
    assert!(lock(&q).take().is_none());
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

enum Pending {
    /// The main document. `push_from` is the page to put on the history stack when the
    /// new document commits.
    Document { push_from: Option<String> },
    /// A subresource, with the order it was requested in (`Engine::next_order`).
    Resource(String, Box<dyn NetHandler>, u64),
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
    /// Pages [`back`](Self::back) left, newest last, for `forward`. A new navigation empties it.
    forward: Vec<String>,
    /// `title()` of the shown document, until the next tick that changes something.
    title: std::cell::RefCell<Option<Option<String>>>,
    nav: Arc<Mutex<NavQueue>>,
    touch: Option<Touch>,
    fling: Option<Fling>,
    /// The scroll row the panel shows after the last render.
    shown_scroll: i64,
    /// The document the panel shows after the last render (Blitz's document id), for
    /// [`FrameKind::Navigation`](crate::FrameKind::Navigation).
    shown_doc: Option<usize>,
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
    /// Resolves that restyled and laid out (`resolves`).
    #[cfg(test)]
    resolves: usize,
    /// Cut checks that walked the tree (`count_cut_walks`).
    #[cfg(test)]
    cut_walks: usize,
    /// What the facade held charged after the last host call (page terms and script charge),
    /// and each cut check after one (`ledger_checks`).
    #[cfg(test)]
    held_at_host: usize,
    #[cfg(test)]
    rises: Vec<(usize, usize)>,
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
    /// Images held while the batch is open (`image_batch`), delivered together when it closes.
    /// Their bytes are the engine's, not the page's, until then (`Measured::held`).
    held: Vec<Held>,
    /// The next request's place in request order: images held for the batch are planned in
    /// it, which for a parsed page is document order (Blitz requests them as it parses).
    next_order: u64,
    /// Encoded bytes of the held images not delivered yet: alive, off the ledger, and taken
    /// off every other room.
    held_waiting: usize,
    /// The page's first images are held for a joint plan (`close_image_batch`): from the
    /// document's start until it was cut once and every request so far answered, or
    /// `CUT_WAIT_MS` passed. Paint does not wait for it.
    image_batch: bool,
    /// Restyle/relayout needed.
    dirty: bool,
    /// The document runs animations: the next frame (`FRAME_MS` of clock after `resolved_at`)
    /// restyles and relays out again. Not `dirty`: a tick sooner has nothing new to show, and
    /// a page that animates for good (a spinner left on a page cut short) resolved and walked
    /// the tree twice per tick.
    animating: bool,
    resolved_at: f64,
    /// The next render redraws the whole screen.
    full: bool,
    /// Damaged page rects since the last render.
    damage: Vec<PageRect>,
    bounds: Bounds,
    /// A script host runs (`ScriptHost::enabled`); without one, no script code runs.
    scripts_on: bool,
    /// The host runs module scripts and inserted ones (`ScriptHost::modules`, feature
    /// `js-modules`).
    script_modules: bool,
    /// The current document's scripts (docs/js/j2-design.md).
    js: JsPage,
    /// Lines for the board's log, drained by `Browser`.
    logs: Vec<LogLine>,
    /// Milliseconds spent in host calls in this tick, against `Limits::js_tick_ms`.
    js_ms: f64,
    /// The script engine's heap, from the host: its live bytes share the page budget.
    meter: JsMeter,
    /// The cut check wants the host to collect garbage before it cuts for live JS bytes; and
    /// it did already in this tick.
    gc_wanted: bool,
    gc_tried: bool,
    /// The bound on what text typed into a field since the last check lays out
    /// (`room_for_typing`): the scripts' room leaves it until a check counts the field.
    typed: usize,
    /// A field's text changed since the last check (typed, deleted): a check counts the page,
    /// at most once per `FRAME_MS` of clock after `typed_at` (the last such check).
    typed_check: bool,
    typed_at: f64,
    /// The JS heap's bytes after the last collection a refused keystroke ran
    /// (`room_for_typing`), which paces the next.
    typing_gc_at: Option<usize>,
    /// A field's text changed since the last check or recount: a refused keystroke recounts.
    typed_recount: bool,
    /// The measured-bytes check's state for the current document (ADR 0030).
    measured: measured::Measured,
    start: Instant,
    renderer: Option<(u16, u16, VelloCpuImageRenderer)>,
    rgba: Vec<u8>,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            doc: None,
            url: None,
            current: None,
            history: Vec::new(),
            forward: Vec::new(),
            title: std::cell::RefCell::new(None),
            nav: Arc::default(),
            touch: None,
            fling: None,
            shown_scroll: 0,
            shown_doc: None,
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
            #[cfg(test)]
            resolves: 0,
            #[cfg(test)]
            held_at_host: 0,
            #[cfg(test)]
            rises: Vec::new(),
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
            held_waiting: 0,
            next_order: 0,
            image_batch: false,
            dirty: false,
            animating: false,
            resolved_at: 0.0,
            full: true,
            damage: Vec::new(),
            bounds: Bounds::default(),
            scripts_on: false,
            script_modules: false,
            js: JsPage::default(),
            logs: Vec::new(),
            js_ms: 0.0,
            meter: JsMeter::default(),
            gc_wanted: false,
            gc_tried: false,
            typed: 0,
            typed_check: false,
            typed_at: f64::NEG_INFINITY,
            typing_gc_at: None,
            typed_recount: false,
            measured: measured::Measured::default(),
            start: Instant::now(),
            renderer: None,
            rgba: Vec::new(),
        }
    }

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
            && !self.image_batch
            && lock(&self.queue).is_empty()
            && !self.dirty
            && !self.alloc_waiting()
            && !self.animating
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

    /// Bytes outside the page that the board's heap reading includes now: the strip cache
    /// (`Raster`, which the engine reads again at each tick and render) and the keyboard. The
    /// measured check leaves them out.
    pub fn set_outside(&mut self, strips: usize, keyboard: usize) {
        self.measured.strips = strips;
        self.measured.keyboard = keyboard;
    }

    /// What the `Net` and the store hold now, which the reading leaves out (`Net::held_bytes`,
    /// `BlobStore::held_bytes`), and the host's requests in flight. Called immediately before
    /// each read site that can reach the net: the engine does not keep it between calls, so the
    /// reading takes the figures as they were then.
    pub(super) fn sample_held(&mut self, net: &mut dyn EngineNet) {
        if self.config.heap.is_some() {
            self.measured.net_held = net.held_bytes();
            self.measured.store_held = net.store().held_bytes();
            self.measured.store_busy = net.store().in_flight_bytes();
            self.measured.host_requests = net.host_requests();
        }
    }

    /// What the C side takes for the page's connections in flight, which the count cannot see:
    /// on the spending side of the budget, never in `made`.
    pub(super) fn connection_charge(&self) -> usize {
        let open = self.pending.len()
            + self.js.script_reqs.len()
            + self.js.streams.len()
            + self.measured.host_requests;
        open * self.config.limits.connection_bytes
    }

    /// The scenario tests' model of the heap reads what the estimate says the page made
    /// (`scenario_tests`): refresh it before each reading.
    #[cfg(test)]
    pub(super) fn refresh_model(&self) {
        let est = if self.cut.as_ref().is_some_and(|c| !c.styled) {
            self.ledger
        } else {
            // `made` less the meter: the model reads the meter's bytes itself.
            self.made() - self.meter.used()
        };
        crate::scenario_tests::model::refresh(self.doc.as_ref(), est, self.measured.outside());
    }

    #[cfg(not(test))]
    pub(super) fn refresh_model(&self) {}

    /// A check is due for text typed into a field: `FRAME_MS` of clock after the last one (or
    /// a clock that went back). Keystrokes between are charged by their bound.
    pub(super) fn typing_due(&self) -> bool {
        let since = self.now_ms() - self.typed_at;
        self.typed_check && !(0.0..FRAME_MS).contains(&since)
    }

    /// An animating document's next frame is due: `FRAME_MS` of clock since its last resolve,
    /// or a clock that went back.
    fn frame_due(&self) -> bool {
        let since = self.now_ms() - self.resolved_at;
        self.animating && !(0.0..FRAME_MS).contains(&since)
    }

    pub fn tick<H: ScriptHost, P: PanelPixel>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        pix: &mut Raster<P>,
    ) -> bool {
        self.js_ms = 0.0;
        self.measured.strips = pix.cache_bytes();
        self.measured.strip = pix.strip_bytes();
        self.measured.next_tick();
        self.unpark();
        // A gesture ends the wait once, at its start: a finger held on a heap that stays
        // short must not ask for a frame at every tick.
        let input = self.touch.is_some() || self.fling.is_some();
        if input && !std::mem::replace(&mut self.measured.input_active, true) {
            self.cancel_wait();
        }
        self.measured.input_active = input;
        // A rect left over a strip that prefetch had not filled: when the scroll is over the
        // frame redoes it once, whether or not prefetch runs (it may be refused).
        if !self.scrolling() && std::mem::take(&mut self.measured.fixed_left) {
            self.fixed_dirty = true;
        }
        self.step_fling();
        let mut delivered = false;
        while let Some((id, result)) = net.poll() {
            match self.pending.remove(&id) {
                Some(Pending::Document { push_from }) => {
                    timed(Phase::Parse, || self.on_document(result));
                    #[cfg(feature = "alloc-tag")]
                    crate::phase::mark(crate::phase::Mark::Parsed);
                    self.commit_history(push_from);
                }
                Some(Pending::Resource(url, handler, order)) => {
                    self.measured.active = true;
                    self.deliver(&url, handler, result, order);
                    delivered = true;
                }
                None => {
                    self.measured.active = true;
                    self.script_response(net, host, id, result);
                }
            }
        }
        while let Some((id, result)) = net.next_host() {
            self.measured.active = true;
            self.script_response(net, host, id, result);
        }
        // Streams after the requests: an event is for a stream of the page that is current.
        while let Some((id, event)) = net.poll_stream() {
            self.measured.active = true;
            self.stream_event(net, host, id, event);
        }
        delivered |= self.forward_requests(net);
        if self.image_batch_due() {
            self.close_image_batch();
            delivered = true;
        }
        self.sample_held(net);
        // A rise of what the reading holds beyond what the page made marks the page dirty.
        self.measure();
        if delivered {
            // M0 never tested what damage an image or stylesheet load marks; redraw all.
            self.full = true;
            self.dirty = true;
        }
        self.gc_tried = false;
        if self.dirty || self.frame_due() || self.typing_due() {
            self.sample_held(net);
            self.resolve();
        }
        if std::mem::take(&mut self.gc_wanted) {
            // The cut check found the live JS bytes in the page's way: collect, check again.
            let t0 = Instant::now();
            host.gc();
            self.js_ms += t0.elapsed().as_secs_f64() * 1000.0;
            self.gc_tried = true;
            self.sample_held(net);
            self.resolve();
        }
        if self.scripts_on {
            self.run_scripts(net, host);
        }
        if std::mem::take(&mut self.reveal) {
            self.scroll_focus_into_view();
        }
        self.evict_for_block(pix);
        self.sample_held(net);
        if !self.growth_refused() && self.paint_gate() {
            let before = pix.cache_bytes();
            self.prefetch(pix);
            self.measured.strips = pix.cache_bytes();
            self.sample_held(net);
            self.painted(self.measured.strips != before);
        } else {
            self.evict_for_block(pix);
        }
        self.measured.active = false;
        let changed = self.has_damage();
        if changed {
            self.title.replace(None);
        }
        changed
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
        crate::dom::document_element_by_id(doc, id).map(|n| NodeHandle::from_raw(n.as_u64()))
    }

    /// The text of the document's first `<title>`, whitespace collapsed; `None` without one
    /// or when it is blank.
    pub fn title(&self) -> Option<String> {
        if let Some(cached) = self.title.borrow().as_ref() {
            return cached.clone();
        }
        let title = self.read_title();
        self.title.replace(Some(title.clone()));
        title
    }

    /// The first HTML `<title>` (an SVG `<title>` is a tooltip, not the document's).
    fn read_title(&self) -> Option<String> {
        let doc = self.doc.as_ref()?;
        let ids = doc.query_selector_all("title").ok()?;
        let id = ids.into_iter().find(|&id| {
            doc.get_node(id)
                .and_then(Node::element_data)
                .is_some_and(|e| e.name.ns == blitz_dom::ns!(html))
        })?;
        let text = doc.get_node(id)?.text_content();
        let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!title.is_empty()).then_some(title)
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

    #[cfg(feature = "alloc-tag")]
    pub fn page_counts(&self) -> Option<crate::cost::PageCounts> {
        self.doc.as_ref().map(crate::cost::page_counts)
    }

    #[cfg(all(feature = "alloc-tag", feature = "shadow-dom"))]
    pub fn shadow_counts(&self) -> Option<crate::cost::ShadowCounts> {
        let mut c = self.doc.as_ref().map(crate::cost::shadow_counts)?;
        c.sheet_charge = self.js.dom.sheet_bytes;
        c.styles_charge = self.js.dom.shadow_styles;
        Some(c)
    }

    /// The page's layout ledger and the script writes' charge (`DomState::charge`).
    #[cfg(feature = "alloc-tag")]
    pub fn charges(&self) -> (usize, usize) {
        (self.ledger, self.js.dom.charge())
    }

    /// The ledger's layout terms by name (`cost::term_costs` of the page's counts, the slab)
    /// and the script charge's parts, for measurement tools.
    #[cfg(feature = "alloc-tag")]
    pub fn charge_split(&self) -> Vec<(&'static str, usize)> {
        let Some(doc) = self.doc.as_ref() else {
            return Vec::new();
        };
        let st = &self.js.dom;
        let mut v = crate::cost::term_costs(&crate::cost::page_counts(doc));
        v.push((
            "slab",
            crate::cost::slab_cost(st.parsed + st.slab_extra, st.parsed, doc),
        ));
        let mut detached_nodes = 0;
        for &r in &st.roots {
            let mut stack = vec![r];
            while let Some(id) = stack.pop() {
                if let Some(n) = doc.get_node(id) {
                    detached_nodes += 1;
                    crate::dom::push_children(doc, n, &mut stack);
                }
            }
        }
        v.extend([
            ("s.detached", st.detached),
            ("s.detached_roots", st.roots.len()),
            ("s.detached_nodes", detached_nodes),
            ("s.written2", 2 * st.written_connected),
            ("s.written_nodes", st.written.len()),
            ("s.fresh", st.fresh),
            ("s.cssom", st.cssom_bytes),
            ("s.styles", st.styles.bytes),
            ("s.slots_total", doc.tree().len()),
        ]);
        #[cfg(feature = "shadow-dom")]
        v.extend([
            ("s.sheets", st.sheet_bytes),
            ("s.shadow_styles", st.shadow_styles),
        ]);
        v
    }

    /// `cost::hidden_kinds` of the page, for measurement tools.
    #[cfg(feature = "alloc-tag")]
    pub fn hidden_kinds(&self) -> Vec<(&'static str, usize, usize)> {
        self.doc
            .as_ref()
            .map_or(Vec::new(), crate::cost::hidden_kinds)
    }

    /// The ledger's terms now, for measurement tools (feature `alloc-tag`).
    #[cfg(feature = "alloc-tag")]
    pub fn ledger_terms(&self) -> crate::cost::LedgerTerms {
        let used = self.meter.used();
        crate::cost::LedgerTerms {
            page_heap: self.config.limits.page_heap,
            rules: self.rules,
            images: self.images,
            laid: self.js.dom.laid,
            charge: self.js.dom.charge(),
            css_reserve: self.css_reserve,
            js_reserve: self.js.reserve,
            note: if self.cut.as_ref().is_some_and(|c| c.noted) {
                0
            } else {
                crate::cost::note_room(self.js.dom.laid_glyphs)
            },
            js_used: used,
            js_limit: self.meter.limit(),
            slack: if self.js.ran {
                crate::script::js_slack(used)
            } else {
                0
            },
            crossing2: if self.js.ran {
                2 * self.js.dom.crossing.get()
            } else {
                0
            },
        }
    }

    /// Forget the RGBA canvas, as a heap that took it back (tests of allocation failure).
    #[cfg(test)]
    pub fn drop_canvas(&mut self) {
        self.rgba = Vec::new();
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

    /// Cuts made on this page.
    #[cfg(test)]
    pub fn cuts_for_test(&self) -> u32 {
        self.measured.cuts
    }

    /// The page's bytes by the reading now.
    #[cfg(test)]
    pub fn real_for_test(&mut self) -> usize {
        self.measure().map_or(0, |r| r.real)
    }

    #[cfg(test)]
    pub fn script_room_for_test(&mut self) -> usize {
        self.script_room()
    }

    /// Images shown and images that got the placeholder on this page.
    #[cfg(any(test, feature = "alloc-tag"))]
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

    /// The cut checks that counted more than the facade held after the host call before them:
    /// (held, counted).
    #[cfg(test)]
    pub fn ledger_rises(&self) -> Vec<(usize, usize)> {
        self.rises.iter().copied().filter(|(h, l)| l > h).collect()
    }

    /// Each cut check after a host call: what the facade held, what the check counted.
    #[cfg(test)]
    pub fn ledger_checks(&self) -> &[(usize, usize)] {
        &self.rises
    }

    /// The bound held for text typed since the last check.
    #[cfg(test)]
    pub fn typed_charge(&self) -> usize {
        self.typed
    }

    /// The page's bytes by the board's reading and what the estimate says it made, without
    /// touching the check's state (feature `alloc-tag`, for `tools/measure`'s flatness test).
    #[cfg(feature = "alloc-tag")]
    pub fn measured_bytes(&self) -> Option<(usize, usize)> {
        let own = self.own_bytes()?;
        let base = self.measured.base?.min(own);
        Some((measured::real_from(own, base), self.made()))
    }

    /// The bytes the engine reports as its own (held images), for the holders' tests.
    #[cfg(test)]
    pub fn held_by_the_engine(&self) -> usize {
        self.measured.held.bytes()
    }

    /// Resolves (restyle and layout) since the engine was made.
    #[cfg(test)]
    pub fn resolves(&self) -> usize {
        self.resolves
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

    /// Whether the next render redraws the whole page.
    #[cfg(test)]
    pub fn full_redraw_due(&self) -> bool {
        self.full
    }

    /// One resolve (restyle, the cut check, layout), as a tick runs it.
    #[cfg(test)]
    pub fn resolve_for_test(&mut self) {
        self.resolve();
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
