//! Cookies, content decoding and the load status, against a mock `Net` that records requests.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use embedded_graphics_core::prelude::Point;
use miniz_oxide::deflate::{compress_to_vec, compress_to_vec_zlib};

use crate::*;

/// Unix seconds in 2021, past the "clock is set" threshold.
const T0: u64 = 1_620_000_000;

thread_local! {
    static NOW: Cell<u64> = const { Cell::new(T0) };
}

fn now() -> u64 {
    NOW.with(Cell::get)
}

fn set_now(t: u64) {
    NOW.with(|n| n.set(t));
}

/// A store whose contents outlive the browser, to restart one.
#[derive(Clone, Default)]
struct Mem {
    map: Rc<RefCell<HashMap<String, Vec<u8>>>>,
    puts: Rc<RefCell<Vec<String>>>,
}

impl BlobStore for Mem {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        self.map.borrow().get(key).cloned()
    }

    fn put(&mut self, key: &str, value: &[u8], _class: Class) -> Put {
        self.puts.borrow_mut().push(key.to_owned());
        self.map.borrow_mut().insert(key.to_owned(), value.to_vec());
        Put::Stored
    }

    fn remove(&mut self, key: &str) {
        self.map.borrow_mut().remove(key);
    }
}

type Reply = Result<(u16, Vec<(String, String)>, Vec<u8>), NetError>;

#[derive(Default)]
struct TestNet {
    pages: HashMap<String, Reply>,
    log: Vec<Request>,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl TestNet {
    fn reply(&mut self, url: &str, status: u16, headers: &[(&str, &str)], body: &[u8]) {
        let headers = headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        self.pages
            .insert(url.to_owned(), Ok((status, headers, body.to_vec())));
    }

    fn page(&mut self, url: &str, headers: &[(&str, &str)], body: &str) {
        self.reply(url, 200, headers, body.as_bytes());
    }
}

impl Net for TestNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        let id = ReqId(self.log.len() as u64 + 1);
        let result = match self.pages.get(&request.url) {
            None => Ok(Response::new(request.url.clone(), 404, b"nope".to_vec())),
            Some(Err(e)) => Err(e.clone()),
            Some(Ok((status, headers, body))) => {
                let mut r = Response::new(request.url.clone(), *status, body.clone());
                r.content_type = Some("text/html".into());
                r.headers = headers.clone();
                Ok(r)
            }
        };
        self.log.push(request);
        self.done.push_back((id, result));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }
}

type B = Browser<TestNet, Mem>;

fn browser_with(config: Config, net: TestNet, store: Mem) -> B {
    set_now(T0);
    let mut b = Browser::with_store(config, net, store);
    b.cache.now = now;
    b.wire.now = now;
    b
}

fn browser(net: TestNet) -> B {
    browser_with(Config::default(), net, Mem::default())
}

fn settle(b: &mut B) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn load(b: &mut B, url: &str) {
    b.load(url);
    settle(b);
}

fn header<'a>(r: &'a Request, name: &str) -> Option<&'a str> {
    r.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// The `Cookie` header of the last request to `url`.
fn cookie_sent(b: &B, url: &str) -> Option<String> {
    let r = b.net().log.iter().rev().find(|r| r.url == url)?;
    header(r, "cookie").map(str::to_owned)
}

fn has(b: &B, id: &str) -> bool {
    b.element_by_id(id).is_some()
}

const PAGE: &str = r#"<p id="p">page</p>"#;

// ---- cookies ----

