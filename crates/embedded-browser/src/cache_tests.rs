//! The HTTP cache over a `BlobStore` (ADR 0010), against a recording mock `Net` and an
//! in-memory store.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};

use embedded_graphics_core::prelude::Point;

use crate::cache::parse_http_date;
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

#[derive(Default)]
struct MemStore {
    map: HashMap<String, Vec<u8>>,
    /// Reads miss and writes vanish, like a card that was pulled.
    broken: bool,
    puts: usize,
}

impl BlobStore for MemStore {
    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        if self.broken {
            return None;
        }
        self.map.get(key).cloned()
    }

    fn put(&mut self, key: &str, value: &[u8], _class: Class) -> Put {
        if self.broken {
            return Put::Failed;
        }
        self.puts += 1;
        self.map.insert(key.to_owned(), value.to_vec());
        Put::Stored
    }

    fn remove(&mut self, key: &str) {
        self.map.remove(key);
    }
}

struct Page {
    headers: Vec<(String, String)>,
    body: String,
}

/// Serves `http:` pages from a table. A request whose `If-None-Match` equals the page's
/// `ETag` gets a 304.
#[derive(Default)]
struct TestNet {
    pages: HashMap<String, Page>,
    /// Every request fails with this while set.
    fail: Option<NetError>,
    /// URL to the `Location` of a `302` it answers with.
    redirects: HashMap<String, String>,
    log: Vec<Request>,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
    /// Answer with the URL less its `#fragment`, as ureq does.
    drop_fragment: bool,
    /// Answer every request for a page with a 304.
    always_304: bool,
    /// Requests are taken but never answered.
    hang: bool,
    cancelled: Vec<ReqId>,
}

impl TestNet {
    fn page(&mut self, url: &str, headers: &[(&str, &str)], body: &str) {
        self.pages.insert(
            url.to_owned(),
            Page {
                headers: headers
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                body: body.to_owned(),
            },
        );
    }
}

impl Net for TestNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        let id = ReqId(self.log.len() as u64 + 1);
        let url = if self.drop_fragment {
            request.url.split('#').next().unwrap_or("").to_owned()
        } else {
            request.url.clone()
        };
        let result = match self.pages.get(&url) {
            _ if self.fail.is_some() => Err(self.fail.clone().unwrap()),
            _ if self.redirects.contains_key(&request.url) => {
                let mut r = Response::new(request.url.clone(), 302, Vec::new());
                r.headers = vec![("Location".into(), self.redirects[&request.url].clone())];
                Ok(r)
            }
            None => {
                let mut r = Response::new(request.url.clone(), 404, Vec::new());
                r.content_type = Some("text/html".into());
                Ok(r)
            }
            Some(p) => {
                let etag = p
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("etag"))
                    .map(|(_, v)| v.as_str());
                let matches = request
                    .headers
                    .iter()
                    .any(|(k, v)| k == "If-None-Match" && Some(v.as_str()) == etag);
                let matches = matches || self.always_304;
                let mut r = Response::new(
                    url.clone(),
                    if matches { 304 } else { 200 },
                    if matches {
                        Vec::new()
                    } else {
                        p.body.clone().into_bytes()
                    },
                );
                r.content_type = Some("text/html".into());
                r.headers = p.headers.clone();
                if request.truncate && r.body.len() > request.max_bytes {
                    r.body.truncate(request.max_bytes);
                    r.truncated = true;
                }
                Ok(r)
            }
        };
        self.log.push(request);
        if !self.hang {
            self.done.push_back((id, result));
        }
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        self.cancelled.push(id);
    }
}

type B = Browser<TestNet, MemStore>;

fn browser(config: Config, net: TestNet, store: MemStore) -> B {
    set_now(T0);
    let mut b = Browser::with_store(config, net, store);
    b.cache.now = now;
    b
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

fn fetches(b: &B) -> usize {
    b.net().log.len()
}

fn has(b: &B, id: &str) -> bool {
    b.element_by_id(id).is_some()
}

fn tap(b: &mut B, id: &str) {
    let doc = b.engine.doc_mut();
    let node = doc.get_node(doc.get_element_by_id(id).expect(id)).unwrap();
    let p = node.absolute_position(0.0, 0.0);
    let s = node.final_layout().size;
    let p = Point::new((p.x + s.width / 2.0) as i32, (p.y + s.height / 2.0) as i32);
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    settle(b);
}

const A: &str = "http://t/a.html";
const PAGE_A: &str = r#"<p id="a1">one</p><a id="go" href="http://t/b.html">b</a>"#;
const PAGE_A2: &str = r#"<p id="a2">two</p>"#;
const PAGE_B: &str = r#"<p id="b">b</p>"#;

#[test]
fn fresh_copy_is_served_without_network() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    assert!(has(&b, "a1"));
    assert_eq!(fetches(&b), 1);

    // The server changes, but the stored copy is still fresh.
    b.net_mut()
        .page(A, &[("Cache-Control", "max-age=60")], PAGE_A2);
    set_now(T0 + 59);
    load(&mut b, A);
    assert!(has(&b, "a1") && !has(&b, "a2"));
    assert_eq!(fetches(&b), 1, "no request for a fresh copy");
}

