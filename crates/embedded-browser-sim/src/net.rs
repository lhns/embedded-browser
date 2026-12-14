//! `Net` for the simulator: `file:` from disk, `http(s):` over ureq (rustls), each request
//! on its own thread so `fetch` never blocks the engine thread.
//!
//! Streams (`Net::open`) run on their own threads too (`stream.rs`) and report through one
//! channel.
//!
//! [`Request::block_private`]: such requests go through an agent whose resolver refuses a
//! name with any private address (and a WebSocket connects only to checked addresses), so
//! the addresses actually connected to are checked and a rebinding name is refused too. Refusals are
//! [`NetError::Unsupported`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use embedded_browser::{
    FileNet, Message, Net, NetError, PRIVATE_REFUSED, ReqId, Request, Response, StreamEvent,
    StreamKind, is_private_ip,
};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::DefaultConnector;

use crate::stream::{Cmd, event_source, web_socket};

type Completion = (ReqId, Result<Response, NetError>);
pub(crate) type Event = (ReqId, StreamEvent);

/// Called from a network thread after it queued a completion or a stream event, so a host
/// that sleeps until something happens (the desktop's event loop) knows to tick.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// A channel's sender that runs the [`Waker`] after each send.
pub(crate) struct Tx<T> {
    tx: Sender<T>,
    wake: Option<Waker>,
}

impl<T> Clone for Tx<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            wake: self.wake.clone(),
        }
    }
}

impl<T> Tx<T> {
    pub(crate) fn send(&self, value: T) -> Result<(), std::sync::mpsc::SendError<T>> {
        self.tx.send(value)?;
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(())
    }
}

pub(crate) struct Stream {
    /// `Some` for a WebSocket.
    cmd: Option<Sender<Cmd>>,
    stop: Arc<AtomicBool>,
    /// An EventSource's own agent: shutting it down ends the read its thread is blocked in.
    agent: Option<ureq::Agent>,
}

impl Stream {
    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(agent) = &self.agent {
            agent.clone().shutdown();
        }
    }
}

pub struct SimNet {
    next: u64,
    agent: ureq::Agent,
    /// For requests with `block_private`: its own pool, of public connections only.
    public_agent: ureq::Agent,
    local: VecDeque<Completion>,
    tx: Tx<Completion>,
    rx: Receiver<Completion>,
    /// Body bytes of the completions the threads queued and `poll` has not taken
    /// (`Net::held_bytes`).
    queued: Arc<AtomicUsize>,
    /// `http(s)` requests whose thread has not reported yet.
    in_flight: HashSet<ReqId>,
    /// Requests in flight whose completion is dropped.
    cancelled: HashSet<ReqId>,
    pub(crate) streams: HashMap<ReqId, Stream>,
    stream_tx: Tx<Event>,
    stream_rx: Receiver<Event>,
    /// `EB_RECORD` (measurement, `record.rs`): the tape.
    #[cfg(feature = "js")]
    tape: Option<crate::record::Tape>,
}

impl Default for SimNet {
    fn default() -> Self {
        let (tx, rx) = channel();
        let (stream_tx, stream_rx) = channel();
        Self {
            next: 0,
            agent: agent(false),
            public_agent: agent(true),
            local: VecDeque::new(),
            tx: Tx { tx, wake: None },
            rx,
            queued: Arc::default(),
            in_flight: HashSet::new(),
            cancelled: HashSet::new(),
            streams: HashMap::new(),
            stream_tx: Tx {
                tx: stream_tx,
                wake: None,
            },
            stream_rx,
            #[cfg(feature = "js")]
            tape: crate::record::Tape::from_env(),
        }
    }
}

/// An agent; with `public_only` it connects to public addresses only (no proxy, so it
/// resolves the names itself).
pub(crate) fn agent(public_only: bool) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // The core follows redirects, so it sees each hop's cookies.
        .max_redirects(0);
    if public_only {
        let config = config.proxy(None).build();
        ureq::Agent::with_parts(config, DefaultConnector::new(), PublicOnly::default())
    } else {
        config.build().into()
    }
}

/// ureq's resolver, refusing a name with any private address (the core's rule,
/// `embedded_browser::resolve_public`, on the addresses ureq then connects to).
#[derive(Debug, Default)]
struct PublicOnly(DefaultResolver);

impl Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let all = self.0.resolve(uri, config, timeout)?;
        if all.iter().any(|a| is_private_ip(a.ip())) {
            return Err(ureq::Error::Io(refusal()));
        }
        Ok(all)
    }
}

