//! What the core does to every request and response on the way to and from the host's
//! [`Net`], whatever the adapter: `Accept-Encoding` and content decoding, cookies, and the
//! `User-Agent` and `Accept` (`*/*`) of a request that has none, so that no adapter's own
//! default goes on the wire. The HTTP cache compares these for `Vary` (`cache.rs`), so a
//! header added here must be known there (test `wire_adds_only_headers_the_cache_compares`).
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
//! that follows redirects itself still works, but cookies set by its hops are lost. A request
//! with [`Request::same_origin`] (every script request) fails on a hop to another origin.
//!
//! Streams ([`Net::open`]) get the same cookies: `Cookie` on the handshake (a `ws:` URL
//! counts as `http:`, `wss:` as `https:`) and every `set-cookie` of `StreamEvent::Open` into
//! the jar. No `Accept-Encoding`, and the HTTP cache never sees them. An EventSource
//! handshake answered with a redirect is followed like a fetch's (same origin only, the
//! caller keeps its id); a WebSocket handshake is not redirected. Events of a stream the host
//! closed are dropped here.
//!
//! Network safety (docs/api.md): a request with [`Request::block_private`] (set for every
//! request a public page makes) never goes to a private host, on the first hop or any
//! redirect; a `file:` URL is reached only from a `file:` page; and `SameSite=Lax` or
//! `Strict` cookies stay off a request its [`Request::initiator`] makes to another site. A
//! refused first hop completes here, with [`NetError::Unsupported`], under an id of the
//! core's ([`ReqId::CORE`]); a refused hop fails the request with [`NetError::Redirect`].

use std::collections::{HashMap, VecDeque};

use url::Url;

use crate::cache::wall_clock;
use crate::cookies::{self, Jar};
use crate::encoding;
use crate::net::{
    Message, Method, Net, NetError, PRIVATE_REFUSED, ReqId, Request, Response, StreamEvent,
    StreamKind, header, is_http, is_private_host, is_public_page,
};

type Completion = (ReqId, Result<Response, NetError>);

/// Most redirects followed for one request.
const MAX_REDIRECTS: usize = 10;

/// The `Accept` of a request that names none: what browsers send for most subresources, and
/// what some adapters (ureq) would otherwise add on their own.
pub(crate) const DEFAULT_ACCEPT: &str = "*/*";

/// State that outlives one engine call.
pub(crate) struct Wire {
    pub jar: Jar,
    pub now: fn() -> u64,
    /// [`Config::user_agent`](crate::Config::user_agent), sent on every http(s) and ws(s) request.
    pub user_agent: String,
    /// The request in flight under each host id: the id the caller holds, the request as
    /// sent (to replay on a redirect) and the redirects left.
    flights: HashMap<ReqId, Flight>,
    /// The streams open, under their host ids.
    streams: HashMap<ReqId, StreamFlight>,
    /// Requests refused before they reached the host, until `poll` hands them out.
    refused: VecDeque<Completion>,
    /// Ids handed out for refused requests, counting up from [`ReqId::CORE`].
    next_refused: u64,
}

struct Flight {
    caller: ReqId,
    request: Request,
    left: usize,
}

struct StreamFlight {
    caller: ReqId,
    request: Request,
    kind: StreamKind,
    left: usize,
}

impl Wire {
    pub fn new(jar: Jar) -> Self {
        Self {
            jar,
            now: wall_clock,
            user_agent: crate::DEFAULT_USER_AGENT.into(),
            flights: HashMap::new(),
            streams: HashMap::new(),
            refused: VecDeque::new(),
            next_refused: ReqId::CORE,
        }
    }
}

pub(crate) struct WireNet<'a, N: Net> {
    pub wire: &'a mut Wire,
    pub net: &'a mut N,
}

fn is_ws(url: &str) -> bool {
    url.starts_with("ws://") || url.starts_with("wss://")
}

/// The URL the cookie jar sees: `ws:` is `http:` and `wss:` is `https:`.
fn cookie_url(url: &str) -> Option<Url> {
    let mut url = Url::parse(url).ok()?;
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        _ => return Some(url),
    };
    url.set_scheme(scheme).ok()?;
    Some(url)
}