#[test]
fn expires_header_sets_freshness_and_unset_clock_never_serves_fresh() {
    assert_eq!(
        parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
        Some(784_111_777)
    );
    let hdr = [("Expires", "Fri, 01 Jan 2100 00:00:00 GMT")];
    let mut net = TestNet::default();
    net.page(A, &hdr, PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    load(&mut b, A);
    assert_eq!(fetches(&b), 1);

    // A device whose time is not set cannot judge freshness: it fetches.
    set_now(5);
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);
}

#[test]
fn stale_copy_with_validator_is_revalidated() {
    let hdr = [("Cache-Control", "max-age=60"), ("ETag", "\"e1\"")];
    let mut net = TestNet::default();
    net.page(A, &hdr, PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);

    set_now(T0 + 100);
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);
    let req = &b.net().log[1];
    assert!(
        req.headers
            .iter()
            .any(|(k, v)| k == "If-None-Match" && v == "\"e1\"")
    );
    assert!(has(&b, "a1"), "the 304 shows the stored body");

    // The 304 made it fresh again.
    set_now(T0 + 150);
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);

    // A changed page comes back as a 200 and replaces the copy.
    set_now(T0 + 300);
    b.net_mut().page(
        A,
        &[("Cache-Control", "max-age=60"), ("ETag", "\"e2\"")],
        PAGE_A2,
    );
    load(&mut b, A);
    assert!(has(&b, "a2"));
    load(&mut b, A);
    assert!(has(&b, "a2") && fetches(&b) == 3);
}

#[test]
fn stale_copy_without_validator_is_fetched_again() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=10")], PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    set_now(T0 + 11);
    b.net_mut()
        .page(A, &[("Cache-Control", "max-age=10")], PAGE_A2);
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);
    assert!(
        !b.net().log[1]
            .headers
            .iter()
            .any(|(k, _)| k.starts_with("If-")),
        "not conditional"
    );
    assert!(has(&b, "a2"));
}

#[test]
fn no_store_is_not_stored() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "no-store, max-age=60")], PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    assert_eq!(b.store().puts, 0);
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);
}

#[test]
fn truncated_body_is_not_stored() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    let mut config = Config::default();
    config.limits.document_bytes = 10;
    let mut b = browser(config, net, MemStore::default());
    load(&mut b, A);
    assert!(b.net().log[0].truncate);
    assert!(b.store().map.is_empty());
    assert!(has(&b, CUT_SHORT_ID), "the page is cut, not refused");
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);
}

#[test]
fn a_truncated_reply_drops_the_stored_copy() {
    // The page grew past the limit: the older whole copy must not be served for it again.
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], "<p>small</p>");
    let mut config = Config::default();
    config.limits.document_bytes = 100;
    let mut b = browser(config, net, MemStore::default());
    load(&mut b, A);
    assert!(!b.store().map.is_empty());
    b.net_mut()
        .page(A, &[("Cache-Control", "max-age=60")], &"x".repeat(5000));
    set_now(T0 + 120);
    load(&mut b, A);
    assert!(b.store().map.is_empty());
}

#[test]
fn subresources_are_cached() {
    let mut net = TestNet::default();
    net.page(
        A,
        &[],
        r#"<link rel="stylesheet" href="http://t/s.css"><p id="a1">x</p>"#,
    );
    net.page(
        "http://t/s.css",
        &[("Cache-Control", "max-age=60")],
        "p{color:red}",
    );
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);
    load(&mut b, A);
    let css = b
        .net()
        .log
        .iter()
        .filter(|r| r.url.ends_with("s.css"))
        .count();
    assert_eq!(css, 1, "the stylesheet came from the store");
    assert_eq!(fetches(&b), 3, "only the document, which had no lifetime");
}

