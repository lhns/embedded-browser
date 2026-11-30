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
//! Redirects: adapters do not follow them. A `301`, `302`, `303`, `307` or `308` with a
//! `Location` comes back as it is; [`WireNet`] keeps the hop's cookies under the hop's URL,
//! then fetches the target with the jar's `Cookie` header, so a cookie set by one hop is sent
//! on the next. The request keeps its id, and the response carries the final URL. An adapter
//! that follows redirects itself still works, but cookies set by its hops are lost.

use std::collections::HashMap;

use url::Url;

use crate::cookies::{self, Jar};
use crate::encoding;
use crate::net::{Method, Net, NetError, ReqId, Request, Response};

type Completion = (ReqId, Result<Response, NetError>);

/// Most redirects followed for one request.
const MAX_REDIRECTS: usize = 10;

/// State that outlives one engine call.
pub(crate) struct Wire {
    pub jar: Jar,
    pub now: fn() -> u64,
    /// The request in flight under each host id: the id the caller holds, the request as
    /// sent (to replay on a redirect) and the redirects left.
    flights: HashMap<ReqId, Flight>,
}

struct Flight {
    caller: ReqId,
    request: Request,
    left: usize,
}

impl Wire {
    pub fn new(jar: Jar) -> Self {
        Self {
            jar,
            now: wall_clock,
            flights: HashMap::new(),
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
    fn finish(&mut self, max: usize, mut r: Response) -> Result<Response, NetError> {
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
        if !is_http(&r.url) {
            return;
        }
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

/// Where a redirect response sends the request: the target and the request to make there.
fn follow(request: &Request, r: &Response) -> Result<Request, NetError> {
    let location = r.header("location").unwrap_or_default();
    let target = Url::parse(&request.url)
        .and_then(|base| base.join(location))
        .map_err(|e| NetError::Failed(format!("redirect to {location}: {e}")))?;
    if !matches!(target.scheme(), "http" | "https") {
        return Err(NetError::Failed(format!("redirect to {target}")));
    }
    let mut next = request.clone();
    next.url = target.into();
    // The jar decides the cookies of every hop.
    next.headers
        .retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
    let same_host = Url::parse(&request.url)
        .is_ok_and(|u| Url::parse(&next.url).is_ok_and(|n| u.origin() == n.origin()));
    if !same_host {
        next.headers
            .retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
    }
    if r.status == 303 || (request.method == Method::Post && matches!(r.status, 301 | 302)) {
        next.method = Method::Get;
        next.body.clear();
        next.headers
            .retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
    }
    Ok(next)
}

fn is_redirect(r: &Response) -> bool {
    matches!(r.status, 301 | 302 | 303 | 307 | 308) && r.header("location").is_some()
}

impl<N: Net> WireNet<'_, N> {
    /// Send `request` (adding the cookies the jar holds for its URL) and track it for `caller`,
    /// or for the new id when it is the first hop.
    fn send(&mut self, caller: Option<ReqId>, mut request: Request, left: usize) -> ReqId {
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
        let id = self.net.fetch(request.clone());
        let caller = caller.unwrap_or(id);
        self.wire.flights.insert(
            id,
            Flight {
                caller,
                request,
                left,
            },
        );
        caller
    }
}

impl<N: Net> Net for WireNet<'_, N> {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.send(None, request, MAX_REDIRECTS)
    }

    fn poll(&mut self) -> Option<Completion> {
        loop {
            let (id, result) = self.net.poll()?;
            let Some(flight) = self.wire.flights.remove(&id) else {
                return Some((id, result));
            };
            let caller = flight.caller;
            let result = match result {
                Ok(r) => {
                    self.store_cookies(&r);
                    if !is_redirect(&r) {
                        self.finish(flight.request.max_bytes, r)
                    } else if flight.left == 0 {
                        Err(NetError::Failed("too many redirects".into()))
                    } else {
                        match follow(&flight.request, &r) {
                            Ok(next) => {
                                self.send(Some(caller), next, flight.left - 1);
                                continue;
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Err(e) => Err(e),
            };
            return Some((caller, result));
        }
    }

    fn cancel(&mut self, id: ReqId) {
        let current = self
            .wire
            .flights
            .iter()
            .find_map(|(cur, f)| (f.caller == id).then_some(*cur));
        if let Some(cur) = current {
            self.wire.flights.remove(&cur);
            self.net.cancel(cur);
        } else {
            self.net.cancel(id);
        }
    }
}
