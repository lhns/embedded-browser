//! What the core does to every request and response on the way to and from the host's
//! [`Net`], whatever the adapter: `Accept-Encoding` and content decoding, cookies.
//!
//! The layers, outermost first: the engine, the HTTP cache (`cache.rs`), [`WireNet`], the
//! host `Net`. So the cache stores decoded bodies, and only requests that reach the network
//! carry cookies.
//!
//! Adapters hand over the body as it came off the wire plus the `Content-Encoding` and
//! `Set-Cookie` headers (repeated headers as repeated entries). They enforce
//! `max_bytes` on what they read, [`WireNet`] on the decoded size.
//!
//! Known gap: an adapter that follows redirects itself only shows the last response, so
//! cookies set by a redirect hop are lost.

use std::collections::HashMap;

use url::Url;

use crate::cookies::{self, Jar};
use crate::encoding;
use crate::net::{Net, NetError, ReqId, Request, Response};

type Completion = (ReqId, Result<Response, NetError>);

/// State that outlives one engine call.
pub(crate) struct Wire {
    pub jar: Jar,
    pub now: fn() -> u64,
    /// The decoded-size cap of each request in flight.
    max_bytes: HashMap<ReqId, usize>,
}

impl Wire {
    pub fn new(jar: Jar) -> Self {
        Self {
            jar,
            now: wall_clock,
            max_bytes: HashMap::new(),
        }
    }
}

fn wall_clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) struct WireNet<'a, N: Net> {
    pub wire: &'a mut Wire,
    pub net: &'a mut N,
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn has_header(r: &Request, name: &str) -> bool {
    r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

impl<N: Net> WireNet<'_, N> {
    fn finish(&mut self, id: ReqId, mut r: Response) -> Result<Response, NetError> {
        let max = self.wire.max_bytes.remove(&id).unwrap_or(usize::MAX);
        if is_http(&r.url) {
            self.store_cookies(&r);
        }
        let encoding = r.header("content-encoding").map(str::to_owned);
        if let Some(encoding) = encoding {
            r.body = encoding::decode(&encoding, &r.body, max)?;
            r.headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("content-encoding")
                    && !k.eq_ignore_ascii_case("content-length")
            });
        }
        Ok(r)
    }

    fn store_cookies(&mut self, r: &Response) {
        let Ok(url) = Url::parse(&r.url) else { return };
        let now = (self.wire.now)();
        for (_, v) in r
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        {
            if let Some(c) = cookies::parse(v, &url, now) {
                self.wire.jar.set(c, now);
            }
        }
    }
}

impl<N: Net> Net for WireNet<'_, N> {
    fn fetch(&mut self, mut request: Request) -> ReqId {
        if is_http(&request.url) {
            if !has_header(&request, "accept-encoding") {
                request
                    .headers
                    .push(("Accept-Encoding".into(), encoding::ACCEPT_ENCODING.into()));
            }
            if !has_header(&request, "cookie")
                && let Ok(url) = Url::parse(&request.url)
                && let Some(value) = self.wire.jar.header(&url, (self.wire.now)())
            {
                request.headers.push(("Cookie".into(), value));
            }
        }
        let max = request.max_bytes;
        let id = self.net.fetch(request);
        self.wire.max_bytes.insert(id, max);
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        let (id, result) = self.net.poll()?;
        let result = match result {
            Ok(r) => self.finish(id, r),
            Err(e) => {
                self.wire.max_bytes.remove(&id);
                Err(e)
            }
        };
        Some((id, result))
    }

    fn cancel(&mut self, id: ReqId) {
        self.wire.max_bytes.remove(&id);
        self.net.cancel(id);
    }
}
