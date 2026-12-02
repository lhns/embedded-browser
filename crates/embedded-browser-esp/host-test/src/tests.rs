use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::session::*;

#[derive(Default)]
struct Shared {
    out: Vec<Out>,
    cmds: VecDeque<Cmd>,
    /// Refuse this many emits of sized events with `Full`.
    full: usize,
    gone: bool,
}

#[derive(Clone, Default)]
struct Mock(Arc<Mutex<Shared>>);

impl Port for Mock {
    fn emit(&mut self, out: Out) -> Result<(), Rejected> {
        let mut s = self.0.lock().unwrap();
        if s.gone {
            return Err(Rejected::Gone);
        }
        if out.size() > 0 && s.full > 0 {
            s.full -= 1;
            return Err(Rejected::Full(out));
        }
        s.out.push(out);
        Ok(())
    }
    fn commands(&mut self) -> Option<(Vec<Cmd>, bool)> {
        let mut s = self.0.lock().unwrap();
        (!s.gone).then(|| (s.cmds.drain(..).collect(), false))
    }
    fn alive(&mut self) -> bool {
        !self.0.lock().unwrap().gone
    }
    fn wait(&mut self, d: Duration) {
        std::thread::sleep(d.min(Duration::from_millis(5)));
    }
}

impl Mock {
    fn cmd(&self, c: Cmd) {
        self.0.lock().unwrap().cmds.push_back(c);
    }
    fn until(&self, what: &str, f: impl Fn(&[Out]) -> bool) -> Vec<Out> {
        let t = Instant::now();
        loop {
            let out = self.0.lock().unwrap().out.clone();
            if f(&out) {
                return out;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "{what}: {out:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

struct Tcp(TcpStream);
impl Read for Tcp {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}
impl Write for Tcp {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}
impl Timed for Tcp {
    fn set_read_timeout(&mut self, t: Duration) {
        self.0.set_read_timeout(Some(t)).unwrap();
    }
}

fn listener() -> (TcpListener, u16) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

fn client(
    port: u16,
    path: &str,
    cookie: bool,
    protocols: &[&str],
    mock: &Mock,
) -> std::thread::JoinHandle<()> {
    let mut headers = vec![("Accept-Encoding".to_owned(), "gzip".to_owned())];
    if cookie {
        headers.push(("Cookie".into(), "sid=1".into()));
    }
    let protocols: Vec<String> = protocols.iter().map(|p| (*p).to_owned()).collect();
    let (req, target) = ws_request(
        &format!("ws://127.0.0.1:{port}{path}"),
        &headers,
        &protocols,
        "eb-test",
    )
    .unwrap();
    assert_eq!(target.port, port);
    let stream = TcpStream::connect((target.host.as_str(), target.port)).unwrap();
    let mut mock = mock.clone();
    std::thread::spawn(move || {
        let mut s = Tcp(stream);
        s.set_read_timeout(Duration::from_secs(5));
        ws_run(s, req, Duration::from_secs(5), &mut mock);
    })
}

/// A server's side of the handshake: the request head, then the answer built by `answer`
/// from the key, and a server-role WebSocket on the same stream.
fn accept(
    mut s: TcpStream,
    answer: impl FnOnce(&str, &str) -> Vec<u8>,
) -> (tungstenite::WebSocket<TcpStream>, String) {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let key = head
        .lines()
        .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap()
        .to_owned();
    s.write_all(&answer(&key, &head)).unwrap();
    (
        tungstenite::WebSocket::from_raw_socket(s, tungstenite::protocol::Role::Server, None),
        head,
    )
}

fn ok_answer(key: &str, extra: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n{extra}\r\n",
        accept_for(key)
    )
    .into_bytes()
}

#[test]
fn accept_key_matches_rfc_6455() {
    assert_eq!(
        accept_for("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn request_keeps_cookie_drops_encoding_and_maps_http() {
    let headers = vec![
        ("Cookie".to_owned(), "a=b".to_owned()),
        ("Accept-Encoding".to_owned(), "gzip".to_owned()),
        ("Sec-WebSocket-Key".to_owned(), "evil".to_owned()),
    ];
    let (r, t) = ws_request(
        "https://dev.local:8443/x?y=1",
        &headers,
        &["a".into(), "b".into()],
        "ua",
    )
    .unwrap();
    assert_eq!(
        t,
        Target {
            secure: true,
            host: "dev.local".into(),
            port: 8443
        }
    );
    let w = r.wire("KEY");
    assert!(
        w.starts_with("GET /x?y=1 HTTP/1.1\r\nHost: dev.local:8443\r\n"),
        "{w}"
    );
    assert!(
        w.contains("Cookie: a=b\r\n") && w.contains("User-Agent: ua\r\n"),
        "{w}"
    );
    assert!(w.contains("Sec-WebSocket-Protocol: a, b\r\n"), "{w}");
    assert!(!w.contains("gzip") && !w.contains("evil"), "{w}");
    assert!(w.ends_with("\r\n\r\n"));
    let (r, t) = ws_request("ws://[::1]/", &[], &[], "ua").unwrap();
    assert_eq!(
        t,
        Target {
            secure: false,
            host: "::1".into(),
            port: 80
        }
    );
    assert!(r.wire("K").contains("Host: [::1]\r\n"));
    assert!(ws_request("file:///x", &[], &[], "ua").is_err());
    // Nothing can split the request.
    let bad = [("Cookie".to_owned(), "a\r\nX: 1".to_owned())];
    assert!(ws_request("ws://h/", &bad, &[], "ua").is_err());
    assert!(ws_request("ws://h/", &[], &["a\r\nX: 1".into()], "ua").is_err());
}

#[test]
fn web_socket_echoes_with_cookie_protocol_and_close_handshake() {
    let (l, port) = listener();
    let server = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let (mut ws, head) = accept(s, |key, _| {
            ok_answer(key, "Set-Cookie: a=b\r\nSec-WebSocket-Protocol: chat\r\n")
        });
        while let Ok(m) = ws.read() {
            if m.is_text() || m.is_binary() {
                ws.send(m).unwrap();
            }
        }
        head
    });
    let mock = Mock::default();
    let thread = client(port, "/", true, &["chat"], &mock);
    let out = mock.until("open", |o| !o.is_empty());
    let Out::Open {
        status,
        headers,
        protocol,
    } = &out[0]
    else {
        panic!("{out:?}")
    };
    assert_eq!(*status, 101);
    assert_eq!(protocol.as_deref(), Some("chat"));
    assert!(headers.contains(&("set-cookie".into(), "a=b".into())));
    mock.cmd(Cmd::Send(Msg::Text("hi".into())));
    mock.cmd(Cmd::Send(Msg::Binary(vec![1, 2])));
    let out = mock.until("echo", |o| o.len() >= 3);
    assert_eq!(out[1], Out::Message(Msg::Text("hi".into())));
    assert_eq!(out[2], Out::Message(Msg::Binary(vec![1, 2])));
    mock.cmd(Cmd::Close(1000));
    let out = mock.until("closed", |o| matches!(o.last(), Some(Out::Closed(_))));
    assert!(
        matches!(out.last(), Some(Out::Closed(Ok(Some((1000, _)))))),
        "{out:?}"
    );
    thread.join().unwrap();
    let seen = server.join().unwrap();
    assert!(seen.contains("sid=1"), "{seen}");
    assert!(!seen.contains("gzip"), "{seen}");
}

#[test]
fn refused_handshake_is_closed_with_an_error_and_no_open() {
    let (l, port) = listener();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = [0u8; 2048];
        let _ = s.read(&mut buf);
        s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
    });
    let mock = Mock::default();
    let thread = client(port, "/", false, &[], &mock);
    let out = mock.until("closed", |o| !o.is_empty());
    assert_eq!(
        out,
        [Out::Closed(Err("handshake refused: HTTP 403".into()))]
    );
    thread.join().unwrap();
    server.join().unwrap();
}

#[test]
fn an_oversized_message_closes_with_1009() {
    let (l, port) = listener();
    let server = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let (mut ws, _) = accept(s, |key, _| ok_answer(key, ""));
        ws.send(tungstenite::Message::binary(vec![0u8; MAX_MESSAGE + 1]))
            .unwrap();
        // Read until the client has hung up.
        while ws.read().is_ok() {}
    });
    let mock = Mock::default();
    let thread = client(port, "/", false, &[], &mock);
    let out = mock.until("closed", |o| matches!(o.last(), Some(Out::Closed(_))));
    assert!(
        matches!(out.last(), Some(Out::Closed(Ok(Some((1009, _)))))),
        "{out:?}"
    );
    thread.join().unwrap();
    server.join().unwrap();
}

