//! The network APIs through the real `Browser` and `FixtureNet` (docs/js/j2-design.md section 9):
//! URL and the pair lists, `fetch`, XHR, EventSource and WebSocket.

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::ScriptHost as _;
use embedded_browser::fixture::FixtureNet;
use embedded_browser::{
    Browser, Config, LogLine, Message, Method, NetError, NoStore, ReqId, StreamEvent,
};

use super::{HostOptions, QuickJsHost};

type B = Browser<FixtureNet, NoStore, QuickJsHost>;

const URL: &str = "http://dev.local/";
const HTML: &[(&str, &str)] = &[("content-type", "text/html")];

struct Page {
    b: B,
    log: Rc<RefCell<Vec<LogLine>>>,
    clock: f64,
}

impl Page {
    fn open(html: &str, routes: impl FnOnce(&mut FixtureNet)) -> Self {
        let mut net = FixtureNet::new();
        net.page(URL, 200, HTML, html.as_bytes());
        net.page(
            "http://dev.local/two",
            200,
            HTML,
            b"<p>two</p><script>console.log('two')</script>",
        );
        routes(&mut net);
        let mut b = Browser::new(Config::default(), net)
            .with_scripts(QuickJsHost::new(HostOptions::default()));
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        b.set_logger(move |line| l.borrow_mut().push(line));
        b.set_clock(0.0);
        b.load(URL);
        let mut p = Self { b, log, clock: 0.0 };
        p.settle();
        p
    }

    fn settle(&mut self) {
        for _ in 0..50 {
            self.b.tick();
        }
    }

    /// Advances the virtual clock, ticking at each wake on the way.
    fn advance(&mut self, ms: u64) {
        let end = self.clock + ms as f64;
        loop {
            self.b.tick();
            match self.b.next_wake().map(|w| self.clock + w as f64) {
                Some(t) if t <= end => self.clock = t.max(self.clock),
                _ => break,
            }
            self.b.set_clock(self.clock);
        }
        self.clock = end;
        self.b.set_clock(end);
        self.settle();
    }

    /// Runs `source` in the page; the lines it logged.
    fn run(&mut self, source: &str) -> Vec<String> {
        let before = self.lines().len();
        self.b.host_mut().queue_eval(source);
        self.advance(50);
        self.lines()[before..].to_vec()
    }

    fn lines(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|l| l.message.clone())
            .collect()
    }

    fn has(&self, line: &str) -> bool {
        self.lines().iter().any(|l| l == line)
    }

    #[track_caller]
    fn expect(&self, line: &str) {
        assert!(self.has(line), "missing {line:?} in {:#?}", self.lines());
    }

    fn net(&self) -> &FixtureNet {
        self.b.net()
    }
}

fn script(js: &str) -> String {
    format!("<script>{js}</script>")
}

fn event_stream() -> Vec<(&'static str, &'static str)> {
    vec![("content-type", "text/event-stream")]
}

fn open_event(headers: Vec<(&str, &str)>) -> StreamEvent {
    StreamEvent::Open {
        status: 200,
        headers: headers
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        protocol: None,
    }
}

// ---- URL and the pair lists ----

