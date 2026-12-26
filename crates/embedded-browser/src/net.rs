//! The non-blocking network seam (ADR 0003).

use std::collections::VecDeque;

use crate::blob::BlobStore;

/// Identifies a request issued through [`Net::fetch`]. Chosen by the [`Net`] implementation;
/// it must be unique among the requests in flight and below [`ReqId::CORE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReqId(pub u64);

impl ReqId {
    /// Ids from here up are the core's: requests it answers itself (the HTTP cache, the
    /// requests it refuses) never reach the [`Net`]. A counter from 1 stays far below.
    pub const CORE: u64 = 1 << 62;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
    Patch,
    Head,
    Options,
}

impl Method {
    /// The method's name on the request line.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Patch => "PATCH",
            Method::Head => "HEAD",
            Method::Options => "OPTIONS",
        }
    }

    /// Whether a request with this method carries `Request::body` (`GET`, `HEAD` and
    /// `OPTIONS` never do).
    pub fn has_body(self) -> bool {
        matches!(
            self,
            Method::Post | Method::Put | Method::Patch | Method::Delete
        )
    }
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Request {
    /// Absolute URL.
    pub url: String,
    pub method: Method,
    /// Set by the core: `Accept-Encoding` and `Cookie` on `http(s)` requests. Send them as
    /// given; do not decode the response yourself. Do not follow redirects either: return the
    /// `3xx` with its `Location` and `Set-Cookie` headers, the core follows it (`wire.rs`).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The response body may not exceed this; the implementation should stop reading and
    /// fail with [`NetError::TooLarge`] instead of buffering more (unless [`Request::truncate`]
    /// is set). It applies to the bytes read; the core also applies it to the decoded body.
    pub max_bytes: usize,
    /// Set for documents: at `max_bytes` stop reading, close the connection and return the
    /// bytes read with [`Response::truncated`] set, instead of failing with
    /// [`NetError::TooLarge`]. The core shows such a page cut short. An implementation that
    /// ignores the flag keeps failing with `TooLarge` and the page is refused.
    pub truncate: bool,
    /// Serve a stored copy whatever its age if there is one. Set for back navigation; only
    /// a [`BlobStore`](crate::BlobStore) cache acts on it, a plain [`Net`] ignores it.
    pub allow_stale: bool,
    /// Fail the request if a redirect leaves the origin of `url`. Set for requests from
    /// scripts (docs/js/j2-design.md section 6); a navigation may be redirected anywhere.
    /// Streams always have this rule.
    pub same_origin: bool,
    /// The URL of the document whose content or scripts made this request (a subresource, a
    /// `src` script, a script's request or navigation). `None` for a navigation the user
    /// started (a tapped link, a submitted form) and the embedder's own loads. The core
    /// takes `SameSite` cookies off cross-site requests by it, and refuses `file:` targets
    /// unless it is a `file:` page. Set it with [`Request::from_page`].
    pub initiator: Option<String>,
    /// Private Network Access: the request comes from a public page (one whose host is not
    /// [private](is_private_url), and not `file:`), so it must not reach the private
    /// network. The core refuses a private URL itself, on every redirect hop too. An adapter
    /// must also check the address the host name resolves to, before connecting, and refuse
    /// a [private](is_private_ip) one with [`NetError::Unsupported`] (not `Failed`, which the
    /// cache answers with a stale copy). That check also stops DNS rebinding. Set by
    /// [`Request::from_page`] (and by the core for any request with a public `initiator`).
    pub block_private: bool,
}

impl Request {
    pub fn get(url: impl Into<String>, max_bytes: usize) -> Self {
        Self {
            url: url.into(),
            method: Method::Get,
            headers: Vec::new(),
            body: Vec::new(),
            max_bytes,
            truncate: false,
            allow_stale: false,
            same_origin: false,
            initiator: None,
            block_private: false,
        }
    }

