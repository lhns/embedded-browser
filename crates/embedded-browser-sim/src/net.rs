//! `Net` for the simulator: `file:` from disk, `http(s):` over ureq (rustls), each request
//! on its own thread so `fetch` never blocks the engine thread.
//!
//! Streams (`Net::open`): a WebSocket is a tungstenite client on its own thread, an
//! EventSource a GET read in chunks on its own thread. Both report through one channel.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use embedded_browser::{
    FileNet, Message, Method, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind,
};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tungstenite::stream::MaybeTlsStream;

type Completion = (ReqId, Result<Response, NetError>);
type Event = (ReqId, StreamEvent);
type Socket = tungstenite::WebSocket<MaybeTlsStream<TcpStream>>;

/// What the host asked of a WebSocket after it opened.
enum Cmd {
    Send(Message),
    Close(u16),
}

struct Stream {
    /// `Some` for a WebSocket.
    cmd: Option<Sender<Cmd>>,
    stop: Arc<AtomicBool>,
}

pub struct SimNet {
    next: u64,
    agent: ureq::Agent,
    local: VecDeque<Completion>,
    tx: Sender<Completion>,
    rx: Receiver<Completion>,
    cancelled: Vec<ReqId>,
    streams: HashMap<ReqId, Stream>,
    stream_tx: Sender<Event>,
    stream_rx: Receiver<Event>,
}

impl Default for SimNet {
    fn default() -> Self {
        let (tx, rx) = channel();
        let (stream_tx, stream_rx) = channel();
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // The core follows redirects, so it sees each hop's cookies.
            .max_redirects(0)
            .user_agent("embedded-browser-sim/0.0")
            .build()
            .into();
        Self {
            next: 0,
            agent,
            local: VecDeque::new(),
            tx,
            rx,
            cancelled: Vec::new(),
            streams: HashMap::new(),
            stream_tx,
            stream_rx,
        }
    }
}

impl Net for SimNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        if request.url.starts_with("http://") || request.url.starts_with("https://") {
            let agent = self.agent.clone();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send((id, http(&agent, &request)));
            });
        } else {
            let result = match request.method {
                Method::Get => FileNet::read(&request.url, request.max_bytes),
                m => Err(NetError::Unsupported(format!("{} to file:", m.as_str()))),
            };
            self.local.push_back((id, result));
        }
        id
    }

    fn poll(&mut self) -> Option<Completion> {
        loop {
            let next = self.local.pop_front().or_else(|| self.rx.try_recv().ok())?;
            if let Some(i) = self.cancelled.iter().position(|c| *c == next.0) {
                self.cancelled.swap_remove(i);
                continue;
            }
            return Some(next);
        }
    }

    fn cancel(&mut self, id: ReqId) {
        self.cancelled.push(id);
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        let http = request.url.starts_with("http://") || request.url.starts_with("https://");
        let ws = request.url.starts_with("ws://") || request.url.starts_with("wss://");
        let id = ReqId(self.next + 1);
        let tx = self.stream_tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let mut cmd = None;
        match kind {
            StreamKind::EventSource if http => {
                let (agent, stop) = (self.agent.clone(), stop.clone());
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
        self.streams.insert(id, Stream { cmd, stop });
        Some(id)
    }

    fn send(&mut self, id: ReqId, message: Message) {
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
            stream.stop.store(true, Ordering::Relaxed);
            self.streams.remove(&id);
        }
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
            return Some((id, event));
        }
    }
}

impl Drop for SimNet {
    fn drop(&mut self) {
        for s in self.streams.values() {
            s.stop.store(true, Ordering::Relaxed);
        }
    }
}

fn failed(e: impl std::fmt::Display) -> NetError {
    NetError::Failed(e.to_string())
}

fn header_list(headers: &ureq::http::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect()
}