#[test]
fn url_and_url_search_params() {
    let p = Page::open(
        &script(
            "var u = new URL('/a/b?x=1&y=two#h', 'http://dev.local:8080/base/');
             console.log([u.href, u.origin, u.protocol, u.host, u.hostname, u.port, u.pathname, u.search, u.hash].join(' '));
             u.searchParams.append('z', '3 4');
             console.log(u.search + ' ' + u.href);
             u.search = '?q=1';
             console.log(u.searchParams.get('q') + ' ' + u.searchParams.has('x') + ' ' + String(u) + ' ' + JSON.stringify(u));
             var p = new URLSearchParams('?a=1&b=2&a=3');
             console.log(p.getAll('a').join() + ' ' + p + ' ' + p.get('zz') + ' ' + p.size);
             p.set('a', '9'); p.delete('b'); p.append('c', 'x&y'); p.sort();
             console.log(p.toString());
             var out = [];
             new URLSearchParams({k: 'v', l: 'w'}).forEach((v, k) => out.push(k + '=' + v));
             console.log(out.join('&') + ' ' + [...new URLSearchParams([['m', 'n']])].join('|'));
             u.pathname = '/new path'; u.hash = 'f';
             console.log(u.href);
             try { new URL('nope') } catch (e) { console.log(e.name) }
             console.log(new URL('x', 'http://h/a/b').href);
             console.log(typeof URL + typeof URLSearchParams + (new URL('http://h') instanceof URL));",
        ),
        |_| {},
    );
    p.expect("http://dev.local:8080/a/b?x=1&y=two#h http://dev.local:8080 http: dev.local:8080 dev.local 8080 /a/b ?x=1&y=two #h");
    p.expect("?x=1&y=two&z=3+4 http://dev.local:8080/a/b?x=1&y=two&z=3+4#h");
    p.expect("1 false http://dev.local:8080/a/b?q=1#h \"http://dev.local:8080/a/b?q=1#h\"");
    p.expect("1,3 a=1&b=2&a=3 null 3");
    p.expect("a=9&c=x%26y");
    p.expect("k=v&l=w m,n");
    p.expect("http://dev.local:8080/new%20path?q=1#f");
    p.expect("TypeError");
    p.expect("http://h/a/x");
    p.expect("functionfunctiontrue");
}

#[test]
fn headers_and_form_data() {
    let p = Page::open(
        &format!(
            "<form id=f><input name=a value=1><input type=checkbox name=c value=on checked>
               <input type=checkbox name=d><input type=text name=t value='x y'>
               <select name=s><option value=o1>One</option><option value=o2 selected>Two</option></select>
               <textarea name=ta>hello</textarea><input type=submit name=go value=Go></form>{}",
            script(
                "var h = new Headers({'Content-Type': 'text/x', 'X-A': '1'}); h.append('x-a', '2');
                 console.log([h.get('content-type'), h.get('X-A'), h.has('x-a'), h.get('nope')].join(' '));
                 console.log([...h].map(e => e.join(':')).join('|'));
                 h.delete('x-a'); console.log(h.has('x-a') + ' ' + [...h.keys()].join());
                 var f = new FormData(); f.append('a', '1'); f.append('a', '2'); f.set('b', 'x');
                 console.log(f.getAll('a').join() + ' ' + f.get('b') + ' ' + f.has('c') + ' ' + (f instanceof FormData));
                 var fd = new FormData(document.body.querySelector('#f')); var e = [];
                 fd.forEach((v, k) => e.push(k + '=' + v)); console.log(e.join('&'));
                 try { h.forEach(); } catch (x) { console.log(x.name) }",
            )
        ),
        |_| {},
    );
    p.expect("text/x 1, 2 true ");
    p.expect("content-type:text/x|x-a:1, 2");
    p.expect("false content-type");
    p.expect("1,2 x false true");
    p.expect("a=1&c=on&t=x y&s=o2&ta=hello");
    p.expect("TypeError");
}

// ---- fetch ----

#[test]
fn fetch_resolves_responses_and_rejects_failures() {
    let mut p = Page::open(
        &script(
            "fetch('/api/data').then(r => {
               console.log([r.ok, r.status, r.statusText, r.headers.get('content-type'), r.headers.get('set-cookie'), r.url, r.bodyUsed].join(' '));
               return r.json();
             }).then(j => console.log('json ' + j.n));
             fetch('/api/echo', {method: 'POST', headers: {'X-T': '1'}, body: new URLSearchParams({a: 'b'})})
               .then(r => r.text()).then(t => console.log('post ' + t));
             fetch('/missing').then(r => console.log('404 ' + r.ok + ' ' + r.status));
             fetch('http://other.example/x').catch(e => console.log('cross ' + e.name));
             fetch('/down').catch(e => console.log('down ' + e.name));
             fetch(new Request('/api/data', {method: 'PUT'})).then(r => console.log('req ' + r.status));
             var r2 = fetch('/api/data').then(r => r.text().then(() => r.text())).catch(e => console.log('twice ' + e.name));",
        ),
        |n| {
            n.on(Method::Put, "http://dev.local/api/data", 202, &[], b"")
            .page(
                "http://dev.local/api/data",
                200,
                &[("content-type", "application/json"), ("set-cookie", "a=b")],
                b"{\"n\":5}",
            )
            .on(Method::Post, "http://dev.local/api/echo", 201, &[], b"posted")
            .fail("http://dev.local/down", NetError::Failed("refused".into()));
        },
    );
    p.settle();
    p.expect("true 200 OK application/json  http://dev.local/api/data false");
    p.expect("json 5");
    p.expect("post posted");
    p.expect("404 false 404");
    p.expect("cross TypeError");
    p.expect("down TypeError");
    p.expect("req 202");
    p.expect("twice TypeError");
    let post = p
        .net()
        .requests
        .iter()
        .find(|r| r.method == Method::Post)
        .expect("a POST");
    assert_eq!(post.body, b"a=b");
    assert!(post.same_origin);
    let header = |n: &str| {
        post.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(n))
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(header("x-t"), Some("1"));
    assert_eq!(
        header("content-type"),
        Some("application/x-www-form-urlencoded;charset=UTF-8")
    );
    // The cross-origin request never reached the net.
    assert!(
        p.net()
            .requests
            .iter()
            .all(|r| !r.url.contains("other.example"))
    );
}

