//! Web renderer for ESP-IDF std targets (ESP32-P4 first, then S3), built on Servo components via Blitz.
//!
//! Scope: HTML/CSS rendering, and a hook for a script engine ([`ScriptHost`], set with
//! [`Browser::with_scripts`]); without one, pages run no scripts. Engine-neutral, no ESP
//! dependencies.
//!
//! One [`Browser`] runs on one thread (ADR 0003): [`Browser::load`] starts a navigation,
//! [`Browser::tick`] drains network completions and restyles/relayouts, and
//! [`Browser::render`] re-rasterizes only what changed, in horizontal bands, as RGB565 or in
//! another panel pixel format ([`PanelPixel`], [`Browser::with_format`]). A device loop can
//! instead call [`Browser::present`] with a [`Panel`] backend, which also refreshes e-paper
//! per a [`RefreshPolicy`] and never waits on the panel.
//! Touch input ([`Browser::touch`]) taps, drags and flings, or flips pages
//! ([`ScrollMode::Page`]); scrolling copies rows from a cache of rasterized strips that
//! [`Browser::tick`] keeps filled.
//! While a text field has focus, an on-screen keyboard is drawn over the bottom of the screen
//! ([`Config::keyboard`]).
//!
//! ```no_run
//! use embedded_browser::{Browser, Config, FileNet};
//!
//! let mut fb = vec![0u16; 1024 * 600];
//! let mut browser = Browser::new(Config::default(), FileNet::default());
//! browser.load("file:///sd/index.html");
//! while !browser.is_idle() {
//!     browser.tick();
//! }
//! let damage = browser.render_raw(&mut fb, 1024);
//! for rect in damage.iter() {
//!     // push `rect` of `fb` to the panel
//! }
//! ```

pub mod alloc;
#[cfg(feature = "bench")]
pub mod bench;
mod blob;
mod cache;
mod computed;
mod cookies;
mod cost;
mod dom;
mod encoding;
mod engine;
mod events;
pub mod fixture;
#[cfg(feature = "store-folder")]
mod folder_store;
mod gif_scaled;
mod jpeg;
mod keyboard;
mod net;
mod panel;
mod phase;
mod pixel;
mod png_scaled;
mod psl;
mod psl_data;
mod route;
mod script;
mod shrink;
mod strips;
#[cfg(feature = "svg")]
mod svg_check;
mod thread_store;
mod tiered_store;
mod webp;
mod webp_lossless;
mod wire;
#[cfg(test)]
use engine::CUT_SHORT_ID;

/// Hooks and counters for tools/measure and the speed suite. Not part of the API: it can
/// change without notice.
#[doc(hidden)]
#[cfg(any(feature = "alloc-tag", feature = "bench"))]
pub mod instrument {
    #[cfg(all(feature = "alloc-tag", feature = "shadow-dom"))]
    pub use crate::cost::ShadowCounts;
    /// Load phase timers (feature `bench`, docs/m1/p4-speed-estimate.md).
    #[cfg(feature = "bench")]
    pub use crate::phase::{Phase, take as take_phases};
    /// Heap attribution (feature `alloc-tag`, docs/m1/heap.md).
    #[cfg(feature = "alloc-tag")]
    pub use crate::{
        cost::{
            LedgerTerms, PageCounts, SLOT_BYTES, inline_sheets_cost, page_sheet_cost, term_costs,
        },
        engine::CUT_SHORT_ID,
        phase::{Mark, ON_MARK},
        strips::STRIP_ALLOC,
    };
}

#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod cut_doc_tests;
#[cfg(test)]
mod desktop_tests;
#[cfg(test)]
mod image_plan_tests;
#[cfg(test)]
mod image_tests;
#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod keyboard_tests;
#[cfg(test)]
mod measured_tests;
#[cfg(test)]
mod net_tests;
#[cfg(test)]
mod panel_tests;
#[cfg(test)]
mod responsive_tests;
#[cfg(test)]
mod scenario_tests;
#[cfg(test)]
mod script_tests;
#[cfg(test)]
mod scroll_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(all(test, feature = "svg"))]
mod svg_image_tests;
#[cfg(all(test, feature = "svg-path", not(feature = "svg")))]
mod svg_path_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod testalloc;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod truncate_tests;

pub use blob::{BlobStore, Class, Lookup, NoStore, PinnedBlob, Put, StoreSecret};
pub use computed::{StyleCache, style_cascades};
pub use embedded_graphics_core;
#[cfg(feature = "shadow-dom")]
pub use events::SheetHandle;
pub use events::{
    Cursor, DomEvent, EventKind, EventSink, Key, Modifiers, NodeHandle, Outcome, TouchEvent,
};
#[cfg(feature = "store-folder")]
pub use folder_store::FolderStore;
pub use net::{
    FileNet, Method, Net, NetError, PRIVATE_REFUSED, ReqId, Request, Response, is_private_ip,
    is_private_url, resolve_public,
};
pub use net::{Message, StreamEvent, StreamKind};
pub use panel::{
    Area, FrameKind, GhostBudget, PROGRESS_MS, Panel, PanelCaps, PanelKind, Presented, Refresh,
    RefreshArea, RefreshMs, RefreshPolicy, SETTLE_MS, Shape,
};
pub use pixel::PanelPixel;
pub use script::{
    CssRule, Dom, DomError, DomRect, HostCx, HostNet, JsMeter, LogLevel, LogLine, Mutation,
    Mutations, NoScripts, NodeKind, PageScript, Pseudo, ScriptHost, ScriptPolicy, js_slack,
};
pub use thread_store::ThreadStore;
pub use tiered_store::TieredStore;