#[test]
fn cookie_is_stored_and_sent_to_documents_subresources_and_forms() {
    let mut net = TestNet::default();
    net.page("http://t/a", &[("Set-Cookie", "sid=1; Path=/")], PAGE);
    net.page(
        "http://t/b",
        &[],
        r#"<link rel="stylesheet" href="/s.css"><form method="post" action="/post">
           <input name="q" value="x"><button id="go" type="submit">go</button></form>"#,
    );
    net.reply("http://t/s.css", 200, &[], b"p{color:red}");
    net.page("http://t/post", &[], r#"<p id="posted">ok</p>"#);
    let mut b = browser(net);
    load(&mut b, "http://t/a");
    assert_eq!(cookie_sent(&b, "http://t/a"), None, "nothing to send yet");

    load(&mut b, "http://t/b");
    assert_eq!(cookie_sent(&b, "http://t/b").as_deref(), Some("sid=1"));
    assert_eq!(cookie_sent(&b, "http://t/s.css").as_deref(), Some("sid=1"));

    let doc = b.engine.doc_mut();
    let node = doc.get_node(doc.get_element_by_id("go").unwrap()).unwrap();
    let (p, s) = (node.absolute_position(0.0, 0.0), node.final_layout().size);
    let p = Point::new((p.x + s.width / 2.0) as i32, (p.y + s.height / 2.0) as i32);
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    settle(&mut b);
    assert!(has(&b, "posted"), "the form was submitted");
    let post = b
        .net()
        .log
        .iter()
        .find(|r| r.url == "http://t/post")
        .unwrap();
    assert_eq!(post.method, Method::Post);
    assert_eq!(header(post, "cookie"), Some("sid=1"));
}

#[test]
fn a_cookie_without_attributes_is_a_host_only_session_cookie() {
    let mut net = TestNet::default();
    net.page("http://t/a", &[("Set-Cookie", "sid=1")], PAGE);
    let mut b = browser(net);
    load(&mut b, "http://t/a");
    load(&mut b, "http://t/a");
    assert_eq!(cookie_sent(&b, "http://t/a").as_deref(), Some("sid=1"));
    assert_eq!(b.net().log.len(), 2);
}

#[test]
fn cookies_are_scoped_by_path_host_domain_and_secure() {
    let mut net = TestNet::default();
    net.page(
        "https://www.example.com/app/login",
        &[
            ("Set-Cookie", "p=1; Path=/app"),
            ("Set-Cookie", "d=2; Domain=.Example.com; Path=/"),
            ("Set-Cookie", "h=3; Path=/"),
            ("Set-Cookie", "s=4; Path=/; Secure"),
            ("Set-Cookie", "tld=5; Domain=com; Path=/"),
            ("Set-Cookie", "sfx=6; Domain=co.uk; Path=/"),
            ("Set-Cookie", "other=7; Domain=evil.com; Path=/"),
        ],
        PAGE,
    );
    net.page(
        "http://www.example.com/insecure",
        &[("Set-Cookie", "ins=8; Secure")],
        PAGE,
    );
    for u in [
        "https://www.example.com/app/x",
        "https://www.example.com/application",
        "https://api.example.com/",
        "https://example.com/",
        "https://other.com/",
        "http://www.example.com/",
    ] {
        net.page(u, &[], PAGE);
    }
    let mut b = browser(net);
    load(&mut b, "https://www.example.com/app/login");
    load(&mut b, "http://www.example.com/insecure");
    // Refused: bare TLD, public suffix, foreign domain, Secure over http.
    assert_eq!(b.wire.jar.len(), 4);

    let sent = |b: &mut B, u: &str| {
        load(b, u);
        cookie_sent(b, u)
    };
    assert_eq!(
        sent(&mut b, "https://www.example.com/app/x").as_deref(),
        Some("p=1; d=2; h=3; s=4")
    );
    // Path match is on a segment boundary.
    assert_eq!(
        sent(&mut b, "https://www.example.com/application").as_deref(),
        Some("d=2; h=3; s=4")
    );
    // Domain cookies reach subdomains and the apex; host-only ones do not.
    assert_eq!(
        sent(&mut b, "https://api.example.com/").as_deref(),
        Some("d=2")
    );
    assert_eq!(sent(&mut b, "https://example.com/").as_deref(), Some("d=2"));
    assert_eq!(sent(&mut b, "https://other.com/"), None);
    // Secure ones stay off plain http.
    assert_eq!(
        sent(&mut b, "http://www.example.com/").as_deref(),
        Some("d=2; h=3")
    );
}

#[test]
fn a_domain_attribute_that_is_a_public_suffix_is_refused() {
    // (page, Domain attribute, kept)
    let cases = [
        ("http://shop.example.co.uk/", "co.uk", false),
        ("http://shop.example.co.uk/", "example.co.uk", true),
        ("http://me.github.io/", "github.io", false),
        ("http://me.github.io/", "me.github.io", true),
        // `*.ck`: any name directly under ck is a suffix; `!www.ck` is the exception.
        ("http://a.b.ck/", "b.ck", false),
        ("http://a.b.ck/", "a.b.ck", true),
        ("http://www.ck/", "ck", false),
        ("http://www.ck/", "www.ck", true),
    ];
    for (page, domain, kept) in cases {
        let mut net = TestNet::default();
        let cookie = format!("c=1; Domain={domain}");
        net.page(page, &[("Set-Cookie", cookie.as_str())], PAGE);
        let mut b = browser(net);
        load(&mut b, page);
        assert_eq!(
            b.wire.jar.len(),
            usize::from(kept),
            "{page} Domain={domain}"
        );
    }
}

#[test]
fn a_redirect_keeps_the_callers_id_while_other_fetches_come_and_go() {
    let mut net = TestNet::default();
    net.reply("http://t/a", 302, &[("Location", "/a2")], b"");
    net.page("http://t/a2", &[], "a");
    net.page("http://t/x", &[], "x");
    net.page("http://t/y", &[], "y");
    let mut wire = crate::wire::Wire::new(crate::cookies::Jar::new(10, 10_000));
    let mut w = crate::wire::WireNet {
        wire: &mut wire,
        net: &mut net,
    };
    let a = w.fetch(Request::get("http://t/a", 10_000));
    let x = w.fetch(Request::get("http://t/x", 10_000));
    // Hop 1 of `a` completes and hop 2 goes out; `y` is fetched while it is in flight.
    let first = w.poll().expect("x or a");
    let y = w.fetch(Request::get("http://t/y", 10_000));
    let mut done = vec![first];
    while let Some(c) = w.poll() {
        done.push(c);
    }
    let mut ids: Vec<_> = done.iter().map(|(id, _)| *id).collect();
    let mut want = vec![a, x, y];
    ids.sort_by_key(|i| i.0);
    want.sort_by_key(|i| i.0);
    assert_eq!(ids, want, "each caller id completes exactly once");
    let body = |id| {
        let (_, r) = done.iter().find(|(i, _)| *i == id).unwrap();
        r.as_ref().unwrap().body.clone()
    };
    assert_eq!(
        (body(a), body(x), body(y)),
        (b"a".to_vec(), b"x".to_vec(), b"y".to_vec())
    );
}

#[test]
fn a_trailing_dot_does_not_get_a_public_suffix_past_the_lookup() {
    let cases = [
        ("http://shop.example.co.uk./", "co.uk.", false),
        ("http://shop.example.co.uk./", "co.uk", false),
        ("http://shop.example.co.uk/", "co.uk.", false),
        ("http://shop.example.co.uk./", "example.co.uk.", true),
    ];
    for (page, domain, kept) in cases {
        let mut net = TestNet::default();
        let cookie = format!("c=1; Domain={domain}");
        net.page(page, &[("Set-Cookie", cookie.as_str())], PAGE);
        let mut b = browser(net);
        load(&mut b, page);
        assert_eq!(
            b.wire.jar.len(),
            usize::from(kept),
            "{page} Domain={domain}"
        );
    }
}

#[test]
fn a_domain_equal_to_a_suffix_host_stays_host_only() {
    // RFC 6265 5.3 step 5: the host is itself a public suffix, so the cookie is host-only.
    let mut net = TestNet::default();
    net.page(
        "http://github.io/",
        &[("Set-Cookie", "s=2; Domain=github.io")],
        PAGE,
    );
    net.page("http://github.io/next", &[], PAGE);
    net.page("http://www.github.io/", &[], PAGE);
    let mut b = browser(net);
    load(&mut b, "http://github.io/");
    assert_eq!(b.wire.jar.len(), 1, "kept, not dropped");
    load(&mut b, "http://github.io/next");
    assert_eq!(
        cookie_sent(&b, "http://github.io/next").as_deref(),
        Some("s=2")
    );
    load(&mut b, "http://www.github.io/");
    assert_eq!(
        cookie_sent(&b, "http://www.github.io/"),
        None,
        "not a domain cookie"
    );
}

// ---- redirects ----

#[test]
fn a_redirect_hop_sets_its_cookie_for_its_own_url_and_the_next_hop_sends_it() {
    let mut net = TestNet::default();
    net.reply(
        "http://t/login",
        302,
        &[("Location", "/home"), ("Set-Cookie", "sid=1; Path=/")],
        b"",
    );
    net.reply(
        "http://t/home",
        302,
        &[
            ("Location", "http://other/x"),
            ("Set-Cookie", "second=2; Path=/"),
        ],
        b"",
    );
    net.page("http://other/x", &[], PAGE);
    let mut b = browser(net);
    load(&mut b, "http://t/login");

    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    assert_eq!(b.url(), Some("http://other/x"), "the final URL");
    assert!(has(&b, "p"));
    let urls: Vec<_> = b.net().log.iter().map(|r| r.url.as_str()).collect();
    assert_eq!(urls, ["http://t/login", "http://t/home", "http://other/x"]);
    assert_eq!(cookie_sent(&b, "http://t/login"), None);
    assert_eq!(cookie_sent(&b, "http://t/home").as_deref(), Some("sid=1"));
    assert_eq!(
        cookie_sent(&b, "http://other/x"),
        None,
        "not sent to another host"
    );
    assert_eq!(b.wire.jar.len(), 2, "both hops' cookies are kept");
}

#[test]
fn a_303_after_a_post_becomes_a_get_without_the_body() {
    let mut net = TestNet::default();
    net.page(
        "http://t/form",
        &[],
        r#"<form method="post" action="/post"><input name="q" value="x">
           <button id="go" type="submit">go</button></form>"#,
    );
    net.reply("http://t/post", 303, &[("Location", "/done")], b"");
    net.page("http://t/done", &[], r#"<p id="done">ok</p>"#);
    let mut b = browser(net);
    load(&mut b, "http://t/form");
    let doc = b.engine.doc_mut();
    let node = doc.get_node(doc.get_element_by_id("go").unwrap()).unwrap();
    let (p, s) = (node.absolute_position(0.0, 0.0), node.final_layout().size);
    let p = Point::new((p.x + s.width / 2.0) as i32, (p.y + s.height / 2.0) as i32);
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    settle(&mut b);
    assert!(has(&b, "done"));
    let log = &b.net().log;
    assert_eq!(log[1].method, Method::Post);
    assert_eq!(log[2].url, "http://t/done");
    assert_eq!(log[2].method, Method::Get);
    assert!(log[2].body.is_empty());
}

#[test]
fn a_redirect_loop_fails_the_load() {
    let mut net = TestNet::default();
    net.reply("http://t/a", 302, &[("Location", "/a")], b"");
    let mut b = browser(net);
    load(&mut b, "http://t/a");
    assert!(matches!(b.load_status(), LoadStatus::Failed(m) if m.contains("redirect")));
}

#[test]
fn cookies_expire_and_are_deleted() {
    let mut net = TestNet::default();
    net.page(
        "http://t/set",
        &[
            ("Set-Cookie", "short=1; Max-Age=60"),
            (
                "Set-Cookie",
                "dated=2; Expires=Fri, 01 Jan 2100 00:00:00 GMT",
            ),
            ("Set-Cookie", "gone=3"),
            ("Set-Cookie", "old=4; Expires=Mon, 01 Jan 2001 00:00:00 GMT"),
        ],
        PAGE,
    );
    net.page("http://t/del", &[("Set-Cookie", "gone=; Max-Age=0")], PAGE);
    net.page("http://t/x", &[], PAGE);
    let mut b = browser(net);
    load(&mut b, "http://t/set");
    load(&mut b, "http://t/x");
    assert_eq!(
        cookie_sent(&b, "http://t/x").as_deref(),
        Some("short=1; dated=2; gone=3"),
        "an already expired cookie is never stored"
    );

    load(&mut b, "http://t/del");
    load(&mut b, "http://t/x");
    assert_eq!(
        cookie_sent(&b, "http://t/x").as_deref(),
        Some("short=1; dated=2")
    );

    set_now(T0 + 61);
    load(&mut b, "http://t/x");
    assert_eq!(cookie_sent(&b, "http://t/x").as_deref(), Some("dated=2"));
}

#[test]
fn cookie_limits_evict_the_oldest() {
    let mut net = TestNet::default();
    net.page(
        "http://t/set",
        &[
            ("Set-Cookie", "a=1"),
            ("Set-Cookie", "b=2"),
            ("Set-Cookie", "c=3"),
        ],
        PAGE,
    );
    net.page("http://other/set", &[("Set-Cookie", "z=9")], PAGE);
    net.page("http://t/x", &[], PAGE);
    let mut config = Config::default();
    config.limits.cookies_per_domain = 2;
    let mut b = browser_with(config, net, Mem::default());
    load(&mut b, "http://t/set");
    load(&mut b, "http://other/set");
    load(&mut b, "http://t/x");
    assert_eq!(cookie_sent(&b, "http://t/x").as_deref(), Some("b=2; c=3"));

    // The byte cap drops the oldest across domains (a cookie here is 4 bytes).
    let mut config = Config::default();
    config.limits.cookie_bytes = 7;
    let mut net = TestNet::default();
    net.page("http://t/set", &[("Set-Cookie", "a=1")], PAGE);
    net.page("http://u/set", &[("Set-Cookie", "b=2")], PAGE);
    let mut b = browser_with(config, net, Mem::default());
    load(&mut b, "http://t/set");
    load(&mut b, "http://u/set");
    assert_eq!(b.wire.jar.len(), 1, "the older cookie went");
}

#[test]
fn oversized_cookie_is_refused() {
    let mut net = TestNet::default();
    let big = format!("big={}", "v".repeat(5000));
    net.page("http://t/set", &[("Set-Cookie", &big)], PAGE);
    let mut b = browser(net);
    load(&mut b, "http://t/set");
    assert_eq!(b.wire.jar.len(), 0);
}

#[test]
fn persistent_cookies_are_stored_once_per_tick_and_session_cookies_are_not() {
    let store = Mem::default();
    let mut net = TestNet::default();
    net.page(
        "http://www.t.com/set",
        &[
            ("Set-Cookie", "keep=1; Max-Age=1000000000; HttpOnly"),
            (
                "Set-Cookie",
                "keep2=2; Max-Age=1000000000; Domain=t.com; SameSite=Lax",
            ),
            ("Set-Cookie", "sess=3"),
        ],
        PAGE,
    );
    let mut b = browser_with(Config::default(), net, store.clone());
    load(&mut b, "http://www.t.com/set");
    let jar_puts = |s: &Mem| {
        s.puts
            .borrow()
            .iter()
            .filter(|k| *k == "cookies.jar")
            .count()
    };
    assert_eq!(jar_puts(&store), 1, "three changes, one write");
    b.tick();
    assert_eq!(jar_puts(&store), 1, "no change, no write");
    let saved = String::from_utf8(store.map.borrow()["cookies.jar"].clone()).unwrap();
    assert!(saved.contains("keep") && !saved.contains("sess"));

    // A new browser on the same store: persistent cookies are back, session ones are not.
    let mut net = TestNet::default();
    net.page("http://www.t.com/x", &[], PAGE);
    let mut b2 = browser_with(Config::default(), net, store.clone());
    load(&mut b2, "http://www.t.com/x");
    assert_eq!(
        cookie_sent(&b2, "http://www.t.com/x").as_deref(),
        Some("keep=1; keep2=2")
    );

    // Past their lifetime they are dropped on load.
    set_now(T0 + 2_000_000_000);
    let saved = store.map.borrow()["cookies.jar"].clone();
    let mut b3 = Browser::with_store(Config::default(), TestNet::default(), store);
    b3.wire.jar.load(&saved, now());
    assert_eq!(b3.wire.jar.len(), 0);
}

#[test]
fn without_a_store_cookies_live_in_ram() {
    let mut net = TestNet::default();
    net.page("http://t/set", &[("Set-Cookie", "a=1; Max-Age=60")], PAGE);
    net.page("http://t/x", &[], PAGE);
    set_now(T0);
    let mut b = Browser::new(Config::default(), net);
    b.wire.now = now;
    b.load("http://t/set");
    while !b.is_idle() {
        b.tick();
    }
    b.load("http://t/x");
    while !b.is_idle() {
        b.tick();
    }
    let r = b.net().log.iter().find(|r| r.url == "http://t/x").unwrap();
    assert_eq!(header(r, "cookie"), Some("a=1"));
}

// ---- content encoding ----

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend(compress_to_vec(data, 6));
    out.extend([0; 8]); // CRC and size: not checked
    out
}

#[test]
fn gzip_and_deflate_bodies_are_decoded() {
    let html = r#"<p id="decoded">hello</p>"#;
    let mut net = TestNet::default();
    net.reply(
        "http://t/gz",
        200,
        &[("Content-Encoding", "gzip")],
        &gzip(html.as_bytes()),
    );
    net.reply(
        "http://t/zlib",
        200,
        &[("content-encoding", "deflate")],
        &compress_to_vec_zlib(html.as_bytes(), 6),
    );
    net.reply(
        "http://t/raw",
        200,
        &[("Content-Encoding", "deflate")],
        &compress_to_vec(html.as_bytes(), 6),
    );
    // A gzip header with a file name and a comment.
    let mut named = vec![0x1f, 0x8b, 8, 8 | 16, 0, 0, 0, 0, 0, 3];
    named.extend(b"a.html\0a comment\0");
    named.extend(compress_to_vec(html.as_bytes(), 6));
    named.extend([0; 8]);
    net.reply(
        "http://t/named",
        200,
        &[("Content-Encoding", "gzip")],
        &named,
    );
    let mut b = browser(net);
    for u in ["gz", "zlib", "raw", "named"] {
        let url = format!("http://t/{u}");
        load(&mut b, &url);
        assert!(has(&b, "decoded"), "{u}");
        assert_eq!(*b.load_status(), LoadStatus::Loaded, "{u}");
        let req = b.net().log.last().unwrap();
        assert_eq!(header(req, "accept-encoding"), Some("gzip, deflate"));
    }
}

#[test]
fn bad_or_unknown_encodings_fail_the_load() {
    let mut net = TestNet::default();
    net.reply(
        "http://t/bad",
        200,
        &[("Content-Encoding", "gzip")],
        b"not gzip at all",
    );
    net.reply("http://t/br", 200, &[("Content-Encoding", "br")], b"x");
    let mut b = browser(net);
    load(&mut b, "http://t/bad");
    assert!(matches!(b.load_status(), LoadStatus::Failed(_)));
    load(&mut b, "http://t/br");
    assert!(matches!(b.load_status(), LoadStatus::Failed(m) if m.contains("br")));
}

#[test]
fn decoded_size_is_limited_while_decoding() {
    // 8 MB of zeros is a few KB of gzip: it passes any limit on the encoded size.
    let bomb = gzip(&vec![0u8; 8 << 20]);
    assert!(bomb.len() < 20 << 10);
    let mut net = TestNet::default();
    net.reply("http://t/bomb", 200, &[("Content-Encoding", "gzip")], &bomb);
    net.reply(
        "http://t/ok",
        200,
        &[("Content-Encoding", "gzip")],
        &gzip(b"<p id=\"ok\">x</p>"),
    );
    let mut config = Config::default();
    config.limits.document_bytes = 64 << 10;
    let mut b = browser_with(config, net, Mem::default());
    // A document is cut at the limit, not refused; the decoder never builds the 8 MB.
    load(&mut b, "http://t/bomb");
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    load(&mut b, "http://t/ok");
    assert!(has(&b, "ok"));

    // The decoder stops at the limit instead of producing the whole body.
    let out = crate::encoding::decode("gzip", &bomb, 1000, false, false);
    assert_eq!(out, Err(NetError::TooLarge));
    assert_eq!(
        crate::encoding::decode("gzip", &bomb, 8 << 20, false, false)
            .unwrap()
            .0
            .len(),
        8 << 20
    );
}

#[test]
fn the_cache_stores_the_decoded_body_once() {
    let html = r#"<p id="c">cached</p>"#;
    let mut net = TestNet::default();
    net.reply(
        "http://t/a",
        200,
        &[
            ("Content-Encoding", "gzip"),
            ("Cache-Control", "max-age=60"),
        ],
        &gzip(html.as_bytes()),
    );
    let store = Mem::default();
    let mut b = browser_with(Config::default(), net, store.clone());
    load(&mut b, "http://t/a");
    load(&mut b, "http://t/a");
    assert!(has(&b, "c"));
    assert_eq!(b.net().log.len(), 1, "the second load came from the cache");
    let map = store.map.borrow();
    let bodies: Vec<_> = map.iter().filter(|(k, _)| k.ends_with(".b")).collect();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0].1, html.as_bytes(), "the stored body is decoded");
}