#[test]
fn a_response_body_is_a_stream_of_64_kib_chunks() {
    // 150 000 bytes: two full chunks and a rest.
    let body: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    let mut p = Page::open(
        &script(
            "fetch('/big').then(async r => {
               const b = r.body;
               console.log('same', b === r.body, b instanceof ReadableStream, r.bodyUsed, b.locked);
               const rd = b.getReader();
               const sizes = []; let sum = 0, n = 0;
               for (;;) {
                 const x = await rd.read();
                 if (x.done) break;
                 sizes.push(x.value.length); for (const v of x.value) { sum += v; n++; }
               }
               console.log('chunks', sizes.join(), n, sum, r.bodyUsed);
               const again = await r.text().catch(e => e.name);
               console.log('text after', again);
             });
             fetch('/big').then(async r => {
               const rd = r.body.getReader();
               console.log('used after getReader', r.bodyUsed);
               console.log('text locked', await r.text().catch(e => e.name));
               const r2 = await fetch('/big');
               const t = await r2.text();
               console.log('text', t.length, r2.bodyUsed, r2.body.locked, (() => { try { r2.body.getReader() } catch (e) { return e.name } })());
               const r3 = await fetch('/big');
               console.log('untouched', r3.bodyUsed, (await r3.arrayBuffer()).byteLength, r3.bodyUsed);
               const r4 = await fetch('/big');
               await r4.body.cancel();
               console.log('cancelled', r4.bodyUsed, await r4.text().catch(e => e.name));
             });
             fetch('/none').then(r => console.log('204 body', r.body, r.status));",
        ),
        |n| {
            n.page("http://dev.local/big", 200, &[], &body)
                .page("http://dev.local/none", 204, &[], b"");
        },
    );
    p.settle();
    let sum: u64 = body.iter().map(|&b| u64::from(b)).sum();
    p.expect("same true true false false");
    p.expect(&format!("chunks 65536,65536,18928 150000 {sum} true"));
    p.expect("text after TypeError");
    p.expect("used after getReader false");
    p.expect("text locked TypeError");
    p.expect("text 150000 true true TypeError");
    p.expect("untouched false 150000 true");
    p.expect("cancelled true TypeError");
    p.expect("204 body null 204");
}

#[test]
fn a_response_body_leaves_the_meter_when_its_stream_ends() {
    // The response keeps the bytes (and their charge) for body methods; once the stream is read
    // to its end or cancelled they are not needed twice.
    let body = vec![7u8; 1 << 20];
    let mut p = Page::open(
        &script(
            "const get = async () => { const r = await fetch('/big'); (globalThis.rs ??= []).push(r); return r };
             globalThis.fullRead = async () => {
               const r = await get(); const rd = r.body.getReader();
               for (;;) { const x = await rd.read(); if (x.done) break; }
               console.log('text', await r.text().catch(e => e.name), r.bodyUsed);
             };
             globalThis.cancelled = async () => {
               const r = await get(); await r.body.cancel();
               console.log('text', await r.text().catch(e => e.name), r.bodyUsed);
             };
             globalThis.fetched = async () => { await get(); console.log('held') };",
        ),
        |n| {
            n.page("http://dev.local/big", 200, &[], &body);
        },
    );
    let meter = p.b.host().meter().unwrap();
    let used = |p: &mut Page| {
        p.b.host_mut().memory_report();
        meter.used()
    };
    let base = used(&mut p);
    for run in ["fullRead", "cancelled"] {
        let got = p.run(&format!("{run}()"));
        let m = used(&mut p);
        assert_eq!(got, ["text TypeError true"], "{run}");
        assert!(
            m < base + (256 << 10),
            "{run}: the body is still charged: {base} -> {m}"
        );
    }
    // Control: an unread response does hold its body.
    let got = p.run("fetched()");
    let m = used(&mut p);
    assert_eq!(got, ["held"]);
    assert!(m > base + (900 << 10), "{base} -> {m}");
}