fn has_header(r: &Request, name: &str) -> bool {
    header(&r.headers, name).is_some()
}

/// A request from a public page blocks the private network, however it was built.
fn mark(request: &mut Request) {
    request.block_private |= request.initiator.as_deref().is_some_and(is_public_page);
}

/// Why the core will not send `request`, if it will not: a private host for a request with
/// [`Request::block_private`] or a public initiator, or a `file:` URL for one whose
/// initiator is not a `file:` page.
pub(crate) fn refusal(request: &Request) -> Option<NetError> {
    let target = Url::parse(&request.url).ok()?;
    if target.scheme() == "file"
        && let Some(page) = &request.initiator
        && Url::parse(page).map_or(true, |p| p.scheme() != "file")
    {
        return Some(NetError::Unsupported(format!(
            "file: URL from a non-file page: {target}"
        )));
    }
    let block = request.block_private || request.initiator.as_deref().is_some_and(is_public_page);
    if block && target.host().is_some_and(|h| is_private_host(&h)) {
        return Some(NetError::Unsupported(format!(
            "{PRIVATE_REFUSED}: {target}"
        )));
    }
    None
}

/// Whether a request by `initiator` to `url` is cross-site for `SameSite` cookies: another
/// registrable domain (an IP address only matches itself), or a host-less initiator.
fn cross_site(initiator: &str, url: &Url) -> bool {
    let site = |u: &Url| u.host_str().map(cookies::site);
    Url::parse(initiator).map_or(true, |i| site(&i).is_none() || site(&i) != site(url))
}

impl<N: Net> WireNet<'_, N> {
    fn finish(&mut self, request: &Request, mut r: Response) -> Result<Response, NetError> {
        let encoding = r.header("content-encoding").map(str::to_owned);
        if let Some(encoding) = encoding
            && !r.body.is_empty()
        {
            (r.body, r.truncated) = encoding::decode(
                &encoding,
                &r.body,
                request.max_bytes,
                request.truncate,
                r.truncated,
            )?;
            r.headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("content-encoding")
                    && !k.eq_ignore_ascii_case("content-length")
            });
        }
        Ok(r)
    }

    fn store_cookies(&mut self, url: &str, headers: &[(String, String)]) {
        if !is_http(url) && !is_ws(url) {
            return;
        }
        let Some(url) = cookie_url(url) else { return };
        let now = (self.wire.now)();
        for (_, v) in headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        {
            if let Some(c) = cookies::parse(v, &url, now) {
                self.wire.jar.set_from(c, &url, now);
            }
        }
    }

    fn add_user_agent(&self, request: &mut Request) {
        if (is_http(&request.url) || is_ws(&request.url)) && !has_header(request, "user-agent") {
            request
                .headers
                .push(("User-Agent".into(), self.wire.user_agent.clone()));
        }
    }

    fn add_cookie(&mut self, request: &mut Request) {
        if (is_http(&request.url) || is_ws(&request.url))
            && !has_header(request, "cookie")
            && let Some(url) = cookie_url(&request.url)
            && let lax = request
                .initiator
                .as_deref()
                .is_none_or(|i| !cross_site(i, &url))
            && let Some(value) = self.wire.jar.header(&url, lax, (self.wire.now)())
        {
            request.headers.push(("Cookie".into(), value));
        }
    }
}

/// Where a redirect with this `status` and `location` sends the request: the request to make
/// there.
fn follow(request: &Request, status: u16, location: &str) -> Result<Request, NetError> {
    let target = Url::parse(&request.url)
        .and_then(|base| base.join(location))
        .map_err(|e| NetError::Redirect(format!("to {location}: {e}")))?;
    if !matches!(target.scheme(), "http" | "https") {
        return Err(NetError::Redirect(format!("to {target}")));
    }
    let mut next = request.clone();
    next.url = target.into();
    if let Some(e) = refusal(&next) {
        return Err(NetError::Redirect(e.to_string()));
    }
    let same_origin = Url::parse(&request.url)
        .is_ok_and(|u| Url::parse(&next.url).is_ok_and(|n| u.origin() == n.origin()));
    if request.same_origin && !same_origin {
        return Err(NetError::Redirect(format!(
            "to another origin: {}",
            next.url
        )));
    }
    // The jar decides the cookies of every hop.
    next.headers
        .retain(|(k, _)| !k.eq_ignore_ascii_case("cookie"));
    if !same_origin {
        next.headers
            .retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
    }
    if (status == 303 && !matches!(request.method, Method::Get | Method::Head))
        || (request.method == Method::Post && matches!(status, 301 | 302))
    {
        next.method = Method::Get;
        next.body.clear();
        next.headers
            .retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
    }
    Ok(next)
}