#[test]
fn a_full_queue_holds_messages_back_without_dropping_any() {
    let (l, port) = listener();
    let server = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let (mut ws, _) = accept(s, |key, _| ok_answer(key, ""));
        for i in 0..5u8 {
            ws.send(tungstenite::Message::binary(vec![i])).unwrap();
        }
        while ws.read().is_ok() {}
    });
    let mock = Mock::default();
    mock.0.lock().unwrap().full = 20;
    let thread = client(port, "/", false, &[], &mock);
    let out = mock.until("five", |o| o.len() >= 6);
    let got: Vec<_> = out[1..].to_vec();
    let want: Vec<_> = (0..5u8)
        .map(|i| Out::Message(Msg::Binary(vec![i])))
        .collect();
    assert_eq!(got, want);
    mock.cmd(Cmd::Close(1000));
    thread.join().unwrap();
    server.join().unwrap();
}

#[test]
fn the_thread_ends_when_the_stream_is_gone() {
    let (l, port) = listener();
    let server = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let (mut ws, _) = accept(s, |key, _| ok_answer(key, ""));
        while ws.read().is_ok() {}
    });
    let mock = Mock::default();
    let thread = client(port, "/", false, &[], &mock);
    mock.until("open", |o| !o.is_empty());
    mock.0.lock().unwrap().gone = true;
    thread.join().unwrap();
    server.join().unwrap();
}