#[test]
fn back_uses_the_stored_page() {
    let mut net = TestNet::default();
    // No lifetime at all: stale at once, but back does not care.
    net.page(A, &[], PAGE_A);
    net.page("http://t/b.html", &[], PAGE_B);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    tap(&mut b, "go");
    assert!(has(&b, "b"));
    assert_eq!(fetches(&b), 2);

    b.net_mut().page(A, &[], PAGE_A2);
    assert!(b.back());
    settle(&mut b);
    assert!(has(&b, "a1"), "the page as it was");
    assert_eq!(fetches(&b), 2, "no network on back");
    assert_eq!(b.url(), Some(A));
}

#[test]
fn back_fetches_when_the_page_was_not_stored() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "no-store")], PAGE_A);
    net.page("http://t/b.html", &[], PAGE_B);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    tap(&mut b, "go");
    assert!(b.back());
    settle(&mut b);
    assert!(has(&b, "a1"));
    assert_eq!(fetches(&b), 3);
}

#[test]
fn a_network_error_serves_the_stale_copy() {
    let mut net = TestNet::default();
    net.page(
        A,
        &[("Cache-Control", "max-age=60"), ("ETag", "\"1\"")],
        PAGE_A,
    );
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    assert!(!b.is_stale());

    // Past its lifetime the page is revalidated; the network is down.
    set_now(T0 + 3600);
    b.net_mut().fail = Some(NetError::Failed("no route".into()));
    load(&mut b, A);
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    assert!(has(&b, "a1"), "the stored page");
    assert!(b.is_stale());
    assert_eq!(b.url(), Some(A));

    // Back online: a live page is not stale.
    b.net_mut().fail = None;
    load(&mut b, A);
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    assert!(!b.is_stale());
}

#[test]
fn a_network_error_without_a_copy_or_for_no_store_fails() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "no-store")], PAGE_A);
    net.page(
        "http://t/c.html",
        &[("Cache-Control", "max-age=60")],
        PAGE_A,
    );
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    // A copy stored before the page turned no-store is gone with the no-store response.
    b.net_mut()
        .page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    load(&mut b, A);
    b.net_mut()
        .page(A, &[("Cache-Control", "no-store")], PAGE_A);
    set_now(T0 + 3600);
    load(&mut b, A);
    b.net_mut().fail = Some(NetError::Failed("no route".into()));
    load(&mut b, A);
    assert!(matches!(b.load_status(), LoadStatus::Failed(_)));
    assert!(!b.is_stale());
    // Never fetched.
    load(&mut b, "http://t/never.html");
    assert!(matches!(b.load_status(), LoadStatus::Failed(_)));
    // Too large is not a network error.
    b.net_mut().fail = Some(NetError::TooLarge);
    load(&mut b, "http://t/c.html");
    assert!(matches!(b.load_status(), LoadStatus::Failed(_)));
}

#[test]
fn a_redirect_that_cannot_be_followed_is_no_network_error() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    set_now(T0 + 3600);
    // The server answers, with a loop or a Location the core will not follow: the stored
    // copy would hide a server error, so the load fails.
    for location in [A, "javascript:void(0)", "http://["] {
        b.net_mut().redirects.insert(A.into(), location.into());
        load(&mut b, A);
        assert!(
            matches!(b.load_status(), LoadStatus::Failed(_)),
            "{location}: {:?}",
            b.load_status()
        );
        assert!(!b.is_stale(), "{location}");
    }
}

#[test]
fn a_failing_store_is_a_miss() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    let store = MemStore {
        broken: true,
        ..MemStore::default()
    };
    let mut b = browser(Config::default(), net, store);
    load(&mut b, A);
    load(&mut b, A);
    assert!(has(&b, "a1"));
    assert_eq!(fetches(&b), 2);

    // Damaged entries (a truncated header, a body of the wrong length) are misses too.
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    for v in b.store_mut().map.values_mut() {
        v.truncate(v.len() / 2);
    }
    load(&mut b, A);
    assert!(has(&b, "a1"));
    assert_eq!(fetches(&b), 2);
    assert_eq!(b.store().map.len(), 2, "the refetch stored a good copy");
    load(&mut b, A);
    assert_eq!(fetches(&b), 2);
}

#[test]
fn no_store_type_keeps_the_plain_path() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    let mut b = Browser::new(Config::default(), net);
    for _ in 0..2 {
        b.load(A);
        for _ in 0..100 {
            b.tick();
        }
    }
    assert_eq!(b.net().log.len(), 2);
}