fn location(headers: &[(String, String)]) -> Option<&str> {
    header(headers, "location")
}

fn is_redirect(status: u16, headers: &[(String, String)]) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308) && location(headers).is_some()
}

impl<N: Net> WireNet<'_, N> {
    /// Send `request` (adding the cookies the jar holds for its URL) and track it for `caller`,
    /// or for the new id when it is the first hop.
    fn send_request(&mut self, caller: Option<ReqId>, mut request: Request, left: usize) -> ReqId {
        if is_http(&request.url) && !has_header(&request, "accept-encoding") {
            request
                .headers
                .push(("Accept-Encoding".into(), encoding::ACCEPT_ENCODING.into()));
        }
        self.add_user_agent(&mut request);
        if is_http(&request.url) && !has_header(&request, "accept") {
            request
                .headers
                .push(("Accept".into(), DEFAULT_ACCEPT.into()));
        }
        self.add_cookie(&mut request);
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

    /// The host id a stream's caller is currently served under (it changes on a redirect).
    fn stream_id(&self, caller: ReqId) -> ReqId {
        self.wire
            .streams
            .iter()
            .find_map(|(cur, f)| (f.caller == caller).then_some(*cur))
            .unwrap_or(caller)
    }

    /// Follow an EventSource redirect: drop the answered connection and open the target
    /// under the same caller id. `None` once it is open again; a `Closed` event for the
    /// caller if it cannot be followed.
    fn reopen(
        &mut self,
        id: ReqId,
        flight: StreamFlight,
        status: u16,
        headers: &[(String, String)],
    ) -> Option<StreamEvent> {
        self.net.close(id, 1000);
        let next = if flight.left == 0 {
            Err(NetError::Redirect("too many hops".into()))
        } else {
            follow(
                &flight.request,
                status,
                location(headers).unwrap_or_default(),
            )
        };
        let mut next = match next {
            Ok(n) => n,
            Err(e) => return Some(StreamEvent::Closed(Err(e))),
        };
        self.add_user_agent(&mut next);
        self.add_cookie(&mut next);
        match self.net.open(next.clone(), flight.kind.clone()) {
            Some(nid) => {
                self.wire.streams.insert(
                    nid,
                    StreamFlight {
                        caller: flight.caller,
                        request: next,
                        kind: flight.kind,
                        left: flight.left - 1,
                    },
                );
                None
            }
            None => Some(StreamEvent::Closed(Err(NetError::Unsupported(
                "redirect target".into(),
            )))),
        }
    }
}

/// The layer under the HTTP cache, as `document.cookie` reaches the jar: the wire layer has it.
pub(crate) trait Jarred {
    fn jar(&mut self) -> Option<(&mut Jar, u64)> {
        None
    }
}

impl<N: Net> Jarred for WireNet<'_, N> {
    fn jar(&mut self) -> Option<(&mut Jar, u64)> {
        let now = (self.wire.now)();
        Some((&mut self.wire.jar, now))
    }
}