#[test]
fn fetch_can_be_aborted() {
    let p = Page::open(
        &script(
            "var c = new AbortController();
             c.signal.addEventListener('abort', () => console.log('signal event'));
             fetch('/slow', {signal: c.signal}).catch(e => console.log('aborted ' + e.name + ' ' + c.signal.aborted));
             c.abort();
             c.abort();
             fetch('/slow', {signal: c.signal}).catch(e => console.log('already ' + e.name));
             try { c.signal.throwIfAborted() } catch (e) { console.log('thrown ' + e.name) }
             console.log(c.signal instanceof AbortSignal);",
        ),
        |n| {
            n.hang("http://dev.local/slow");
        },
    );
    p.expect("signal event");
    p.expect("aborted AbortError true");
    p.expect("already AbortError");
    p.expect("thrown AbortError");
    p.expect("true");
    // The first request was cancelled; the second never started.
    assert_eq!(p.net().cancelled.len(), 1);
    assert_eq!(
        p.net()
            .requests
            .iter()
            .filter(|r| r.url.ends_with("/slow"))
            .count(),
        1
    );
}

// ---- XMLHttpRequest ----

#[test]
fn xhr_runs_the_event_sequence_and_reads_the_response() {
    let p = Page::open(
        &script(
            "var x = new XMLHttpRequest(), ev = [];
             x.onreadystatechange = () => ev.push('rs' + x.readyState);
             x.onloadstart = () => ev.push('start');
             x.onload = e => { ev.push('load'); console.log(ev.join(',') + ' ' + x.status + ' ' + x.statusText + ' ' + x.responseText + ' ' + x.getResponseHeader('X-Test') + ' ' + (x.getAllResponseHeaders().indexOf('x-test: 1') > 0) + ' ' + x.responseURL + ' ' + e.loaded + '/' + e.total); };
             x.onloadend = () => console.log('end ' + ev.length);
             x.open('GET', '/api/data');
             x.setRequestHeader('X-Req', 'yes');
             x.send();
             console.log('after send ' + x.readyState + ' ' + (XMLHttpRequest.DONE === 4) + ' ' + x.DONE);
             var j = new XMLHttpRequest(); j.responseType = 'json';
             j.onload = () => console.log('json ' + j.response.n + ' ' + (j.response === j.response));
             j.open('POST', '/api/echo'); j.send(new FormData());
             var f = new XMLHttpRequest();
             f.onerror = () => console.log('error ' + f.status + ' ' + f.readyState);
             f.open('GET', '/down'); f.send();
             var c = new XMLHttpRequest();
             c.onerror = () => console.log('cross error');
             c.open('GET', 'http://other.example/'); c.send();
             try { new XMLHttpRequest().send() } catch (e) { console.log(e.name) }",
        ),
        |n| {
            n.page(
                "http://dev.local/api/data",
                200,
                &[("content-type", "application/json"), ("x-test", "1")],
                b"{\"n\":5}",
            )
            .on(Method::Post, "http://dev.local/api/echo", 200, &[], b"{\"n\":7}")
            .fail("http://dev.local/down", NetError::Failed("refused".into()));
        },
    );
    p.expect("after send 1 true 4");
    p.expect("rs1,start,rs2,rs3,rs4,load 200 OK {\"n\":5} 1 true http://dev.local/api/data 7/7");
    p.expect("end 6");
    p.expect("json 7 true");
    p.expect("error 0 4");
    p.expect("cross error");
    p.expect("InvalidStateError");
    let req = &p
        .net()
        .requests
        .iter()
        .find(|r| r.url.ends_with("/api/data"))
        .unwrap();
    assert!(req.headers.iter().any(|(k, v)| k == "X-Req" && v == "yes"));
}

