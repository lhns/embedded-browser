//! The host's network for one call (`HostNet`), its request rules and origin checks.

use super::*;
use crate::net::EngineNet;

/// The network for one host call.
pub(crate) struct HostIo<'a> {
    pub net: &'a mut dyn EngineNet,
    pub streams: &'a mut Streams,
    #[cfg(feature = "js-modules")]
    pub scripts: &'a mut Vec<ReqId>,
    pub page: &'a str,
    pub script_bytes: usize,
    pub back: &'a mut bool,
    pub queue: &'a std::sync::Arc<std::sync::Mutex<crate::engine::NavQueue>>,
    pub store_secret: Option<crate::StoreSecret>,
}

/// Headers the core or the adapter sets, which JS may not: the Fetch API's forbidden list,
/// plus `user-agent`. Names starting with `proxy-` or `sec-` are forbidden too.
const FORBIDDEN: [&str; 22] = [
    "accept-charset",
    "accept-encoding",
    "access-control-request-headers",
    "access-control-request-method",
    "connection",
    "content-length",
    "cookie",
    "cookie2",
    "date",
    "dnt",
    "expect",
    "host",
    "keep-alive",
    "origin",
    "referer",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "via",
];

/// Most host requests in flight (or finished and not yet taken) at once; more fail.
pub(crate) const MAX_HOST_REQUESTS: usize = 16;
/// Most streams a page's scripts keep open at once.
pub(crate) const MAX_HOST_STREAMS: usize = 8;
/// Largest request body a script may send.
pub(crate) const MAX_REQUEST_BODY: usize = 64 << 10;

fn forbidden(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    FORBIDDEN.contains(&lower.as_str()) || lower.starts_with("proxy-") || lower.starts_with("sec-")
}

/// Whether a header can go on the wire as it is: the name an RFC 7230 token, the value
/// without CR, LF or NUL. The script host refuses others already; this is the backstop.
fn well_formed(name: &str, value: &str) -> bool {
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    !name.is_empty()
        && name.bytes().all(token)
        && !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
}

impl HostIo<'_> {
    /// The request as a script may make it: resolved against the page, same origin only, the
    /// body capped, malformed headers refused and the forbidden ones removed, and marked as
    /// the page's (network safety, `wire.rs`).
    fn prepare(&self, mut request: Request) -> Result<Request, NetError> {
        if request.body.len() > MAX_REQUEST_BODY {
            return Err(NetError::Unsupported(format!(
                "request body over {} KB",
                MAX_REQUEST_BODY >> 10
            )));
        }
        if let Some((k, _)) = request.headers.iter().find(|(k, v)| !well_formed(k, v)) {
            return Err(NetError::Unsupported(format!("malformed header {k:?}")));
        }
        let page = url::Url::parse(self.page).map_err(|e| NetError::Failed(e.to_string()))?;
        let url = page
            .join(&request.url)
            .map_err(|e| NetError::Failed(e.to_string()))?;
        if !same_origin(&page, &url) {
            return Err(NetError::Failed(format!(
                "cross-origin request refused: {url}"
            )));
        }
        request.url = url.into();
        request.max_bytes = if request.max_bytes == 0 {
            self.script_bytes
        } else {
            request.max_bytes.min(self.script_bytes)
        };
        request.allow_stale = false;
        // The wire layer then fails a redirect hop to another origin.
        request.same_origin = true;
        request.headers.retain(|(k, _)| !forbidden(k));
        Ok(request.from_page(self.page))
    }
}

/// A media query list against the document's device, as Stylo evaluates `@media`.
pub(super) fn media_matches(doc: &mut BaseDocument, query: &str) -> bool {
    use style::context::QuirksMode;
    use style::media_queries::MediaList;
    use style::parser::ParserContext;
    use style::stylesheets::{CssRuleType, Origin, UrlExtraData};
    use style_traits::ParsingMode;
    let Ok(blank) = url::Url::parse("about:blank") else {
        return false;
    };
    let url = UrlExtraData(style::servo_arc::Arc::new(blank));
    let mut context = ParserContext::new(
        Origin::Author,
        &url,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    let list = MediaList::parse(&mut context, &mut cssparser::Parser::new(query));
    list.evaluate(
        doc.stylist_device(),
        QuirksMode::NoQuirks,
        &mut style::stylesheets::CustomMediaEvaluator::none(),
    )
}

/// The URL a script's `document.cookie` is for: `url` (the document's now) if it is `http` or
/// `https` and of the page's origin.
fn script_url(page: &str, url: &str) -> Option<url::Url> {
    let page = url::Url::parse(page).ok()?;
    let url = url::Url::parse(url).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.origin() == page.origin()).then_some(url)
}