/// Whether a script on `page` may reach `target` (the rule `fetch` uses): same scheme, host and
/// port, `http(s)` only: a `file:` page is an opaque origin and reaches nothing.
pub fn same_origin(page: &str, target: &str) -> bool {
    dom::same_origin_str(page, target)
}

use embedded_graphics_core::draw_target::DrawTarget;
use embedded_graphics_core::pixelcolor::Rgb565;
use embedded_graphics_core::prelude::{Point, Size};
use embedded_graphics_core::primitives::Rectangle;

use crate::keyboard::{Action, Keyboard};

/// Screen and engine settings.
#[derive(Clone, Debug)]
pub struct Config {
    /// Screen width in pixels (CSS px at scale 1).
    pub width: u16,
    /// Screen height in pixels.
    pub height: u16,
    /// The device pixel ratio responsive images (`srcset`, `<picture>`) are chosen for: the
    /// smallest candidate with at least this many image pixels per CSS pixel. 1 on the panels,
    /// where a CSS pixel is a screen pixel. Layout and paint stay at scale 1 whatever it is.
    pub device_pixel_ratio: f32,
    /// Height of a raster band. Each band is painted separately, so the raster buffer is
    /// `width * band_height` pixels instead of a full frame (ADR 0002).
    pub band_height: u16,
    /// Rows of page kept in the strip cache above and below the screen. The cache is
    /// framebuffer-class memory (PSRAM on the device) and counts against the device's memory
    /// beside the engine heap: the CI gate holds the engine heap to 12 MB and engine plus
    /// cache to 18 MB (docs/m1/heap.md). Set it per board: the default 600 is 3.8 MB at
    /// 1024x600, 800x480 with 600 is about 2.7 MB, which is too much for an 8 MB chip. 0
    /// caches only the screen, which still scrolls but fills strips as it goes. Unused under
    /// [`ScrollMode::Page`], whose margin is one flip ([`cache_margin`](Self::cache_margin)).
    pub strip_margin: u16,
    /// How far a finger may move, in pixels, and still be a tap.
    pub tap_slop: u16,
    /// Resource caps; content over a cap becomes a placeholder.
    pub limits: Limits,
    /// Show an on-screen keyboard while a text field has focus. Turn it off for boards and
    /// hosts with a physical keyboard; [`Browser::text_input`] and [`Browser::key`] work
    /// either way. While it shows, the page's viewport is [`keyboard_height`](Self::keyboard_height)
    /// shorter and the keyboard's pixels cost [`Browser::keyboard_bytes`] of heap.
    pub keyboard: bool,
    /// Which pages run their scripts, given a [`ScriptHost`] ([`Browser::with_scripts`]).
    /// Every page by default; a page that runs scripts is cut with
    /// [`Limits::js_heap`] held back (docs/js/j2-design.md, section 0).
    pub scripts: ScriptPolicy,
    /// While a finger drags the page, a [`Browser::tick`] is part of a frame that scrolls,
    /// and the frame should be just the blit from the strip cache. Such a tick rasterizes a
    /// missing band only if the last band took at most this many microseconds. The default 0
    /// never does: the bands that entered the cache window are rasterized by the ticks after
    /// the finger stops (or between frames, in a tick with no move), one per tick. A fling
    /// still rasterizes one band per tick. A loop with frame time to spare can raise it.
    pub scroll_raster_budget_us: u32,
    /// How faithfully effects are painted (docs/adr/0015-paint-fidelity.md). [`PaintQuality::Exact`]
    /// by default; [`PaintQuality::Simplified`] is for hardware that misses the speed targets.
    pub paint_quality: PaintQuality,
    /// How a swipe scrolls: the page follows the finger ([`ScrollMode::Drag`], the default)
    /// or flips by a screen ([`ScrollMode::Page`], for e-paper).
    pub scroll: ScrollMode,
    /// A secret of this device for what the [`BlobStore`] keeps that runs as code (compiled
    /// scripts, docs/js/j2-design.md section 7): its first half keys the entries, its second
    /// authenticates them, so a card written elsewhere cannot run code here. Make it once
    /// with the hardware RNG and keep it in NVS. `None` (the default): no compiled code is
    /// kept, scripts are compiled at every load.
    pub store_secret: Option<StoreSecret>,
    /// The one user agent: the `User-Agent` header of every `http(s)` and `ws(s)` request (the
    /// core adds it, so each [`Net`] sends it as given) and `navigator.userAgent` in scripts.
    /// Looks like Chrome so sites send their modern pages ([`DEFAULT_USER_AGENT`]).
    pub user_agent: String,
    /// The IANA name of the user's time zone, the default zone of `Intl.DateTimeFormat` and
    /// `Date.prototype.toLocale*String` (feature `js-intl`). The board sets it; an unknown name
    /// falls back to `UTC`. `Date`'s own local time still follows the C library's `TZ`.
    pub time_zone: String,
    /// The board's counting allocator (ADR 0030): the engine's own Rust bytes (the engine,
    /// Blitz, QuickJS, the board's buffers; not C's). With it, the page budget is also checked
    /// against the bytes the page really holds, which the estimate may not have charged: before
    /// each layout, after it, before each script call and before each paint, the page is cut
    /// (or script writes refused, or a paint held) as when the estimate passes the budget. Make
    /// it with [`counting_allocator!`]. `None` (the default): the estimate alone.
    pub heap: Option<alloc::HeapHooks>,
    /// What ESP-IDF's per-capability free sizes say (docs/js/measured-redesign.md, "The alarm"):
    /// below a soft line the engine refuses growth, below a hard line it cuts the page, both
    /// only for what the count above cannot see. `None` (the default): no alarm.
    pub heap_alarm: Option<fn() -> alloc::HeapAlarm>,
}

