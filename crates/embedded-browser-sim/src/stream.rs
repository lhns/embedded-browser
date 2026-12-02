//! The simulator's streams (`Net::open`), each on its own thread reporting through the
//! `SimNet` channel: a WebSocket is a tungstenite client, an EventSource a GET read in chunks
//! by ureq.

use std::io::Read;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use embedded_browser::{Message, NetError, ReqId, Request, StreamEvent};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tungstenite::stream::MaybeTlsStream;

use crate::net::{Event, failed, header_list, refusal, refused, ureq_error};

type Socket = tungstenite::WebSocket<MaybeTlsStream<TcpStream>>;

/// What the host asked of a WebSocket after it opened.
pub(crate) enum Cmd {
    Send(Message),
    Close(u16),
}

/// A GET whose body is delivered as it is read, until it ends, fails or `stop` is set. A read
/// that is blocked on a silent server is ended by shutting down `agent` (ureq's timeouts end
/// the body, so they cannot be used to poll `stop`), which `SimNet::close` does.
pub(crate) fn event_source(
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
            send(StreamEvent::Closed(Err(ureq_error(e))));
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

pub(crate) fn web_socket(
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
        Err(Error::Io(e)) if refused(&e) => {
            send(closed(NetError::Unsupported(e.to_string())));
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
    if !request.block_private {
        // No redirects: the handshake either completes or the socket fails.
        return tungstenite::client::connect_with_config(req, Some(config), 0);
    }
    // As `connect_with_config`, but to checked public addresses only.
    let uri = req.uri();
    let host = uri.host().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let tls = uri.scheme_str() == Some("wss");
    let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
    let addrs = embedded_browser::resolve_public(host, port).map_err(|e| match e {
        NetError::Unsupported(_) => refusal(),
        e => std::io::Error::other(e.to_string()),
    })?;
    let stream = TcpStream::connect(&addrs[..])?;
    stream.set_nodelay(true)?;
    tungstenite::client_tls_with_config(req, stream, Some(config), None).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(f) => f,
        tungstenite::HandshakeError::Interrupted(_) => unreachable!("a blocking handshake"),
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    use embedded_browser::{Message, Net, NetError, Request, StreamEvent, StreamKind};

    use crate::net::SimNet;
    use crate::net::tests::{listener, read_request, until};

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
    fn closing_an_event_source_ends_its_connection_though_the_server_is_silent() {
        let (l, port) = listener();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            read_request(&mut s);
            s.write_all(
                b"HTTP/1.1 200 OK
Connection: close

",
            )
            .unwrap();
            // Never writes again: wait for the client to hang up.
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = [0u8; 16];
            matches!(s.read(&mut buf), Ok(0) | Err(_)).then(Instant::now)
        });
        let mut net = SimNet::default();
        let url = format!("http://127.0.0.1:{port}/");
        let id = net
            .open(Request::get(url, 0), StreamKind::EventSource)
            .unwrap();
        until(|| net.poll_stream());
        let closed = Instant::now();
        net.close(id, 1000);
        let hung_up = server.join().unwrap().expect("the server saw the hang-up");
        assert!(hung_up - closed < Duration::from_secs(2));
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

    /// `wss:` (and `https:` for a WebSocket) speak TLS: the server sees a TLS handshake
    /// record, not an HTTP upgrade, and the stream fails cleanly when it gets none back.
    #[test]
    fn wss_starts_a_tls_handshake() {
        for scheme in ["wss", "https"] {
            let (l, port) = listener();
            let server = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let mut first = [0u8; 3];
                s.read_exact(&mut first).unwrap();
                first
            });
            let mut net = SimNet::default();
            let kind = StreamKind::WebSocket { protocols: vec![] };
            let url = format!("{scheme}://localhost:{port}/");
            let id = net.open(Request::get(url, 0), kind).unwrap();
            // A TLS handshake record, version 3.x.
            assert_eq!(server.join().unwrap()[..2], [0x16, 0x03], "{scheme}");
            let (got, e) = until(|| net.poll_stream());
            assert_eq!(got, id);
            assert!(matches!(e, StreamEvent::Closed(Err(_))), "{e:?}");
        }
    }
}