#[test]
fn cancelling_a_local_answer_does_not_reach_the_host_net() {
    use crate::cache::{Cache, CacheNet};
    use crate::fixture::FixtureNet;
    set_now(T0);
    let mut cache = Cache::default();
    cache.now = now;
    let mut inner = FixtureNet::new();
    inner.page(A, 200, &[("Cache-Control", "max-age=60")], b"a");
    let mut store = MemStore::default();
    let mut net = CacheNet {
        cache: &mut cache,
        net: &mut inner,
        store: &mut store,
    };
    let first = net.fetch(Request::get(A, 100));
    assert_eq!(net.poll().unwrap().0, first);
    // Fresh: answered from the store, under an id the host `Net` never issued.
    let fresh = net.fetch(Request::get(A, 100));
    net.cancel(fresh);
    assert!(net.poll().is_none());
    assert_eq!(inner.requests.len(), 1);
    assert!(inner.cancelled.is_empty(), "{:?}", inner.cancelled);
}

#[test]
fn a_body_that_cannot_be_decoded_is_no_network_error() {
    let mut net = TestNet::default();
    net.page(A, &[("Cache-Control", "max-age=60")], PAGE_A);
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, A);
    set_now(T0 + 3600);
    // The server answers, but with a body its Content-Encoding does not describe: the
    // stored copy would hide that, so the load fails.
    b.net_mut().page(
        A,
        &[
            ("Cache-Control", "max-age=60"),
            ("Content-Encoding", "gzip"),
        ],
        "not gzip at all",
    );
    load(&mut b, A);
    assert!(
        matches!(b.load_status(), LoadStatus::Failed(m) if m.contains("decode")),
        "{:?}",
        b.load_status()
    );
    assert!(!b.is_stale());
}

#[test]
fn a_public_page_gets_no_stored_copy_of_a_private_url() {
    const HUB: &str = "http://hub.local/state.json";
    let mut net = TestNet::default();
    net.page(HUB, &[("Cache-Control", "max-age=60")], "{}");
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, HUB);
    assert_eq!(fetches(&b), 1);
    let mut wire = crate::wire::WireNet {
        wire: &mut b.wire,
        net: &mut b.net,
    };
    let mut net = crate::cache::CacheNet {
        cache: &mut b.cache,
        net: &mut wire,
        store: &mut b.store,
    };
    // The stored copy is fresh: a private page gets it without the network...
    let id = net.fetch(Request::get(HUB, 1 << 20).from_page("http://hub.local/"));
    let (got, result) = net.poll().unwrap();
    assert_eq!((got, result.unwrap().body), (id, b"{}".to_vec()));

    // ...a public one is refused, and not with the stale copy either.
    let id = net.fetch(Request::get(HUB, 1 << 20).from_page("http://pub.example/"));
    let (got, result) = net.poll().unwrap();
    assert_eq!(got, id);
    assert!(
        matches!(result, Err(NetError::Unsupported(_))),
        "{result:?}"
    );
    assert_eq!(fetches(&b), 1);
}

#[test]
fn a_copy_that_was_redirected_to_a_private_url_is_not_served_to_a_public_page() {
    const U: &str = "http://shop.example/u";
    const HUB: &str = "http://hub.local/p";
    let mut net = TestNet::default();
    net.redirects.insert(U.into(), HUB.into());
    net.page(HUB, &[("Cache-Control", "max-age=60")], "{}");
    let mut b = browser(Config::default(), net, MemStore::default());
    // The user's navigation follows the redirect; the copy is stored under `U`.
    load(&mut b, U);
    assert_eq!(fetches(&b), 2);
    let mut wire = crate::wire::WireNet {
        wire: &mut b.wire,
        net: &mut b.net,
    };
    let mut net = crate::cache::CacheNet {
        cache: &mut b.cache,
        net: &mut wire,
        store: &mut b.store,
    };
    let id = net.fetch(Request::get(U, 1 << 20).from_page("http://pub.example/"));
    let (got, result) = net.poll().unwrap();
    assert_eq!(got, id);
    assert!(matches!(result, Err(NetError::Redirect(_))), "{result:?}");
    // The network was asked (and its redirect refused), not the store.
    assert_eq!(fetches(&b), 3);
}

// ---- Vary: an entry answers only requests that would have got the same variant ----

const IMG: &str = "http://t/img";