/// The default [`Config::user_agent`]: Chrome's form with this crate's version at the end.
pub const DEFAULT_USER_AGENT: &str = concat!(
    "Mozilla/5.0 (X11; Linux) AppleWebKit/537.36 (KHTML, like Gecko) ",
    "Chrome/140.0.0.0 Safari/537.36 embedded-browser/",
    env!("CARGO_PKG_VERSION")
);

/// How a swipe scrolls the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollMode {
    /// The page follows the finger and flings on release.
    #[default]
    Drag,
    /// Nothing moves while the finger is down. On release, a vertical swipe over 1/8 of the
    /// screen flips by the screen less `overlap` rows, clamped to the page; there is no
    /// fling. The strip cache holds the previous and the next page, so a flip is a blit.
    /// For panels on which nothing moves smoothly (docs/plat/epaper.md, section 4).
    Page {
        /// Rows of the old screen still shown after a flip, to keep the reader's place.
        overlap: u16,
    },
}

impl ScrollMode {
    /// [`Page`](Self::Page) with the default overlap: a tenth of a `height`-row screen.
    pub const fn page(height: u16) -> Self {
        Self::Page {
            overlap: height / 10,
        }
    }
}

/// How faithfully effects are painted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintQuality {
    /// As the page asks, up to the one-step RGB565 rounding of the invisible tier.
    #[default]
    Exact,
    /// Visibly simpler and faster: no box or text shadows, and transitions and animations
    /// jump to their end.
    Simplified,
}

impl Config {
    /// The height of the on-screen keyboard: 40 % of the screen, in whole 16-pixel steps.
    pub fn keyboard_height(&self) -> u16 {
        Self::keyboard_height_for(self.height)
    }

    /// Rows the strip cache keeps above and below the screen: [`strip_margin`](Self::strip_margin),
    /// or under [`ScrollMode::Page`] one flip, so the cache holds the previous and next page.
    pub fn cache_margin(&self) -> u16 {
        match self.scroll {
            ScrollMode::Drag => self.strip_margin,
            ScrollMode::Page { .. } => self.page_step(),
        }
    }

    /// How far [`Browser::page_down`] and a page-mode swipe move: the screen less the
    /// overlap (a tenth of the screen under [`ScrollMode::Drag`]).
    pub fn page_step(&self) -> u16 {
        let overlap = match self.scroll {
            ScrollMode::Drag => self.height / 10,
            ScrollMode::Page { overlap } => overlap,
        };
        self.height.saturating_sub(overlap).max(1)
    }

    fn keyboard_height_for(screen_height: u16) -> u16 {
        (u32::from(screen_height) * 2 / 5 / 16 * 16) as u16
    }

    /// The most memory the strip cache can hold: the screen plus
    /// [`cache_margin`](Self::cache_margin) rows above and below, in whole bands, as RGB565.
    /// 3.8 MB at 1024x600 with 32-pixel bands and the default margin. Half of it for the
    /// one-byte gray formats ([`PanelPixel`]).
    pub fn strip_cache_bytes(&self) -> usize {
        self.strip_cache_pixels() * 2
    }

    /// [`strip_cache_bytes`](Self::strip_cache_bytes) in pixel format `P`: the same for
    /// RGB565, half for the gray formats, twice for [`Rgb888`](embedded_graphics_core::pixelcolor::Rgb888).
    pub fn strip_cache_bytes_in<P: PanelPixel>(&self) -> usize {
        self.strip_cache_pixels() * std::mem::size_of::<P::Px>()
    }

    fn strip_cache_pixels(&self) -> usize {
        let rows = usize::from(self.height) + 2 * usize::from(self.cache_margin());
        let band = usize::from(self.band_height.max(1));
        (rows.div_ceil(band) + 1) * band * usize::from(self.width)
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            width: 1024,
            height: 600,
            device_pixel_ratio: 1.0,
            band_height: 32,
            strip_margin: 600,
            tap_slop: 10,
            limits: Limits::default(),
            keyboard: true,
            scripts: ScriptPolicy::All,
            scroll_raster_budget_us: 0,
            paint_quality: PaintQuality::Exact,
            scroll: ScrollMode::Drag,
            store_secret: None,
            user_agent: DEFAULT_USER_AGENT.into(),
            time_zone: "UTC".into(),
            heap: None,
            heap_alarm: None,
        }
    }
}

/// Caps that turn oversized content into placeholders instead of exhausting the heap.
#[derive(Clone, Debug)]
pub struct Limits {
    /// HTML document body. Over the cap the download is cut there (`Request::truncate`) and the
    /// page shows its first part with a note; an adapter that refuses it with `TooLarge` gets
    /// a placeholder.
    pub document_bytes: usize,
    /// Stylesheets, fonts and other non-image subresources. Over the cap, the resource is
    /// dropped (an oversized stylesheet does not apply).
    pub subresource_bytes: usize,
    /// Encoded image size. Over the cap, a grey placeholder image is used.
    pub image_bytes: usize,
    /// Decoded image size in pixels, checked from the image header before decoding.
    pub image_pixels: u64,
    /// Subresource requests per document; further requests fail.
    pub subresources: usize,
    /// DOM nodes. The parse stops at this many and the page is cut short.
    pub dom_nodes: usize,
    /// Estimated engine heap of one page, in bytes, its paint included: the 12 MB engine heap
    /// minus 3 MB for the document's fixed part (0.42 MB measured, ADR 0030) and for parse peaks
    /// and page shapes the fit has not seen. The parse stops when the
    /// parsed and styled tree would pass it; once styled, the page is cut where its layout
    /// (what is shown, what makes a box, text, CSS rules) plus a reserve for images would pass
    /// it. Later stylesheets and images over it are dropped. See docs/m1/truncate.md.
    pub page_heap: usize,
    /// Cookies kept per domain; over it the oldest goes.
    pub cookies_per_domain: usize,
    /// Total size of the cookie jar (names, values, domains, paths); over it the oldest go.
    pub cookie_bytes: usize,
    /// The JS heap of a page that runs scripts: held back from [`page_heap`](Self::page_heap)
    /// by the cut (a fixed reservation, not the live heap), and the cap on the page's script
    /// sources in total. The host sets its engine's memory limit to it.
    pub js_heap: usize,
    /// One script's source, one response body for a script, one string crossing the
    /// [`Dom`] facade.
    pub script_bytes: usize,
    /// JS time per tick for timers and other queued tasks, in ms (docs/js/j2-design.md,
    /// section 1). Page scripts and events in the same tick count against it.
    pub js_tick_ms: u32,
    /// What the C side takes per open connection of the page (a TLS session's record buffers,
    /// lwIP's and the Wi-Fi driver's), which the count of Rust's bytes cannot see: charged on
    /// the spending side of the budget for each request and stream in flight. 0 on a host.
    pub connection_bytes: usize,
}

