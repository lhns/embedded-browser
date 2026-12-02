//! What a stream thread does, apart from its socket: the WebSocket client (our own handshake,
//! tungstenite's framing without its `handshake` feature, which would add `http`, `httparse`,
//! `sha1` and `data-encoding`: about 60 KB of flash on the S3, over any `Read + Write`) and the EventSource body pump. No ESP-IDF types, so it builds and
//! tests on the host (`crates/embedded-browser-esp/host-test`, run by CI; the crate itself
//! builds only for the ESP targets).
//!
//! It mirrors `embedded-browser-sim`'s `stream.rs` (the reference): the same handshake
//! request, the same refusal text, the same close handshake with a 2 s limit and the same
//! final `Closed`. Differences: queues are bounded (a full queue stops the reading, never
//! drops), and a message over [`MAX_MESSAGE`] closes the socket with 1009.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use tungstenite::Error;
use tungstenite::error::CapacityError;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, Role, WebSocket, WebSocketConfig};

/// The largest WebSocket message; the same as one queue (`streams::QUEUE_LIMIT`).
pub const MAX_MESSAGE: usize = 64 * 1024;
/// How long a close handshake may take before the connection is dropped.
pub const CLOSE_WAIT: Duration = Duration::from_secs(2);
/// The socket's read timeout once open, which is also how often commands are looked at.
pub const TICK: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    Text(String),
    Binary(Vec<u8>),
}

/// What the host asked of a WebSocket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    Send(Msg),
    Close(u16),
}

/// What a stream thread reports; `EspNet` maps it to `StreamEvent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    Open {
        status: u16,
        headers: Vec<(String, String)>,
        protocol: Option<String>,
    },
    Data(Vec<u8>),
    Message(Msg),
    Closed(Result<Option<(u16, String)>, String>),
}

impl Out {
    /// Bytes charged to the queue; `Open` and `Closed` are free.
    pub fn size(&self) -> usize {
        match self {
            Out::Data(d) => d.len(),
            Out::Message(Msg::Text(t)) => t.len(),
            Out::Message(Msg::Binary(b)) => b.len(),
            _ => 0,
        }
    }
}

pub enum Rejected {
    /// The queue is full: offer the event again later.
    Full(Out),
    /// The host closed the stream: stop.
    Gone,
}

/// The thread's link to `EspNet`.
pub trait Port {
    fn emit(&mut self, out: Out) -> Result<(), Rejected>;
    /// The host's commands since the last call, and whether sends were dropped for want of
    /// room; `None` when the stream is gone or `EspNet` is dropped.
    fn commands(&mut self) -> Option<(Vec<Cmd>, bool)>;
    /// The stream still exists (the host has not closed an EventSource, `EspNet` is alive).
    fn alive(&mut self) -> bool;
    /// Wait up to `d` for room in the queue or a command.
    fn wait(&mut self, d: Duration);
}

/// A stream whose read timeout can change: long while connecting, [`TICK`] once open.
pub trait Timed: Read + Write {
    fn set_read_timeout(&mut self, timeout: Duration);
}

/// Where a request goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub secure: bool,
    pub host: String,
    pub port: u16,
}

/// The handshake request, ready to serialise.
#[derive(Clone, Debug)]
pub struct WsRequest {
    /// Request target: path and query.
    path: String,
    /// `Host` header value.
    host: String,
    headers: Vec<(String, String)>,
    protocols: Vec<String>,
}

/// The handshake request for `url` (`ws:`, `wss:`, or `http:`/`https:` taken as those): the
/// core's headers (`Cookie`) except `Accept-Encoding` and the `Sec-WebSocket-*` ones, which
/// are the handshake's, and the offered subprotocols. Headers that could break the request
/// apart (CR, LF) are an error.
pub fn ws_request(
    url: &str,
    headers: &[(String, String)],
    protocols: &[String],
    user_agent: &str,
) -> Result<(WsRequest, Target), String> {
    let url = match url.strip_prefix("http") {
        Some(rest) => format!("ws{rest}"),
        None => url.to_owned(),
    };
    let u = url::Url::parse(&url).map_err(|e| e.to_string())?;
    let secure = match u.scheme() {
        "ws" => false,
        "wss" => true,
        other => return Err(format!("unsupported scheme {other:?}")),
    };
    let host_str = u.host_str().ok_or("no host")?;
    let port = u
        .port_or_known_default()
        .unwrap_or(if secure { 443 } else { 80 });
    let default = if secure { 443 } else { 80 };
    let host_header = if port == default {
        host_str.to_owned()
    } else {
        format!("{host_str}:{port}")
    };
    let mut path = u.path().to_owned();
    if let Some(q) = u.query() {
        path.push('?');
        path.push_str(q);
    }
    let mut sent = vec![("User-Agent".to_owned(), user_agent.to_owned())];
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("accept-encoding")
            || k.to_ascii_lowercase().starts_with("sec-websocket-")
        {
            continue;
        }
        sent.push((k.clone(), v.clone()));
    }
    for (k, v) in &sent {
        if !crate::headers::sendable(k, v) {
            return Err(format!("header {k:?} is not sendable"));
        }
    }
    if protocols.iter().any(|p| {
        p.is_empty() || !crate::headers::sendable("Sec-WebSocket-Protocol", p) || p.contains(',')
    }) {
        return Err("bad subprotocol".into());
    }
    let target = Target {
        secure,
        host: host_str
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned(),
        port,
    };
    Ok((
        WsRequest {
            path,
            host: host_header,
            headers: sent,
            protocols: protocols.to_vec(),
        },
        target,
    ))
}