/// A `CacheNet` over `inner` with its own cache state, at `T0`.
fn vary_cache() -> crate::cache::Cache {
    set_now(T0);
    let mut cache = crate::cache::Cache::default();
    cache.now = now;
    cache
}

fn get_with(url: &str, headers: &[(&str, &str)]) -> Request {
    let mut r = Request::get(url, 1 << 20);
    r.headers = headers
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    r
}

/// Fetch `request` through the cache and return the result and whether it reached `inner`.
fn through(
    cache: &mut crate::cache::Cache,
    inner: &mut TestNet,
    store: &mut MemStore,
    request: Request,
) -> (Result<Response, NetError>, Option<Request>) {
    let before = inner.log.len();
    let mut net = crate::cache::CacheNet {
        cache,
        net: inner,
        store,
    };
    let id = net.fetch(request);
    let (got, result) = net.poll().unwrap();
    assert_eq!(got, id);
    (result, inner.log.get(before).cloned())
}

fn served_body(r: &Result<Response, NetError>) -> String {
    String::from_utf8(r.as_ref().unwrap().body.clone()).unwrap()
}

#[test]
fn an_entry_under_one_accept_is_not_used_for_another() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    let vary = [
        ("Cache-Control", "max-age=60"),
        ("Vary", "Accept"),
        ("ETag", "\"v\""),
    ];
    inner.page(IMG, &vary, "jpeg");
    let jpeg = [("Accept", "image/jpeg")];
    let webp = [("Accept", "image/webp,image/jpeg")];

    let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &jpeg));
    assert!(sent.is_some() && served_body(&r) == "jpeg");
    // Same Accept: the fresh copy, no request.
    let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &jpeg));
    assert!(sent.is_none() && served_body(&r) == "jpeg");

    // Another Accept: a full miss, without validators (a 304 would bless the JPEG).
    inner.page(IMG, &vary, "webp");
    let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &webp));
    let sent = sent.expect("a miss reaches the network");
    assert!(
        !sent.headers.iter().any(|(k, _)| k.starts_with("If-")),
        "{:?}",
        sent.headers
    );
    assert_eq!(served_body(&r), "webp");

    // Now the WebP is stored: the JPEG request misses in turn...
    inner.page(IMG, &vary, "jpeg");
    let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &jpeg));
    assert!(sent.is_some() && served_body(&r) == "jpeg");
    // ...and gets no stored copy of the other variant on a failure, or under `allow_stale`.
    inner.page(IMG, &vary, "webp");
    let (r, _) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &webp));
    assert_eq!(served_body(&r), "webp");
    inner.fail = Some(NetError::Failed("offline".into()));
    let (r, _) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &jpeg));
    assert!(matches!(r, Err(NetError::Failed(_))), "{r:?}");
    let mut back = get_with(IMG, &jpeg);
    back.allow_stale = true;
    let (r, sent) = through(&mut cache, &mut inner, &mut store, back);
    assert!(sent.is_some() && r.is_err(), "{r:?}");
    // The variant it was stored for still gets it, stale on a failure too.
    let (r, _) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &webp));
    assert_eq!(served_body(&r), "webp");
}

#[test]
fn a_changed_accept_after_an_update_does_not_serve_the_old_variant() {
    // Stored by a firmware that sent no Accept (absent is a value of its own)...
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    let vary = [
        ("Cache-Control", "max-age=3600"),
        ("Vary", "accept, Sec-CH-Width"),
    ];
    inner.page(IMG, &vary, "old");
    let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    assert!(sent.is_none() && served_body(&r) == "old");
    // ...then a new one sends Accept, or a client hint: a fresh cache state, the same store.
    let mut cache = vary_cache();
    inner.page(IMG, &vary, "new");
    for headers in [
        &[("Accept", "image/avif,image/webp")][..],
        &[("Sec-CH-Width", "640")],
    ] {
        let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, headers));
        assert!(sent.is_some() && served_body(&r) == "new", "{headers:?}");
        let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    }
}

