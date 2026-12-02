//! What a stream thread does, apart from its socket: the WebSocket client (tungstenite over
//! any `Read + Write`) and the EventSource body pump. No ESP-IDF types, so it builds and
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
use tungstenite::handshake::HandshakeError;
use tungstenite::http::{HeaderName, HeaderValue, Request};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, WebSocketConfig};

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

/// The handshake request for `url` (`ws:`, `wss:`, or `http:`/`https:` taken as those): the
/// core's headers (`Cookie`) except `Accept-Encoding` and the `Sec-WebSocket-*` ones, which
/// are the handshake's, and the offered subprotocols.
pub fn ws_request(
    url: &str,
    headers: &[(String, String)],
    protocols: &[String],
    user_agent: &str,
) -> Result<(Request<()>, Target), String> {
    use tungstenite::client::IntoClientRequest;
    let url = match url.strip_prefix("http") {
        Some(rest) => format!("ws{rest}"),
        None => url.to_owned(),
    };
    let mut req = url
        .as_str()
        .into_client_request()
        .map_err(|e| e.to_string())?;
    let secure = match req.uri().scheme_str() {
        Some("ws") => false,
        Some("wss") => true,
        other => return Err(format!("unsupported scheme {other:?}")),
    };
    let host = req.uri().host().ok_or("no host")?;
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = req
        .uri()
        .port_u16()
        .unwrap_or(if secure { 443 } else { 80 });
    let h = req.headers_mut();
    if let Ok(v) = HeaderValue::from_str(user_agent) {
        h.insert("User-Agent", v);
    }
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("accept-encoding")
            || k.to_ascii_lowercase().starts_with("sec-websocket-")
        {
            continue;
        }
        if let (Ok(k), Ok(v)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            h.append(k, v);
        }
    }
    if !protocols.is_empty()
        && let Ok(v) = HeaderValue::from_str(&protocols.join(", "))
    {
        h.insert("Sec-WebSocket-Protocol", v);
    }
    Ok((req, Target { secure, host, port }))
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
pub fn ws_run<S: Timed>(stream: S, request: Request<()>, port: &mut impl Port) {
    let closed = |e: String| Out::Closed(Err(e));
    let (mut socket, response) =
        match tungstenite::client::client_with_config(request, stream, Some(config())) {
            Ok(c) => c,
            Err(HandshakeError::Failure(Error::Http(r))) => {
                let status = r.status().as_u16();
                deliver(port, closed(format!("handshake refused: HTTP {status}")));
                return;
            }
            Err(HandshakeError::Failure(e)) => {
                deliver(port, closed(e.to_string()));
                return;
            }
            Err(HandshakeError::Interrupted(_)) => {
                deliver(port, closed("handshake timed out".into()));
                return;
            }
        };
    let open = Out::Open {
        status: response.status().as_u16(),
        headers: response
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect(),
        protocol: response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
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