/// A GET whose body is delivered as it is read, until it ends, fails or `stop` is set (checked
/// between reads, so a connection that sends nothing outlives its `close` until it does).
fn event_source(
    agent: &ureq::Agent,
    request: &Request,
    id: ReqId,
    tx: &Sender<Event>,
    stop: &AtomicBool,
) {
    let send = |e| tx.send((id, e)).is_ok();
    let mut r = agent.get(&request.url);
    for (k, v) in &request.headers {
        r = r.header(k, v);
    }
    let mut response = match r.call() {
        Ok(r) => r,
        Err(e) => {
            send(StreamEvent::Closed(Err(failed(e))));
            return;
        }
    };
    let open = StreamEvent::Open {
        status: response.status().as_u16(),
        headers: header_list(response.headers()),
        protocol: None,
    };
    if !send(open) {
        return;
    }
    let mut body = response.body_mut().with_config().limit(u64::MAX).reader();
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        let event = match body.read(&mut buf) {
            Ok(0) => StreamEvent::Closed(Ok(None)),
            Ok(n) => StreamEvent::Data(buf[..n].to_vec()),
            Err(e) => StreamEvent::Closed(Err(failed(e))),
        };
        let last = matches!(event, StreamEvent::Closed(_));
        if !send(event) || last {
            return;
        }
    }
}

/// How long a close handshake may take before the connection is dropped.
const CLOSE_WAIT: Duration = Duration::from_secs(2);
/// The socket's read timeout, which is also how often the host's commands are looked at.
const TICK: Duration = Duration::from_millis(20);
/// The largest message accepted (the core's own queue limit comes on top).
const MAX_MESSAGE: usize = 1 << 20;

fn web_socket(
    request: &Request,
    protocols: &[String],
    id: ReqId,
    tx: &Sender<Event>,
    cmds: &Receiver<Cmd>,
    stop: &AtomicBool,
) {
    use tungstenite::Error;
    let send = |e| tx.send((id, e)).is_ok();
    let closed = |e| StreamEvent::Closed(Err(e));
    let (mut socket, response) = match connect(request, protocols) {
        Ok(c) => c,
        Err(Error::Http(r)) => {
            let status = r.status().as_u16();
            send(closed(failed(format!("handshake refused: HTTP {status}"))));
            return;
        }
        Err(e) => {
            send(closed(failed(e)));
            return;
        }
    };
    let open = StreamEvent::Open {
        status: response.status().as_u16(),
        headers: header_list(response.headers()),
        protocol: response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
    };
    if stop.load(Ordering::Relaxed) || !send(open) {
        return;
    }
    // Reads time out so one thread can also write what the host sends.
    let _ = match socket.get_mut() {
        MaybeTlsStream::Plain(s) => s.set_read_timeout(Some(TICK)),
        MaybeTlsStream::Rustls(s) => s.get_ref().set_read_timeout(Some(TICK)),
        _ => Ok(()),
    };
    let (mut peer, mut closing) = (None, None::<Instant>);
    loop {
        if stop.load(Ordering::Relaxed) || closing.is_some_and(|t| t.elapsed() > CLOSE_WAIT) {
            send(StreamEvent::Closed(Ok(peer)));
            return;
        }
        while let Ok(cmd) = cmds.try_recv() {
            let sent = match cmd {
                Cmd::Send(Message::Text(t)) => socket.send(tungstenite::Message::text(t)),
                Cmd::Send(Message::Binary(b)) => socket.send(tungstenite::Message::binary(b)),
                Cmd::Close(code) => {
                    closing.get_or_insert_with(Instant::now);
                    socket.close(Some(CloseFrame {
                        code: CloseCode::from(code),
                        reason: "".into(),
                    }))
                }
            };
            if let Err(e) = sent
                && !matches!(e, Error::ConnectionClosed | Error::AlreadyClosed)
            {
                send(closed(failed(e)));
                return;
            }
        }
        match socket.read() {
            Ok(tungstenite::Message::Text(t)) => {
                send(StreamEvent::Message(Message::Text(t.as_str().to_owned())));
            }
            Ok(tungstenite::Message::Binary(b)) => {
                send(StreamEvent::Message(Message::Binary(b.to_vec())));
            }
            // tungstenite answers it; keep reading until the handshake ends the connection.
            Ok(tungstenite::Message::Close(frame)) => {
                peer = frame.map(|f| (u16::from(f.code), f.reason.as_str().to_owned()));
            }
            // Pings are answered by tungstenite on the next read or flush.
            Ok(_) => {}
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                let _ = socket.flush();
            }
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => {
                send(StreamEvent::Closed(Ok(peer)));
                return;
            }
            Err(e) => {
                send(closed(failed(e)));
                return;
            }
        }
    }
}