impl WsRequest {
    pub fn wire(&self, key: &str) -> String {
        let mut r = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n",
            self.path, self.host
        );
        for (k, v) in &self.headers {
            r.push_str(&format!("{k}: {v}\r\n"));
        }
        if !self.protocols.is_empty() {
            r.push_str(&format!(
                "Sec-WebSocket-Protocol: {}\r\n",
                self.protocols.join(", ")
            ));
        }
        r.push_str("\r\n");
        r
    }
}

/// SHA-1 (RFC 3174), for `Sec-WebSocket-Accept` only: a crate for it costs more flash than
/// this does.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, c) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (o, x) in out.chunks_exact_mut(4).zip(h) {
        o.copy_from_slice(&x.to_be_bytes());
    }
    out
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

pub fn accept_for(key: &str) -> String {
    base64(&sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ))
}

/// Most bytes of response head read before giving up.
const MAX_HEAD: usize = 16 * 1024;

/// The server's answer to the upgrade: status line and headers (names in lower case), checked
/// like a browser does. Returns the open event's data and the bytes read past the head.
fn read_handshake<S: Read>(
    stream: &mut S,
    key: &str,
    protocols: &[String],
    limit: Duration,
) -> Result<(u16, Vec<(String, String)>, Option<String>, Vec<u8>), String> {
    let start = Instant::now();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > MAX_HEAD {
            return Err("handshake response too large".into());
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err("connection closed during handshake".into()),
            Ok(n) => {
                buf.try_reserve(n).map_err(|_| "out of memory".to_owned())?;
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if start.elapsed() > limit {
                    return Err("handshake timed out".into());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let rest = buf.split_off(head_end);
    let head = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|c| c.parse().ok())
        .ok_or("bad handshake response")?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    if status != 101 {
        return Err(format!("handshake refused: HTTP {status}"));
    }
    let get = |n: &str| {
        headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    if !get("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
        || !get("connection").is_some_and(|v| v.to_ascii_lowercase().contains("upgrade"))
        || get("sec-websocket-accept") != Some(accept_for(key).as_str())
    {
        return Err("bad handshake response".into());
    }
    let protocol = get("sec-websocket-protocol").map(str::to_owned);
    if let Some(p) = &protocol
        && !protocols.iter().any(|o| o == p)
    {
        return Err("server chose a subprotocol that was not offered".into());
    }
    Ok((status, headers, protocol, rest))
}

fn config() -> WebSocketConfig {
    // Small buffers: tungstenite's defaults are 128 KiB each. Writes go straight out.
    WebSocketConfig::default()
        .read_buffer_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX_MESSAGE)
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE))
}

/// Offer `out` until it is queued; `false` when the stream is gone.
fn deliver(port: &mut impl Port, mut out: Out) -> bool {
    loop {
        match port.emit(out) {
            Ok(()) => return true,
            Err(Rejected::Gone) => return false,
            Err(Rejected::Full(back)) => {
                out = back;
                port.wait(TICK);
                if !port.alive() {
                    return false;
                }
            }
        }
    }
}

/// Run a WebSocket on `stream` (connected, its read timeout set for the handshake) to its
/// end. Reports through `port`: `Open` once, messages, then one `Closed`.
pub fn ws_run<S: Timed>(
    mut stream: S,
    request: WsRequest,
    handshake: Duration,
    port: &mut impl Port,
) {
    let closed = |e: String| Out::Closed(Err(e));
    let key = base64(&rand::random::<[u8; 16]>());
    if let Err(e) = stream
        .write_all(request.wire(&key).as_bytes())
        .and_then(|()| stream.flush())
    {
        deliver(port, closed(e.to_string()));
        return;
    }
    let (status, headers, protocol, rest) =
        match read_handshake(&mut stream, &key, &request.protocols, handshake) {
            Ok(r) => r,
            Err(e) => {
                deliver(port, closed(e));
                return;
            }
        };
    let mut socket = WebSocket::from_partially_read(stream, rest, Role::Client, Some(config()));
    let open = Out::Open {
        status,
        headers,
        protocol,
    };
    if !deliver(port, open) {
        return;
    }
    // Reads time out so one thread can also write what the host sends.
    socket.get_mut().set_read_timeout(TICK);
    let (mut peer, mut closing) = (None, None::<Instant>);
    let mut pending: Option<Out> = None;
    loop {
        let Some((cmds, overflowed)) = port.commands() else {
            return;
        };
        if overflowed {
            deliver(port, closed("send queue full".into()));
            return;
        }
        if closing.is_some_and(|t| t.elapsed() > CLOSE_WAIT) {
            deliver(port, Out::Closed(Ok(peer)));
            return;
        }
        for cmd in cmds {
            let sent = match cmd {
                Cmd::Send(Msg::Text(t)) => socket.send(tungstenite::Message::text(t)),
                Cmd::Send(Msg::Binary(b)) => socket.send(tungstenite::Message::binary(b)),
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
                deliver(port, closed(e.to_string()));
                return;
            }
        }
        // A message the queue had no room for waits here, and nothing is read meanwhile:
        // the server's data backs up in TCP.
        if let Some(out) = pending.take() {
            match port.emit(out) {
                Ok(()) => {}
                Err(Rejected::Gone) => return,
                Err(Rejected::Full(back)) => {
                    pending = Some(back);
                    let _ = socket.flush();
                    port.wait(TICK);
                    continue;
                }
            }
        }
        let message = match socket.read() {
            Ok(tungstenite::Message::Text(t)) => Some(Msg::Text(t.as_str().to_owned())),
            Ok(tungstenite::Message::Binary(b)) => Some(Msg::Binary(b.to_vec())),
            // tungstenite answers it; keep reading until the handshake ends the connection.
            Ok(tungstenite::Message::Close(frame)) => {
                peer = frame.map(|f| (u16::from(f.code), f.reason.as_str().to_owned()));
                None
            }
            // Pings are answered by tungstenite on the next read or flush.
            Ok(_) => None,
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                let _ = socket.flush();
                None
            }
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => {
                deliver(port, Out::Closed(Ok(peer)));
                return;
            }
            Err(Error::Capacity(CapacityError::MessageTooLong { .. })) => {
                let _ = socket.close(Some(CloseFrame {
                    code: CloseCode::Size,
                    reason: "message too big".into(),
                }));
                let _ = socket.flush();
                deliver(
                    port,
                    Out::Closed(Ok(Some((1009, "message too big".into())))),
                );
                return;
            }
            Err(e) => {
                deliver(port, closed(e.to_string()));
                return;
            }
        };
        if let Some(m) = message {
            pending = Some(Out::Message(m));
        }
    }
}