impl HostNet for HostIo<'_> {
    fn fetch(&mut self, request: Request) -> Result<ReqId, NetError> {
        if self.net.host_requests() >= MAX_HOST_REQUESTS {
            return Err(NetError::Unsupported(format!(
                "more than {MAX_HOST_REQUESTS} requests in flight"
            )));
        }
        let request = self.prepare(request)?;

        Ok(self.net.fetch_host(request))
    }

    fn cancel(&mut self, id: ReqId) {
        self.net.cancel(id);
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Result<ReqId, NetError> {
        if self.streams.0.len() >= MAX_HOST_STREAMS {
            return Err(NetError::Unsupported(format!(
                "more than {MAX_HOST_STREAMS} streams open"
            )));
        }
        let request = self.prepare(request)?;
        let ws = matches!(kind, StreamKind::WebSocket { .. });
        let id = self
            .net
            .open(request, kind)
            .ok_or_else(|| NetError::Unsupported("streams".into()))?;
        self.streams.insert(id, ws);
        Ok(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        if self.streams.contains_key(&id) {
            self.net.send(id, message);
        }
    }

    fn close(&mut self, id: ReqId, code: u16) {
        // A WebSocket stays known until its `Closed`; an EventSource says nothing more.
        if let Some(ws) = self.streams.get(&id).copied() {
            if !ws {
                self.streams.remove(&id);
            }
            self.net.close(id, code);
        }
    }

    fn page_url(&self) -> &str {
        self.page
    }

    fn navigate(&mut self, url: &str) {
        let target = url::Url::parse(self.page).and_then(|p| p.join(url));
        if let Ok(u) = target
            && matches!(u.scheme(), "http" | "https" | "file")
        {
            *self.back = false;
            crate::engine::lock(self.queue).go(u);
        }
    }

    fn back(&mut self) {
        crate::engine::lock(self.queue).clear();
        *self.back = true;
    }

    fn store(&mut self) -> &mut dyn BlobStore {
        self.net.store()
    }

    fn store_secret(&self) -> Option<crate::StoreSecret> {
        self.store_secret
    }

    fn cookie(&mut self, url: &str) -> String {
        match (script_url(self.page, url), self.net.jar()) {
            (Some(url), Some((jar, now))) => jar.script_cookies(&url, now),
            _ => String::new(),
        }
    }

    fn set_cookie(&mut self, url: &str, line: &str) {
        if let (Some(url), Some((jar, now))) = (script_url(self.page, url), self.net.jar()) {
            jar.set_from_script(line, &url, now);
        }
    }

    #[cfg(feature = "js-modules")]
    fn can_fetch(&self) -> bool {
        self.net.host_requests() < MAX_HOST_REQUESTS
    }

    #[cfg(feature = "js-modules")]
    fn fetch_script(&mut self, url: &str) -> Result<ReqId, NetError> {
        if self.net.host_requests() >= MAX_HOST_REQUESTS {
            return Err(NetError::Unsupported(format!(
                "more than {MAX_HOST_REQUESTS} requests in flight"
            )));
        }
        let url = url::Url::parse(self.page)
            .and_then(|p| p.join(url))
            .map_err(|e| NetError::Failed(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return Err(NetError::Unsupported(format!("script URL {url}")));
        }
        // As a `src` script (`collect_scripts`); the core refuses `file:` from a page that is
        // not `file:`, and private targets from a public page.
        let request = Request::get(String::from(url), self.script_bytes).from_page(self.page);
        let id = self.net.fetch_host(request);
        self.scripts.push(id);
        Ok(id)
    }
}

/// Whether a script on `page` may reach `target`: the same host and port, `http`/`ws` on an
/// `http` page and `https`/`wss` on an `https` page; `file:` pages reach `file:` URLs only.
pub(crate) fn same_origin(page: &url::Url, target: &url::Url) -> bool {
    // A `file:` document is an opaque origin of its own: its scripts read no other file (a
    // downloaded page must not `fetch` the user's files and send them out). Its subresources
    // and module imports are not script reads and still load.
    let scheme = match target.scheme() {
        "ws" => "http",
        "wss" => "https",
        s => s,
    };
    scheme == page.scheme()
        && matches!(page.scheme(), "http" | "https")
        && page.host_str() == target.host_str()
        && page.port_or_known_default() == target.port_or_known_default()
}

/// `same_origin` on strings; false if either does not parse.
pub(crate) fn same_origin_str(page: &str, target: &str) -> bool {
    match (url::Url::parse(page), url::Url::parse(target)) {
        (Ok(p), Ok(t)) => same_origin(&p, &t),
        _ => false,
    }
}