struct Script(VecDeque<Result<Chunk, String>>, Vec<Vec<u8>>);
impl Body for Script {
    fn read(&mut self, buf: &mut [u8]) -> Result<Chunk, String> {
        match self.0.pop_front() {
            Some(Ok(Chunk::Data(n))) => {
                let d = self.1.remove(0);
                buf[..n].copy_from_slice(&d);
                Ok(Chunk::Data(n))
            }
            Some(r) => r,
            None => Ok(Chunk::End),
        }
    }
}

#[test]
fn pump_hands_over_chunks_through_a_full_queue_and_ends_with_closed() {
    let mock = Mock::default();
    mock.0.lock().unwrap().full = 3;
    let mut body = Script(
        VecDeque::from([
            Ok(Chunk::Data(3)),
            Ok(Chunk::Idle),
            Ok(Chunk::Data(2)),
            Ok(Chunk::End),
        ]),
        vec![b"abc".to_vec(), b"de".to_vec()],
    );
    pump_body(&mut body, &mut mock.clone());
    let out = mock.0.lock().unwrap().out.clone();
    assert_eq!(
        out,
        [
            Out::Data(b"abc".to_vec()),
            Out::Data(b"de".to_vec()),
            Out::Closed(Ok(None))
        ]
    );
}

#[test]
fn pump_reports_a_failure_and_stops_when_gone() {
    let mock = Mock::default();
    let mut body = Script(VecDeque::from([Err("reset".to_owned())]), vec![]);
    pump_body(&mut body, &mut mock.clone());
    assert_eq!(
        mock.0.lock().unwrap().out,
        [Out::Closed(Err("reset".into()))]
    );
    let mock = Mock::default();
    mock.0.lock().unwrap().gone = true;
    let mut body = Script(VecDeque::from([Ok(Chunk::Idle)]), vec![]);
    pump_body(&mut body, &mut mock.clone());
    assert!(mock.0.lock().unwrap().out.is_empty());
}

fn refusing(answer: impl FnOnce(&str, &str) -> Vec<u8> + Send + 'static) -> Out {
    let (l, port) = listener();
    let server = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let _ = accept(s, answer);
    });
    let mock = Mock::default();
    let thread = client(port, "/", false, &["chat"], &mock);
    let out = mock.until("closed", |o| !o.is_empty());
    thread.join().unwrap();
    server.join().unwrap();
    assert_eq!(out.len(), 1, "{out:?}");
    out[0].clone()
}

#[test]
fn a_wrong_accept_or_subprotocol_or_missing_upgrade_is_refused() {
    let err = |m: &str| Out::Closed(Err(m.into()));
    let bad = |extra: &'static str| {
        move |_: &str, _: &str| {
            format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: AAAA\r\n{extra}\r\n").into_bytes()
        }
    };
    assert_eq!(refusing(bad("")), err("bad handshake response"));
    assert_eq!(
        refusing(|k, _| ok_answer(k, "Sec-WebSocket-Protocol: other\r\n")),
        err("server chose a subprotocol that was not offered")
    );
    assert_eq!(
        refusing(|_, _| b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()),
        err("handshake refused: HTTP 200")
    );
}

#[test]
fn a_frame_sent_with_the_handshake_is_not_lost() {
    let (l, port) = listener();
    let server = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let (mut ws, _) = accept(s, |k, _| {
            let mut a = ok_answer(k, "");
            a.extend_from_slice(&[0x81, 0x02, b'h', b'i']);
            a
        });
        while ws.read().is_ok() {}
    });
    let mock = Mock::default();
    let thread = client(port, "/", false, &[], &mock);
    let out = mock.until("message", |o| o.len() >= 2);
    assert_eq!(out[1], Out::Message(Msg::Text("hi".into())));
    mock.cmd(Cmd::Close(1000));
    thread.join().unwrap();
    server.join().unwrap();
}