#[test]
fn xhr_times_out_and_aborts() {
    let mut p = Page::open(
        &script(
            "var t = new XMLHttpRequest();
             t.timeout = 50;
             t.ontimeout = () => console.log('timeout ' + t.readyState + ' ' + t.status);
             t.onerror = () => console.log('wrong error');
             t.open('GET', '/slow'); t.send();
             var a = new XMLHttpRequest(), ev = [];
             ['abort', 'load', 'loadend', 'error'].forEach(k => a['on' + k] = () => ev.push(k));
             a.onreadystatechange = () => ev.push('rs' + a.readyState);
             a.open('GET', '/slow'); a.send(); a.abort();
             console.log(ev.join() + ' ' + a.readyState);
             // reopen after a finished request works
             var r = new XMLHttpRequest();
             r.onload = () => { r.onload = null; r.open('GET', '/api/data'); r.onload = () => console.log('again ' + r.responseText); r.send(); };
             r.open('GET', '/api/data'); r.send();",
        ),
        |n| {
            n.hang("http://dev.local/slow")
                .page("http://dev.local/api/data", 200, &[], b"d");
        },
    );
    p.expect("rs1,rs4,abort,loadend 0");
    p.expect("again d");
    assert!(!p.has("timeout 4 0"));
    p.advance(60);
    p.expect("timeout 4 0");
    assert!(!p.has("wrong error"));
    assert_eq!(
        p.net().cancelled.len(),
        2,
        "the aborted and the timed out request"
    );
}

// ---- EventSource ----

fn stream_page(js: &str) -> Page {
    Page::open(&script(js), |n| {
        n.stream(
            "http://dev.local/events",
            vec![
                open_event(event_stream()),
                StreamEvent::Data(
                    b"data: a\n\nevent: state\nid: 5\ndata: {\"x\":1}\n\nretry: 100\n".to_vec(),
                ),
                StreamEvent::Data(b"data: tail\n".to_vec()),
                StreamEvent::Closed(Ok(None)),
            ],
        );
    })
}

#[test]
fn event_source_delivers_events_and_reconnects_with_the_last_id() {
    let mut p = stream_page(
        "var es = new EventSource('/events');
         console.log('state ' + es.readyState + ' ' + es.url + ' ' + (EventSource.OPEN === 1));
         es.onopen = () => console.log('open ' + es.readyState);
         es.onmessage = e => console.log('msg ' + e.data + ' [' + e.lastEventId + '] ' + e.origin);
         es.addEventListener('state', e => console.log('named ' + e.type + ' ' + JSON.parse(e.data).x));
         es.onerror = () => console.log('error ' + es.readyState);",
    );
    p.expect("state 0 http://dev.local/events true");
    p.expect("open 1");
    p.expect("msg a [] http://dev.local");
    p.expect("named state 1");
    // The unfinished event ("tail") is dropped with the connection.
    assert!(!p.lines().iter().any(|l| l.starts_with("msg tail")));
    p.expect("error 0");
    assert_eq!(
        p.net()
            .requests
            .iter()
            .filter(|r| r.url.ends_with("/events"))
            .count(),
        1
    );
    // `retry: 100`: the next connection comes after 100 ms, with Last-Event-ID.
    p.advance(150);
    let opens: Vec<_> = p
        .net()
        .requests
        .iter()
        .filter(|r| r.url.ends_with("/events"))
        .collect();
    assert_eq!(opens.len(), 2);
    let h = |n: &str| {
        opens[1]
            .headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(h("Last-Event-ID"), Some("5"));
    assert_eq!(h("Accept"), Some("text/event-stream"));
    assert!(opens[0].headers.iter().all(|(k, _)| k != "Last-Event-ID"));
    assert_eq!(p.lines().iter().filter(|l| *l == "open 1").count(), 2);
}

#[test]
fn a_closed_event_source_does_not_reconnect() {
    let mut p = stream_page(
        "var es = new EventSource('/events');
         es.onmessage = e => { console.log('msg ' + e.data); es.close(); console.log('closed ' + es.readyState); };",
    );
    p.expect("msg a");
    p.expect("closed 2");
    p.advance(10_000);
    assert_eq!(
        p.net()
            .requests
            .iter()
            .filter(|r| r.url.ends_with("/events"))
            .count(),
        1
    );
    assert!(!p.has("msg tail"));
}

#[test]
fn a_refused_event_source_fails_for_good() {
    let mut p = Page::open(
        &script(
            "['/nostream', 'http://other.example/x', '/plain'].forEach(u => {
               var es = new EventSource(u);
               es.onerror = () => console.log('error ' + u + ' ' + es.readyState);
             });",
        ),
        |n| {
            // Answers, but not as an event stream.
            n.stream(
                "http://dev.local/plain",
                vec![open_event(vec![("content-type", "text/html")])],
            );
        },
    );
    p.expect("error /nostream 2");
    p.expect("error http://other.example/x 2");
    p.expect("error /plain 2");
    p.advance(20_000);
    // Nothing was opened again, and the wrong answer was closed.
    assert_eq!(
        p.net()
            .requests
            .iter()
            .filter(|r| r.url.ends_with("/plain"))
            .count(),
        1
    );
    assert_eq!(p.net().closed.len(), 1);
    assert_eq!(
        p.lines().iter().filter(|l| l.starts_with("error")).count(),
        3
    );
}