    /// Mark the request as made by the document at `page`: [`Request::initiator`], and
    /// [`Request::block_private`] when `page` is public.
    pub fn from_page(mut self, page: &str) -> Self {
        self.block_private |= is_public_page(page);
        self.initiator = Some(page.to_owned());
        self
    }
}

/// Whether `ip` is on the private network: loopback, RFC 1918, link-local, CGNAT
/// (`100.64.0.0/10`), `0.0.0.0/8`, broadcast, IPv6 loopback, unspecified, unique local
/// (`fc00::/7`) and link-local (`fe80::/10`), and IPv4-mapped (`::ffff:a.b.c.d`) and
/// IPv4-compatible (`::a.b.c.d`) forms of these.
pub fn is_private_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 0
                || a == 10
                || a == 127
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || (a == 100 && (64..128).contains(&b))
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_ip(IpAddr::V4(v4));
            }
            let s = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                // The deprecated `::a.b.c.d`, which some stacks still route as IPv4.
                || (s[..6] == [0; 6] && s[6] != 0)
        }
    }
}

/// Resolve `host` (a name or an address literal, brackets allowed) for a request with
/// [`Request::block_private`], refusing it if any address is [private](is_private_ip): any,
/// not just the first, since the connection may use another. Blocking: call it on the
/// adapter's own thread, just before connecting, and connect to the returned addresses where
/// the transport allows (that closes the DNS rebinding window between check and connect).
pub fn resolve_public(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, NetError> {
    use std::net::ToSocketAddrs;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| NetError::Failed(format!("resolve {host}: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(NetError::Failed(format!("{host} did not resolve")));
    }
    if addrs.iter().any(|a| is_private_ip(a.ip())) {
        return Err(NetError::Unsupported(format!(
            "{PRIVATE_REFUSED}: {host} resolves to a private address"
        )));
    }
    Ok(addrs)
}

/// The start of the message of every refusal by [`Request::block_private`].
pub const PRIVATE_REFUSED: &str = "private network address from a public page";

#[cfg(test)]
mod private_tests {
    use super::*;

    #[test]
    fn private_and_public_addresses() {
        let p = |s: &str| is_private_ip(s.parse().unwrap());
        for a in [
            "10.1.2.3",
            "127.0.0.1",
            "0.0.0.0",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fdff::1",
            "fe80::1",
            "febf::1",
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "::10.0.0.1",
        ] {
            assert!(p(a), "{a}");
        }
        for a in [
            "8.8.8.8",
            "172.15.0.1",
            "172.32.0.1",
            "100.63.0.1",
            "100.128.0.1",
            "192.169.0.1",
            "169.253.0.1",
            "11.0.0.1",
            "2001:db8::1",
            "2606:4700::1",
            "fec0::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!p(a), "{a}");
        }
    }

    #[test]
    fn literals_resolve_without_a_network() {
        for h in ["127.0.0.1", "[::1]", "192.168.1.1", "localhost"] {
            assert!(
                matches!(resolve_public(h, 80), Err(NetError::Unsupported(_))),
                "{h}"
            );
        }
        assert!(resolve_public("8.8.8.8", 443).is_ok());
    }
}

/// Whether a host names the private network: a [private address](is_private_ip), or a name
/// that only resolves there: `localhost`, a single label (`printer`), or one under
/// `.localhost`, `.local`, `.lan`, `.internal` or `.home.arpa`.
pub(crate) fn is_private_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Ipv4(ip) => is_private_ip((*ip).into()),
        url::Host::Ipv6(ip) => is_private_ip((*ip).into()),
        url::Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            !name.contains('.')
                || [".localhost", ".local", ".lan", ".internal", ".home.arpa"]
                    .iter()
                    .any(|s| name.ends_with(s))
        }
    }
}

/// Whether `url`'s host is [private](is_private_ip) or a private name (`localhost`,
/// `printer`, `*.local`, `*.lan`, `*.internal`, `*.home.arpa`). False for a URL without a
/// host (`file:`, `data:`) or one that does not parse.
pub fn is_private_url(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .is_some_and(|u| u.host().is_some_and(|h| is_private_host(&h)))
}