/// The refusal of a private address as an I/O error, which [`refused`] recognises.
pub(crate) fn refusal() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, PRIVATE_REFUSED)
}

/// Whether `e` is a [`refusal`]; it becomes `Unsupported`, so the cache does not answer it
/// with a stale copy.
pub(crate) fn refused(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied && e.to_string().starts_with(PRIVATE_REFUSED)
}

/// A ureq error as the core's.
pub(crate) fn ureq_error(e: ureq::Error) -> NetError {
    match e {
        ureq::Error::BodyExceedsLimit(_) => NetError::TooLarge,
        ureq::Error::Io(io) if refused(&io) => NetError::Unsupported(io.to_string()),
        e => NetError::Failed(e.to_string()),
    }
}

fn body_len(r: &Result<Response, NetError>) -> usize {
    r.as_ref().map_or(0, |r| r.body.len())
}

/// Queue a completion for `poll`, counting its body until it is taken.
fn queue(tx: &Tx<Completion>, queued: &AtomicUsize, id: ReqId, result: Result<Response, NetError>) {
    let n = body_len(&result);
    queued.fetch_add(n, Ordering::Relaxed);
    if tx.send((id, result)).is_err() {
        queued.fetch_sub(n, Ordering::Relaxed);
    }
}

impl Net for SimNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        #[cfg(feature = "js")]
        if let Some(tape) = &mut self.tape {
            tape.request(id, request.method.as_str(), &request.url);
        }
        if request.url.starts_with("http://") || request.url.starts_with("https://") {
            let agent = if request.block_private {
                self.public_agent.clone()
            } else {
                self.agent.clone()
            };
            let tx = self.tx.clone();
            let queued = self.queued.clone();
            self.in_flight.insert(id);
            std::thread::spawn(move || {
                queue(&tx, &queued, id, http(&agent, &request));
            });
        } else if request.url.starts_with("file:") {
            // On a thread too: a file on a slow or network drive must not block the caller.
            let tx = self.tx.clone();
            let queued = self.queued.clone();
            self.in_flight.insert(id);
            std::thread::spawn(move || {
                queue(&tx, &queued, id, FileNet::serve(&request));
            });
        } else {
            self.local.push_back((id, FileNet::serve(&request)));
        }
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        let next = self.poll_inner();
        #[cfg(feature = "js")]
        if let (Some(tape), Some((id, Ok(response)))) = (&mut self.tape, &next) {
            tape.response(*id, response);
        }
        next
    }

    fn cancel(&mut self, id: ReqId) {
        #[cfg(feature = "js")]
        if let Some(tape) = &mut self.tape {
            tape.cancel(id);
        }
        self.local.retain(|(i, _)| *i != id);
        // Only a request still in flight is remembered: the ids of finished or unknown ones
        // would never be removed.
        if self.in_flight.contains(&id) {
            self.cancelled.insert(id);
        }
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        let http = request.url.starts_with("http://") || request.url.starts_with("https://");
        let ws = request.url.starts_with("ws://") || request.url.starts_with("wss://");
        let id = ReqId(self.next + 1);
        #[cfg(feature = "js")]
        let request_url = request.url.clone();
        let tx = self.stream_tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut cmd, mut own_agent) = (None, None);
        match kind {
            StreamKind::EventSource if http => {
                // One agent per stream, so closing it shuts down only this connection.
                let (agent, stop) = (agent(request.block_private), stop.clone());
                own_agent = Some(agent.clone());
                std::thread::spawn(move || event_source(&agent, &request, id, &tx, &stop));
            }
            StreamKind::WebSocket { protocols } if http || ws => {
                let (cmd_tx, cmd_rx) = channel();
                cmd = Some(cmd_tx);
                let stop = stop.clone();
                std::thread::spawn(move || {
                    web_socket(&request, &protocols, id, &tx, &cmd_rx, &stop);
                });
            }
            _ => return None,
        }
        self.next += 1;
        #[cfg(feature = "js")]
        if let Some(tape) = &mut self.tape {
            tape.open(id.0, &request_url);
        }
        self.streams.insert(
            id,
            Stream {
                cmd,
                stop,
                agent: own_agent,
            },
        );
        Some(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        #[cfg(feature = "js")]
        if let (Some(tape), Message::Text(text)) = (&mut self.tape, &message) {
            tape.send(id.0, text);
        }
        if let Some(Stream { cmd: Some(cmd), .. }) = self.streams.get(&id) {
            let _ = cmd.send(Cmd::Send(message));
        }
    }

    fn close(&mut self, id: ReqId, code: u16) {
        let Some(stream) = self.streams.get(&id) else {
            return;
        };
        if let Some(cmd) = &stream.cmd {
            // The handshake runs on; the final `Closed` still arrives.
            let _ = cmd.send(Cmd::Close(code));
        } else {
            stream.stop();
            self.streams.remove(&id);
        }
    }

    fn held_bytes(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
            + self.local.iter().map(|(_, r)| body_len(r)).sum::<usize>()
    }

    fn poll_stream(&mut self) -> Option<Event> {
        loop {
            let (id, event) = self.stream_rx.try_recv().ok()?;
            // Events of an EventSource the host closed.
            if !self.streams.contains_key(&id) {
                continue;
            }
            if matches!(event, StreamEvent::Closed(_)) {
                self.streams.remove(&id);
            }
            #[cfg(feature = "js")]
            if let (Some(tape), StreamEvent::Message(Message::Text(text))) =
                (&mut self.tape, &event)
            {
                tape.recv(id.0, text);
            }
            return Some((id, event));
        }
    }
}