// ---- WebSocket ----

#[test]
fn web_socket_sends_receives_and_closes() {
    let p = Page::open(
        &script(
            "var ws = new WebSocket('/ws', ['chat']); ws.binaryType = 'arraybuffer';
             console.log('url ' + ws.url + ' ' + ws.readyState + ' ' + WebSocket.CLOSED);
             try { ws.send('early') } catch (e) { console.log('early ' + e.name) }
             ws.onopen = () => { console.log('open ' + ws.readyState); ws.send('hi'); ws.send(new Uint8Array([1, 2, 3]).buffer); };
             ws.onmessage = e => {
               if (typeof e.data === 'string') console.log('text ' + e.data + ' ' + e.origin);
               else { console.log('bin ' + new Uint8Array(e.data).join('')); ws.close(1000, 'bye'); console.log('closing ' + ws.readyState); }
             };
             ws.onclose = e => console.log('close ' + e.code + ' ' + e.wasClean + ' ' + ws.readyState);",
        ),
        |n| {
            n.echo("ws://dev.local/ws");
        },
    );
    p.expect("url ws://dev.local/ws 0 3");
    p.expect("early InvalidStateError");
    p.expect("open 1");
    p.expect("text hi ws://dev.local");
    p.expect("bin 123");
    p.expect("closing 2");
    p.expect("close 1000 true 3");
    assert_eq!(
        p.net()
            .sent
            .iter()
            .map(|(_, m)| m.clone())
            .collect::<Vec<_>>(),
        [Message::Text("hi".into()), Message::Binary(vec![1, 2, 3])]
    );
    assert_eq!(p.net().open_streams(), 0);
}

#[test]
fn a_refused_web_socket_errors_and_closes_with_1006() {
    let p = Page::open(
        &script(
            "['/nows', 'ws://other.example/x', 'http://dev.local/nows'].forEach(u => {
               var ws = new WebSocket(u);
               ws.onerror = () => console.log('error ' + u);
               ws.onclose = e => console.log('close ' + u + ' ' + e.code + ' ' + e.wasClean);
             });
             try { new WebSocket('ftp://dev.local/') } catch (e) { console.log(e.name) }",
        ),
        |_| {},
    );
    for u in ["/nows", "ws://other.example/x", "http://dev.local/nows"] {
        p.expect(&format!("error {u}"));
        p.expect(&format!("close {u} 1006 false"));
    }
    p.expect("SyntaxError");
}