/// Whether a document at `url` is public for [`Request::block_private`]: anything but a
/// `file:` page or one on a private host (fail closed: `data:` and unparsable URLs are
/// public).
pub(crate) fn is_public_page(url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(u) if u.scheme() == "file" => false,
        Ok(u) => !u.host().is_some_and(|h| is_private_host(&h)),
        Err(_) => true,
    }
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Response {
    /// The URL this response is for: the request's, or the final one if the adapter followed
    /// redirects itself (it should not, see [`Request::headers`]).
    pub url: String,
    pub status: u16,
    pub content_type: Option<String>,
    /// Response headers (names in any case), optional; a repeated header is repeated here.
    /// The core reads `content-encoding` (it decodes `gzip` and `deflate`, so pass it on),
    /// every `set-cookie` (the cookie jar), and for the HTTP cache `etag`, `last-modified`,
    /// `cache-control`, `expires` and `vary`; without those nothing is cached.
    pub headers: Vec<(String, String)>,
    /// The body as received, not decoded: the core undoes `Content-Encoding` and enforces
    /// [`Request::max_bytes`] on the decoded size.
    pub body: Vec<u8>,
    /// The body stops at [`Request::max_bytes`] and the server had more (only for a request
    /// with [`Request::truncate`]). The core clears it again if decoding shows the content
    /// was complete.
    pub truncated: bool,
    /// Set by the HTTP cache: a stored copy served because the network failed. Adapters
    /// leave it false.
    pub stale: bool,
}

impl Response {
    pub fn new(url: impl Into<String>, status: u16, body: Vec<u8>) -> Self {
        Self {
            url: url.into(),
            status,
            content_type: None,
            headers: Vec::new(),
            body,
            truncated: false,
            stale: false,
        }
    }

    /// The first header called `name`, compared without case.
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

/// The first of `headers` called `name`, compared without case.
pub(crate) fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Whether `url` is `http:` or `https:`.
pub(crate) fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    /// The body exceeded [`Request::max_bytes`].
    TooLarge,
    /// The scheme or method is not supported by this implementation.
    Unsupported(String),
    /// DNS, connection, TLS, I/O or protocol failure.
    Failed(String),
    /// The server answered with a redirect the core does not follow: too many hops, a bad
    /// or non-`http(s)` `Location`, or another origin for a [`Request::same_origin`]
    /// request. Set by the core (`wire.rs`), never by an adapter.
    Redirect(String),
    /// The server answered with a body its `Content-Encoding` does not describe (corrupt
    /// gzip or deflate). Set by the core (`encoding.rs`), never by an adapter.
    Decode(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::TooLarge => f.write_str("response too large"),
            NetError::Unsupported(s) => write!(f, "unsupported: {s}"),
            NetError::Failed(s) => write!(f, "failed: {s}"),
            NetError::Redirect(s) => write!(f, "redirect: {s}"),
            NetError::Decode(s) => write!(f, "decode: {s}"),
        }
    }
}

/// How [`Net::open`] connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamKind {
    /// A GET whose body is read as it arrives (`text/event-stream`). The request carries
    /// the headers; the adapter does not parse the events.
    EventSource,
    /// A WebSocket: `request.url` is `ws:` or `wss:` (an adapter may take `http:` and
    /// `https:` too), `protocols` are offered in `Sec-WebSocket-Protocol`. Framing, ping and
    /// pong and the close handshake are the adapter's.
    WebSocket { protocols: Vec<String> },
}

/// One WebSocket message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
}