fn connect(
    request: &Request,
    protocols: &[String],
) -> Result<(Socket, tungstenite::handshake::client::Response), tungstenite::Error> {
    use tungstenite::client::IntoClientRequest;
    use tungstenite::http::{HeaderName, HeaderValue};
    // tungstenite wants `ws:` or `wss:`.
    let url = match request.url.strip_prefix("http") {
        Some(rest) => format!("ws{rest}"),
        None => request.url.clone(),
    };
    let mut req = url.as_str().into_client_request()?;
    let headers = req.headers_mut();
    headers.insert(
        "User-Agent",
        HeaderValue::from_static("embedded-browser-sim/0.0"),
    );
    for (k, v) in &request.headers {
        // The handshake is tungstenite's, and nothing is compressed.
        if k.eq_ignore_ascii_case("accept-encoding")
            || k.to_ascii_lowercase().starts_with("sec-websocket-")
        {
            continue;
        }
        if let (Ok(k), Ok(v)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.append(k, v);
        }
    }
    if !protocols.is_empty()
        && let Ok(v) = HeaderValue::from_str(&protocols.join(", "))
    {
        headers.insert("Sec-WebSocket-Protocol", v);
    }
    let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE));
    // No redirects: the handshake either completes or the socket fails.
    tungstenite::client::connect_with_config(req, Some(config), 0)
}