#[test]
fn vary_user_agent_compares_the_agent_on_the_wire() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    inner.page(
        IMG,
        &[
            ("Cache-Control", "max-age=60"),
            ("Vary", "User-Agent, Accept-Encoding"),
        ],
        "v1",
    );
    cache.user_agent = "eb/1".into();
    let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    let (_, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    assert!(
        sent.is_none(),
        "same agent, and Accept-Encoding is not compared (decoded body)"
    );
    // The update changes the agent: a miss.
    cache.user_agent = "eb/2".into();
    let (_, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    assert!(sent.is_some());
}

#[test]
fn an_entry_stored_before_vary_was_recorded_is_a_miss() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    inner.page(IMG, &[("Cache-Control", "max-age=60")], "x");
    let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    // Rewrite the header as version 1 wrote it (four strings, no Vary values).
    let head_key = store
        .map
        .keys()
        .find(|k| k.ends_with(".h"))
        .unwrap()
        .clone();
    let mut v1 = b"EBC\x01".to_vec();
    v1.extend(T0.to_le_bytes());
    v1.extend((T0 + 60).to_le_bytes());
    v1.extend(1u32.to_le_bytes());
    for s in [IMG, IMG, "text/html", "\n"] {
        v1.extend((s.len() as u16).to_le_bytes());
        v1.extend(s.as_bytes());
    }
    store.map.insert(head_key, v1);
    let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    assert!(sent.is_some() && served_body(&r) == "x");
}

#[test]
fn wire_adds_only_headers_the_cache_compares() {
    // Every header the layers below the cache add must be one `cache.rs` accounts for:
    // `User-Agent` (compared through `Cache::user_agent`), `Accept` (`*/*`), `Accept-Encoding`
    // (the body is stored decoded) and `Cookie` (`Vary: Cookie` is not stored).
    let mut inner = TestNet::default();
    let mut wire = crate::wire::Wire::new(crate::cookies::Jar::new(50, 4096));
    let now = T0;
    let c = crate::cookies::parse("a=b", &url::Url::parse("http://t/").unwrap(), now).unwrap();
    wire.jar.set(c, now);
    wire.now = || T0;
    let mut net = crate::wire::WireNet {
        wire: &mut wire,
        net: &mut inner,
    };
    net.fetch(Request::get("http://t/x", 100));
    let added: Vec<String> = inner.log[0]
        .headers
        .iter()
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    assert!(added.contains(&"cookie".to_owned()), "{added:?}");
    let accept = inner.log[0].headers.iter().find(|(k, _)| k == "Accept");
    assert_eq!(accept.map(|(_, v)| v.as_str()), Some("*/*"));
    for name in &added {
        assert!(
            ["user-agent", "accept", "accept-encoding", "cookie"].contains(&name.as_str()),
            "the wire layer adds {name}: teach `cache.rs` (`wire_value`) its value"
        );
    }
}

#[test]
fn a_304_is_not_applied_to_another_variant_stored_meanwhile() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    let jpeg = [("Accept", "image/jpeg")];
    let webp = [("Accept", "image/webp")];
    inner.page(
        IMG,
        &[
            ("Cache-Control", "no-cache"),
            ("Vary", "Accept"),
            ("ETag", "\"j\""),
        ],
        "jpeg",
    );
    let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &jpeg));
    let mut net = crate::cache::CacheNet {
        cache: &mut cache,
        net: &mut inner,
        store: &mut store,
    };
    // The JPEG copy is revalidated (its 304 is on the way)...
    let first = net.fetch(get_with(IMG, &jpeg));
    // ...while a WebP request misses and its 200 lands first, replacing the entry.
    net.net.page(
        IMG,
        &[
            ("Cache-Control", "no-cache"),
            ("Vary", "Accept"),
            ("ETag", "\"w\""),
        ],
        "webp",
    );
    let second = net.fetch(get_with(IMG, &webp));
    net.net.done.swap(0, 1);
    let (id, r) = net.poll().unwrap();
    assert_eq!((id, served_body(&r).as_str()), (second, "webp"));
    // The 304 was for the JPEG: the WebP body must not answer it. Its copy is gone, so the
    // request goes out once more without validators, and the server's JPEG answers it.
    net.net.page(
        IMG,
        &[
            ("Cache-Control", "no-cache"),
            ("Vary", "Accept"),
            ("ETag", "\"j\""),
        ],
        "jpeg",
    );
    let (id, r) = net.poll().unwrap();
    assert_eq!((id, served_body(&r).as_str()), (first, "jpeg"));
    let resent = net.net.log.last().unwrap();
    assert!(!resent.headers.iter().any(|(k, _)| k.starts_with("If-")));
}