impl Default for Limits {
    /// Sized for the P4 tier (≤12 MB peak heap). Wikipedia articles are cut at 190-360 KB
    /// of HTML, at 9.4-10.7 MB (docs/m1/truncate.md).
    fn default() -> Self {
        Self {
            document_bytes: 2 << 20,
            subresource_bytes: 512 << 10,
            image_bytes: 1 << 20,
            image_pixels: 1024 * 1024,
            subresources: 128,
            dom_nodes: 20_000,
            page_heap: 9 << 20, // 9 MB
            cookies_per_domain: 50,
            cookie_bytes: 64 << 10,
            js_heap: 3 << 19, // 1.5 MB
            script_bytes: 512 << 10,
            js_tick_ms: 30,
            connection_bytes: 0,
        }
    }
}

/// A screen rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    pub fn area(&self) -> u32 {
        u32::from(self.width) * u32::from(self.height)
    }

    pub fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x && y >= self.y && x - self.x < self.width && y - self.y < self.height
    }
}

/// The screen rectangles a [`Browser::render`] call wrote, in the order they were written.
/// Only these need to go to the panel. Rects do not overlap, except that the rects of
/// `position: fixed` boxes come last and cover what was written before.
/// The on-screen keyboard's rects come after those, on rows below the page's viewport.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DamageRects(Vec<Rect>, FrameKind);

impl DamageRects {
    /// What the page's part of the render was: a new document, a scroll, or damage.
    pub fn kind(&self) -> FrameKind {
        self.1
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Rect> {
        self.0.iter()
    }

    pub fn as_slice(&self) -> &[Rect] {
        &self.0
    }

    /// Total pixels written.
    pub fn area(&self) -> u32 {
        self.0.iter().map(Rect::area).sum()
    }

    /// Append a band's rect, merging it into the previous one when it continues it
    /// downwards with the same x span.
    fn push(&mut self, r: Rect) {
        if let Some(last) = self.0.last_mut()
            && last.x == r.x
            && last.width == r.width
            && last.y + last.height == r.y
        {
            last.height += r.height;
            return;
        }
        self.0.push(r);
    }
}

/// How the last document navigation went; see [`Browser::load_status`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadStatus {
    /// Nothing was loaded yet.
    Idle,
    /// The document is being fetched. The old page is already freed (its heap is needed for
    /// the new one): the panel keeps its last frame, and input does nothing meanwhile.
    Loading,
    /// The document arrived (HTTP status below 400) and was parsed, cut short or not.
    Loaded,
    /// The document did not load: a network error, an HTTP error status, or (from an adapter
    /// that ignores [`Request::truncate`]) a body over [`Limits::document_bytes`]. A body over
    /// it from one that honours it is `Loaded`, cut short. The page shows a message (or the server's error page).
    Failed(String),
}

/// The `Net` the engine sees: the host's, behind the core's cookies and content decoding
/// (`wire.rs`), behind the HTTP cache over the store.
macro_rules! net {
    ($self:ident) => {
        route::RouteNet {
            routes: &mut $self.routes,
            net: &mut cache::CacheNet {
                cache: &mut $self.cache,
                net: &mut wire::WireNet {
                    wire: &mut $self.wire,
                    net: &mut $self.net,
                },
                store: &mut $self.store,
            },
        }
    };
}
/// A web page on a screen, driven from one thread.
///
/// `S` is the optional [`BlobStore`] (ADR 0010): with the default [`NoStore`] nothing is
/// cached and the cache code is skipped. `H` is the optional [`ScriptHost`] (ADR 0011): with
/// the default [`NoScripts`] no page runs scripts and the script code is skipped. `P` is the
/// panel's pixel format (ADR 0012): [`Rgb565`] by default, a gray format through
/// [`with_format`](Browser::with_format).
pub struct Browser<
    N: Net,
    S: BlobStore = NoStore,
    H: ScriptHost = NoScripts,
    P: PanelPixel = Rgb565,
> {
    engine: engine::Engine,
    /// The strip cache and conversion buffer, in `P`.
    raster: engine::Raster<P>,
    net: N,
    store: S,
    host: H,
    logger: Box<dyn FnMut(LogLine)>,
    cache: cache::Cache,
    wire: wire::Wire,
    /// The script host's requests in flight and their completions.
    routes: route::Routes,
    sink: Option<Box<dyn EventSink>>,
    /// The screen's size. The engine's own height is the page's viewport, which is shorter
    /// while the keyboard shows.
    screen: (u16, u16),
    /// [`Config::keyboard`].
    keyboard_enabled: bool,
    /// Present while the keyboard shows.
    keyboard: Option<Keyboard<P>>,
    /// [`Browser::present`]'s refresh count and rest timing.
    present: panel::PresentState,
}

