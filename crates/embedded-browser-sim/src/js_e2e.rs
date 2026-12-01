//! Scripts' `fetch`, `EventSource` and `WebSocket` over real sockets: the page's own `SimNet`,
//! `QuickJsHost` and a small local server (docs/js/j2-design.md section 9).

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::time::{Duration, Instant};

use embedded_browser::{Browser, Config, LogLine, NoStore};
use embedded_browser_js::{HostOptions, QuickJsHost};

use crate::net::SimNet;
use crate::net::tests::{listener, read_request};

const PAGE: &str = "<script>
  var es = new EventSource('/events');
  es.onmessage = e => { console.log('sse ' + e.data); if (e.data === 'two') es.close(); };
  var ws = new WebSocket('/ws');
  ws.onopen = () => ws.send('ping');
  ws.onmessage = e => { console.log('ws ' + e.data); ws.close(); };
  ws.onclose = e => console.log('wsclose ' + e.code);
  fetch('/data').then(r => r.text()).then(t => console.log('fetch ' + t));
</script><p>page</p>";

/// The head of the request without consuming it (the WebSocket handshake needs it intact).
fn peek_head(s: &TcpStream) -> String {
    let mut buf = [0u8; 2048];
    for _ in 0..200 {
        let n = s.peek(&mut buf).unwrap();
        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            return String::from_utf8_lossy(&buf[..n]).into_owned();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no request head");
}

fn serve(mut s: TcpStream) {
    let head = peek_head(&s);
    if head.to_ascii_lowercase().contains("upgrade: websocket") {
        let mut ws = tungstenite::accept(s).unwrap();
        while let Ok(m) = ws.read() {
            if m.is_text() || m.is_binary() {
                ws.send(m).unwrap();
            }
        }
        return;
    }
    read_request(&mut s);
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let (ctype, body): (&str, &[u8]) = match path.as_str() {
        "/" => ("text/html", PAGE.as_bytes()),
        "/data" => ("text/plain", b"hello"),
        _ => ("text/event-stream", b""),
    };
    if path == "/events" {
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: one\n\n")
            .unwrap();
        s.flush().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        s.write_all(b"data: two\n\n").unwrap();
        // Hold the connection until the client goes away.
        let mut b = [0u8; 16];
        while s.read(&mut b).is_ok_and(|n| n > 0) {}
        return;
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(body).unwrap();
}

#[test]
fn scripts_use_fetch_event_source_and_web_socket_over_real_sockets() {
    let (l, port) = listener();
    std::thread::spawn(move || serve_all(l));
    let mut b = Browser::new(Config::default(), SimNet::default())
        .with_scripts(QuickJsHost::new(HostOptions::default()));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let l2 = log.clone();
    b.set_logger(move |line: LogLine| l2.borrow_mut().push(line.message));
    b.load(&format!("http://127.0.0.1:{port}/"));
    let end = Instant::now() + Duration::from_secs(15);
    let want = [
        "sse one",
        "sse two",
        "ws ping",
        "wsclose 1000",
        "fetch hello",
    ];
    while Instant::now() < end && !want.iter().all(|w| log.borrow().iter().any(|l| l == w)) {
        b.tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    let got = log.borrow().clone();
    for w in want {
        assert!(got.iter().any(|l| l == w), "missing {w:?} in {got:?}");
    }
}

fn serve_all(l: TcpListener) {
    for s in l.incoming().flatten() {
        std::thread::spawn(move || serve(s));
    }
}