impl<N: Net> Net for WireNet<'_, N> {
    fn fetch(&mut self, mut request: Request) -> ReqId {
        mark(&mut request);
        if let Some(e) = refusal(&request) {
            let id = ReqId(self.wire.next_refused);
            self.wire.next_refused += 1;
            self.wire.refused.push_back((id, Err(e)));
            return id;
        }
        self.send_request(None, request, MAX_REDIRECTS)
    }

    fn poll(&mut self) -> Option<Completion> {
        if let Some(done) = self.wire.refused.pop_front() {
            return Some(done);
        }
        loop {
            let (id, result) = self.net.poll()?;
            let Some(flight) = self.wire.flights.remove(&id) else {
                return Some((id, result));
            };
            let caller = flight.caller;
            let result = match result {
                Ok(r) => {
                    self.store_cookies(&r.url, &r.headers);
                    if !is_redirect(r.status, &r.headers) {
                        self.finish(&flight.request, r)
                    } else if flight.left == 0 {
                        Err(NetError::Redirect("too many hops".into()))
                    } else {
                        match follow(
                            &flight.request,
                            r.status,
                            location(&r.headers).unwrap_or_default(),
                        ) {
                            Ok(next) => {
                                self.send_request(Some(caller), next, flight.left - 1);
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
        if (ReqId::CORE..self.wire.next_refused).contains(&id.0) {
            self.wire.refused.retain(|(i, _)| *i != id);
            return;
        }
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

    fn open(&mut self, mut request: Request, kind: StreamKind) -> Option<ReqId> {
        // Streams come from scripts only: the same-origin rule holds for every hop.
        request.same_origin = true;
        mark(&mut request);
        if refusal(&request).is_some() {
            return None;
        }
        self.add_user_agent(&mut request);
        self.add_cookie(&mut request);
        let id = self.net.open(request.clone(), kind.clone())?;
        self.wire.streams.insert(
            id,
            StreamFlight {
                caller: id,
                request,
                kind,
                left: MAX_REDIRECTS,
            },
        );
        Some(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        let cur = self.stream_id(id);
        self.net.send(cur, message);
    }

    fn close(&mut self, id: ReqId, code: u16) {
        let cur = self.stream_id(id);
        let flight = self.wire.streams.get(&cur);
        // A WebSocket still delivers its final `Closed`; anything else is silent.
        if flight.is_none_or(|f| matches!(f.kind, StreamKind::EventSource)) {
            self.wire.streams.remove(&cur);
        }
        self.net.close(cur, code);
    }

    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        loop {
            let (id, event) = self.net.poll_stream()?;
            // Events of a stream that was closed (or never opened here) are dropped.
            let Some(flight) = self.wire.streams.get(&id) else {
                continue;
            };
            let caller = flight.caller;
            let event = match event {
                StreamEvent::Open {
                    status,
                    headers,
                    protocol,
                } => {
                    let url = flight.request.url.clone();
                    let redirect =
                        flight.kind == StreamKind::EventSource && is_redirect(status, &headers);
                    self.store_cookies(&url, &headers);
                    if !redirect {
                        StreamEvent::Open {
                            status,
                            headers,
                            protocol,
                        }
                    } else {
                        let Some(flight) = self.wire.streams.remove(&id) else {
                            continue;
                        };
                        match self.reopen(id, flight, status, &headers) {
                            None => continue,
                            Some(closed) => closed,
                        }
                    }
                }
                StreamEvent::Closed(r) => {
                    self.wire.streams.remove(&id);
                    StreamEvent::Closed(r)
                }
                other => other,
            };
            return Some((caller, event));
        }
    }

    fn held_bytes(&self) -> usize {
        self.net.held_bytes() + crate::net::queued_bytes(self.wire.refused.iter().map(|(_, r)| r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureNet;

    const ME: &str = "http://dev.local/";

    fn wire() -> Wire {
        let mut w = Wire::new(Jar::new(50, 65536));
        w.now = || 1000;
        w
    }

    fn open(headers: &[(&str, &str)]) -> StreamEvent {
        StreamEvent::Open {
            status: 200,
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            protocol: None,
        }
    }

    fn ws() -> StreamKind {
        StreamKind::WebSocket { protocols: vec![] }
    }

    fn cookie_of(r: &Request) -> Option<&str> {
        r.headers
            .iter()
            .find(|(k, _)| k == "Cookie")
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn handshake_sends_and_stores_cookies() {
        let mut w = wire();
        let mut inner = FixtureNet::new();
        inner
            .page(ME, 200, &[("Set-Cookie", "sid=1; Path=/")], b"")
            .stream("ws://dev.local/ws", vec![open(&[("Set-Cookie", "t=2")])])
            .page("http://dev.local/after", 200, &[], b"");
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        net.fetch(Request::get(ME, 10));
        net.poll().unwrap().1.unwrap();
        let id = net
            .open(Request::get("ws://dev.local/ws", 0), ws())
            .unwrap();
        let (got, event) = net.poll_stream().unwrap();
        assert_eq!((got, event), (id, open(&[("Set-Cookie", "t=2")])));
        net.fetch(Request::get("http://dev.local/after", 10));
        // The handshake carried sid and no Accept-Encoding; later requests carry both cookies.
        let handshake = &inner.requests[1];
        assert_eq!(cookie_of(handshake), Some("sid=1"));
        assert!(!has_header(handshake, "accept-encoding"));
        let c = cookie_of(&inner.requests[2]).unwrap();
        assert!(c.contains("sid=1") && c.contains("t=2"), "{c}");
    }

    #[test]
    fn unsupported_streams_stay_unsupported() {
        let mut w = wire();
        let mut inner = FixtureNet::new();
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        assert!(
            net.open(Request::get("ws://dev.local/x", 0), ws())
                .is_none()
        );
        assert!(net.poll_stream().is_none());
    }

    #[test]
    fn event_source_redirect_keeps_the_caller_id_and_stays_on_origin() {
        let redirect = |to: &str| StreamEvent::Open {
            status: 302,
            headers: vec![
                ("Location".into(), to.into()),
                ("Set-Cookie".into(), "hop=1".into()),
            ],
            protocol: None,
        };
        let mut w = wire();
        let mut inner = FixtureNet::new();
        inner
            .stream("http://dev.local/old", vec![redirect("/new")])
            .stream(
                "http://dev.local/new",
                vec![open(&[]), StreamEvent::Data(b"data: x\n\n".to_vec())],
            )
            .stream(
                "http://dev.local/away",
                vec![redirect("http://other.local/new")],
            );
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        let sse = StreamKind::EventSource;
        let id = net
            .open(Request::get("http://dev.local/old", 0), sse.clone())
            .unwrap();
        assert_eq!(net.poll_stream(), Some((id, open(&[]))));
        assert_eq!(
            net.poll_stream(),
            Some((id, StreamEvent::Data(b"data: x\n\n".to_vec())))
        );
        // The cookie of the first hop went out on the next one; the first connection was dropped.
        assert_eq!(cookie_of(&inner.requests[1]), Some("hop=1"));
        assert_eq!(inner.closed.len(), 1);
        // Closing through the caller id reaches the live connection.
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        net.close(id, 1000);
        assert_ne!(inner.closed[1].0, id);

        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        let away = net
            .open(Request::get("http://dev.local/away", 0), sse)
            .unwrap();
        let (got, event) = net.poll_stream().unwrap();
        assert_eq!(got, away);
        assert!(
            matches!(event, StreamEvent::Closed(Err(NetError::Redirect(m))) if m.contains("another origin"))
        );
        assert_eq!(inner.requests.len(), 3);
    }

    #[test]
    fn closed_event_source_is_silent_and_websocket_still_closes() {
        let mut w = wire();
        let mut inner = FixtureNet::new();
        inner
            .stream(
                "http://dev.local/events",
                vec![open(&[]), StreamEvent::Data(b"a".to_vec())],
            )
            .echo("ws://dev.local/ws");
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        let sse = net
            .open(
                Request::get("http://dev.local/events", 0),
                StreamKind::EventSource,
            )
            .unwrap();
        let sock = net
            .open(Request::get("ws://dev.local/ws", 0), ws())
            .unwrap();
        net.close(sse, 1000);
        net.send(sock, Message::Text("hi".into()));
        net.close(sock, 1000);
        let mut got = Vec::new();
        while let Some((id, e)) = net.poll_stream() {
            got.push((id, e));
        }
        assert!(got.iter().all(|(id, _)| *id == sock), "{got:?}");
        assert!(matches!(
            got.last(),
            Some((_, StreamEvent::Closed(Ok(Some((1000, _))))))
        ));
        assert!(w.streams.is_empty());
    }

    fn redirecting(status: u16, to: &str) -> FixtureNet {
        let mut inner = FixtureNet::new();
        inner
            .page("http://dev.local/a", status, &[("Location", to)], b"")
            .page("http://dev.local/b", 200, &[], b"ok")
            .page("http://other.local/b", 200, &[], b"ok");
        inner
    }

    #[test]
    fn same_origin_requests_fail_on_a_cross_origin_hop() {
        for (same_origin, ok) in [(true, false), (false, true)] {
            let mut w = wire();
            let mut inner = redirecting(302, "http://other.local/b");
            let mut net = WireNet {
                wire: &mut w,
                net: &mut inner,
            };
            let mut r = Request::get("http://dev.local/a", 10);
            r.same_origin = same_origin;
            let id = net.fetch(r);
            let (got, result) = net.poll().unwrap();
            assert_eq!(got, id);
            assert_eq!(result.is_ok(), ok, "{result:?}");
        }
        // A hop within the origin is fine.
        let mut w = wire();
        let mut inner = redirecting(302, "/b");
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        let mut r = Request::get("http://dev.local/a", 10);
        r.same_origin = true;
        net.fetch(r);
        assert_eq!(net.poll().unwrap().1.unwrap().body, b"ok");
    }

    #[test]
    fn redirect_methods() {
        let mut w = wire();
        let mut inner = redirecting(303, "/b");
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        for method in [Method::Put, Method::Head] {
            let mut r = Request::get("http://dev.local/a", 10);
            r.method = method;
            r.body = b"x".to_vec();
            net.fetch(r);
            net.poll().unwrap().1.unwrap();
        }
        // 303 turns a PUT into a GET without its body and keeps a HEAD.
        assert_eq!(inner.requests[1].method, Method::Get);
        assert!(inner.requests[1].body.is_empty());
        assert_eq!(inner.requests[3].method, Method::Head);
    }
    const PUBLIC: &str = "http://pub.example/";

    #[test]
    fn private_hosts() {
        for u in [
            "http://192.168.1.50/cm",
            "http://10.0.0.2/",
            "http://172.16.0.1/",
            "http://172.31.255.255/",
            "http://127.0.0.1:8080/",
            "http://169.254.1.1/",
            "http://100.64.0.1/",
            "http://0.0.0.0/",
            "http://0x7f.1/",
            "http://[::1]/",
            "http://[fd00::1]/",
            "http://[fe80::1]/",
            "http://[::ffff:192.168.1.1]/",
            "ws://localhost/",
            "http://printer/",
            "http://printer.local./",
            "http://a.localhost/",
            "http://nas.lan/",
            "http://x.internal/",
            "http://hub.home.arpa/",
        ] {
            assert!(crate::is_private_url(u), "{u}");
        }
        for u in [
            "http://pub.example/",
            "http://172.32.0.1/",
            "http://8.8.8.8/",
            "http://[2001:db8::1]/",
            "http://100.128.0.1/",
            "file:///sd/a.html",
            "data:text/html,x",
        ] {
            assert!(!crate::is_private_url(u), "{u}");
        }
    }

    #[test]
    fn a_public_page_reaches_no_private_host_and_no_file() {
        let mut w = wire();
        let mut inner = FixtureNet::new();
        inner
            .page("http://192.168.1.50/cm", 200, &[], b"on")
            .page("file:///sd/conf.js", 200, &[], b"x")
            .page(
                "http://pub.example/i.png",
                302,
                &[("Location", "http://192.168.1.50/cm")],
                b"",
            )
            .page("http://pub.example/ok", 200, &[], b"ok");
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        let from = |url: &str, page: &str| Request::get(url, 10).from_page(page);
        // Refused here, under an id of the core's, whatever built the request.
        let direct = net.fetch(from("http://192.168.1.50/cm", PUBLIC));
        let mut by_hand = Request::get("http://192.168.1.50/cm", 10);
        by_hand.initiator = Some(PUBLIC.into());
        net.fetch(by_hand);
        let file = net.fetch(from("file:///sd/conf.js", "http://192.168.1.9/"));
        let hop = net.fetch(from("http://pub.example/i.png", PUBLIC));
        let cancelled = net.fetch(from("http://[::1]/", PUBLIC));
        net.cancel(cancelled);
        let ok = net.fetch(from("http://pub.example/ok", PUBLIC));
        assert!(direct.0 >= ReqId::CORE && file.0 >= ReqId::CORE);
        let mut got = HashMap::new();
        while let Some((id, r)) = net.poll() {
            got.insert(id, r);
        }
        assert_eq!(got.len(), 5, "{got:?}");
        assert!(matches!(&got[&direct], Err(NetError::Unsupported(m)) if m.contains("private")));
        assert!(matches!(&got[&file], Err(NetError::Unsupported(m)) if m.contains("file:")));
        assert!(matches!(&got[&hop], Err(NetError::Redirect(m)) if m.contains("private")));
        assert_eq!(got[&ok].as_ref().unwrap().body, b"ok");
        // Only the two public URLs reached the host, with the flag for its address check.
        let sent: Vec<_> = inner.requests.iter().map(|r| r.url.as_str()).collect();
        assert_eq!(sent, ["http://pub.example/i.png", "http://pub.example/ok"]);
        assert!(inner.requests.iter().all(|r| r.block_private));
    }

    #[test]
    fn private_and_file_pages_and_the_user_reach_private_hosts() {
        let mut w = wire();
        let mut inner = FixtureNet::new();
        inner.page("http://192.168.1.50/cm", 200, &[], b"on").page(
            "file:///sd/b.js",
            200,
            &[],
            b"x",
        );
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        net.fetch(Request::get("http://192.168.1.50/cm", 10).from_page("http://hub.local/"));
        net.fetch(Request::get("http://192.168.1.50/cm", 10).from_page("file:///sd/a.html"));
        net.fetch(Request::get("file:///sd/b.js", 10).from_page("file:///sd/a.html"));
        net.fetch(Request::get("http://192.168.1.50/cm", 10));
        while let Some((_, r)) = net.poll() {
            r.unwrap();
        }
        assert_eq!(inner.requests.len(), 4);
        assert!(inner.requests.iter().all(|r| !r.block_private));
    }

    #[test]
    fn same_site_cookies_stay_off_cross_site_requests() {
        let mut w = wire();
        let mut inner = FixtureNet::new();
        let set = [
            ("Set-Cookie", "lax=1; SameSite=Lax"),
            ("Set-Cookie", "strict=1; SameSite=Strict"),
            // Dropped: `SameSite=None` needs `Secure`, which an http origin cannot set.
            ("Set-Cookie", "none=1; SameSite=None"),
            ("Set-Cookie", "plain=1"),
        ];
        inner.page("http://www.shop.example/", 200, &set, b"").page(
            "http://www.shop.example/x",
            200,
            &[],
            b"",
        );
        let mut net = WireNet {
            wire: &mut w,
            net: &mut inner,
        };
        net.fetch(Request::get("http://www.shop.example/", 10));
        net.poll().unwrap().1.unwrap();
        for page in [
            None,
            Some("http://img.shop.example/"),
            Some("http://evil.example/"),
        ] {
            let mut r = Request::get("http://www.shop.example/x", 10);
            if let Some(p) = page {
                r = r.from_page(p);
            }
            net.fetch(r);
            net.poll().unwrap().1.unwrap();
        }
        let cookies: Vec<_> = inner.requests[1..]
            .iter()
            .map(|r| cookie_of(r).unwrap())
            .collect();
        // The user's navigation and a same-site page get all; another site only the rest.
        assert!(cookies[0].contains("lax=1") && cookies[0].contains("strict=1"));
        assert!(cookies[1].contains("lax=1") && cookies[1].contains("strict=1"));
        assert!(
            !cookies[2].contains("lax") && !cookies[2].contains("strict"),
            "{}",
            cookies[2]
        );
        assert!(!cookies[2].contains("none=1") && cookies[2].contains("plain=1"));
    }
}