impl<N: Net> Browser<N> {
    pub fn new(config: Config, net: N) -> Self {
        Self::with_store(config, net, NoStore)
    }
}

impl<N: Net, S: BlobStore> Browser<N, S> {
    /// Run pages' scripts in `host`, under [`Config::scripts`].
    pub fn with_scripts<H: ScriptHost>(self, host: H) -> Browser<N, S, H> {
        let mut engine = self.engine;
        engine.set_scripts(host.enabled(), host.meter(), host.modules());
        Browser {
            engine,
            raster: self.raster,
            net: self.net,
            store: self.store,
            host,
            logger: self.logger,
            cache: self.cache,
            wire: self.wire,
            routes: self.routes,
            sink: self.sink,
            screen: self.screen,
            keyboard_enabled: self.keyboard_enabled,
            keyboard: self.keyboard,
            present: self.present,
        }
    }

    /// A browser that caches HTTP(S) responses in `store`: fresh copies are served
    /// without the network, stale ones are revalidated, and [`back`](Self::back) reuses
    /// the stored page.
    ///
    /// The store also keeps the cookie jar (persistent cookies only), loaded here and
    /// written after the [`tick`](Self::tick) in which it changed. Without a store the jar
    /// lives in RAM.
    pub fn with_store(config: Config, net: N, mut store: S) -> Self {
        let mut wire = wire::Wire::new(cookies::Jar::new(
            config.limits.cookies_per_domain,
            config.limits.cookie_bytes,
        ));
        wire.user_agent.clone_from(&config.user_agent);
        let mut cache = cache::Cache::default();
        cache.user_agent.clone_from(&config.user_agent);
        if store.enabled()
            && let Some(saved) = store.get(cookies::STORE_KEY)
        {
            wire.jar.load(&saved, (wire.now)());
        }
        Self {
            screen: (config.width, config.height),
            keyboard_enabled: config.keyboard,
            raster: engine::Raster::new(&config),
            present: panel::PresentState::new(config.width, config.height),
            engine: engine::Engine::new(config),
            net,
            store,
            host: NoScripts,
            logger: Box::new(|line: LogLine| eprintln!("{:?}: {}", line.level, line.message)),
            cache,
            wire,
            routes: route::Routes::default(),
            sink: None,
            keyboard: None,
        }
    }
}

impl<N: Net, S: BlobStore, H: ScriptHost> Browser<N, S, H> {
    /// Draw in pixel format `Q` instead of RGB565: [`Gray4`](embedded_graphics_core::pixelcolor::Gray4),
    /// [`Gray2`](embedded_graphics_core::pixelcolor::Gray2) or
    /// [`BinaryColor`](embedded_graphics_core::pixelcolor::BinaryColor), for e-paper panels
    /// (ADR 0012). The strip cache and the keyboard then hold one byte per pixel. Call it on a
    /// new browser; at any later point the next render redraws everything.
    pub fn with_format<Q: PanelPixel>(self) -> Browser<N, S, H, Q> {
        let mut engine = self.engine;
        engine.invalidate();
        let raster = engine::Raster::new(engine.config());
        Browser {
            engine,
            raster,
            net: self.net,
            store: self.store,
            host: self.host,
            logger: self.logger,
            cache: self.cache,
            wire: self.wire,
            routes: self.routes,
            sink: self.sink,
            screen: self.screen,
            keyboard_enabled: self.keyboard_enabled,
            // Shown again in `Q` by the next tick or input, if a field still has focus.
            keyboard: None,
            present: self.present,
        }
    }
}

impl<N: Net, S: BlobStore, H: ScriptHost, P: PanelPixel> Browser<N, S, H, P> {
    /// Start loading `url`. Returns at once; the page appears over later [`tick`](Self::tick)s.
    /// `data:` URLs are handled internally, everything else goes through the [`Net`].
    pub fn load(&mut self, url: &str) {
        self.engine
            .set_outside(self.raster.cache_bytes(), self.keyboard_bytes());
        self.engine.load(&mut net!(self), &mut self.host, url);
        self.flush_log();
    }

    /// Where the board's log goes: console output and errors of scripts, and what the core
    /// says about them. The default prints to stderr.
    pub fn set_logger(&mut self, logger: impl FnMut(LogLine) + 'static) {
        self.logger = Box::new(logger);
    }

    fn flush_log(&mut self) {
        for line in self.engine.take_logs() {
            (self.logger)(line);
        }
    }

    /// Milliseconds until the page's next script timer is due, if any: a board loop may
    /// sleep that long when [`is_idle`](Self::is_idle). Network and stream events still come
    /// through [`tick`](Self::tick).
    pub fn next_wake(&self) -> Option<u64> {
        if !self.engine.scripts_running() {
            return None;
        }
        let now = self.engine.now_ms() as u64;
        self.host.next_wake().map(|t| t.saturating_sub(now))
    }