#[test]
fn a_failed_request_gets_no_variant_stored_while_it_was_out() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    let vary = [("Cache-Control", "max-age=60"), ("Vary", "Accept")];
    let mut net = crate::cache::CacheNet {
        cache: &mut cache,
        net: &mut inner,
        store: &mut store,
    };
    // A JSON request goes out (nothing stored yet) and will fail...
    net.net.fail = Some(NetError::Failed("offline".into()));
    let json = net.fetch(get_with(IMG, &[("Accept", "application/json")]));
    // ...while a page load of the same URL stores the HTML variant.
    net.net.fail = None;
    net.net.page(IMG, &vary, "<html>");
    let html = net.fetch(get_with(IMG, &[]));
    net.net.done.swap(0, 1);
    let (id, r) = net.poll().unwrap();
    assert_eq!((id, served_body(&r).as_str()), (html, "<html>"));
    // The failure must not be answered with the HTML.
    let (id, r) = net.poll().unwrap();
    assert_eq!(id, json);
    assert!(matches!(r, Err(NetError::Failed(_))), "{r:?}");
}

#[test]
fn every_vary_and_cache_control_line_counts() {
    for headers in [
        &[
            ("Cache-Control", "max-age=60"),
            ("Vary", "Accept"),
            ("Vary", "Cookie"),
        ][..],
        &[
            ("Cache-Control", "max-age=60"),
            ("Vary", "Accept"),
            ("vary", "*"),
        ],
        &[
            ("Cache-Control", "max-age=60"),
            ("Cache-Control", "no-store"),
        ],
    ] {
        let (mut cache, mut store) = (vary_cache(), MemStore::default());
        let mut inner = TestNet::default();
        inner.page(IMG, headers, "x");
        let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
        let (_, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
        assert!(sent.is_some(), "stored despite {headers:?}");
        assert!(store.map.is_empty(), "{headers:?}");
    }
}

#[test]
fn a_redirected_response_is_stored_under_its_final_url_only() {
    const U: &str = "http://t/latest";
    const F: &str = "http://t/v1";
    const G: &str = "http://t/v2";
    let mut net = TestNet::default();
    net.redirects.insert(U.into(), F.into());
    net.page(
        F,
        &[("Cache-Control", "max-age=600")],
        r#"<p id="v1">1</p>"#,
    );
    net.page(
        G,
        &[("Cache-Control", "max-age=600")],
        r#"<p id="v2">2</p>"#,
    );
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, U);
    assert!(has(&b, "v1"));
    assert_eq!(fetches(&b), 2);
    // The final URL is fresh in the store...
    load(&mut b, F);
    assert_eq!(fetches(&b), 2);
    // ...the redirecting one is not: a temporary redirect that moves is followed.
    b.net_mut().redirects.insert(U.into(), G.into());
    load(&mut b, U);
    assert!(has(&b, "v2"), "the old redirect's target was served");
}

#[test]
fn a_304_whose_copy_is_gone_is_sent_again_without_validators() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    inner.page(
        IMG,
        &[("Cache-Control", "no-cache"), ("ETag", "\"e\"")],
        "body",
    );
    let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    let mut net = crate::cache::CacheNet {
        cache: &mut cache,
        net: &mut inner,
        store: &mut store,
    };
    let id = net.fetch(get_with(IMG, &[]));
    // The copy is evicted while the conditional request is out; the server says 304.
    net.store.map.clear();
    let (got, r) = net.poll().unwrap();
    assert_eq!(got, id, "answered under the id the caller holds");
    assert_eq!(served_body(&r), "body");
    let last = net.net.log.last().unwrap();
    assert!(
        !last.headers.iter().any(|(k, _)| k.starts_with("If-")),
        "{:?}",
        last.headers
    );
    assert_eq!(net.net.log.len(), 3);
}

#[test]
fn offline_a_start_page_that_redirects_boots_from_the_final_copy() {
    const U: &str = "http://t/start";
    const F: &str = "http://t/en/start";
    let mut net = TestNet::default();
    net.redirects.insert(U.into(), F.into());
    net.page(
        F,
        &[("Cache-Control", "max-age=60")],
        r#"<p id="en">en</p>"#,
    );
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, U);
    assert!(has(&b, "en"));
    // A boot without network, on the same store.
    let store = std::mem::take(b.store_mut());
    let net = TestNet {
        fail: Some(NetError::Failed("offline".into())),
        ..TestNet::default()
    };
    let mut b = browser(Config::default(), net, store);
    set_now(T0 + 3600);
    load(&mut b, U);
    assert!(has(&b, "en"), "{:?}", b.load_status());
    assert!(b.is_stale());
}