/// What a stream delivers through [`Net::poll_stream`]. Every opened stream yields at most
/// one `Open`, first, then data, then exactly one `Closed` (unless it was closed with
/// [`Net::close`], see there).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    /// The server answered. EventSource: any HTTP status, with its headers (the host decides
    /// what is acceptable; a `3xx` with `Location` is followed by the core, see `wire.rs`).
    /// WebSocket: only a completed handshake (`101`); a refused one is `Closed(Err(_))`.
    /// `headers` carries every `set-cookie`. `protocol` is the subprotocol the server chose.
    Open {
        status: u16,
        headers: Vec<(String, String)>,
        protocol: Option<String>,
    },
    /// EventSource: body bytes as they arrive, split anywhere (not on UTF-8 or line
    /// boundaries).
    Data(Vec<u8>),
    /// WebSocket: one whole message.
    Message(Message),
    /// The stream ended. `Ok(Some((code, reason)))`: a WebSocket close frame with its status;
    /// `Ok(None)`: the body ended or the close carried no status; `Err`: the connection
    /// failed, or a WebSocket handshake was refused.
    Closed(Result<Option<(u16, String)>, NetError>),
}

/// Network access for documents and subresources, polled from the engine thread.
///
/// Network safety: honour [`Request::block_private`] by checking the resolved address
/// before connecting (see there); the core does the URL checks.
///
/// `fetch` must not block: it starts the request and returns. Completions are returned by
/// `poll`, which [`Browser::tick`](crate::Browser::tick) drains. Every fetched id must
/// complete exactly once (success or error) unless it is cancelled.
///
/// Ids must be unique for the life of the `Net`: never reused, even after completion or
/// cancel (a counter does it), and below [`ReqId::CORE`]. The core follows a redirect
/// with a new `fetch` and keeps the first hop's id for the caller, so a reused id could
/// stand for two requests at once.
pub trait Net {
    fn fetch(&mut self, request: Request) -> ReqId;

    /// The next finished request, if any.
    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)>;

    /// The engine no longer wants this response (e.g. after a new navigation).
    fn cancel(&mut self, _id: ReqId) {}

    /// Open a long-lived connection. `None`: this `Net` has no streams (the default), or not
    /// of this kind or scheme; nothing was started. Otherwise the returned id (unique among
    /// all requests in flight, streams included) names the stream in [`Net::poll_stream`],
    /// [`Net::send`] and [`Net::close`], and it delivers its events there, never through
    /// [`Net::poll`]. Like `fetch` it must not block. The core adds `Cookie` (no
    /// `Accept-Encoding`) and reads `Set-Cookie` from `Open`.
    fn open(&mut self, _request: Request, _kind: StreamKind) -> Option<ReqId> {
        None
    }

    /// Send a message on a WebSocket. Ignored for other kinds and unknown ids. The host does
    /// not send before `Open`.
    fn send(&mut self, _id: ReqId, _message: Message) {}

    /// The host is done with the stream. A WebSocket starts its close handshake with `code`
    /// and still delivers its final `Closed`; an EventSource drops its connection and
    /// delivers nothing more.
    fn close(&mut self, _id: ReqId, _code: u16) {}

    /// The next event of any stream, if any. [`Browser::tick`](crate::Browser::tick) drains
    /// it after `poll`.
    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        None
    }

    /// The bytes this `Net` holds for the engine that are not the page's: response bodies and
    /// stream chunks queued for [`poll`](Self::poll) and not yet taken, buffers of requests in
    /// flight. The measured check (docs/adr/0030) leaves them out of the page's bytes, and
    /// waits for them to go before it cuts for what it finds. Only bytes the Rust allocator
    /// holds (a C buffer is not in the count and must not be subtracted from it), counted for
    /// exactly as long as they are held. The default: none.
    fn held_bytes(&self) -> usize {
        0
    }
}

/// The HTTP cache over the wire layer, which also reaches the store.
pub(crate) trait StoreNet: Net {
    fn store(&mut self) -> &mut dyn BlobStore;
    /// The cookie jar and the clock it reads (`document.cookie`).
    fn jar(&mut self) -> Option<(&mut crate::cookies::Jar, u64)>;
}