    /// Fix the engine clock at `ms` (feature `test-clock`): script timers, flings and key
    /// repeat then see only this time, so a test can run a simulated day.
    #[cfg(feature = "test-clock")]
    pub fn set_clock(&mut self, ms: f64) {
        self.engine.set_clock(ms);
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Drain network completions, restyle and relayout if anything changed, advance a
    /// fling, and rasterize one band of the strip cache if one is missing (while a finger
    /// drags the page, only within [`Config::scroll_raster_budget_us`]).
    /// Returns whether [`render`](Self::render) has something to draw.
    pub fn tick(&mut self) -> bool {
        let repeat = self
            .keyboard
            .as_mut()
            .and_then(|kb| kb.tick(self.engine.now_ms()));
        if let Some(action) = repeat {
            self.run(action);
        }
        self.engine
            .set_outside(self.raster.cache_bytes(), self.keyboard_bytes());
        let draw = self
            .engine
            .tick(&mut net!(self), &mut self.host, &mut self.raster);
        self.flush_log();
        if self.wire.jar.take_dirty() && self.store.enabled() {
            self.store
                .put(cookies::STORE_KEY, &self.wire.jar.encode(), Class::Data);
        }
        self.sync_keyboard();
        draw || self.keyboard.as_ref().is_some_and(Keyboard::is_dirty)
    }

    /// The outcome of the last navigation ([`load`](Self::load), a link, a form submit,
    /// [`back`](Self::back)): `Loading` until the document's response is in, then `Loaded`
    /// or `Failed(reason)`. Subresources (images, stylesheets) do not count.
    pub fn load_status(&self) -> &LoadStatus {
        self.engine.load_status()
    }

    /// Whether the document is a stored copy shown because the network failed (its status is
    /// then [`LoadStatus::Loaded`]). Back navigation to a stored copy is not stale in this
    /// sense: that is what it asks for.
    pub fn is_stale(&self) -> bool {
        self.engine.is_stale()
    }

    /// No requests in flight and nothing left to restyle or lay out. Script timers, and
    /// requests the page's scripts made, do not count: see [`next_wake`](Self::next_wake).
    pub fn is_idle(&self) -> bool {
        self.engine.is_idle()
    }

    /// Feed a touch event. While the keyboard shows, a touch that goes down on it belongs
    /// to it until the finger lifts and never reaches the page. A press and release within [`Config::tap_slop`] is a tap: it
    /// hit-tests, applies `:active`/`:hover` while down, and on release clicks (following a
    /// link, submitting a form, toggling a checkbox, focusing a text input). A touch that
    /// moves further is a drag, or under [`ScrollMode::Page`] a swipe that flips on release,
    /// and never clicks. Navigation goes through the [`Net`].
    pub fn touch(&mut self, event: TouchEvent) {
        self.present.last_input = self.engine.now_ms();
        if self.keyboard_touch(event) {
            return;
        }
        let sink = self.sink.as_mut().map(|b| &mut **b as &mut dyn EventSink);
        self.engine
            .touch(&mut net!(self), sink, &mut self.host, event);
        self.flush_log();
        self.sync_keyboard();
    }

    /// Insert text at the caret of the focused text input.
    pub fn text_input(&mut self, text: &str) {
        self.present.last_input = self.engine.now_ms();
        let sink = self.sink.as_mut().map(|b| &mut **b as &mut dyn EventSink);
        self.engine
            .text_input(&mut net!(self), sink, &mut self.host, text);
        self.flush_log();
        self.sync_keyboard();
    }

    /// Press an editing key in the focused text input.
    pub fn key(&mut self, key: Key) {
        self.key_with(key, Modifiers::default());
    }

    /// Press a key with modifiers held, for a physical keyboard: Shift with the arrows, Home
    /// and End selects, Ctrl with the arrows moves by word, Ctrl with [`Key::Char`]`('a')`
    /// selects all of the focused field. Typed text still goes through
    /// [`text_input`](Self::text_input).
    pub fn key_with(&mut self, key: Key, mods: Modifiers) {
        self.present.last_input = self.engine.now_ms();
        let sink = self.sink.as_mut().map(|b| &mut **b as &mut dyn EventSink);
        self.engine
            .key(&mut net!(self), sink, &mut self.host, key, mods);
        self.flush_log();
        self.sync_keyboard();
    }

    /// The on-screen keyboard's rectangle while it shows ([`Config::keyboard`]): it appears
    /// when a text input or textarea gets focus and goes away when focus leaves it, on the
    /// keyboard's hide key, or on a tap on the page outside the field.
    pub fn keyboard_rect(&self) -> Option<Rect> {
        self.keyboard.as_ref().map(Keyboard::rect)
    }

    /// Heap held by the keyboard's pixels while it shows, else 0. See [`Config::keyboard`].
    pub fn keyboard_bytes(&self) -> usize {
        self.keyboard.as_ref().map_or(0, Keyboard::bytes)
    }

    /// Route a touch to the keyboard. Returns whether it was taken.
    fn keyboard_touch(&mut self, event: TouchEvent) -> bool {
        let now = self.engine.now_ms();
        let Some(kb) = self.keyboard.as_mut() else {
            return false;
        };
        let action = match event {
            TouchEvent::Down(p) => {
                let r = kb.rect();
                let inside = p.x >= 0 && p.y >= 0 && r.contains(p.x as u16, p.y as u16);
                if !inside {
                    return false;
                }
                kb.press(p.x, p.y, now)
            }
            TouchEvent::Move(_) if kb.touching => None,
            TouchEvent::Up(_) if kb.touching => {
                kb.release();
                None
            }
            _ => return false,
        };
        if let Some(action) = action {
            self.run(action);
        }
        true
    }

    fn run(&mut self, action: Action) {
        match action {
            Action::Text(c) => self.text_input(c.encode_utf8(&mut [0; 4])),
            Action::Key(key) => self.key(key),
            Action::Hide => {
                self.engine.blur();
                self.sync_keyboard();
            }
        }
    }

    /// Show, retarget or hide the keyboard to match the focused field. Polled after every
    /// input and tick, so navigation and sinks that cancel a focus are covered too.
    fn sync_keyboard(&mut self) {
        if !self.keyboard_enabled {
            return;
        }
        let (w, h) = self.screen;
        match (self.engine.focused_input(), self.keyboard.as_mut()) {
            (Some((field, numeric)), None) => {
                let kb = Keyboard::new(w, h, field, numeric);
                self.engine.set_view_height(h - kb.rect().height);
                self.engine.reveal_focus();
                self.keyboard = Some(kb);
            }
            (Some((field, numeric)), Some(kb)) if kb.field != field => {
                kb.open(field, numeric);
                self.engine.reveal_focus();
            }
            (None, Some(_)) => {
                self.keyboard = None;
                self.engine.set_view_height(h);
            }
            _ => {}
        }
    }

    /// Receive every DOM event before its default action; see [`EventSink`]. With a
    /// [`ScriptHost`], the page's scripts see each event first.
    pub fn set_sink(&mut self, sink: impl EventSink + 'static) {
        self.sink = Some(Box::new(sink));
    }

    /// Shorthand for [`set_sink`](Self::set_sink) with a closure.
    pub fn on_event(&mut self, f: impl FnMut(&DomEvent, &[NodeHandle]) -> Outcome + 'static) {
        self.set_sink(f);
    }

    /// Go back to the previous page. Returns false at the start of the history. With a
    /// [`BlobStore`] the stored copy is shown without the network, whatever its age.
    pub fn back(&mut self) -> bool {
        let back = self.engine.back(&mut net!(self), &mut self.host);
        self.flush_log();
        back
    }

    pub fn can_go_back(&self) -> bool {
        self.engine.can_go_back()
    }

    /// Go to the page the last [`back`](Self::back) left, as `back` does. Returns false when
    /// there is none: a navigation after the step back drops the forward pages.
    pub fn forward(&mut self) -> bool {
        let forward = self.engine.forward(&mut net!(self), &mut self.host);
        self.flush_log();
        forward
    }

    pub fn can_go_forward(&self) -> bool {
        self.engine.can_go_forward()
    }

    /// Navigate to `url` as the user, like a tapped link: the current page goes on the
    /// history stack (an address bar; [`load`](Self::load) starts a new history instead).
    pub fn navigate(&mut self, url: &str) {
        self.engine
            .navigate_to(&mut net!(self), &mut self.host, url);
        self.flush_log();
    }

    /// Load the current page again, through the HTTP cache's freshness rules; the history
    /// is kept. Returns false when nothing was loaded yet.
    pub fn reload(&mut self) -> bool {
        let reload = self.engine.reload(&mut net!(self), &mut self.host);
        self.flush_log();
        reload
    }

    /// Stop loading the document and its subresources (the page's scripts keep their own
    /// requests). A document not yet in becomes a short note (the old page was freed when
    /// the navigation started) with [`LoadStatus::Failed`]`("stopped")`. Returns whether
    /// anything was in flight.
    pub fn stop(&mut self) -> bool {
        let stopped = self.engine.stop(&mut net!(self));
        self.flush_log();
        stopped
    }

    /// Whether a text input or textarea has focus, so keys edit it: a host with a physical
    /// keyboard scrolls the page with the arrows and Space otherwise.
    pub fn has_text_focus(&self) -> bool {
        self.engine.focused_input().is_some()
    }

    /// The cursor the page asks for at screen point `p` (a mouse over the page), from its
    /// CSS `cursor` (see [`Cursor`]). A hit test only: no hover state changes and nothing is
    /// damaged, so a host can call it on every mouse move.
    pub fn cursor_at(&self, p: Point) -> Cursor {
        self.engine.cursor_at(p)
    }

    /// The document's `<title>`, whitespace collapsed; `None` when it has none.
    pub fn title(&self) -> Option<String> {
        self.engine.title()
    }

    /// Change [`Config::device_pixel_ratio`]: the page's responsive images choose again, and
    /// fetch a larger candidate only if the one shown no longer covers.
    pub fn set_device_pixel_ratio(&mut self, ratio: f32) {
        self.engine.set_device_pixel_ratio(ratio);
    }

    /// Change the screen size, for a host whose window resizes: the page lays out again at
    /// the next [`tick`](Self::tick) and the next render redraws everything. The strip cache
    /// is rebuilt for the new width and the keyboard, if shown, is laid out again.
    pub fn resize(&mut self, width: u16, height: u16) {
        if self.screen == (width, height) {
            return;
        }
        self.screen = (width, height);
        self.keyboard = None;
        self.engine.resize(width, height);
        self.raster = engine::Raster::new(self.engine.config());
        self.present = panel::PresentState::new(width, height);
        self.sync_keyboard();
    }

    /// Make the next render write the whole screen, copying cached bands instead of
    /// rasterizing them again (unlike [`invalidate`](Self::invalidate)): for a target that
    /// lost its contents but not the page, such as a window buffer handed back empty.
    pub fn redraw(&mut self) {
        self.engine.redraw();
        if let Some(kb) = self.keyboard.as_mut() {
            kb.invalidate();
        }
    }

    pub fn element_by_id(&self, id: &str) -> Option<NodeHandle> {
        self.engine.element_by_id(id)
    }

    pub fn tag(&self, node: NodeHandle) -> Option<String> {
        self.engine.tag(node)
    }

    pub fn attr(&self, node: NodeHandle, name: &str) -> Option<String> {
        self.engine.attr(node, name)
    }

    /// A text input's text, else the `value` attribute.
    pub fn value(&self, node: NodeHandle) -> Option<String> {
        self.engine.value(node)
    }

    /// Whether a checkbox or radio button is checked.
    pub fn checked(&self, node: NodeHandle) -> Option<bool> {
        self.engine.checked(node)
    }

    /// The URL of the current document, after redirects.
    pub fn url(&self) -> Option<&str> {
        self.engine.url()
    }

    /// Scroll the page by `dy` pixels (positive moves the content up), within the page.
    /// Dragging does this too; this is for buttons, keys and tests. Returns whether the
    /// position changed.
    pub fn scroll_by(&mut self, dy: i32) -> bool {
        self.engine.scroll_by(f64::from(dy))
    }

    /// Scroll down by one page, [`Config::page_step`], within the page: for a button. In
    /// [`ScrollMode::Page`] this is the flip a swipe up makes. Returns whether it moved.
    pub fn page_down(&mut self) -> bool {
        self.present.last_input = self.engine.now_ms();
        self.engine.flip(1.0)
    }

    /// Scroll up by one page, as [`page_down`](Self::page_down) scrolls down.
    pub fn page_up(&mut self) -> bool {
        self.present.last_input = self.engine.now_ms();
        self.engine.flip(-1.0)
    }

    /// The page row at the top of the screen.
    pub fn scroll_y(&self) -> u32 {
        self.engine.scroll_y()
    }

    /// Heap currently held by the strip cache, at most [`Config::strip_cache_bytes`].
    pub fn strip_cache_bytes(&self) -> usize {
        self.raster.cache_bytes()
    }

    /// Images shown and images that got the grey placeholder on the current page, for
    /// measurement tools.
    #[doc(hidden)]
    #[cfg(feature = "alloc-tag")]
    pub fn image_counts(&self) -> (usize, usize) {
        self.engine.image_counts()
    }

    /// What the current page holds once laid out, for measurement tools.
    #[doc(hidden)]
    #[cfg(feature = "alloc-tag")]
    pub fn page_counts(&self) -> Option<instrument::PageCounts> {
        self.engine.page_counts()
    }

    /// The current page's layout ledger and script charge, for measurement tools.
    #[doc(hidden)]
    #[cfg(feature = "alloc-tag")]
    pub fn page_charges(&self) -> (usize, usize) {
        self.engine.charges()
    }

    /// The current page's Shadow DOM state, for measurement tools.
    #[doc(hidden)]
    #[cfg(all(feature = "alloc-tag", feature = "shadow-dom"))]
    pub fn shadow_counts(&self) -> Option<instrument::ShadowCounts> {
        self.engine.shadow_counts()
    }

    /// The page's bytes by the board's reading and what the estimate says it made, for
    /// measurement tools (`None` without `Config::heap`).
    #[doc(hidden)]
    #[cfg(feature = "alloc-tag")]
    pub fn measured_bytes(&self) -> Option<(usize, usize)> {
        self.engine.measured_bytes()
    }

    /// The ledger's terms by name and the script charge's parts, for measurement tools.
    #[doc(hidden)]
    #[cfg(feature = "alloc-tag")]
    pub fn charge_split(&self) -> Vec<(&'static str, usize)> {
        self.engine.charge_split()
    }

    /// What the page's `hidden` count holds, by kind, for measurement tools.
    #[doc(hidden)]
    #[cfg(feature = "alloc-tag")]
    pub fn hidden_kinds(&self) -> Vec<(&'static str, usize, usize)> {
        self.engine.hidden_kinds()
    }

    /// The page budget's terms now, for measurement tools.
    #[doc(hidden)]
    #[cfg(feature = "alloc-tag")]
    pub fn ledger_terms(&self) -> instrument::LedgerTerms {
        self.engine.ledger_terms()
    }

    /// Make the next render redraw the whole screen, e.g. after the panel lost its contents.
    /// The first render after a load is always full.
    pub fn invalidate(&mut self) {
        self.engine.invalidate();
        if let Some(kb) = self.keyboard.as_mut() {
            kb.invalidate();
        }
    }

    /// Re-raster the damaged parts of the screen into `target`. Returns the rects written.
    pub fn render<D: DrawTarget<Color = P>>(
        &mut self,
        target: &mut D,
    ) -> Result<DamageRects, D::Error> {
        self.render_with(|r, px| {
            let area = Rectangle::new(
                Point::new(r.x.into(), r.y.into()),
                Size::new(r.width.into(), r.height.into()),
            );
            target.fill_contiguous(&area, px.iter().map(|&p| P::color(p)))
        })
    }

    /// Like [`render`](Self::render), into a raw framebuffer of [`PanelPixel::Px`] (for RGB565
    /// native-endian `u16`, `r << 11 | g << 5 | b`; for gray one level per byte) of `stride`
    /// pixels per row and at least `height` rows.
    pub fn render_raw(&mut self, fb: &mut [P::Px], stride: usize) -> DamageRects {
        let (width, height) = (usize::from(self.screen.0), usize::from(self.screen.1));
        assert!(stride >= width && fb.len() >= stride * (height - 1) + width);
        let result: Result<_, std::convert::Infallible> = self.render_with(|r, px| {
            let (x, w) = (usize::from(r.x), usize::from(r.width));
            for (row, src) in px.chunks_exact(w).enumerate() {
                let start = (usize::from(r.y) + row) * stride + x;
                fb[start..start + w].copy_from_slice(src);
            }
            Ok(())
        });
        match result {
            Ok(d) => d,
        }
    }

    /// The page, then the keyboard over the bottom of the screen.
    fn render_with<E>(
        &mut self,
        mut sink: impl FnMut(Rect, &[P::Px]) -> Result<(), E>,
    ) -> Result<DamageRects, E> {
        let mut out = self
            .engine
            .render(&mut net!(self), &mut self.raster, &mut sink)
            .inspect_err(|_| {
                if let Some(kb) = self.keyboard.as_mut() {
                    kb.invalidate();
                }
            })?;
        if let Some(kb) = self.keyboard.as_mut() {
            kb.render(&mut sink, &mut out)
                .inspect_err(|_| kb.invalidate())?;
        }
        Ok(out)
    }

    #[cfg(test)]
    fn config_height_for_test(&self) -> u16 {
        self.engine.config().height
    }

    pub fn net(&self) -> &N {
        &self.net
    }

    pub fn net_mut(&mut self) -> &mut N {
        &mut self.net
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }
}