#[test]
fn a_fragment_the_adapter_drops_is_no_redirect() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet {
        drop_fragment: true,
        ..TestNet::default()
    };
    inner.page(A, &[("Cache-Control", "max-age=60")], "a");
    let hash = format!("{A}#part");
    let _ = through(&mut cache, &mut inner, &mut store, get_with(&hash, &[]));
    let (r, sent) = through(&mut cache, &mut inner, &mut store, get_with(&hash, &[]));
    assert!(sent.is_none() && served_body(&r) == "a", "fetched again");
}

#[test]
fn a_second_304_to_the_resend_is_a_failure() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    inner.page(
        IMG,
        &[("Cache-Control", "no-cache"), ("ETag", "\"e\"")],
        "body",
    );
    let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    inner.always_304 = true;
    let mut net = crate::cache::CacheNet {
        cache: &mut cache,
        net: &mut inner,
        store: &mut store,
    };
    let id = net.fetch(get_with(IMG, &[]));
    net.store.map.clear();
    let (got, r) = net.poll().unwrap();
    assert_eq!(got, id);
    assert!(matches!(r, Err(NetError::Failed(_))), "{r:?}");
}

#[test]
fn cancelling_after_a_resend_cancels_the_resend() {
    let (mut cache, mut store) = (vary_cache(), MemStore::default());
    let mut inner = TestNet::default();
    inner.page(
        IMG,
        &[("Cache-Control", "no-cache"), ("ETag", "\"e\"")],
        "body",
    );
    let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
    let mut net = crate::cache::CacheNet {
        cache: &mut cache,
        net: &mut inner,
        store: &mut store,
    };
    let id = net.fetch(get_with(IMG, &[]));
    net.store.map.clear();
    net.net.hang = true;
    assert!(net.poll().is_none(), "the resend is out");
    let resend = ReqId(net.net.log.len() as u64);
    net.cancel(id);
    assert_eq!(net.net.cancelled, [resend]);
    assert!(net.poll().is_none());
}

#[test]
fn a_redirect_that_ends_in_an_error_drops_the_old_copy() {
    const U: &str = "http://t/item";
    let mut net = TestNet::default();
    net.page(
        U,
        &[("Cache-Control", "no-cache")],
        r#"<p id="old">old</p>"#,
    );
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, U);
    assert!(has(&b, "old"));
    // Now it redirects to a page that is gone, then the network goes.
    b.net_mut()
        .redirects
        .insert(U.into(), "http://t/gone".into());
    load(&mut b, U);
    b.net_mut().fail = Some(NetError::Failed("offline".into()));
    load(&mut b, U);
    assert!(!has(&b, "old"), "the old copy was served");
}

#[test]
fn the_first_max_age_counts_and_a_bad_one_is_stale() {
    for (cc, fresh) in [("max-age=60, max-age=0", true), ("max-age=soon", false)] {
        let (mut cache, mut store) = (vary_cache(), MemStore::default());
        let mut inner = TestNet::default();
        inner.page(IMG, &[("Cache-Control", cc)], "x");
        let _ = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
        let (_, sent) = through(&mut cache, &mut inner, &mut store, get_with(IMG, &[]));
        assert_eq!(sent.is_none(), fresh, "{cc}");
    }
}

#[test]
fn offline_a_script_gets_no_copy_through_a_cross_origin_redirect_record() {
    const U: &str = "http://t/avatar";
    const CDN: &str = "http://cdn.example/a.png";
    let mut net = TestNet::default();
    net.redirects.insert(U.into(), CDN.into());
    net.page(CDN, &[("Cache-Control", "max-age=60")], "png");
    let mut b = browser(Config::default(), net, MemStore::default());
    load(&mut b, U);
    b.net_mut().fail = Some(NetError::Failed("offline".into()));
    let mut wire = crate::wire::WireNet {
        wire: &mut b.wire,
        net: &mut b.net,
    };
    let mut net = crate::cache::CacheNet {
        cache: &mut b.cache,
        net: &mut wire,
        store: &mut b.store,
    };
    // A script's fetch is same-origin: online the wire refuses the hop to the CDN, so
    // offline the record does not lead there either.
    let mut script = Request::get(U, 1 << 20).from_page("http://t/");
    script.same_origin = true;
    let id = net.fetch(script);
    let (got, r) = net.poll().unwrap();
    assert_eq!(got, id);
    assert!(matches!(r, Err(NetError::Failed(_))), "{r:?}");
    // A navigation may follow it.
    let id = net.fetch(Request::get(U, 1 << 20));
    let (got, r) = net.poll().unwrap();
    assert_eq!((got, served_body(&r).as_str()), (id, "png"));
}
