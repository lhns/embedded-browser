//! Loading: documents and subresources in and out of the net, history and the placeholder.

use std::sync::Arc;

use blitz_dom::{BaseDocument, DocumentConfig, FontContext, StyleThreading};
use blitz_html::HtmlDocument;
use blitz_traits::navigation::NavigationOptions;
use blitz_traits::net::{Body, Bytes, NetHandler};
use blitz_traits::shell::{ColorScheme, Viewport};
use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};

use super::cut::PageCut;
use super::damage::Bounds;
use super::{Engine, Held, Pending, QueueNav, QueueNet, lock};
use crate::cost::{self, IMAGE_PIXEL, RULE_COST, count_rules};
use crate::dom;
use crate::net::{EngineNet, Method, Net, NetError, Request, Response};
use crate::script::{LogLevel, ScriptHost};
use crate::webp;
use crate::{Limits, LoadStatus};
use crate::{gif_scaled, jpeg, png_scaled};

impl Engine {
    pub fn load<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H, url: &str) {
        self.history.clear();
        self.forward.clear();
        let request = self.document_request(url);
        self.start_document(net, host, request, None);
    }

    /// A navigation the user starts outside the page (an address bar): like a tapped link,
    /// the current page goes on the history stack and the forward pages are dropped.
    pub fn navigate_to<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H, url: &str) {
        self.forward.clear();
        let request = self.document_request(url);
        let from = self.leaving();
        self.start_document(net, host, request, from);
    }

    /// The `push_from` of the document request in flight, if one is: `Some(None)` for a step
    /// through the history or a reload, `Some(Some(page))` for a navigation away from `page`.
    fn pending_from(&self) -> Option<Option<String>> {
        self.pending.values().find_map(|p| match p {
            Pending::Document { push_from } => Some(push_from.clone()),
            Pending::Resource(..) => None,
        })
    }

    /// The page a new navigation leaves, for the history: the shown one, or with a document
    /// in flight the page its navigation left (it is abandoned and never committed), or for a
    /// history step in flight the page it is going to.
    fn leaving(&self) -> Option<String> {
        match self.pending_from() {
            Some(Some(from)) => Some(from),
            Some(None) => self.url.clone(),
            None => self.current.clone(),
        }
    }

    /// Where [`back`](Self::back) would go now.
    pub(super) fn back_target(&self) -> Option<String> {
        match self.pending_from() {
            Some(Some(from)) => Some(from),
            _ => self.history.last().cloned(),
        }
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Load the page the last [`back`](Self::back) left, as `back` does (stored copy if any).
    pub fn forward<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) -> bool {
        let Some(url) = self.forward.pop() else {
            return false;
        };
        let mut request = self.document_request(url);
        request.allow_stale = true;
        let from = self.leaving();
        self.start_document(net, host, request, from);
        true
    }

    /// Load the current document's URL again (the one in flight, if a navigation is), through
    /// the HTTP cache's freshness rules: a GET, also for a POST result. History is kept.
    /// Returns false with nothing loaded.
    pub fn reload<H: ScriptHost>(&mut self, net: &mut dyn EngineNet, host: &mut H) -> bool {
        let Some(url) = self.url.clone().or_else(|| self.current.clone()) else {
            return false;
        };
        let request = self.document_request(url);
        // A navigation in flight keeps the page it left for the history.
        let from = self.pending_from().flatten();
        self.start_document(net, host, request, from);
        true
    }

    /// Stop loading: cancel the document's request and its subresources' (scripts' own
    /// requests and streams go on). A document still on its way is replaced by a note, as
    /// the old page is already freed, and the status is `Failed("stopped")`; subresources
    /// that were not in are left out of the page as if they had failed. Returns whether
    /// anything was stopped.
    pub fn stop(&mut self, net: &mut dyn EngineNet) -> bool {
        let pending: Vec<_> = self.pending.drain().collect();
        let queued: Vec<_> = std::mem::take(&mut *lock(&self.queue));
        let stopped = !pending.is_empty() || !queued.is_empty();
        for (id, p) in pending {
            net.cancel(id);
            match p {
                Pending::Document { push_from } => {
                    let url = self.url.clone().unwrap_or_default();
                    self.load_status = LoadStatus::Failed("stopped".into());
                    self.open_placeholder(&url, "Loading was stopped.");
                    self.commit_history(push_from);
                }
                Pending::Resource(url, handler, _) => handler.error(url, "stopped".into()),
            }
        }
        // Blitz waits for every handler it queued (a render-blocking stylesheet forever).
        for (request, handler) in queued {
            handler.error(request.url.to_string(), "stopped".into());
        }
        if stopped {
            self.dirty = true;
        }
        stopped
    }

    /// A GET of a document: read to `document_bytes`, then cut instead of refused.
    fn document_request(&self, url: impl Into<String>) -> Request {
        let mut request = Request::get(url, self.config.limits.document_bytes);
        request.truncate = true;
        request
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
        // Back while a navigation is in flight returns to the page it left.
        let url = match self.pending_from() {
            Some(Some(from)) => from,
            _ => {
                let Some(url) = self.history.pop() else {
                    return false;
                };
                if let Some(here) = self.leaving() {
                    self.forward.push(here);
                }
                url
            }
        };
        let mut request = self.document_request(url);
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
        (self.held_waiting, self.image_batch) = (0, false);
        self.cut = None;
        // The measured check counts the new page's bytes from here, with the old page gone.
        drop(js);
        // The renderer's own buffers are the engine's fixed part, not the page's: with the
        // check on, a fresh one is made before the reading is taken (its caches then grow with
        // the page, as its estimate holds).
        if self.config.heap.is_some() {
            let (w, h) = (self.config.width, self.config.band_height.max(1));
            self.renderer = Some((w, h, super::new_renderer(w, h)));
        }
        let (strips, keyboard, strip) = (
            self.measured.strips,
            self.measured.keyboard,
            self.measured.strip,
        );
        self.measured = Default::default();
        (
            self.measured.strips,
            self.measured.keyboard,
            self.measured.strip,
        ) = (strips, keyboard, strip);
        self.sample_held(net);
        self.measured.base = self.own_bytes();
        let url = request.url.clone();
        self.url = Some(url.clone());
        self.load_status = LoadStatus::Loading;
        self.stale = false;
        if url.starts_with("data:") {
            match decode_data_url(&url) {
                Some(body) => {
                    self.load_status = LoadStatus::Loaded;
                    self.open_document(&url, &body, false);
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

    pub(super) fn commit_history(&mut self, push_from: Option<String>) {
        if let Some(prev) = push_from {
            self.history.push(prev);
        }
    }

    /// Run the navigation a link click or form submit asked for, or (with the page as
    /// `initiator`) the one a script asked for.
    pub(super) fn navigate<H: ScriptHost>(
        &mut self,
        net: &mut dyn EngineNet,
        host: &mut H,
        options: NavigationOptions,
        initiator: Option<&str>,
    ) {
        // A `file:` document only from a `file:` page (or the user's own address bar): a link,
        // form or script on a web page must not open local files (or, on Windows, a UNC path's
        // SMB share). The page stays.
        let target_file = options.url.scheme() == "file";
        let from_file = self.current.as_deref().is_some_and(is_file_url);
        if target_file && !from_file {
            self.log(
                LogLevel::Warn,
                &format!(
                    "file: navigation from a non-file page refused: {}",
                    options.url
                ),
            );
            return;
        }
        let mut request = self.document_request(options.url.to_string());
        if let Some(page) = initiator {
            request = request.from_page(page);
        }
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
        self.forward.clear();
        let from = self.leaving();
        self.start_document(net, host, request, from);
    }

    /// Hand Blitz's queued requests to the `Net`. Returns whether any completed inline
    /// (`data:` URLs, limit rejections).
    pub(super) fn forward_requests(&mut self, net: &mut dyn Net) -> bool {
        // Below one of the board's lines no subresource starts: the requests wait in the queue
        // (the alarm is reversible, ADR 0030).
        if self.growth_refused() {
            return false;
        }
        let queued = std::mem::take(&mut *lock(&self.queue));
        let mut delivered = false;
        let limits = self.config.limits.clone();
        for (request, handler) in queued {
            let url = request.url.as_str();
            let order = self.next_order;
            self.next_order += 1;
            if url.starts_with("data:") {
                let result = decode_data_url(url)
                    .map(|body| Response::new(url, 200, body))
                    .ok_or_else(|| NetError::Failed("bad data: URL".into()));
                self.deliver(url, handler, result, order);
                delivered = true;
            } else if self.subresources >= limits.subresources {
                handler.error(url.to_owned(), "subresource limit reached".into());
                delivered = true;
            } else {
                self.subresources += 1;
                let max = limits.subresource_bytes.max(limits.image_bytes);
                let page = self.current.as_deref().unwrap_or_default();
                let id = net.fetch(Request::get(url, max).from_page(page));
                self.pending
                    .insert(id, Pending::Resource(url.to_owned(), handler, order));
            }
        }
        delivered
    }

    /// The room for a decode or an SVG parse: `page_heap` less the ledger, the reserves and the
    /// bodies alive beside it (held for the batch, `held_waiting`; held by the net and the
    /// store, `held_elsewhere`). Not used where terms differ on purpose: the batch hold check
    /// in `deliver` (the cut resets the ledger), the CSS check in `deliver` (its own reserve
    /// is what it spends), and `drop_held_over_room` and `close_image_batch` in cut.rs (the
    /// bodies they plan are not counted as waiting).
    pub(super) fn decode_room(&self) -> usize {
        (self.config.limits.page_heap).saturating_sub(
            self.ledger
                + self.held_waiting
                + self.css_reserve
                + self.js_held()
                + self.measured.held_elsewhere(),
        )
    }

    /// Pass a subresource to Blitz, applying the size caps. Images over a cap become a
    /// grey placeholder; anything else over its cap is dropped.
    pub(super) fn deliver(
        &mut self,
        url: &str,
        handler: Box<dyn NetHandler>,
        result: Result<Response, NetError>,
        order: u64,
    ) {
        self.deliver_as(url, handler, result, None, order);
    }

    /// `deliver`, with an image's scale decided by the caller if `forced` is set: the divisor
    /// (`None` for the placeholder) and the room its peak was checked against (the batch's
    /// joint plan, `plan_batch`). `order` is the request's place in request order.
    pub(super) fn deliver_as(
        &mut self,
        url: &str,
        handler: Box<dyn NetHandler>,
        result: Result<Response, NetError>,
        forced: Option<(Option<u32>, usize)>,
        order: u64,
    ) {
        // Its bytes are in flight until the page's own terms count them.
        self.measured.active = true;
        let limits = &self.config.limits;
        let response = match result {
            Ok(r) if r.status < 400 => r,
            Ok(r) => return handler.error(r.url, format!("HTTP {}", r.status)),
            Err(e) => return handler.error(url.to_owned(), e.to_string()),
        };
        #[cfg_attr(not(feature = "svg"), allow(unused_mut))]
        let mut body = response.body;
        // Anything but a raster may reach an image handler, which hands it to usvg: every such
        // body that usvg would take is an SVG here, whatever its type says. usvg builds it
        // within the room left (its budget) and it is charged what usvg built (`svg_check`;
        // docs/m1/svg-icons.md, "SVG files").
        #[cfg(feature = "svg")]
        if !is_image(&body) {
            use crate::svg_check::{File, file, file_limits};
            let room = self.decode_room();
            match file(body, limits, room) {
                File::NotSvg(b) => body = b,
                File::Refused => {
                    self.image_counts.1 += 1;
                    return handler.bytes(response.url, Bytes::from(placeholder_image()));
                }
                File::Svg(text) => {
                    let placeholder = Bytes::from(placeholder_image());
                    let svg = file_limits(room, limits, Some(placeholder));
                    let budget = Arc::clone(&svg.budget);

                    blitz_dom::util::with_svg_limits(svg, || {
                        handler.bytes(response.url, Bytes::from(text))
                    });
                    // Over its budget: usvg stopped and Blitz shows the placeholder.
                    if budget.exceeded() {
                        self.image_counts.1 += 1;
                        return;
                    }
                    let cost = usize::try_from(budget.bytes()).unwrap_or(usize::MAX);
                    self.ledger += cost;
                    self.images += cost;
                    self.image_counts.0 += 1;
                    return;
                }
            }
        }

        if is_image(&body) && self.image_batch && forced.is_none() {
            // Held until the batch closes (`close_image_batch`): the cut decides how much is
            // left for images, and the batch shares it. Their encoded bytes are live meanwhile.
            // The check leaves out css_reserve, js_held and held_elsewhere: the cut resets the
            // ledger, and the later plan applies the full room.
            if self.ledger + self.held_waiting + body.len() > limits.page_heap {
                self.image_counts.1 += 1;
                return handler.bytes(response.url, Bytes::from(placeholder_image()));
            }
            self.held_waiting += body.len();
            let guard = self.measured.held.hold(body.len());
            self.held.push(Held {
                url: url.to_owned(),
                handler,
                response: Response { body, ..response },
                guard,
                order,
            });
        } else if is_image(&body) {
            let planned = match forced {
                // Planned with the batch (`close_image_batch`): its divisor and the room its
                // peak was checked against.
                Some((div, room)) => div.and_then(|div| {
                    let header = Header::read(&body, limits)?;
                    Some((
                        header,
                        div,
                        header.peak(body.len(), div),
                        header.held(div),
                        room,
                    ))
                }),
                None => {
                    let room = self.decode_room();
                    plan(&body, limits, room, self.config.width)
                        .map(|(h, div, peak, held)| (h, div, peak, held, room))
                }
            };
            let Some((header, div, peak, held, room)) = planned else {
                self.image_counts.1 += 1;
                return handler.bytes(response.url, Bytes::from(placeholder_image()));
            };
            // JPEGs (ADR 0014) and WebPs (ADR 0029, 0031) are decoded here, at 1/div. Blitz
            // decodes PNG and GIF at full size; they are decoded here when `decoded_here`.
            let natural = header.scaled(1);
            #[cfg(test)]
            let (mark, encoded) = (crate::testalloc::mark(), body.len());
            let decoded = match header {
                Header::Jpeg(h) => Some(jpeg::decode_scaled(&body, &h, div)),
                Header::Webp(h) => Some(webp::decode_scaled(&body, &h, div)),
                Header::Png(h) if h.decoded_here(div) => {
                    Some(png_scaled::decode_scaled(&body, &h, div))
                }
                Header::Gif(h) if h.decoded_here(div) => {
                    Some(gif_scaled::decode_scaled(&body, &h, div))
                }
                Header::Png(_) | Header::Gif(_) => None,
            };
            match decoded {
                Some(Ok((size, rgba))) => {
                    drop(body);
                    handler.pixels(response.url, natural, size, Arc::new(rgba));
                }
                Some(Err(e)) => return handler.error(response.url, e),
                None => handler.bytes(response.url, Bytes::from(body)),
            }
            #[cfg(test)]
            DECODES.with(|d| {
                d.borrow_mut().push(Decode {
                    kind: match header {
                        Header::Jpeg(_) => "jpeg",
                        Header::Webp(_) => "webp",
                        Header::Png(_) => "png",
                        Header::Gif(_) => "gif",
                    },
                    natural,
                    div,
                    actual: crate::testalloc::since(mark) + encoded,
                    peak,
                    room,
                })
            });
            #[cfg(not(test))]
            let _ = (peak, room);
            // Only the held raster stays on the ledger: the encoded body and the decoder's
            // buffers are freed. Decodes are sequential (this one runs on the DOM thread, and the
            // cut delivers the held images one after another), so the next one fits its peak
            // against the room left now, with this raster counted.
            self.ledger += held;
            self.images += held;
            self.image_counts.0 += 1;
        } else {
            let cost = RULE_COST * count_rules(&body);
            if body.len() > limits.subresource_bytes
                || self.ledger + self.held_waiting + self.js_held() + cost > limits.page_heap
            {
                handler.error(response.url, "over the subresource size limit".into());
            } else {
                self.ledger += cost;
                self.rules += cost;
                self.css_reserve = self.css_reserve.saturating_sub(cost);
                // Not an SVG here, but an image handler tries it as one: its XML tree, in
                // Blitz, within the room left.
                #[cfg(feature = "svg")]
                {
                    let room = self.decode_room();
                    let svg = crate::svg_check::file_limits(room, limits, None);
                    blitz_dom::util::with_svg_limits(svg, || {
                        handler.bytes(response.url, Bytes::from(body))
                    });
                }
                #[cfg(not(feature = "svg"))]
                handler.bytes(response.url, Bytes::from(body));
            }
        }
    }

    pub(super) fn on_document(&mut self, result: Result<Response, NetError>) {
        let url = self.url.clone().unwrap_or_default();
        match result {
            Ok(r) => {
                self.url = Some(r.url.clone());
                self.stale = r.stale;
                self.load_status = if r.status >= 400 {
                    LoadStatus::Failed(format!("HTTP {}", r.status))
                } else {
                    LoadStatus::Loaded
                };
                self.open_document(&r.url, &r.body, r.truncated);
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

    /// Show a document. A body over `document_bytes` (an adapter that ignored the limit, or
    /// a `data:` URL) is cut there like one the adapter cut: `truncated` is set.
    fn open_document(&mut self, url: &str, body: &[u8], mut truncated: bool) {
        let limit = self.config.limits.document_bytes;
        let body = if body.len() > limit {
            truncated = true;
            &body[..limit]
        } else {
            body
        };
        // A cut can end inside a multi-byte character; drop it, so the text stays borrowed.
        let body = if truncated {
            match std::str::from_utf8(body) {
                Err(e) if e.error_len().is_none() => &body[..e.valid_up_to()],
                _ => body,
            }
        } else {
            body
        };
        // A page too big for the heap is cut in two steps (docs/m1/truncate.md): the parse
        // stops when the parsed and styled tree would pass the budget, and the first resolve
        // cuts the styled tree where its layout would. `dom_nodes` is a backstop.
        let html = String::from_utf8_lossy(body);
        let (page_heap, dom_nodes) = (self.config.limits.page_heap, self.config.limits.dom_nodes);
        let (mut cost, mut reserve, mut rules) = (0, 0, 0);
        let (mut marks, mut nodes) = (Vec::new(), 0);
        // The HTML spec's scripting flag, known before the parse: `<noscript>` is raw text and
        // hidden where scripts may run. A cut that turns them off later keeps it.
        let scripting = self.scripts_on && self.config.scripts.allows(url);
        let (doc, parsed) = self.parse_until(url, &html, scripting, |p| {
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
        // A body cut by the download is a parse stop at its end: the page ends on its last
        // whole block, with the note.
        let parsed = parsed.or(truncated.then_some(html.len()));
        self.ledger = cost;
        self.rules = rules;
        // The parse's bound is what the page made so far: `made` holds it until the first
        // check charges the layout.
        self.js.dom.laid = cost.saturating_sub(rules);
        self.js.dom.frees += 1;
        self.js.dom.laid_at_call = self.js.dom.laid;
        self.images = 0;
        self.image_counts = (0, 0);
        self.css_reserve = reserve;
        self.image_batch = true;
        // Scripts may run here (docs/js/j2-design.md, section 0). A parse that stopped before
        // a `<script` runs none: the rest of the bytes are scanned while they are in memory.
        // A body cut by the download counts as a dropped script: the rest is not known.
        if scripting {
            let dropped =
                truncated || parsed.is_some_and(|p| dom::has_script_tag(&html.as_bytes()[p..]));
            self.js.url = url.to_owned();
            self.js.dom.slab_top = dom::slab_top(&doc);
            self.js.dom.top = self.js.dom.slab_top;
            self.js.dom.dom_nodes = self.config.limits.dom_nodes;
            self.js.dom.track_scripts = self.script_modules;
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
            total: (!truncated).then_some(html.len()),
            nodes,
            styled: false,
            since: None,
            shown: None,
            noted: false,
        });
    }

    fn open_placeholder(&mut self, url: &str, message: &str) {
        let html = format!(
            "<!doctype html><html><body style=\"font-family:sans-serif;margin:32px;color:#333\">\
             <h2>Page not shown</h2><p>{}</p><p style=\"color:#777\">{}</p></body></html>",
            escape(message),
            escape(url)
        );
        let (doc, _) = self.parse_until(url, &html, false, |_| false);
        self.ledger = 0;
        self.css_reserve = 0;
        self.rules = 0;
        self.images = 0;
        self.image_counts = (0, 0);
        self.image_batch = false;
        self.install(url, doc);
    }

    /// Parse until `stop` says so, with the document's scripting flag as given. Returns the
    /// input bytes parsed if it stopped early.
    fn parse_until(
        &mut self,
        url: &str,
        html: &str,
        scripting: bool,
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
            image_pixel_ratio: Some(self.config.device_pixel_ratio),
            image_types: Some(image_type),
            scripting,
            ..Default::default()
        };
        let mut parsed = 0;
        let (doc, cut) = HtmlDocument::from_html_until(html, config, |p| {
            parsed = p.input_bytes;
            stop(p)
        });
        #[cfg_attr(not(feature = "svg"), allow(unused_mut))]
        let mut doc = doc.into_inner();
        // Each inline `<svg>` is parsed within what the cut charged for it.
        #[cfg(feature = "svg")]
        doc.set_svg_limits(Some(crate::svg_check::inline_hook(&self.config.limits)));

        (doc, cut.then_some(parsed))
    }

    fn install(&mut self, url: &str, doc: BaseDocument) {
        self.doc = Some(doc);
        self.title.replace(None);
        self.current = Some(url.to_owned());
        self.touch = None;
        self.fling = None;
        self.touched.clear();
        self.shown_scroll = 0;
        self.ready.clear();
        self.fixed_dirty = false;
        self.fixed_prev.clear();
        lock(&self.nav).clear();
        self.subresources = 0;
        self.dirty = true;
        self.typed = 0;
        self.typed_check = false;
        (self.typing_gc_at, self.typed_recount) = (None, false);
        self.animating = false;
        self.resolved_at = 0.0;
        self.full = true;
        self.damage.clear();
        self.bounds = Bounds::default();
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

/// Whether `url` is a `file:` URL, by its parsed scheme (`FILE:` as typed is one too).
pub(super) fn is_file_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.scheme() == "file")
}

pub(super) fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    data_url::DataUrl::process(url)
        .ok()?
        .decode_to_vec()
        .ok()
        .map(|(body, _)| body)
}

/// Whether a `<picture>`'s `<source type>` names an image this engine shows (`mime` in lower
/// case, without parameters): JPEG and WebP, decoded in `deliver`; PNG and GIF, which Blitz
/// decodes (`deliver` when they must shrink); SVG files through Blitz's usvg (feature `svg`).
/// A decoder added to `deliver` adds its type.
pub(super) fn image_type(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/webp" | "image/png" | "image/gif"
    ) || (cfg!(feature = "svg") && mime == "image/svg+xml")
}

fn is_image(bytes: &[u8]) -> bool {
    const MAGIC: [&[u8]; 3] = [b"\x89PNG", b"\xff\xd8\xff", b"GIF8"];
    MAGIC.iter().any(|m| bytes.starts_with(m)) || webp::is_webp(bytes)
}

/// An image's header, read before anything is decoded or allocated.
#[derive(Clone, Copy)]
enum Header {
    Jpeg(jpeg::Header),
    Webp(webp::Header),
    Png(png_scaled::Header),
    Gif(gif_scaled::Header),
}

impl Header {
    /// The header of a JPEG, WebP, PNG or GIF; `None` for anything else, or one that lies.
    fn read(bytes: &[u8], limits: &Limits) -> Option<Header> {
        if jpeg::is_jpeg(bytes) {
            jpeg::header(bytes).map(Header::Jpeg)
        } else if webp::is_webp(bytes) {
            webp::header_within(bytes, limits.image_pixels).map(Header::Webp)
        } else if png_scaled::is_png(bytes) {
            png_scaled::header(bytes).map(Header::Png)
        } else if gif_scaled::is_gif(bytes) {
            gif_scaled::header(bytes).map(Header::Gif)
        } else {
            None
        }
    }

    /// The pixels a decode reads, at any scale: the source (a GIF's screen or first frame,
    /// whichever is larger).
    fn source_pixels(&self) -> u64 {
        match self {
            Header::Jpeg(h) => h.pixels(),
            Header::Webp(h) => h.pixels(),
            Header::Png(h) => h.pixels(),
            Header::Gif(h) => h.pixels().max(h.frame_pixels()),
        }
    }

    /// The output size at 1/`div`.
    fn scaled(&self, div: u32) -> (u32, u32) {
        match self {
            Header::Jpeg(h) => h.scaled(div),
            Header::Webp(h) => h.scaled(div),
            Header::Png(h) => h.scaled(div),
            Header::Gif(h) => h.scaled(div),
        }
    }

    fn pixels_at(&self, div: u32) -> u64 {
        let (w, h) = self.scaled(div);
        u64::from(w) * u64::from(h)
    }

    /// The largest picture the decode holds at 1/`div`, for the pixel cap: the output, or for
    /// a WebP decoded whole its full size (`webp::Header::held_pixels`).
    fn held_pixels(&self, div: u32) -> u64 {
        match self {
            Header::Webp(h) => h.held_pixels(div),
            _ => self.pixels_at(div),
        }
    }

    /// Heap the image needs at its peak while it is decoded at 1/`div`, with `encoded` bytes:
    /// the raster's (`IMAGE_PIXEL` per output pixel), or the decode's with the encoded bytes if
    /// that is more (a progressive JPEG without chroma subsampling, a WebP with alpha or
    /// decoded whole, a 16-bit PNG at full size, an interlaced PNG or a GIF shrunk from its
    /// whole frame). An image fits at a scale if this is within the room.
    fn peak(&self, encoded: usize, div: u32) -> usize {
        let peak = match self {
            Header::Jpeg(h) => h.decode_peak(div),
            Header::Webp(h) => h.decode_peak(div),
            Header::Png(h) => h.decode_peak(div),
            Header::Gif(h) => h.decode_peak(div),
        };
        self.held(div).max(encoded.saturating_add(peak))
    }

    /// Heap the image keeps once decoded, for the page's life: `IMAGE_PIXEL` per output pixel.
    /// The encoded body and the decoder's buffers are gone by then.
    fn held(&self, div: u32) -> usize {
        let px = usize::try_from(self.pixels_at(div)).unwrap_or(usize::MAX);
        IMAGE_PIXEL.saturating_mul(px)
    }
}

/// What an image delivered at its smallest scale under the pixel cap needs, ignoring the room
/// left, as `(peak, held)`: the cut's reserve for the images it holds.
pub(crate) fn image_cost(bytes: &[u8], limits: &Limits) -> Option<(usize, usize)> {
    let header = Header::read(bytes, limits)?;
    let div = (SCALES.into_iter())
        .find(|&d| header.held_pixels(d) <= limits.image_pixels)
        .unwrap_or(8);
    Some((header.peak(bytes.len(), div), header.held(div)))
}

/// An image's `(peak, held)` bytes at 1/`div`, for tests.
#[cfg(test)]
pub(crate) fn image_figures(bytes: &[u8], limits: &Limits, div: u32) -> Option<(usize, usize)> {
    let header = Header::read(bytes, limits)?;
    Some((header.peak(bytes.len(), div), header.held(div)))
}

/// The room the cut keeps for held images, given their `(peak, held)`: decodes run one at a
/// time, so all the rasters they leave and the largest excess of a peak over its raster.
/// Saturating: a cost can be `usize::MAX` (a WebP canvas past the range).
pub(crate) fn held_reserve(costs: impl IntoIterator<Item = (usize, usize)>) -> usize {
    let (mut held, mut excess) = (0usize, 0usize);
    for (peak, raster) in costs {
        held = held.saturating_add(raster);
        excess = excess.max(peak.saturating_sub(raster));
    }
    held.saturating_add(excess)
}

/// A decode as the tests see it: the bytes it really held at its peak (the encoded body
/// included), the peak it was planned with, and the room that peak was checked against.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Decode {
    /// Which picture, for the failure message only.
    #[allow(dead_code)]
    pub kind: &'static str,
    #[allow(dead_code)]
    pub natural: (u32, u32),
    #[allow(dead_code)]
    pub div: u32,
    pub actual: usize,
    pub peak: usize,
    pub room: usize,
}

#[cfg(test)]
thread_local! {
    /// Images planned together and fit checks made by `plan_batch` on this thread, for the
    /// bound on its work.
    pub(crate) static PLANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static FITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// The decodes of this thread, for tests of their real peaks (`testalloc`).
    pub(crate) static DECODES: std::cell::RefCell<Vec<Decode>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The divisors, largest picture first.
const SCALES: [u32; 4] = [1, 2, 4, 8];

/// The most source pixels an image may have, at any scale: a scaled decode still decodes
/// every source pixel, so this bounds its CPU time (ADR 0031). 16 Mi pixels: a 4000 x 4000
/// photo passes.
pub(crate) const SCALED_SOURCE_PIXELS: u64 = 16 << 20;

/// How an image is delivered: the divisor and its peak, or `None` for a placeholder.
#[cfg(test)]
pub(crate) fn image_plan(
    bytes: &[u8],
    limits: &Limits,
    room: usize,
    panel_width: u16,
) -> Option<(u32, usize)> {
    plan(bytes, limits, room, panel_width).map(|(_, div, peak, _)| (div, peak))
}

/// How an image is delivered: its header, the divisor, its peak (what must fit the room) and
/// its held bytes (what is charged after), or `None` for a placeholder (no choice at all, see
/// `choices`, or none that fits): the sharpest choice whose peak fits `room`.
fn plan(
    bytes: &[u8],
    limits: &Limits,
    room: usize,
    panel_width: u16,
) -> Option<(Header, u32, usize, usize)> {
    let (header, choices) = choices(bytes, limits, panel_width)?;
    let c = choices.iter().rev().find(|c| c.peak <= room)?;
    Some((header, c.div, c.peak, c.held))
}

/// The least peak any of an image's choices needs, or `None` if it has none (the placeholder
/// at any room).
pub(crate) fn cheapest_peak(bytes: &[u8], limits: &Limits, panel_width: u16) -> Option<usize> {
    let (_, choices) = choices(bytes, limits, panel_width)?;
    choices.iter().map(|c| c.peak).min()
}

/// What an image costs at one divisor.
struct Choice {
    div: u32,
    peak: usize,
    held: usize,
}

/// The scales an image may take, least detailed first, with its header; `None` if it is over
/// `image_bytes` or `SCALED_SOURCE_PIXELS` or has no header. The one rule for `plan` and
/// `plan_batch`: within the pixel cap, and full size or no more detail than a
/// `panel_width`-wide display needs (the largest divisor whose width still covers it; the CSS
/// box is unknown here).
fn choices(bytes: &[u8], limits: &Limits, panel_width: u16) -> Option<(Header, Vec<Choice>)> {
    if bytes.len() > limits.image_bytes {
        return None;
    }
    let header = Header::read(bytes, limits)?;
    if header.source_pixels() > SCALED_SOURCE_PIXELS {
        return None;
    }
    let needed = SCALES[1..]
        .iter()
        .copied()
        .rfind(|&d| header.scaled(d).0 >= u32::from(panel_width))
        .unwrap_or(1);
    let choices = (SCALES.into_iter().rev())
        .filter(|&d| d == 1 || d >= needed)
        .filter(|&d| header.held_pixels(d) <= limits.image_pixels)
        .map(|div| Choice {
            div,
            peak: header.peak(bytes.len(), div),
            held: header.held(div),
        })
        .collect();
    Some((header, choices))
}

/// The scales of the images held for the batch, planned together within `room`, in request
/// order: for each, its divisor (`None` for a placeholder) and the room its peak was checked
/// against. Greedy, one photo could take the room and grey the rest.
///
/// Every image first gets its cheapest choice by peak, in order, while the whole still fits.
/// Then rounds walk the images in the same order, each moving to its next sharper choice that
/// keeps the whole fitting (skipping ones that do not), until a round moves nothing. So the
/// room is shared a level at a time, and at the end no image can be made sharper without the
/// whole passing the room. Equal images end at most one scale apart. A single image ends where
/// `plan` puts it.
///
/// An assignment fits if, for each shown image, the rasters of the shown ones before it, its
/// peak and the encoded bodies of all those after it (still waiting) are within `room`: the
/// decodes run one after another. Each fit check walks the images once; the first pass makes
/// at most 4 per image and each round at most 4 per image, and every round but the last moves
/// an image one of its at most 3 steps: at most `4n(3n + 2)` checks for `n` images. The caller
/// bounds `n` (`BATCH`).
pub(crate) fn plan_batch(
    bodies: &[&[u8]],
    limits: &Limits,
    room: usize,
    panel_width: u16,
) -> Vec<(Option<u32>, usize)> {
    let options: Vec<Vec<Choice>> = (bodies.iter())
        .map(|b| choices(b, limits, panel_width).map_or_else(Vec::new, |(_, c)| c))
        .collect();
    let mut after = vec![0usize; bodies.len()];
    for k in (0..bodies.len().saturating_sub(1)).rev() {
        after[k] = after[k + 1].saturating_add(bodies[k + 1].len());
    }
    // The room each image's peak meets, and whether the whole fits.
    let rooms = |pick: &[Option<usize>]| -> Option<Vec<usize>> {
        let mut held = 0usize;
        let mut out = Vec::with_capacity(pick.len());
        for (k, c) in pick.iter().enumerate() {
            let left = room.saturating_sub(held.saturating_add(after[k]));
            out.push(left);
            let Some(c) = c.map(|c| &options[k][c]) else {
                continue;
            };
            if c.peak > left {
                return None;
            }
            held = held.saturating_add(c.held);
        }
        Some(out)
    };
    let fits = |pick: &[Option<usize>]| {
        #[cfg(test)]
        FITS.with(|f| f.set(f.get() + 1));
        rooms(pick).is_some()
    };
    #[cfg(test)]
    PLANNED.with(|p| p.set(p.get() + bodies.len()));
    let mut pick: Vec<Option<usize>> = vec![None; bodies.len()];
    for k in 0..bodies.len() {
        let mut order: Vec<usize> = (0..options[k].len()).collect();
        // Ties go to the less detailed (stable sort, least detailed first).
        order.sort_by_key(|&c| options[k][c].peak);
        pick[k] = order.into_iter().find(|&c| {
            pick[k] = Some(c);
            fits(&pick)
        });
    }
    loop {
        let mut moved = false;
        for k in 0..bodies.len() {
            let Some(at) = pick[k] else { continue };
            for c in at + 1..options[k].len() {
                pick[k] = Some(c);
                if fits(&pick) {
                    moved = true;
                    break;
                }
                pick[k] = Some(at);
            }
        }
        if !moved {
            let rooms = rooms(&pick).unwrap_or_default();
            return (pick.iter().zip(&options).zip(rooms))
                .map(|((c, o), room)| (c.map(|c| o[c].div), room))
                .collect();
        }
    }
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