#[test]
fn a_page_varying_on_cookie_is_not_cached() {
    let mut net = TestNet::default();
    net.page(
        "http://t/a",
        &[
            ("Cache-Control", "max-age=60"),
            ("Vary", "Accept-Encoding, Cookie"),
        ],
        PAGE,
    );
    let mut b = browser(net);
    load(&mut b, "http://t/a");
    load(&mut b, "http://t/a");
    assert_eq!(b.net().log.len(), 2);
}

// ---- load status ----

#[test]
fn load_status_follows_the_document() {
    let mut net = TestNet::default();
    net.page("http://t/ok", &[], PAGE);
    net.reply("http://t/missing", 404, &[], b"<p id=\"nf\">not found</p>");
    net.reply("http://t/gone", 500, &[], b"oops");
    net.pages.insert(
        "http://t/down".into(),
        Err(NetError::Failed("connection refused".into())),
    );
    net.pages
        .insert("http://t/big".into(), Err(NetError::TooLarge));
    net.page("http://t/huge", &[], &"x".repeat(2000));
    let mut config = Config::default();
    config.limits.document_bytes = 1000;
    let mut b = browser_with(config, net, Mem::default());
    assert_eq!(*b.load_status(), LoadStatus::Idle);

    b.load("http://t/ok");
    assert_eq!(*b.load_status(), LoadStatus::Loading);
    settle(&mut b);
    assert_eq!(*b.load_status(), LoadStatus::Loaded);

    load(&mut b, "http://t/missing");
    assert_eq!(*b.load_status(), LoadStatus::Failed("HTTP 404".into()));
    assert!(has(&b, "nf"), "the server's page is still shown");

    load(&mut b, "http://t/gone");
    assert_eq!(*b.load_status(), LoadStatus::Failed("HTTP 500".into()));

    load(&mut b, "http://t/down");
    assert_eq!(
        *b.load_status(),
        LoadStatus::Failed("failed: connection refused".into())
    );

    load(&mut b, "http://t/big");
    assert_eq!(
        *b.load_status(),
        LoadStatus::Failed("response too large".into())
    );
    // A body over the limit from an adapter that ignored `truncate` is cut by the core.
    load(&mut b, "http://t/huge");
    assert_eq!(*b.load_status(), LoadStatus::Loaded);

    load(&mut b, "http://t/ok");
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    load(&mut b, "data:text/html,<p>hi</p>");
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
}

#[test]
fn a_failed_subresource_does_not_fail_the_load() {
    let mut net = TestNet::default();
    net.page(
        "http://t/a",
        &[],
        r#"<link rel="stylesheet" href="/missing.css"><p>x</p>"#,
    );
    let mut b = browser(net);
    load(&mut b, "http://t/a");
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
}