#[test]
fn a_stream_past_its_queue_is_closed_with_1009() {
    let big = "x".repeat(10_000);
    let mut events = vec![StreamEvent::Open {
        status: 101,
        headers: vec![],
        protocol: None,
    }];
    events.extend((0..10).map(|_| StreamEvent::Message(Message::Text(big.clone()))));
    let p = Page::open(
        &script(
            "var n = 0, ws = new WebSocket('/ws');
             ws.onmessage = () => n++;
             ws.onclose = e => console.log('close ' + e.code + ' after ' + (n < 10));",
        ),
        |net| {
            net.stream("ws://dev.local/ws", events);
        },
    );
    p.expect("close 1009 after true");
    assert!(p.net().closed.iter().any(|(_, c)| *c == 1009));
}

#[test]
fn navigation_closes_the_pages_streams_and_requests() {
    let mut p = Page::open(
        &script(
            "new EventSource('/events').onmessage = () => {};
             new WebSocket('/ws');
             fetch('/slow'); var x = new XMLHttpRequest(); x.open('GET', '/slow'); x.send();",
        ),
        |n| {
            n.stream("http://dev.local/events", vec![open_event(event_stream())])
                .echo("ws://dev.local/ws")
                .hang("http://dev.local/slow");
        },
    );
    assert_eq!(p.net().open_streams(), 2);
    p.b.load("http://dev.local/two");
    p.settle();
    p.expect("two");
    assert_eq!(p.net().open_streams(), 0);
    assert_eq!(p.net().closed.len(), 2);
    assert_eq!(p.net().cancelled.len(), 2, "the fetch and the XHR");
    // Late events of the old streams are dropped.
    let id = ReqId(p.net().requests.len() as u64 + 10);
    p.b.net_mut()
        .push(id, StreamEvent::Data(b"data: late\n\n".to_vec()));
    p.settle();
    assert!(!p.has("late"));
}

#[test]
fn an_overflowing_retry_is_clamped_and_still_reconnects() {
    let mut p = Page::open(
        // Opened at 100 ms: `now + retry` must not overflow.
        &script(
            "setTimeout(() => { var e = new EventSource('/s'); e.onerror = () => console.log('err') }, 100);",
        ),
        |n| {
            n.stream(
                "http://dev.local/s",
                vec![
                    open_event(event_stream()),
                    StreamEvent::Data(b"retry: 18446744073709551615\n\n".to_vec()),
                    StreamEvent::Closed(Ok(None)),
                ],
            );
        },
    );
    p.advance(200);
    p.expect("err");
    let opens = |p: &Page| {
        p.net()
            .requests
            .iter()
            .filter(|r| r.url.ends_with("/s"))
            .count()
    };
    assert_eq!(opens(&p), 1);
    // Clamped to an hour: not before, then it reconnects.
    p.advance(3_599_000);
    assert_eq!(opens(&p), 1);
    p.advance(2_000);
    assert_eq!(opens(&p), 2);
}

#[test]
fn header_and_protocol_injection_is_refused() {
    let p = Page::open(
        &script(
            "var x = new XMLHttpRequest(); x.open('GET', '/a');
             try { x.setRequestHeader('X-A', '1\\r\\nCookie: evil=1') } catch (e) { console.log('xhr ' + e.name) }
             try { x.setRequestHeader('bad name', '1') } catch (e) { console.log('xhr name ' + e.name) }
             x.setRequestHeader('X-Ok', ' fine '); x.send();
             fetch('/b', { headers: { 'x-b': 'q\\r\\nHost: 192.168.1.50' } })
               .catch(e => console.log('fetch ' + e.name));
             fetch('/b', { headers: [['a b', '1']] }).catch(e => console.log('fetch name ' + e.name));
             try { new Headers({ 'x': 'a\\0b' }) } catch (e) { console.log('headers ' + e.name) }
             var h = new Headers(); try { h.append('x', 'a\\nb') } catch (e) { console.log('append ' + e.name) }
             try { h.set('x y', 'v') } catch (e) { console.log('set ' + e.name) }
             h.set('X-Fine', 'v'); console.log('fine ' + h.get('x-fine'));
             try { new WebSocket('ws://dev.local/ws', ['a b']) } catch (e) { console.log('ws ' + e.name) }
             try { new WebSocket('ws://dev.local/ws', ['a', 'a']) } catch (e) { console.log('ws dup ' + e.name) }
             try { new WebSocket('ws://dev.local/ws', 'a\\r\\nb') } catch (e) { console.log('ws crlf ' + e.name) }",
        ),
        |n| {
            n.page("http://dev.local/a", 200, HTML, b"");
            n.page("http://dev.local/b", 200, HTML, b"");
        },
    );
    for l in [
        "xhr SyntaxError",
        "xhr name SyntaxError",
        "fetch TypeError",
        "fetch name TypeError",
        "headers TypeError",
        "append TypeError",
        "set TypeError",
        "fine v",
        "ws SyntaxError",
        "ws dup SyntaxError",
        "ws crlf SyntaxError",
    ] {
        p.expect(l);
    }
    // Only the page and the one clean XHR went out.
    let reqs: Vec<_> = p.net().requests.iter().filter(|r| r.url != URL).collect();
    assert!(reqs.iter().all(|r| r.url.ends_with("/a")));
    assert_eq!(reqs.len(), 1);
    let h = &reqs[0].headers;
    assert!(h.iter().all(|(_, v)| !v.contains(['\r', '\n'])));
    assert!(h.iter().any(|(k, v)| k == "X-Ok" && v == "fine"));
}

