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
//! that follows redirects itself still works, but cookies set by its hops are lost. A request
//! with [`Request::same_origin`] (every script request) fails on a hop to another origin.
//!
//! Streams ([`Net::open`]) get the same cookies: `Cookie` on the handshake (a `ws:` URL
//! counts as `http:`, `wss:` as `https:`) and every `set-cookie` of `StreamEvent::Open` into
//! the jar. No `Accept-Encoding`, and the HTTP cache never sees them. An EventSource
//! handshake answered with a redirect is followed like a fetch's (same origin only, the
//! caller keeps its id); a WebSocket handshake is not redirected. Events of a stream the host
//! closed are dropped here.

use std::collections::HashMap;

use url::Url;

use crate::cookies::{self, Jar};
use crate::encoding;
use crate::net::{
    Message, Method, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind,
};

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
    /// The streams open, under their host ids.
    streams: HashMap<ReqId, StreamFlight>,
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
            flights: HashMap::new(),
            streams: HashMap::new(),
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
    r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

impl<N: Net> WireNet<'_, N> {
    fn finish(&mut self, max: usize, mut r: Response) -> Result<Response, NetError> {
        let encoding = r.header("content-encoding").map(str::to_owned);
        if let Some(encoding) = encoding
            && !r.body.is_empty()
        {
            r.body = encoding::decode(&encoding, &r.body, max)?;
            r.headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("content-encoding")
                    && !k.eq_ignore_ascii_case("content-length")
            });
        }
        Ok(r)
    }

    fn store_cookies(&mut self, r: &Response) {
        self.store_cookies_of(&r.url, &r.headers);
    }

    fn store_cookies_of(&mut self, url: &str, headers: &[(String, String)]) {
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
                self.wire.jar.set(c, now);
            }
        }
    }

    fn add_cookie(&mut self, request: &mut Request) {
        if (is_http(&request.url) || is_ws(&request.url))
            && !has_header(request, "cookie")
            && let Some(url) = cookie_url(&request.url)
            && let Some(value) = self.wire.jar.header(&url, (self.wire.now)())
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
        .map_err(|e| NetError::Failed(format!("redirect to {location}: {e}")))?;
    if !matches!(target.scheme(), "http" | "https") {
        return Err(NetError::Failed(format!("redirect to {target}")));
    }
    let mut next = request.clone();
    next.url = target.into();
    let same_origin = Url::parse(&request.url)
        .is_ok_and(|u| Url::parse(&next.url).is_ok_and(|n| u.origin() == n.origin()));
    if request.same_origin && !same_origin {
        return Err(NetError::Failed(format!(
            "redirect to another origin: {}",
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
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .map(|(_, v)| v.as_str())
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
            Err(NetError::Failed("too many redirects".into()))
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

impl<N: Net> Net for WireNet<'_, N> {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.send_request(None, request, MAX_REDIRECTS)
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
                    if !is_redirect(r.status, &r.headers) {
                        self.finish(flight.request.max_bytes, r)
                    } else if flight.left == 0 {
                        Err(NetError::Failed("too many redirects".into()))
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
                    self.store_cookies_of(&url, &headers);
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
            matches!(event, StreamEvent::Closed(Err(NetError::Failed(m))) if m.contains("another origin"))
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
}