impl SimNet {
    /// Run `wake` on the network thread after every completion and stream event (see
    /// [`Waker`]). Set it before the first request.
    pub fn set_waker(&mut self, wake: Waker) {
        self.tx.wake = Some(wake.clone());
        self.stream_tx.wake = Some(wake);
    }

    fn poll_inner(&mut self) -> Option<Completion> {
        if let Some(next) = self.local.pop_front() {
            return Some(next);
        }
        loop {
            let next = self.rx.try_recv().ok()?;
            self.queued.fetch_sub(body_len(&next.1), Ordering::Relaxed);
            self.in_flight.remove(&next.0);
            if !self.cancelled.remove(&next.0) {
                return Some(next);
            }
        }
    }
}

impl Drop for SimNet {
    fn drop(&mut self) {
        for s in self.streams.values() {
            s.stop();
        }
    }
}

pub(crate) fn failed(e: impl std::fmt::Display) -> NetError {
    NetError::Failed(e.to_string())
}

pub(crate) fn header_list(headers: &ureq::http::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect()
}

fn http(agent: &ureq::Agent, request: &Request) -> Result<Response, NetError> {
    use ureq::ResponseExt;
    let failed = ureq_error;
    let mut builder = ureq::http::Request::builder()
        .method(request.method.as_str())
        .uri(&request.url);
    for (k, v) in &request.headers {
        builder = builder.header(k, v);
    }
    let sent = builder
        .body(if request.method.has_body() {
            request.body.clone()
        } else {
            Vec::new()
        })
        .map_err(|e| NetError::Failed(e.to_string()))?;
    let mut response = agent.run(sent).map_err(failed)?;
    let url = response.get_uri().to_string();
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let headers = header_list(response.headers());
    let mut truncated = false;
    let body = if request.truncate {
        // One byte past the limit says there is more; dropping the response closes the
        // connection instead of reading the rest.
        use std::io::Read;
        let mut body = Vec::new();
        response
            .body_mut()
            .with_config()
            .limit(u64::MAX)
            .reader()
            .take(request.max_bytes as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| NetError::Failed(e.to_string()))?;
        if body.len() > request.max_bytes {
            body.truncate(request.max_bytes);
            truncated = true;
        }
        body
    } else {
        response
            .body_mut()
            .with_config()
            .limit(request.max_bytes as u64)
            .read_to_vec()
            .map_err(failed)?
    };
    let mut r = Response::new(url, status, body);
    r.truncated = truncated;
    r.content_type = content_type;
    r.headers = headers;
    Ok(r)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use embedded_browser::Method;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    pub(crate) fn listener() -> (TcpListener, u16) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    /// Everything up to the blank line after the request head, and the body after it.
    pub(crate) fn read_request(s: &mut TcpStream) -> String {
        let mut got = Vec::new();
        let mut buf = [0u8; 1024];
        while !got.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    pub(crate) fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if let Some(v) = f() {
                return v;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out");
    }

    #[test]
    fn fetch_sends_the_method_and_body() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = l.accept().unwrap();
                let head = read_request(&mut s);
                let line = head.lines().next().unwrap().to_owned();
                // The body follows the head; read what the length says.
                let have = head.split("\r\n\r\n").nth(1).map_or(0, str::len);
                let want = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|v| v.parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                let mut rest = vec![0u8; want.saturating_sub(have)];
                s.read_exact(&mut rest).unwrap();
                let reply = format!("{line} body={want}");
                write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
        });
        let mut net = SimNet::default();
        let mut sent = Vec::new();
        for (method, body) in [
            (Method::Put, &b"abc"[..]),
            (Method::Delete, b""),
            (Method::Patch, b"xy"),
        ] {
            let mut r = Request::get(format!("http://127.0.0.1:{port}/r"), 100);
            r.method = method;
            r.body = body.to_vec();
            sent.push(net.fetch(r));
            let (id, res) = until(|| net.poll());
            assert_eq!(id, *sent.last().unwrap());
            let body = String::from_utf8(res.unwrap().body).unwrap();
            assert!(body.starts_with(method.as_str()), "{body}");
            assert!(body.ends_with(&format!("body={}", r_len(method))), "{body}");
        }
        server.join().unwrap();
    }

    #[test]
    fn truncate_stops_at_the_limit_and_marks_it() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = l.accept().unwrap();
                read_request(&mut s);
                // The client may hang up before the whole body is out.
                let body = "x".repeat(1000);
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n{body}"
                );
            }
        });
        let mut net = SimNet::default();
        let mut get = |max: usize, truncate: bool| {
            let mut r = Request::get(format!("http://127.0.0.1:{port}/"), max);
            r.truncate = truncate;
            net.fetch(r);
            until(|| net.poll()).1
        };
        let cut = get(100, true).unwrap();
        assert_eq!((cut.body.len(), cut.truncated), (100, true));
        let exact = get(1000, true).unwrap();
        assert_eq!((exact.body.len(), exact.truncated), (1000, false));
        assert_eq!(get(100, false).unwrap_err(), NetError::TooLarge);
        server.join().unwrap();
    }

    #[test]
    fn cancel_records_only_requests_in_flight() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            read_request(&mut s);
            s.write_all(
                b"HTTP/1.1 200 OK
Content-Length: 2
Connection: close

ok",
            )
            .unwrap();
        });
        let mut net = SimNet::default();
        let done = net.fetch(Request::get(format!("http://127.0.0.1:{port}/"), 10));
        assert_eq!(until(|| net.poll()).0, done);
        server.join().unwrap();
        // Already delivered, never issued, and a local answer still queued.
        net.cancel(done);
        net.cancel(ReqId(u64::MAX - 1));
        let local = net.fetch(Request::get("ftp://example.com/x", 10));
        net.cancel(local);
        assert!(net.poll().is_none());
        assert!(net.cancelled.is_empty(), "{:?}", net.cancelled);
    }

    #[test]
    fn file_reads_answer_from_a_thread() {
        let mut net = SimNet::default();
        let id = net.fetch(Request::get("file:///no/such/file", 10));
        let (got, result) = until(|| net.poll());
        assert_eq!(got, id);
        assert!(result.is_err());
        // A cancelled read's answer is dropped when it comes.
        let id = net.fetch(Request::get("file:///no/such/file", 10));
        net.cancel(id);
        std::thread::sleep(Duration::from_millis(100));
        assert!(net.poll().is_none());
    }

    #[test]
    fn block_private_refuses_a_private_address_before_connecting() {
        // A listener nobody accepts on: a connection attempt would still succeed.
        let (_l, port) = listener();
        let mut net = SimNet::default();
        let blocked = |url: String| {
            let mut r = Request::get(url, 10);
            r.block_private = true;
            r
        };
        // `localhost` resolves to loopback, as a rebinding name would.
        net.fetch(blocked(format!("http://localhost:{port}/")));
        let (_, result) = until(|| net.poll());
        assert!(
            matches!(result, Err(NetError::Unsupported(_))),
            "{result:?}"
        );
        for kind in [
            StreamKind::EventSource,
            StreamKind::WebSocket { protocols: vec![] },
        ] {
            let url = format!("http://127.0.0.1:{port}/");
            net.open(blocked(url), kind).unwrap();
            let (_, event) = until(|| net.poll_stream());
            assert!(
                matches!(event, StreamEvent::Closed(Err(NetError::Unsupported(_)))),
                "{event:?}"
            );
        }
    }

    fn r_len(m: Method) -> usize {
        match m {
            Method::Put => 3,
            Method::Patch => 2,
            _ => 0,
        }
    }
}