/// One user agent: the header of the document, a subresource, a script's fetch and a stream,
/// each exactly once, and `navigator.userAgent` and friends say the same.
#[test]
fn the_user_agent_header_and_navigator_agree() {
    for ua in [
        "Mozilla/5.0 (X11; Linux) Chrome/131.2.3 Safari/537.36 test/1",
        "Plain/2",
    ] {
        let mut net = FixtureNet::new();
        net.page(
            URL,
            200,
            HTML,
            b"<link rel=stylesheet href=/a.css><script>
              fetch('/data').then(() => {});
              new WebSocket('ws://dev.local/ws');
              console.log('ua ' + navigator.userAgent);
              console.log('av ' + navigator.appVersion);
              console.log('vendor ' + navigator.vendor);
              const d = navigator.userAgentData;
              console.log('data ' + (d ? d.brands.map(b => b.brand + b.version).join() + d.mobile + d.platform : d));
            </script>",
        );
        net.page(
            "http://dev.local/a.css",
            200,
            &[("content-type", "text/css")],
            b"p{}",
        );
        net.page("http://dev.local/data", 200, &[], b"x");
        net.echo("ws://dev.local/ws");
        let config = Config {
            user_agent: ua.into(),
            ..Config::default()
        };
        let mut b =
            Browser::new(config, net).with_scripts(QuickJsHost::new(HostOptions::default()));
        let log = Rc::new(RefCell::new(Vec::new()));
        let l = log.clone();
        b.set_logger(move |line: LogLine| l.borrow_mut().push(line.message));
        b.set_clock(0.0);
        b.load(URL);
        for _ in 0..50 {
            b.tick();
        }
        let sent = &b.net().requests;
        assert!(
            sent.len() >= 4,
            "{:?}",
            sent.iter().map(|r| &r.url).collect::<Vec<_>>()
        );
        for r in sent {
            let agents: Vec<_> = r
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
                .collect();
            assert_eq!(agents.len(), 1, "{}: {agents:?}", r.url);
            assert_eq!(agents[0].1, ua, "{}", r.url);
        }
        let log = log.borrow();
        assert!(log.contains(&format!("ua {ua}")), "{log:?}");
        let version = ua.strip_prefix("Mozilla/").unwrap_or(ua);
        assert!(log.contains(&format!("av {version}")), "{log:?}");
        if ua.contains("Chrome/") {
            assert!(log.contains(&"vendor Google Inc.".into()), "{log:?}");
            assert!(
                log.contains(&"data Chromium131,Google Chrome131falseLinux".into()),
                "{log:?}"
            );
        } else {
            assert!(log.contains(&"vendor ".into()), "{log:?}");
            assert!(log.contains(&"data undefined".into()), "{log:?}");
        }
    }
}

#[test]
fn the_default_user_agent_looks_like_chrome() {
    let ua = Config::default().user_agent;
    assert_eq!(ua, embedded_browser::DEFAULT_USER_AGENT);
    assert!(ua.starts_with("Mozilla/5.0 (X11; Linux) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 embedded-browser/"));
}