/// One read of an EventSource body.
pub enum Chunk {
    Data(usize),
    /// Nothing arrived within the read timeout.
    Idle,
    End,
}

pub trait Body {
    fn read(&mut self, buf: &mut [u8]) -> Result<Chunk, String>;
}

/// Hand the body to `port` in chunks as it is read until it ends, fails or the host closes
/// the stream; then report `Closed`. A full queue stops the reading, and a host close is
/// noticed within one read timeout.
pub fn pump_body(body: &mut impl Body, port: &mut impl Port) {
    let mut buf = [0u8; 2048];
    loop {
        if !port.alive() {
            return;
        }
        let out = match body.read(&mut buf) {
            Ok(Chunk::Idle) => continue,
            Ok(Chunk::Data(n)) => {
                let mut v = Vec::new();
                if v.try_reserve_exact(n).is_err() {
                    deliver(port, Out::Closed(Err("out of memory".into())));
                    return;
                }
                v.extend_from_slice(&buf[..n.min(buf.len())]);
                Out::Data(v)
            }
            Ok(Chunk::End) => Out::Closed(Ok(None)),
            Err(e) => Out::Closed(Err(e)),
        };
        let last = matches!(out, Out::Closed(_));
        if !deliver(port, out) || last {
            return;
        }
    }
}