/// The engine's `Net`: [`StoreNet`] under the host's request routing (`route.rs`).
pub(crate) trait EngineNet: Net {
    fn store(&mut self) -> &mut dyn BlobStore;
    /// Start a request for the host; its completion comes from [`next_host`](Self::next_host)
    /// only.
    fn fetch_host(&mut self, request: Request) -> ReqId;
    fn next_host(&mut self) -> Option<(ReqId, Result<Response, NetError>)>;
    /// A navigation: cancel the host's requests in flight and forget finished ones.
    fn clear_host(&mut self);
    /// The host's requests in flight or finished and not taken yet.
    fn host_requests(&self) -> usize;
    /// The cookie jar and the clock it reads (`document.cookie`).
    fn jar(&mut self) -> Option<(&mut crate::cookies::Jar, u64)>;
}

/// The body bytes of the answers a `Net` has queued, for [`Net::held_bytes`].
pub(crate) fn queued_bytes<'a>(
    done: impl IntoIterator<Item = &'a Result<Response, NetError>>,
) -> usize {
    done.into_iter()
        .filter_map(|r| r.as_ref().ok())
        .map(|r| r.body.len())
        .sum()
}

/// A [`Net`] serving `file:` URLs from the local file system (an SD card on the device,
/// the corpus on the host). Reads complete on the next `poll`.
#[derive(Default)]
pub struct FileNet {
    next: u64,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl FileNet {
    /// Answer a `file:` request synchronously: a `GET` is [`FileNet::read`], other methods
    /// are unsupported. For adapters that serve `file:` beside the network.
    pub fn serve(request: &Request) -> Result<Response, NetError> {
        match request.method {
            Method::Get => Self::read_with(&request.url, request.max_bytes, request.truncate),
            m => Err(NetError::Unsupported(format!("{} to file:", m.as_str()))),
        }
    }

    /// Read a `file:` URL synchronously, honouring `max_bytes`.
    pub fn read(url: &str, max_bytes: usize) -> Result<Response, NetError> {
        Self::read_with(url, max_bytes, false)
    }

    /// As [`FileNet::read`]; with `truncate` a file over `max_bytes` yields its first
    /// `max_bytes`, marked [`Response::truncated`].
    pub fn read_with(url: &str, max_bytes: usize, truncate: bool) -> Result<Response, NetError> {
        use std::io::Read;
        let parsed = url::Url::parse(url).map_err(|e| NetError::Failed(e.to_string()))?;
        if parsed.scheme() != "file" {
            return Err(NetError::Unsupported(parsed.scheme().to_owned()));
        }
        // Local files only: never a remote host (`file://server/share`, which Windows opens as
        // a UNC path over SMB), nor a path that is UNC once converted (checked below).
        if parsed
            .host_str()
            .is_some_and(|h| !h.is_empty() && h != "localhost")
        {
            return Err(NetError::Unsupported(format!("remote file: URL: {url}")));
        }
        let path = parsed
            .to_file_path()
            .map_err(|()| NetError::Failed(format!("not a local path: {url}")))?;
        let shown = path.to_string_lossy();
        if shown.starts_with("\\\\") || shown.starts_with("//") {
            return Err(NetError::Unsupported(format!("remote file: URL: {url}")));
        }
        let failed = |e: std::io::Error| NetError::Failed(e.to_string());
        let len = std::fs::metadata(&path).map_err(failed)?.len();
        let over = len > max_bytes as u64;
        if over && !truncate {
            return Err(NetError::TooLarge);
        }
        let mut body = Vec::new();
        std::fs::File::open(&path)
            .and_then(|f| f.take(max_bytes as u64).read_to_end(&mut body))
            .map_err(failed)?;
        let mut r = Response::new(url, 200, body);
        r.truncated = over;
        Ok(r)
    }
}

impl Net for FileNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        self.done.push_back((id, Self::serve(&request)));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        self.done.retain(|(i, _)| *i != id);
    }

    fn held_bytes(&self) -> usize {
        queued_bytes(self.done.iter().map(|(_, r)| r))
    }
}