fn http(agent: &ureq::Agent, request: &Request) -> Result<Response, NetError> {
    use ureq::ResponseExt;
    let failed = |e: ureq::Error| match e {
        ureq::Error::BodyExceedsLimit(_) => NetError::TooLarge,
        e => NetError::Failed(e.to_string()),
    };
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
    let body = response
        .body_mut()
        .with_config()
        .limit(request.max_bytes as u64)
        .read_to_vec()
        .map_err(failed)?;
    let mut r = Response::new(url, status, body);
    r.content_type = content_type;
    r.headers = headers;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    fn listener() -> (TcpListener, u16) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    /// Everything up to the blank line after the request head, and the body after it.
    fn read_request(s: &mut TcpStream) -> String {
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

    fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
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
    fn web_socket_echoes_and_closes() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            use tungstenite::handshake::server::{ErrorResponse, Request as Req, Response as Res};
            // Pick the offered subprotocol, as a real server would.
            #[allow(clippy::result_large_err)]
            fn pick(req: &Req, mut res: Res) -> Result<Res, ErrorResponse> {
                if let Some(p) = req.headers().get("sec-websocket-protocol") {
                    res.headers_mut()
                        .insert("sec-websocket-protocol", p.clone());
                }
                Ok(res)
            }
            let mut ws = tungstenite::accept_hdr(s, pick).unwrap();
            // Echo until the close handshake ends the connection.
            while let Ok(m) = ws.read() {
                if m.is_text() || m.is_binary() {
                    ws.send(m).unwrap();
                }
            }
        });
        let mut net = SimNet::default();
        let mut req = Request::get(format!("ws://127.0.0.1:{port}/"), 0);
        req.headers.push(("Cookie".into(), "sid=1".into()));
        let kind = StreamKind::WebSocket {
            protocols: vec!["chat".into()],
        };
        let id = net.open(req, kind).unwrap();
        let (got, event) = until(|| net.poll_stream());
        assert_eq!(got, id);
        assert!(
            matches!(event, StreamEvent::Open { status: 101, protocol: Some(ref p), .. } if p == "chat"),
            "{event:?}"
        );
        net.send(id, Message::Text("hi".into()));
        net.send(id, Message::Binary(vec![1, 2]));
        let (_, e) = until(|| net.poll_stream());
        assert_eq!(e, StreamEvent::Message(Message::Text("hi".into())));
        let (_, e) = until(|| net.poll_stream());
        assert_eq!(e, StreamEvent::Message(Message::Binary(vec![1, 2])));
        net.close(id, 1000);
        let (_, e) = until(|| net.poll_stream());
        assert!(
            matches!(e, StreamEvent::Closed(Ok(Some((1000, _))))),
            "{e:?}"
        );
        assert!(net.streams.is_empty());
        server.join().unwrap();
    }

    #[test]
    fn web_socket_handshake_refused_and_unreachable_fail() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            read_request(&mut s);
            s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        let mut net = SimNet::default();
        let kind = || StreamKind::WebSocket { protocols: vec![] };
        net.open(Request::get(format!("ws://127.0.0.1:{port}/"), 0), kind());
        let (_, e) = until(|| net.poll_stream());
        assert!(
            matches!(&e, StreamEvent::Closed(Err(NetError::Failed(m))) if m.contains("403")),
            "{e:?}"
        );
        server.join().unwrap();
        // Nothing listens there any more.
        net.open(Request::get(format!("ws://127.0.0.1:{port}/"), 0), kind());
        let (_, e) = until(|| net.poll_stream());
        assert!(matches!(e, StreamEvent::Closed(Err(_))), "{e:?}");
        // Other kinds and schemes are unsupported.
        assert!(net.open(Request::get("file:///x", 0), kind()).is_none());
        assert!(
            net.open(Request::get("ws://127.0.0.1/", 0), StreamKind::EventSource)
                .is_none()
        );
    }

    #[test]
    fn event_source_streams_the_body_as_it_arrives() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let head = read_request(&mut s);
            s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nSet-Cookie: a=b\r\nConnection: close\r\n\r\ndata: 1\n\n",
            )
            .unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(100));
            s.write_all(b"data: 2\n\n").unwrap();
            head
        });
        let mut net = SimNet::default();
        let mut req = Request::get(format!("http://127.0.0.1:{port}/events"), 0);
        req.headers.push(("Cookie".into(), "sid=1".into()));
        let id = net.open(req, StreamKind::EventSource).unwrap();
        let (got, open) = until(|| net.poll_stream());
        assert_eq!(got, id);
        let StreamEvent::Open {
            status, headers, ..
        } = open
        else {
            panic!("{open:?}");
        };
        assert_eq!(status, 200);
        assert!(headers.iter().any(|(k, v)| k == "set-cookie" && v == "a=b"));
        let mut body = Vec::new();
        loop {
            match until(|| net.poll_stream()).1 {
                StreamEvent::Data(d) => body.extend(d),
                StreamEvent::Closed(r) => {
                    assert_eq!(r, Ok(None));
                    break;
                }
                e => panic!("{e:?}"),
            }
        }
        assert_eq!(body, b"data: 1\n\ndata: 2\n\n");
        let head = server.join().unwrap();
        assert!(
            head.contains("cookie: sid=1") || head.contains("Cookie: sid=1"),
            "{head}"
        );
    }

    #[test]
    fn closing_an_event_source_silences_it() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            read_request(&mut s);
            s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ndata: 1\n\n")
                .unwrap();
            std::thread::sleep(Duration::from_millis(200));
            let _ = s.write_all(b"data: 2\n\n");
        });
        let mut net = SimNet::default();
        let url = format!("http://127.0.0.1:{port}/");
        let id = net
            .open(Request::get(url, 0), StreamKind::EventSource)
            .unwrap();
        until(|| net.poll_stream());
        net.close(id, 1000);
        std::thread::sleep(Duration::from_millis(400));
        assert!(net.poll_stream().is_none());
        server.join().unwrap();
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

    fn r_len(m: Method) -> usize {
        match m {
            Method::Put => 3,
            Method::Patch => 2,
            _ => 0,
        }
    }
}
