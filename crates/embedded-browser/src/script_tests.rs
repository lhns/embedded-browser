//! The script hook with a mock host (docs/js/j2-design.md, section 9): policy, collection and
//! order, the cut and its reservation, the facade, requests, synthesised events.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use embedded_graphics_core::prelude::Point;

use crate::cost;
use crate::*;

// ---- a net that serves a map of URLs, holding some until released ----

#[derive(Default)]
struct SiteNet {
    pages: HashMap<String, Response>,
    hold: HashSet<String>,
    held: Vec<(ReqId, Response)>,
    done: VecDeque<(ReqId, Result<Response, NetError>)>,
    log: Vec<Request>,
    next: u64,
}

impl SiteNet {
    fn page(mut self, url: &str, body: &str) -> Self {
        self.pages.insert(
            url.into(),
            Response::new(url, 200, body.as_bytes().to_vec()),
        );
        self
    }

    fn redirect(mut self, url: &str, to: &str) -> Self {
        let mut r = Response::new(url, 302, Vec::new());
        r.headers.push(("Location".into(), to.into()));
        self.pages.insert(url.into(), r);
        self
    }

    fn release(&mut self) {
        for (id, r) in self.held.drain(..) {
            self.done.push_back((id, Ok(r)));
        }
        self.hold.clear();
    }

    fn urls(&self) -> Vec<String> {
        self.log.iter().map(|r| r.url.clone()).collect()
    }
}

impl Net for SiteNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        let r = self.pages.get(&request.url).cloned();
        let held = self.hold.contains(&request.url);
        self.log.push(request.clone());
        match r {
            Some(r) if held => self.held.push((id, r)),
            Some(r) => self.done.push_back((id, Ok(r))),
            None => self.done.push_back((
                id,
                Ok(Response::new(request.url, 404, b"not found".to_vec())),
            )),
        }
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }

    fn cancel(&mut self, id: ReqId) {
        self.done.retain(|(i, _)| *i != id);
        self.held.retain(|(i, _)| *i != id);
    }
}

// ---- a host that records its calls and runs test code ----

#[derive(Default)]
struct Calls {
    started: Vec<Vec<PageScript>>,
    events: Vec<(EventKind, NodeHandle)>,
    /// The `submitter` of each event in `events`.
    submitters: Vec<Option<NodeHandle>>,
    /// The path (root first) of each event in `events`.
    paths: Vec<Vec<NodeHandle>>,
    responses: Vec<(ReqId, Result<Response, NetError>)>,
    tasks: usize,
    budgets: Vec<u32>,
    gcs: usize,
    unloads: usize,
    any: usize,
}

type StartFn = Box<dyn FnMut(&mut HostCx, &[PageScript])>;
type EventFn = Box<dyn FnMut(&mut HostCx, &DomEvent) -> bool>;
type TaskFn = Box<dyn FnMut(&mut HostCx)>;

#[derive(Default)]
struct Mock {
    calls: Rc<RefCell<Calls>>,
    on_start: Option<StartFn>,
    on_event: Option<EventFn>,
    on_tasks: Option<TaskFn>,
    wake: Option<u64>,
    /// The engine heap's meter, as a host keeps it.
    meter: JsMeter,
    /// `gc` frees every live byte.
    gc_frees: bool,
    /// Says it runs modules (`ScriptHost::modules`).
    modules: bool,
}

impl ScriptHost for Mock {
    fn start(&mut self, cx: &mut HostCx, scripts: &[PageScript]) {
        let mut c = self.calls.borrow_mut();
        c.any += 1;
        c.started.push(scripts.to_vec());
        drop(c);
        if let Some(f) = self.on_start.as_mut() {
            f(cx, scripts);
        }
    }

    fn dispatch(&mut self, cx: &mut HostCx, ev: &DomEvent, path: &[NodeHandle]) -> Outcome {
        let mut c = self.calls.borrow_mut();
        c.any += 1;
        c.events.push((ev.kind, ev.target));
        c.submitters.push(ev.submitter);
        c.paths.push(path.to_vec());
        drop(c);
        let prevent = self.on_event.as_mut().is_some_and(|f| f(cx, ev));
        Outcome {
            default_prevented: prevent,
        }
    }

    fn on_response(&mut self, _cx: &mut HostCx, id: ReqId, r: Result<Response, NetError>) {
        let mut c = self.calls.borrow_mut();
        c.any += 1;
        c.responses.push((id, r));
    }

    fn run_tasks(&mut self, cx: &mut HostCx, budget_ms: u32) {
        let mut c = self.calls.borrow_mut();
        c.any += 1;
        c.tasks += 1;
        c.budgets.push(budget_ms);
        drop(c);
        if let Some(f) = self.on_tasks.as_mut() {
            f(cx);
        }
    }

    fn next_wake(&self) -> Option<u64> {
        self.wake
    }

    fn unload(&mut self) {
        self.calls.borrow_mut().unloads += 1;
    }

    fn meter(&self) -> Option<JsMeter> {
        Some(self.meter.clone())
    }

    fn gc(&mut self) {
        self.calls.borrow_mut().gcs += 1;
        if self.gc_frees {
            self.meter.set_used(0);
        }
    }

    fn modules(&self) -> bool {
        self.modules
    }
}

type B = Browser<SiteNet, NoStore, Mock>;

fn browser(config: Config, net: SiteNet, host: Mock) -> B {
    Browser::new(config, net).with_scripts(host)
}

fn settle<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn open(config: Config, net: SiteNet, host: Mock, url: &str) -> B {
    let mut b = browser(config, net, host);
    b.load(url);
    settle(&mut b);
    b
}

fn calls(b: &B) -> std::cell::Ref<'_, Calls> {
    b.host().calls.borrow()
}

fn sources(b: &B) -> Vec<String> {
    calls(b)
        .started
        .first()
        .map(|s| s.iter().map(|s| s.source.clone()).collect())
        .unwrap_or_default()
}

fn shown<N: Net, S: BlobStore, H: ScriptHost>(b: &Browser<N, S, H>) -> Option<usize> {
    let note = b.element_by_id(CUT_SHORT_ID)?;
    b.attr(note, "data-shown").and_then(|s| s.parse().ok())
}

/// A page of `rows` paragraphs, with `script` at the start (`head`) or the end.
fn long_page(rows: usize, script: &str, at_end: bool) -> String {
    let mut html = String::from("<!doctype html><body>");
    if !at_end {
        html += script;
    }
    for i in 0..rows {
        html += &format!("<p>paragraph {i} with a few words of text in it</p>");
    }
    if at_end {
        html += script;
    }
    html
}

/// A small page heap and JS reservation, so that pages of a few hundred KB are cut.
fn small() -> Config {
    let mut c = Config::default();
    c.limits.page_heap = 2 << 20;
    c.limits.js_heap = 256 << 10;
    c
}

const URL: &str = "http://t/index.html";

// ---- policy ----

#[test]
fn the_policy_allows_all_by_default_and_origins_restrict_it() {
    assert_eq!(Config::default().scripts, ScriptPolicy::All);
    assert!(ScriptPolicy::All.allows("file:///sd/a.html"));
    assert!(!ScriptPolicy::Off.allows("http://a/"));
    let list = ScriptPolicy::Origins(vec!["http://panel.local:8123".into(), "file:".into()]);
    assert!(list.allows("http://panel.local:8123/x?y"));
    assert!(!list.allows("http://panel.local/"));
    assert!(!list.allows("https://panel.local:8123/"));
    assert!(list.allows("file:///sd/index.html"));
    let only = ScriptPolicy::Origins(vec!["http://192.168.1.50".into()]);
    assert!(only.allows("http://192.168.1.50:80/"));
    assert!(!only.allows("file:///sd/index.html"));
}

#[test]
fn an_excluded_page_makes_no_host_calls() {
    let page = "<script>x</script><button onclick=\"y\">b</button>";
    for policy in [
        ScriptPolicy::Off,
        ScriptPolicy::Origins(vec!["http://other".into()]),
    ] {
        let config = Config {
            scripts: policy,
            ..Config::default()
        };
        let mut b = open(
            config,
            SiteNet::default().page(URL, page),
            Mock::default(),
            URL,
        );
        b.touch(TouchEvent::Down(Point::new(20, 20)));
        b.touch(TouchEvent::Up(Point::new(20, 20)));
        b.tick();
        assert_eq!(calls(&b).any, 0);
    }
    let config = Config {
        scripts: ScriptPolicy::Origins(vec!["http://t".into()]),
        ..Config::default()
    };
    let b = open(
        config,
        SiteNet::default().page(URL, page),
        Mock::default(),
        URL,
    );
    assert_eq!(sources(&b), ["x"]);
}

#[test]
fn file_pages_run_scripts_by_default() {
    let dir = std::env::temp_dir().join(format!("eb-script-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<script>local()</script>").unwrap();
    let url = url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string();
    let mut b = Browser::new(Config::default(), FileNet::default()).with_scripts(Mock::default());
    b.load(&url);
    settle(&mut b);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(b.host().calls.borrow().started[0][0].source, "local()");
}

// ---- collection and order ----

#[test]
fn scripts_run_once_in_tree_order_with_defer_async_and_module_handling() {
    let page = r#"<head><script>one</script>
        <script src="/two.js" defer></script>
        <script type="module">skipped</script>
        <script type="application/json">{"data": 1}</script>
        </head><body>
        <script src="three.js" async></script>
        <script nomodule>four</script>
        <script type="text/javascript; charset=utf-8">five</script>
        <noscript><script>never</script></noscript>
        <script src="/missing.js"></script>
        </body>"#;
    let net = SiteNet::default()
        .page(URL, page)
        .page("http://t/two.js", "two")
        .page("http://t/three.js", "three");
    let b = open(Config::default(), net, Mock::default(), URL);
    assert_eq!(sources(&b), ["one", "two", "three", "four", "five"]);
    assert_eq!(calls(&b).started.len(), 1);
    let s = &calls(&b).started[0];
    assert_eq!(s[1].src.as_deref(), Some("http://t/two.js"));
    assert_eq!(s[0].src, None);
}

#[test]
fn a_page_without_scripts_gets_no_host_calls_and_no_reservation() {
    let page = long_page(4000, "", false);
    let mut plain = Browser::new(small(), SiteNet::default().page(URL, &page));
    plain.load(URL);
    settle(&mut plain);
    let b = open(
        small(),
        SiteNet::default().page(URL, &page),
        Mock::default(),
        URL,
    );
    assert_eq!(calls(&b).any, 0);
    assert!(shown(&b).is_some());
    assert_eq!(shown(&b), shown(&plain));
}

#[test]
fn without_a_host_a_script_page_is_cut_as_today() {
    let page = long_page(4000, "<script>x</script>", false);
    let mut none = Browser::new(small(), SiteNet::default().page(URL, &page));
    none.load(URL);
    settle(&mut none);
    let mut off = small();
    off.scripts = ScriptPolicy::Off;
    let off = open(
        off,
        SiteNet::default().page(URL, &page),
        Mock::default(),
        URL,
    );
    assert!(shown(&none).is_some());
    assert_eq!(shown(&none), shown(&off));
}

// ---- the cut ----

#[test]
fn the_reservation_shrinks_the_cut_deterministically() {
    let page = long_page(4000, "<script>x</script>", false);
    let without = {
        let mut b = Browser::new(small(), SiteNet::default().page(URL, &page));
        b.load(URL);
        settle(&mut b);
        shown(&b).unwrap()
    };
    let with: Vec<usize> = (0..2)
        .map(|_| {
            let b = open(
                small(),
                SiteNet::default().page(URL, &page),
                Mock::default(),
                URL,
            );
            assert_eq!(sources(&b), ["x"]);
            // Held back for the cut, given to the scripts once they started.
            assert_eq!(b.engine.js_reserve(), 0);
            shown(&b).unwrap()
        })
        .collect();
    assert_eq!(with[0], with[1]);
    assert!(with[0] < without, "{} >= {without}", with[0]);
    // About the reservation's worth of text less (41 B per text byte).
    let less = without - with[0];
    // Less than the reservation's worth: the parse reads ahead by the budget, so the page
    // with the reservation parsed fewer nodes, and each parsed node the cut drops stays in the
    // slab (`cost::SLOT`). That gap of slots eats a share of the reservation that grows with
    // the node's size: 3213 B less at 200 B a slot (stock Blitz), 2656 B at 208 (the
    // `shadow-dom` feature adds a word to `Node`). The window holds for both.
    assert!((2 << 10..12 << 10).contains(&less), "{less} B less");
}

#[test]
fn a_script_lost_to_the_cut_stops_every_script() {
    let page = long_page(4000, "<script>last</script>", true)
        .replace("<body>", "<body><script>first</script>");
    let without = {
        let mut b = Browser::new(small(), SiteNet::default().page(URL, &page));
        b.load(URL);
        settle(&mut b);
        shown(&b).unwrap()
    };
    let b = open(
        small(),
        SiteNet::default().page(URL, &page),
        Mock::default(),
        URL,
    );
    assert_eq!(calls(&b).any, 0, "no script runs");
    assert_eq!(b.engine.js_reserve(), 0);
    // Cut as if it had no scripts.
    assert_eq!(shown(&b), Some(without));
}

#[test]
fn a_script_after_a_parse_stop_stops_every_script() {
    let mut config = small();
    config.limits.dom_nodes = 500;
    let page = long_page(2000, "<SCRIPT>late</SCRIPT>", true)
        .replace("<body>", "<body><script>first</script>");
    let b = open(
        config.clone(),
        SiteNet::default().page(URL, &page),
        Mock::default(),
        URL,
    );
    assert!(shown(&b).is_some());
    assert_eq!(calls(&b).any, 0);
    // Without the late script the same page runs its first one.
    let page = long_page(2000, "", true).replace("<body>", "<body><script>first</script>");
    let b = open(
        config,
        SiteNet::default().page(URL, &page),
        Mock::default(),
        URL,
    );
    assert_eq!(sources(&b), ["first"]);
}

#[test]
fn script_fetches_do_not_hold_the_first_cut() {
    // A page that loses content to the cut waits for its subresources (up to CUT_WAIT_MS),
    // but its scripts are fetched after the cut and do not count.
    let page = long_page(4000, "<script src=\"/slow.js\"></script>", false);
    let mut net = SiteNet::default()
        .page(URL, &page)
        .page("http://t/slow.js", "slow");
    net.hold.insert("http://t/slow.js".into());
    let mut b = browser(small(), net, Mock::default());
    b.engine.set_clock(0.0);
    b.load(URL);
    for _ in 0..5 {
        b.tick();
    }
    // Cut and laid out at once, with the script still out.
    assert!(shown(&b).is_some());
    assert!(b.render_raw(&mut vec![0; 1024 * 600], 1024).area() > 0);
    assert!(calls(&b).started.is_empty());
    assert!(!b.is_idle(), "a script in flight keeps the page loading");
    b.net_mut().release();
    settle(&mut b);
    assert_eq!(sources(&b), ["slow"]);
}

#[test]
fn dom_content_loaded_comes_with_start_and_load_once_subresources_are_in() {
    let page = r#"<script>s</script><img src="/a.png">"#;
    let png = {
        use image::ImageEncoder;
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&[0, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    };
    let mut net = SiteNet::default().page(URL, page);
    net.pages.insert(
        "http://t/a.png".into(),
        Response::new("http://t/a.png", 200, png),
    );
    net.hold.insert("http://t/a.png".into());
    let mut b = browser(Config::default(), net, Mock::default());
    b.load(URL);
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(calls(&b).started.len(), 1);
    assert!(!calls(&b).events.iter().any(|e| e.0 == EventKind::Load));
    assert!(!b.is_idle());
    b.net_mut().release();
    settle(&mut b);
    let loads: Vec<_> = calls(&b)
        .events
        .iter()
        .filter(|e| e.0 == EventKind::Load)
        .map(|e| e.1)
        .collect();
    assert_eq!(loads.len(), 1);
    assert!(calls(&b).tasks > 0);
}

#[test]
fn navigation_unloads_the_host_and_runs_the_next_page() {
    let net = SiteNet::default()
        .page(URL, "<script>a</script>")
        .page("http://t/b.html", "<script>b</script>");
    let mut b = open(Config::default(), net, Mock::default(), URL);
    b.load("http://t/b.html");
    settle(&mut b);
    assert_eq!(calls(&b).unloads, 1);
    assert_eq!(calls(&b).started.len(), 2);
    assert_eq!(calls(&b).started[1][0].source, "b");
}

#[test]
fn the_host_navigates_after_its_call_and_goes_back() {
    let net = SiteNet::default()
        .page(URL, "<script>a</script>")
        .page("http://t/b.html", "<script>b</script>");
    // Relative, and another origin is allowed: a navigation is not a request. Other schemes
    // are ignored.
    let mut visits = 0;
    let host = Mock {
        on_start: Some(Box::new(move |cx, scripts| {
            visits += 1;
            if scripts[0].source == "a" && visits == 1 {
                cx.net.navigate("javascript:alert(1)");
                cx.net.navigate("b.html");
            } else if scripts[0].source == "b" {
                cx.net.back();
            }
        })),
        ..Mock::default()
    };
    let mut b = open(Config::default(), net, host, URL);
    // `b.html` ran its start, which went back to `a`: three starts in all.
    for _ in 0..50 {
        b.tick();
    }
    let starts: Vec<_> = calls(&b)
        .started
        .iter()
        .map(|s| s[0].source.clone())
        .collect();
    assert_eq!(starts, ["a", "b", "a"]);
    assert_eq!(b.url(), Some(URL));
}

#[test]
fn a_file_pages_scripts_read_no_files() {
    // A downloaded page must not read the user's files and send them out: a `file:` document
    // is an opaque origin, so fetch, XHR and streams reach nothing.
    const LOCAL: &str = "file:///t/local.html";
    let got = Rc::new(RefCell::new(Vec::new()));
    let g = got.clone();
    let host = Mock {
        on_start: Some(Box::new(move |cx, _| {
            let mut g = g.borrow_mut();
            g.push(
                cx.net
                    .fetch(Request::get("file:///t/secret.txt", 0))
                    .is_err(),
            );
            g.push(cx.net.fetch(Request::get("secret.txt", 0)).is_err());
            g.push(cx.net.fetch(Request::get("http://t/x", 0)).is_err());
        })),
        ..Mock::default()
    };
    let net = SiteNet::default()
        .page(LOCAL, "<script>s</script>")
        .page("file:///t/secret.txt", "secret");
    let _b = open(Config::default(), net, host, LOCAL);
    assert_eq!(*got.borrow(), [true, true, true]);
    assert!(!same_origin(LOCAL, "file:///t/secret.txt"));
}

#[test]
fn a_web_pages_script_cannot_navigate_into_local_files() {
    // `FILE:` as a user may type it is a file: URL too.
    for (script, what, local) in [
        ("go", "location = file:", "file:///t/local.html"),
        ("back", "history.back() to file:", "file:///t/local.html"),
        ("go", "location = FILE:", "FILE:///t/local.html"),
        ("back", "history.back() to FILE:", "FILE:///t/local.html"),
    ] {
        let local: &'static str = local;
        let net = SiteNet::default()
            .page(local, "<p>local</p>")
            .page("http://t/web.html", &format!("<script>{script}</script>"));
        let host = Mock {
            on_start: Some(Box::new(move |cx, scripts| {
                match scripts[0].source.as_str() {
                    "go" => cx.net.navigate(local),
                    "back" => cx.net.back(),
                    _ => {}
                }
            })),
            ..Mock::default()
        };
        // The user opened the local page, then went to the web: history holds the local page.
        let mut b = open(Config::default(), net, host, local);
        b.navigate("http://t/web.html");
        for _ in 0..50 {
            b.tick();
        }
        assert_eq!(b.url(), Some("http://t/web.html"), "{what} refused");
        assert!(b.can_go_back(), "{what}: the user's own back still works");
    }
}

// ---- the facade ----

/// Open `page` and run `f` in the host's `start`.
fn with_dom(page: &str, f: impl FnMut(&mut HostCx, &[PageScript]) + 'static) -> B {
    with_dom_config(Config::default(), page, f)
}

fn with_dom_config(
    config: Config,
    page: &str,
    f: impl FnMut(&mut HostCx, &[PageScript]) + 'static,
) -> B {
    let host = Mock {
        on_start: Some(Box::new(f)),
        ..Mock::default()
    };
    open(config, SiteNet::default().page(URL, page), host, URL)
}

#[test]
fn the_facade_reads_and_changes_the_tree() {
    let out = Rc::new(RefCell::new(Vec::<String>::new()));
    let o = out.clone();
    let b = with_dom(
        r#"<body><ul id="l"><li class="a">one</li><li>two</li></ul><script>s</script></body>"#,
        move |cx, scripts| {
            let d = &mut *cx.dom;
            let mut o = o.borrow_mut();
            let list = d.element_by_id("l").unwrap();
            assert_eq!(d.tag(list).as_deref(), Some("ul"));
            assert_eq!(d.kind(d.document()), Some(NodeKind::Document));
            assert_eq!(d.parent(scripts[0].node), d.body());
            let items = d.query_selector_all(d.document(), "li").unwrap();
            assert_eq!(items.len(), 2);
            assert_eq!(d.query_selector(list, "li.a").unwrap(), Some(items[0]));
            assert!(d.matches(items[0], ".a").unwrap());
            assert_eq!(d.closest(items[1], "ul").unwrap(), Some(list));
            assert!(matches!(
                d.query_selector(list, "li["),
                Err(DomError::Syntax(_))
            ));
            assert_eq!(d.next_sibling(items[0]), Some(items[1]));
            assert_eq!(d.text(list), "onetwo");
            // Create, insert, move.
            let li = d.create_element("LI").unwrap();
            assert!(!d.is_connected(li));
            let t = d.create_text("three").unwrap();
            d.insert_before(li, t, None).unwrap();
            d.insert_before(list, li, Some(items[0])).unwrap();
            assert!(d.is_connected(li));
            assert_eq!(d.first_child(list), Some(li));
            assert_eq!(d.insert_before(li, list, None), Err(DomError::Hierarchy));
            // Fragments insert their children.
            let f = d.parse_fragment("<li>x</li><li>y</li>").unwrap();
            assert_eq!(d.kind(f), Some(NodeKind::Fragment));
            d.insert_before(list, f, None).unwrap();
            assert_eq!(d.children(list).len(), 5);
            assert!(d.children(f).is_empty());
            // Attributes and classes.
            d.set_attr(li, "class", "new b").unwrap();
            assert!(d.matches(li, ".b").unwrap());
            d.remove_attr(li, "class");
            assert_eq!(d.attr(li, "class"), None);
            // innerHTML in the element's context, outerHTML.
            d.set_inner_html(items[1], "<b>bold</b> text").unwrap();
            assert_eq!(d.inner_html(items[1]), "<b>bold</b> text");
            assert_eq!(d.outer_html(items[1]), "<li><b>bold</b> text</li>");
            // Inline style: the attribute follows the block.
            d.set_style_property(li, "color", "red", false);
            assert_eq!(d.style_property(li, "color").as_deref(), Some("red"));
            assert!(d.style_text(li).contains("color: red"));
            o.push(d.inner_html(list));
        },
    );
    assert_eq!(b.host().calls.borrow().started.len(), 1);
    let html = out.borrow()[0].clone();
    assert!(
        html.starts_with("<li style=\"color: red;\">three</li><li class=\"a\">one</li>"),
        "{html}"
    );
    // The change is on the page.
    let l = b.element_by_id("l").unwrap();
    assert_eq!(b.tag(l).as_deref(), Some("ul"));
}

#[test]
fn the_facade_reads_and_writes_style_sheets_and_charges_the_rules() {
    let out = Rc::new(RefCell::new(Vec::<String>::new()));
    let o = out.clone();
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let b = with_dom_config(
        config,
        r#"<head><style id=a>p { color: red }</style><style id=b>i { color: blue }</style></head>
           <body><p id=p>x</p><script>s</script></body>"#,
        move |cx, _| {
            let d = &mut *cx.dom;
            let mut o = o.borrow_mut();
            let (a, b) = (d.element_by_id("a").unwrap(), d.element_by_id("b").unwrap());
            // In tree order; a detached style has no sheet.
            o.push(format!("{}", d.cssom_sheets() == [a, b]));
            let late = d.create_element("style").unwrap();
            let t = d.create_text("u { color: red }").unwrap();
            d.insert_before(late, t, None).unwrap();
            o.push(format!("{}", d.cssom_has_sheet(late)));
            let head = d.query_selector(d.document(), "head").unwrap().unwrap();
            d.insert_before(head, late, Some(a)).unwrap();
            o.push(format!("{}", d.cssom_sheets() == [late, a, b]));
            // Rules read as the CSSOM shows them.
            let r = d.cssom_rule(a, &[0]).unwrap();
            o.push(format!(
                "{} {} {:?}",
                r.interface, r.rule_type, r.attributes
            ));
            o.push(format!("{:?}", d.cssom_style_get(a, &[0], "color")));
            // Writes: an index past the end, a bad rule, and the rule count.
            o.push(format!(
                "{:?}",
                d.cssom_insert_rule(a, &[], "p { color: blue }", 9)
            ));
            o.push(format!(
                "{:?}",
                d.cssom_insert_rule(a, &[], "nonsense", 0).is_err()
            ));
            o.push(format!(
                "{:?}",
                d.cssom_insert_rule(a, &[], "p { color: blue }", 1)
            ));
            o.push(format!("{:?}", d.cssom_rule_count(a, &[])));
            o.push(format!("{:?}", d.cssom_delete_rule(a, &[], 5)));
            o.push(format!("{:?}", d.cssom_delete_rule(a, &[], 1)));
            // Charged until the page heap refuses; the cap or the budget ends a loop.
            let mut n = 0;
            let end = loop {
                match d.cssom_insert_rule(b, &[], "u { color: red }", 0) {
                    Ok(_) => n += 1,
                    Err(e) => break e,
                }
                if n > 100_000 {
                    break DomError::NotFound;
                }
            };
            o.push(format!("{end:?} {}", n > 100 && n < 20_000));
            // A rule too long for a script string is refused before the sheet sees it.
            let long = format!("p {{ content: '{}' }}", "x".repeat(40 << 20));
            o.push(format!("{:?}", d.cssom_insert_rule(a, &[], &long, 0)));
        },
    );
    let out = out.borrow();
    assert_eq!(
        out[..9],
        [
            "true",
            "false",
            "true",
            "CSSStyleRule 1 [(\"selectorText\", \"p\")]",
            "Some((\"red\", false))",
            "Err(Cssom(\"IndexSizeError\"))",
            "true",
            "Ok(1)",
            "Some(2)",
        ],
        "{out:?}"
    );
    assert_eq!(out[9], "Err(Cssom(\"IndexSizeError\"))", "{out:?}");
    assert_eq!(out[10], "Ok(())", "{out:?}");
    assert_eq!(out[11], "HeapExhausted true", "{out:?}");
    assert_eq!(out[12], "Err(HeapExhausted)", "{out:?}");
    drop(b);
}

/// A page on a public host (`t` is a single-label, private name).
const PUBLIC: &str = "http://site.example/index.html";

/// `@import` and `@font-face` rules inserted through the CSSOM load as those of a `<link>`
/// do: through the page's subresource count, size limits and initiator (the Blitz fork's loader
/// queues them into the engine's queue), and what an imported sheet holds is charged.
#[test]
fn rules_inserted_through_the_cssom_load_under_the_page_limits() {
    const PAGE: &str = "<style id=s>p { color: red }</style><script>s</script>";
    // The ledger and the requests after inserting `n` imports, the first of `first`.
    let run = |first_rules: usize, n: usize, limit: usize| {
        let mut config = Config::default();
        config.limits.subresources = limit;
        let big = "i { color: red }\n".repeat(first_rules);
        let host = Mock {
            on_start: Some(Box::new(move |cx, _| {
                let d = &mut *cx.dom;
                let s = d.element_by_id("s").unwrap();
                d.cssom_insert_rule(s, &[], "@import url(http://site.example/a.css)", 0)
                    .unwrap();
                for i in 0..n {
                    d.cssom_insert_rule(
                        s,
                        &[],
                        &format!("@import url(http://site.example/i{i}.css)"),
                        1,
                    )
                    .unwrap();
                }
            })),
            ..Mock::default()
        };
        let net = SiteNet::default()
            .page(PUBLIC, PAGE)
            .page("http://site.example/a.css", &big);
        let b = open(config, net, host, PUBLIC);
        let urls = b.net().urls();
        (b.engine.ledger(), urls, b)
    };
    let (small, ..) = run(1, 0, 128);
    let (large, urls, b) = run(400, 0, 128);
    assert!(
        urls.contains(&"http://site.example/a.css".to_string()),
        "{urls:?}"
    );
    assert!(
        large >= small + 300 * cost::RULE_COST,
        "an imported sheet's rules are charged: {small} -> {large}"
    );
    // Past the page's subresource limit the imports are refused, not fetched.
    let (_, urls, b2) = run(1, 30, 5);
    let imports = urls
        .iter()
        .filter(|u| u.starts_with("http://site.example/"))
        .count()
        - 1;
    assert_eq!(imports, 5, "{urls:?}");
    assert!(
        b2.net()
            .log
            .iter()
            .skip(1)
            .all(|r| r.initiator.as_deref() == Some(PUBLIC))
    );
    drop(b);
}

#[test]
fn imports_and_fonts_inserted_through_the_cssom_do_not_reach_the_private_network() {
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            let d = &mut *cx.dom;
            let s = d.element_by_id("s").unwrap();
            d.cssom_insert_rule(s, &[], "@import url(http://192.168.0.7/p.css)", 0)
                .unwrap();
            d.cssom_insert_rule(s, &[], "@import url(http://site.example/ok.css)", 0)
                .unwrap();
            d.cssom_insert_rule(
                s,
                &[],
                "@font-face { font-family: f; src: url(http://192.168.0.7/f.woff) }",
                2,
            )
            .unwrap();
        })),
        ..Mock::default()
    };
    let net = SiteNet::default()
        .page(
            PUBLIC,
            "<style id=s>p { color: red }</style><script>s</script>",
        )
        .page("http://site.example/ok.css", "b { color: red }")
        .page("http://192.168.0.7/p.css", "b { color: red }")
        .page("http://192.168.0.7/f.woff", "x");
    let b = open(Config::default(), net, host, PUBLIC);
    let urls = b.net().urls();
    assert!(
        urls.contains(&"http://site.example/ok.css".to_string()),
        "{urls:?}"
    );
    assert!(!urls.iter().any(|u| u.contains("192.168")), "{urls:?}");
}

#[test]
fn inner_html_parses_in_the_context_of_a_table() {
    let rows = Rc::new(RefCell::new(0));
    let r = rows.clone();
    with_dom(
        r#"<table><tbody id="t"><tr><td>a</td></tr></tbody></table><script>s</script>"#,
        move |cx, _| {
            let t = cx.dom.element_by_id("t").unwrap();
            cx.dom
                .set_inner_html(t, "<tr><td>1</td></tr><tr><td>2</td></tr>")
                .unwrap();
            *r.borrow_mut() = cx.dom.query_selector_all(t, "tr").unwrap().len();
        },
    );
    assert_eq!(*rows.borrow(), 2);
}

#[test]
fn removal_detaches_and_release_frees() {
    let seen = Rc::new(RefCell::new(None));
    let s = seen.clone();
    with_dom(
        r#"<div id="d"><p id="p">x</p></div><script>s</script>"#,
        move |cx, _| {
            let d = &mut *cx.dom;
            let p = d.element_by_id("p").unwrap();
            let text = d.first_child(p).unwrap();
            d.detach(p);
            // Detached, not dropped: the node and its subtree stay valid.
            assert!(d.exists(p) && !d.is_connected(p));
            assert_eq!(d.parent(p), None);
            assert_eq!(d.text(p), "x");
            assert_eq!(d.element_by_id("p"), None);
            // `innerHTML` replacement detaches the old children too.
            let div = d.element_by_id("d").unwrap();
            let q = d.create_element("q").unwrap();
            d.insert_before(div, q, None).unwrap();
            d.set_inner_html(div, "<i>new</i>").unwrap();
            assert!(d.exists(q) && !d.is_connected(q));
            // A node with a parent or in the document is not released.
            assert!(!d.release(text));
            assert!(!d.release(div));
            assert!(d.release(p));
            assert!(!d.exists(p) && !d.exists(text));
            assert!(!d.release(p));
            // A dead handle reads as empty and ignores writes.
            assert_eq!(d.text(p), "");
            assert_eq!(d.tag(p), None);
            d.set_attr(p, "a", "b").unwrap();
            *s.borrow_mut() = Some(d.exists(q));
        },
    );
    assert_eq!(*seen.borrow(), Some(true));
}

#[test]
fn detached_nodes_are_charged_until_the_page_heap_is_exhausted() {
    let made = Rc::new(RefCell::new((0usize, None)));
    let m = made.clone();
    let b = with_dom_config(small(), "<p>x</p><script>s</script>", move |cx, _| {
        let mut held = Vec::new();
        loop {
            match cx.dom.create_element("div") {
                Ok(n) => held.push(n),
                Err(e) => {
                    *m.borrow_mut() = (held.len(), Some(e));
                    break;
                }
            }
            assert!(held.len() < 100_000, "no limit");
        }
        // Freeing makes room again.
        for n in held.drain(..100) {
            assert!(cx.dom.release(n));
        }
        cx.dom.create_element("div").unwrap();
    });
    let (count, err) = made.borrow().clone();
    assert_eq!(err, Some(DomError::HeapExhausted));
    // The slab's buffer doubles at 2 048 slots; the new one (4 096 slots) fits beside the rest,
    // and the heap runs out before it fills.
    assert!((3800..4096).contains(&count), "{count} nodes");
    // The charge is in the ledger once the page is checked again.
    assert!(b.engine.ledger() > count * 300, "{}", b.engine.ledger());
}

/// A flood refused just after it grew the slab's buffer: the new buffer's spare slots were
/// charged when it grew, not at the next cut check, so that check finds the page fits.
#[test]
fn a_flood_that_grew_the_slab_is_not_cut() {
    for kb in (2048..8192).step_by(128) {
        let mut config = small();
        config.limits.page_heap = kb << 10;
        config.limits.dom_nodes = 1 << 16;
        let b = with_dom_config(config, "<p>x</p><script>s</script>", |cx, _| {
            let mut held = Vec::new();
            while let Ok(n) = cx.dom.create_element("div") {
                held.push(n);
                assert!(held.len() < 100_000, "no limit");
            }
        });
        assert_eq!(b.element_by_id(CUT_SHORT_ID), None, "{kb} KB");
    }
}

#[test]
fn a_string_over_script_bytes_is_refused() {
    let res = Rc::new(RefCell::new(None));
    let r = res.clone();
    let mut config = Config::default();
    config.limits.script_bytes = 1000;
    with_dom_config(config, "<p id=p>x</p><script>s</script>", move |cx, _| {
        let p = cx.dom.element_by_id("p").unwrap();
        *r.borrow_mut() = Some(cx.dom.set_attr(p, "data-x", &"y".repeat(1001)));
    });
    assert_eq!(*res.borrow(), Some(Err(DomError::HeapExhausted)));
}

/// A refusal that logs nothing (the adopted-sheets cap) forgets the last logged one: a retry
/// of it that then succeeds withdraws nothing, and the earlier heap refusal stays logged.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_silent_refusal_keeps_the_earlier_line_from_a_withdrawal() {
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            let d = &mut *cx.dom;
            let sheet = d.sheet_new().unwrap();
            while d.create_element("div").is_ok() {}
            let many = vec![sheet; blitz_dom::shadow::MAX_ADOPTED_SHEETS + 1];
            assert_eq!(
                d.adopt_sheets(d.document(), &many),
                Err(DomError::HeapExhausted)
            );
            // What the host does when its retry of that write succeeds.
            d.withdraw_refusal();
        })),
        ..Mock::default()
    };
    let lines = Rc::new(RefCell::new(Vec::<String>::new()));
    let l = lines.clone();
    let mut b = browser(
        small(),
        SiteNet::default().page(URL, "<p>x</p><script>s</script>"),
        host,
    );
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    b.load(URL);
    settle(&mut b);
    let lines = lines.borrow();
    assert!(
        lines.iter().any(|m| m.contains("page heap exhausted")),
        "{lines:?}"
    );
}

#[test]
fn refused_writes_are_logged_once_per_kind() {
    let mut config = small();
    config.limits.script_bytes = 1000;
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            let p = cx.dom.element_by_id("p").unwrap();
            // Twice each: the string limit, the parse bounds, the page heap.
            for _ in 0..2 {
                let _ = cx.dom.set_attr(p, "data-x", &"y".repeat(1001));
                let _ = cx.dom.parse_fragment(&"<b>".repeat(300));
                while cx.dom.create_element("div").is_ok() {}
            }
        })),
        ..Mock::default()
    };
    let lines = Rc::new(RefCell::new(Vec::<String>::new()));
    let l = lines.clone();
    let mut b = browser(
        config,
        SiteNet::default().page(URL, "<p id=p>x</p><script>s</script>"),
        host,
    );
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    b.load(URL);
    settle(&mut b);
    let lines = lines.borrow();
    let refused: Vec<_> = lines
        .iter()
        .filter(|m| m.contains("write refused"))
        .collect();
    assert_eq!(refused.len(), 3, "{refused:?}");
    for (kind, sizes) in [
        ("string of 1001 B", "1000 B"),
        ("HTML of", "bounds"),
        ("page heap exhausted", "room"),
    ] {
        let n = refused.iter().filter(|m| m.contains(kind)).count();
        assert_eq!(n, 1, "{kind}: {refused:?}");
        assert!(
            refused
                .iter()
                .any(|m| m.contains(kind) && m.contains(sizes))
        );
    }
}

#[test]
fn the_tick_budget_is_a_limit() {
    let mut config = Config::default();
    assert_eq!(config.limits.js_tick_ms, 30);
    config.limits.js_tick_ms = 100;
    let host = Mock {
        on_start: Some(Box::new(|_, _| {
            std::thread::sleep(std::time::Duration::from_millis(5))
        })),
        ..Mock::default()
    };
    let b = open(
        config,
        SiteNet::default().page(URL, "<script>s</script>"),
        host,
        URL,
    );
    let c = calls(&b);
    // The default 30 ms would leave nothing after the script; 100 ms leaves most of it.
    assert!(c.budgets[0] > 30 && c.budgets[0] <= 95, "{:?}", c.budgets);
}

#[test]
fn form_controls_take_values_and_checkedness() {
    let res = Rc::new(RefCell::new(Vec::new()));
    let r = res.clone();
    with_dom(
        r#"<input id=t value=a><input id=r1 type=radio name=g checked><input id=r2 type=radio name=g><script>s</script>"#,
        move |cx, _| {
            let d = &mut *cx.dom;
            let (t, r1, r2) = (
                d.element_by_id("t").unwrap(),
                d.element_by_id("r1").unwrap(),
                d.element_by_id("r2").unwrap(),
            );
            d.set_value(t, "typed").unwrap();
            d.set_checked(r2, true);
            r.borrow_mut().extend([
                d.value(t),
                d.checked(r1).map(|c| c.to_string()),
                d.checked(r2).map(|c| c.to_string()),
            ]);
        },
    );
    assert_eq!(
        *res.borrow(),
        [
            Some("typed".into()),
            Some("false".into()),
            Some("true".into())
        ]
    );
}

#[test]
fn a_template_has_its_content() {
    let res = Rc::new(RefCell::new(String::new()));
    let r = res.clone();
    with_dom(
        r#"<template id=tpl><div class=card>c</div></template><div id=out></div><script>s</script>"#,
        move |cx, _| {
            let d = &mut *cx.dom;
            let tpl = d.element_by_id("tpl").unwrap();
            let content = d.template_content(tpl).unwrap();
            let card = d.clone_node(content, true).unwrap();
            let out = d.element_by_id("out").unwrap();
            d.insert_before(out, card, None).unwrap();
            *r.borrow_mut() = d.inner_html(out);
        },
    );
    assert_eq!(*res.borrow(), "<div class=\"card\">c</div>");
}

// ---- mutations reach the cut check and the screen ----

/// After `mutate` runs in a tick (as a host task), whether the next cut check sees
/// relayout damage (it skips its walk otherwise), and the area the next frame redraws.
fn damage_of(page: &str, mutate: impl Fn(&mut dyn Dom) + 'static) -> (bool, u32) {
    let go = Rc::new(RefCell::new(false));
    let g = go.clone();
    let host = Mock {
        on_tasks: Some(Box::new(move |cx| {
            if std::mem::take(&mut *g.borrow_mut()) {
                mutate(&mut *cx.dom);
            }
        })),
        ..Mock::default()
    };
    let mut b = open(
        Config::default(),
        SiteNet::default().page(URL, page),
        host,
        URL,
    );
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    *go.borrow_mut() = true;
    b.engine.count_cut_walks(true);
    b.tick();
    let walked = b.engine.count_cut_walks(false);
    (walked, b.render_raw(&mut fb, 1024).area())
}

const DAMAGE_PAGE: &str = r#"<style>.wide{width:600px}</style>
    <body style="margin:0;font:20px sans-serif">
    <div id=box style="width:300px">box</div><ul id=list><li id=a>a</li><li>b</li></ul>
    <p id=para>text</p><div id=hidden style="display:none"><p>h</p></div><script>s</script>"#;

fn by_id(d: &dyn Dom, id: &str) -> NodeHandle {
    d.element_by_id(id).unwrap()
}

#[test]
fn every_kind_of_mutation_reaches_the_cut_check() {
    type Case = (&'static str, fn(&mut dyn Dom));
    let cases: [Case; 10] = [
        ("insert", |d| {
            let li = d.create_element("li").unwrap();
            let l = by_id(d, "list");
            d.insert_before(l, li, None).unwrap();
        }),
        ("remove", |d| {
            let a = by_id(d, "a");
            d.detach(a);
        }),
        ("text", |d| {
            let p = by_id(d, "para");
            let t = d.first_child(p).unwrap();
            d.set_text(t, "a much longer text than before").unwrap();
        }),
        ("text content", |d| {
            let p = by_id(d, "para");
            d.set_text(p, "replaced").unwrap();
        }),
        ("attribute", |d| {
            let b = by_id(d, "box");
            d.set_attr(b, "style", "width:500px").unwrap();
        }),
        ("class", |d| {
            let p = by_id(d, "para");
            d.set_attr(p, "class", "wide").unwrap();
        }),
        ("hidden", |d| {
            let b = by_id(d, "para");
            d.set_attr(b, "hidden", "").unwrap();
        }),
        ("inline style", |d| {
            let b = by_id(d, "box");
            d.set_style_property(b, "width", "600px", false);
        }),
        ("innerHTML", |d| {
            let l = by_id(d, "list");
            d.set_inner_html(l, "<li>x</li><li>y</li><li>z</li>")
                .unwrap();
        }),
        ("insert under a hidden parent", |d| {
            let h = by_id(d, "hidden");
            let p = d.create_element("p").unwrap();
            d.insert_before(h, p, None).unwrap();
        }),
    ];
    for (name, mutate) in cases {
        let (walked, area) = damage_of(DAMAGE_PAGE, mutate);
        assert!(walked, "{name}: the cut check skipped its walk");
        if name != "insert under a hidden parent" {
            assert!(area > 0, "{name}: nothing redrawn");
            assert!(area < 1024 * 600, "{name}: a full redraw");
        }
    }
}

// ---- the slab ----

#[test]
fn the_cut_charges_the_slots_scripts_filled_and_freed() {
    // A page that fits: no slot is emptied by a cut.
    let page = "<p>x</p><script>s</script>";
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            let made: Vec<_> = (0..200)
                .map(|_| cx.dom.create_element("i").unwrap())
                .collect();
            for n in made {
                assert!(cx.dom.release(n));
            }
        })),
        ..Mock::default()
    };
    let b = open(
        Config::default(),
        SiteNet::default().page(URL, page),
        host,
        URL,
    );
    // 200 slots past the parse's, all empty again: charged as emptied, not missed (the
    // parse's count alone would see none, the live nodes being as many as before).
    let extra = b.engine.slab_extra();
    assert!((190..=200).contains(&extra), "{extra}");
    // Less one: the parse's count leaves out the document node.
    let emptied = b.engine.emptied_slots();
    assert!(
        (extra - 1..=extra).contains(&emptied),
        "{emptied} of {extra}"
    );
}

#[test]
fn freed_slots_reused_by_scripts_are_not_counted_twice() {
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            let made: Vec<_> = (0..100)
                .map(|_| cx.dom.create_element("i").unwrap())
                .collect();
            for n in made {
                cx.dom.release(n);
            }
            // These take the slots just freed.
            for _ in 0..50 {
                cx.dom.create_element("i").unwrap();
            }
        })),
        ..Mock::default()
    };
    let page = "<p>x</p><script>s</script>";
    let b = open(
        Config::default(),
        SiteNet::default().page(URL, page),
        host,
        URL,
    );
    let extra = b.engine.slab_extra();
    assert!((90..=100).contains(&extra), "{extra}");
}

#[test]
fn a_cut_after_scripts_ran_writes_the_note_without_a_figure() {
    let go = Rc::new(RefCell::new(false));
    let g = go.clone();
    let host = Mock {
        on_tasks: Some(Box::new(move |cx| {
            if std::mem::take(&mut *g.borrow_mut()) {
                // Far more boxes than the budget holds: the next resolve cuts them.
                let body = cx.dom.body().unwrap();
                for i in 0.. {
                    // Until the room for new nodes runs out.
                    let Ok(p) = cx.dom.create_element("p") else {
                        break;
                    };
                    let Ok(t) = cx.dom.create_text(&format!("added paragraph {i}")) else {
                        break;
                    };
                    if cx.dom.insert_before(p, t, None).is_err()
                        || cx.dom.insert_before(body, p, None).is_err()
                    {
                        break;
                    }
                }
            }
        })),
        ..Mock::default()
    };
    let mut b = open(
        small(),
        SiteNet::default().page(URL, "<p>top</p><script>s</script>"),
        host,
        URL,
    );
    assert_eq!(b.element_by_id(CUT_SHORT_ID), None);
    *go.borrow_mut() = true;
    b.tick();
    settle(&mut b);
    let note = b.element_by_id(CUT_SHORT_ID).expect("cut");
    assert_eq!(b.attr(note, "data-shown"), None);
    assert!(b.engine.ledger() + b.engine.js_reserve() <= 2 << 20);
}

// ---- requests ----

#[test]
fn script_requests_are_same_origin_only() {
    let ids = Rc::new(RefCell::new(Vec::new()));
    let i = ids.clone();
    let host = Mock {
        on_start: Some(Box::new(move |cx, _| {
            let mut i = i.borrow_mut();
            let mut get = |u: &str| cx.net.fetch(Request::get(u, 0));
            i.push(("relative", get("/api/states")));
            i.push(("absolute", get("http://t/x")));
            i.push(("other host", get("http://evil/x")));
            i.push(("other port", get("http://t:8080/x")));
            i.push(("https", get("https://t/x")));
            i.push(("redirect", get("http://t/away")));
            let mut r = Request::get("http://t/h", 0);
            r.headers.push(("Cookie".into(), "a=b".into()));
            r.headers.push(("X-Ok".into(), "1".into()));
            i.push(("headers", cx.net.fetch(r)));
        })),
        ..Mock::default()
    };
    let net = SiteNet::default()
        .page(URL, "<script>s</script>")
        .page("http://t/api/states", "[]")
        .page("http://t/x", "x")
        .page("http://t/h", "h")
        .redirect("http://t/away", "http://evil/x");
    let mut b = browser(Config::default(), net, host);
    b.load(URL);
    settle(&mut b);
    for _ in 0..5 {
        b.tick();
    }
    let ids = ids.borrow();
    let ok: Vec<_> = ids
        .iter()
        .filter(|(_, r)| r.is_ok())
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(ok, ["relative", "absolute", "redirect", "headers"]);
    let urls = b.net().urls();
    assert!(urls.contains(&"http://t/api/states".to_string()));
    assert!(!urls.contains(&"https://t/x".to_string()));
    let sent = b.net().log.iter().find(|r| r.url == "http://t/h").unwrap();
    assert!(sent.headers.iter().any(|(k, _)| k == "X-Ok"));
    assert!(
        !sent
            .headers
            .iter()
            .any(|(k, v)| k == "Cookie" && v == "a=b")
    );
    assert_eq!(sent.max_bytes, Limits::default().script_bytes);
    // The redirect to another origin fails; the others answer.
    let c = calls(&b);
    let by = |n: &str| {
        let id = *ids
            .iter()
            .find(|(m, _)| *m == n)
            .unwrap()
            .1
            .as_ref()
            .unwrap();
        c.responses
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, r)| r.clone())
    };
    assert!(by("relative").unwrap().is_ok());
    assert!(matches!(by("redirect"), Some(Err(NetError::Redirect(_)))));
}

#[test]
/// A `file:` document is an opaque origin (since 2026-12-08, the desktop's review): its
/// scripts read no local file, not even beside it, and no network.
fn a_file_pages_requests_reach_nothing() {
    let res = Rc::new(RefCell::new(Vec::new()));
    let r = res.clone();
    let dir = std::env::temp_dir().join(format!("eb-script-file-req-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<script>s</script>").unwrap();
    std::fs::write(dir.join("data.json"), "{}").unwrap();
    let url = url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string();
    let host = Mock {
        on_start: Some(Box::new(move |cx, _| {
            r.borrow_mut()
                .push(cx.net.fetch(Request::get("data.json", 0)).is_ok());
            r.borrow_mut()
                .push(cx.net.fetch(Request::get("http://t/x", 0)).is_ok());
        })),
        ..Mock::default()
    };
    let mut b = Browser::new(Config::default(), FileNet::default()).with_scripts(host);
    b.load(&url);
    settle(&mut b);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(*res.borrow(), [false, false]);
}

// ---- events ----

/// A form page: the host records events; `prevent` prevents the given kinds.
fn form_page(prevent: &'static [EventKind]) -> B {
    let host = Mock {
        on_event: Some(Box::new(move |_, ev| prevent.contains(&ev.kind))),
        ..Mock::default()
    };
    let page = r#"<body style="margin:0;font:20px sans-serif">
        <form id=f action="/go" method=get>
        <input id=q name=q style="display:block;width:300px;height:30px">
        <input id=cb type=checkbox name=c style="display:block;width:30px;height:30px">
        <button id=b style="display:block;width:100px;height:30px">Go</button>
        </form><p id=far style="height:100px">far</p><script>s</script></body>"#;
    let net = SiteNet::default()
        .page(URL, page)
        .page("http://t/go?q=", "<p>went</p>");
    let c = Config {
        keyboard: false,
        ..Config::default()
    };
    open(c, net, host, URL)
}

fn tap(b: &mut B, id: &str) {
    let p = match id {
        "away" => Point::new(600, 400),
        id => b.engine.center(b.element_by_id(id).unwrap()),
    };
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Up(p));
    settle(b);
}

fn kinds(b: &B) -> Vec<EventKind> {
    calls(b).events.iter().map(|e| e.0).collect()
}

#[test]
fn a_submit_button_click_fires_submit_and_preventing_it_stops_the_form() {
    let mut b = form_page(&[]);
    let form = b.element_by_id("f").unwrap();
    tap(&mut b, "b");
    let c = calls(&b);
    let submit: Vec<_> = c
        .events
        .iter()
        .filter(|e| e.0 == EventKind::Submit)
        .collect();
    assert_eq!(submit.len(), 1);
    assert_eq!(submit[0].1, form);
    drop(c);
    assert!(b.url().unwrap().starts_with("http://t/go"), "{:?}", b.url());

    let mut b = form_page(&[EventKind::Submit]);
    tap(&mut b, "b");
    assert_eq!(b.url(), Some(URL));
}

#[test]
fn a_submit_button_tied_by_form_fires_submit_at_its_form() {
    let page = r#"<body style="margin:0;font:20px sans-serif">
        <form id=f action="/go" method=get><input name=q value=z></form>
        <button id=b form=f style="display:block;width:100px;height:30px">Go</button>
        <script>s</script></body>"#;
    for prevent in [false, true] {
        let host = Mock {
            on_event: Some(Box::new(move |_, ev| {
                prevent && ev.kind == EventKind::Submit
            })),
            ..Mock::default()
        };
        let net = SiteNet::default()
            .page(URL, page)
            .page("http://t/go?q=z", "<p>went</p>");
        let c = Config {
            keyboard: false,
            ..Config::default()
        };
        let mut b = open(c, net, host, URL);
        let form = b.element_by_id("f").unwrap();
        tap(&mut b, "b");
        let submits: Vec<_> = calls(&b)
            .events
            .iter()
            .filter(|e| e.0 == EventKind::Submit)
            .map(|e| e.1)
            .collect();
        assert_eq!(submits, [form], "prevent={prevent}");
        assert_eq!(b.url() != Some(URL), !prevent, "{:?}", b.url());
    }
}

/// The `submitter` of the submit events a page's host saw.
fn submitters(b: &B) -> Vec<Option<NodeHandle>> {
    let c = calls(b);
    (c.events.iter().zip(&c.submitters))
        .filter(|(e, _)| e.0 == EventKind::Submit)
        .map(|(_, s)| *s)
        .collect()
}

#[test]
fn a_submit_event_names_its_submitter() {
    let mut b = form_page(&[]);
    let button = b.element_by_id("b").unwrap();
    tap(&mut b, "b");
    assert_eq!(submitters(&b), [Some(button)]);

    // Enter submits through the form's default button.
    let mut b = form_page(&[EventKind::Submit]);
    let button = b.element_by_id("b").unwrap();
    tap(&mut b, "q");
    b.key(Key::Enter);
    settle(&mut b);
    assert_eq!(submitters(&b), [Some(button)]);
}

/// A host that submits `#f` from a task (`form.submit()`), with `submitter` as the button.
fn submitting_page(button: bool) -> B {
    let go = Rc::new(RefCell::new(false));
    let g = go.clone();
    let host = Mock {
        on_tasks: Some(Box::new(move |cx| {
            if std::mem::take(&mut *g.borrow_mut()) {
                let form = cx.dom.element_by_id("f").unwrap();
                let submitter = button.then(|| cx.dom.element_by_id("b").unwrap());
                cx.dom.submit_form(form, submitter).unwrap();
            }
        })),
        ..Mock::default()
    };
    let page = r#"<body><form id=f action="/go" method=get><input name=q value=z>
        <button id=b name=btn value=1>Go</button></form><script>s</script></body>"#;
    let net = SiteNet::default()
        .page(URL, page)
        .page("http://t/go?q=z", "<p>plain</p>")
        .page("http://t/go?q=z&btn=1", "<p>button</p>");
    let mut b = open(Config::default(), net, host, URL);
    *go.borrow_mut() = true;
    settle(&mut b);
    b
}

#[test]
fn a_script_made_submit_navigates_with_the_query() {
    let b = submitting_page(false);
    assert_eq!(b.url(), Some("http://t/go?q=z"));
    // The submitter's own name and value are in the entry list.
    let b = submitting_page(true);
    assert_eq!(b.url(), Some("http://t/go?q=z&btn=1"));
}

/// A page on a public host whose form goes to a private address; `submit` runs from a task
/// (`form.submit()`), or the user taps the button.
fn private_target_page(method: &str, tap_it: bool) -> B {
    let go = Rc::new(RefCell::new(false));
    let g = go.clone();
    let host = Mock {
        on_tasks: Some(Box::new(move |cx| {
            if std::mem::take(&mut *g.borrow_mut()) {
                let form = cx.dom.element_by_id("f").unwrap();
                cx.dom.submit_form(form, None).unwrap();
            }
        })),
        ..Mock::default()
    };
    let page = format!(
        r#"<body style="margin:0"><form id=f action="http://192.168.0.1/go" method={method}>
        <input name=q value=z><button id=b style="display:block;width:100px;height:30px">Go</button>
        </form><script>s</script></body>"#
    );
    let net = SiteNet::default().page("http://example.com/index.html", &page);
    let mut b = browser(Config::default(), net, host);
    b.load("http://example.com/index.html");
    settle(&mut b);
    if tap_it {
        tap(&mut b, "b");
    } else {
        *go.borrow_mut() = true;
    }
    settle(&mut b);
    b
}

/// The requests the page made to the private address.
fn private_requests(b: &B) -> Vec<Request> {
    let log = &b.net().log;
    log.iter()
        .filter(|r| r.url.starts_with("http://192.168.0.1/"))
        .cloned()
        .collect()
}

#[test]
fn a_script_made_form_submit_carries_the_page_as_initiator() {
    // As `location.href` does: the wire layer refuses a private target for a public page, so
    // the request never reaches the net.
    let page = "http://example.com/index.html";
    let net = SiteNet::default().page(page, "<script>s</script>");
    let host = Mock {
        on_start: Some(Box::new(|cx, _| cx.net.navigate("http://192.168.0.1/go"))),
        ..Mock::default()
    };
    let b = open(Config::default(), net, host, page);
    assert!(private_requests(&b).is_empty(), "location.href is blocked");

    for method in ["get", "post"] {
        let b = private_target_page(method, false);
        assert!(private_requests(&b).is_empty(), "{method}: blocked");
    }
}

#[test]
fn a_users_form_submit_keeps_its_own_rules() {
    // The user's tap is not the page's doing: no initiator (the address-bar rules).
    let b = private_target_page("get", true);
    let sent = private_requests(&b);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].initiator, None);
}

/// A page whose task runs `steps` in order: `form` submits `#f` (to `/go`), `href` asks the
/// host to navigate to `/other`.
fn navigating(steps: &'static [&'static str]) -> B {
    let go = Rc::new(RefCell::new(false));
    let g = go.clone();
    let host = Mock {
        on_tasks: Some(Box::new(move |cx| {
            if std::mem::take(&mut *g.borrow_mut()) {
                for step in steps {
                    match *step {
                        "form" => {
                            let form = cx.dom.element_by_id("f").unwrap();
                            cx.dom.submit_form(form, None).unwrap();
                        }
                        _ => cx.net.navigate("/other"),
                    }
                }
            }
        })),
        ..Mock::default()
    };
    let page = r#"<body><form id=f action="/go" method=get><input name=q value=z></form>
        <script>s</script></body>"#;
    let net = SiteNet::default()
        .page(URL, page)
        .page("http://t/go?q=z", "<p>form</p>")
        .page("http://t/other", "<p>other</p>");
    let mut b = open(Config::default(), net, host, URL);
    *go.borrow_mut() = true;
    settle(&mut b);
    for _ in 0..50 {
        b.tick();
    }
    b
}

#[test]
fn the_last_navigation_of_a_script_wins() {
    let b = navigating(&["form", "href"]);
    assert_eq!(b.url(), Some("http://t/other"));
    assert!(!b.net().urls().contains(&"http://t/go?q=z".to_owned()));

    let b = navigating(&["href", "form"]);
    assert_eq!(b.url(), Some("http://t/go?q=z"));
    assert!(!b.net().urls().contains(&"http://t/other".to_owned()));
}

#[test]
fn enter_fires_submit_and_a_prevented_enter_submits_nothing() {
    let mut b = form_page(&[EventKind::Submit]);
    tap(&mut b, "q");
    b.key(Key::Enter);
    settle(&mut b);
    assert!(kinds(&b).contains(&EventKind::Submit));
    assert_eq!(b.url(), Some(URL));

    let mut b = form_page(&[EventKind::KeyDown]);
    tap(&mut b, "q");
    b.key(Key::Enter);
    settle(&mut b);
    assert!(!kinds(&b).contains(&EventKind::Submit));
    assert_eq!(b.url(), Some(URL));
}

#[test]
fn change_fires_for_a_toggled_checkbox_and_an_edited_field_on_blur() {
    let mut b = form_page(&[]);
    let (cb, q) = (
        b.element_by_id("cb").unwrap(),
        b.element_by_id("q").unwrap(),
    );
    tap(&mut b, "cb");
    assert_eq!(b.checked(cb), Some(true));
    let changes = |b: &B| {
        calls(b)
            .events
            .iter()
            .filter(|e| e.0 == EventKind::Change)
            .map(|e| e.1)
            .collect::<Vec<_>>()
    };
    assert_eq!(changes(&b), [cb]);
    // Focus the field, blur it unchanged: no change. Edit it and blur: change.
    tap(&mut b, "q");
    tap(&mut b, "away");
    assert_eq!(changes(&b), [cb]);
    tap(&mut b, "q");
    b.text_input("hi");
    tap(&mut b, "away");
    assert_eq!(changes(&b), [cb, q]);
    // A prevented click toggles nothing and fires no change.
    let mut b = form_page(&[EventKind::Click]);
    tap(&mut b, "cb");
    assert_eq!(b.checked(b.element_by_id("cb").unwrap()), Some(false));
    assert!(changes(&b).is_empty());
}

#[test]
fn the_host_sees_events_before_the_sink() {
    let order = Rc::new(RefCell::new(Vec::new()));
    let o = order.clone();
    let host = Mock {
        on_event: Some(Box::new(move |_, ev| {
            o.borrow_mut().push(("host", ev.kind));
            false
        })),
        ..Mock::default()
    };
    let mut b = open(
        Config::default(),
        SiteNet::default().page(URL, "<p style=\"height:200px\">p</p><script>s</script>"),
        host,
        URL,
    );
    let o = order.clone();
    b.on_event(move |ev, _| {
        o.borrow_mut().push(("sink", ev.kind));
        Outcome::default()
    });
    order.borrow_mut().clear();
    b.touch(TouchEvent::Down(Point::new(20, 20)));
    let o = order.borrow();
    assert_eq!(o[0], ("host", EventKind::PointerDown));
    assert_eq!(o[1], ("sink", EventKind::PointerDown));
}

// ---- wake and idle ----

#[test]
fn next_wake_is_the_hosts_timer_and_timers_do_not_keep_the_page_busy() {
    let host = Mock {
        wake: Some(1500),
        ..Mock::default()
    };
    let mut b = browser(
        Config::default(),
        SiteNet::default().page(URL, "<script>s</script>"),
        host,
    );
    b.engine.set_clock(1000.0);
    assert_eq!(b.next_wake(), None, "nothing runs before the page");
    b.load(URL);
    settle(&mut b);
    assert!(b.is_idle());
    assert_eq!(b.next_wake(), Some(500));
    // Without a host there is never a wake.
    let mut plain = Browser::new(
        Config::default(),
        SiteNet::default().page(URL, "<script>s</script>"),
    );
    plain.load(URL);
    settle(&mut plain);
    assert_eq!(plain.next_wake(), None);
}

#[test]
fn script_logs_reach_the_logger() {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let l = lines.clone();
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            (cx.log)(LogLine::new(LogLevel::Info, "hello"));
        })),
        ..Mock::default()
    };
    let mut b = browser(
        Config::default(),
        SiteNet::default().page(URL, "<script type=module>m</script><script>s</script>"),
        host,
    );
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    b.load(URL);
    settle(&mut b);
    let lines = lines.borrow();
    assert!(lines.iter().any(|m| m == "hello"));
    assert!(lines.iter().any(|m| m.contains("module")));
}

// ---- fixes after review (docs/js/j2-design.md, section 11) ----

/// Run `f` in the host's `start` on a small page heap and return what it gives back.
fn on_small<T: Default + 'static>(page: &str, f: impl Fn(&mut dyn Dom) -> T + 'static) -> T {
    let out = Rc::new(RefCell::new(T::default()));
    let o = out.clone();
    with_dom_config(small(), page, move |cx, _| {
        *o.borrow_mut() = f(&mut *cx.dom);
    });
    Rc::try_unwrap(out).ok().unwrap().into_inner()
}

#[test]
fn connected_text_comments_and_inline_style_are_charged() {
    let mut page = String::from("<body>");
    for i in 0..60 {
        page += &format!("<p>t{i}</p>");
    }
    page += "<script>s</script>";
    let big = "x".repeat(500 << 10);
    let b2 = big.clone();
    let texts = on_small(&page, move |d| {
        let ps = d.query_selector_all(d.document(), "p").unwrap();
        ps.iter()
            .filter(|&&p| {
                let t = d.first_child(p).unwrap();
                d.set_text(t, &b2).is_ok()
            })
            .count()
    });
    assert!(texts < 4, "{texts} texts of 500 KB on a 2 MB page heap");
    let b2 = big.clone();
    let comments = on_small("<p>x</p><script>s</script>", move |d| {
        (0..20)
            .filter(|_| {
                let c = d.create_comment("").unwrap();
                d.set_text(c, &b2).is_ok()
            })
            .count()
    });
    assert!(comments < 4, "{comments} comments of 500 KB");
    let style = on_small("<p id=p>x</p><script>s</script>", move |d| {
        let p = d.element_by_id("p").unwrap();
        for i in 0..20 {
            d.set_style_property(p, &format!("--v{i}"), &big, false);
        }
        d.style_text(p).len()
    });
    assert!(style < 2 << 20, "{style} B of inline style");
}

#[test]
fn rewriting_a_style_or_an_attribute_does_not_add_up() {
    // A dashboard rewriting the same property all day stays within its room.
    let ok = on_small("<p id=p>x</p><script>s</script>", |d| {
        let p = d.element_by_id("p").unwrap();
        (0..20_000).all(|i| {
            d.set_style_property(p, "width", &format!("{}px", i % 500), false);
            d.set_attr(p, "data-v", &i.to_string()).is_ok()
        }) && d.style_property(p, "width").is_some()
    });
    assert!(ok);
}

#[test]
fn a_parse_is_bounded_before_it_runs() {
    let mut big = Config::default();
    big.limits.page_heap = 64 << 20;
    let res = Rc::new(RefCell::new(Vec::new()));
    let r = res.clone();
    with_dom_config(big, "<p>x</p><script>s</script>", move |cx, _| {
        let d = &mut *cx.dom;
        // Too many nodes, and too deep (Blitz recurses on depth).
        r.borrow_mut()
            .push(d.parse_fragment(&"<b></b>".repeat(12_000)).err());
        r.borrow_mut()
            .push(d.parse_fragment(&"<div>".repeat(1000)).err());
        // Unclosed list items and paragraphs do not count as depth.
        r.borrow_mut()
            .push(d.parse_fragment(&"<li>a<p>b".repeat(400)).err());
    });
    assert_eq!(
        *res.borrow(),
        [
            Some(DomError::HeapExhausted),
            Some(DomError::HeapExhausted),
            None
        ]
    );
    // Over the room: refused without parsing, so no slot is taken.
    let b = with_dom_config(small(), "<p>x</p><script>s</script>", |cx, _| {
        assert!(cx.dom.parse_fragment(&"<b></b>".repeat(6_000)).is_err());
    });
    assert!(b.engine.slab_extra() <= 1);
}

#[test]
fn detached_parsed_content_loads_nothing() {
    let net = SiteNet::default()
        .page(URL, "<p>x</p><script>s</script>")
        .page("http://t/a.png", "no");
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            cx.dom
                .parse_fragment("<img src='http://other/evil.png'><img src='/a.png'>")
                .unwrap();
            let div = cx.dom.create_element("div").unwrap();
            cx.dom
                .set_inner_html(div, "<link rel=stylesheet href='/s.css'><img src='/b.png'>")
                .unwrap();
        })),
        ..Mock::default()
    };
    let b = open(Config::default(), net, host, URL);
    assert_eq!(b.net().urls(), ["http://t/index.html"]);
    // Nothing is left pending either.
    assert!(b.is_idle());
}

/// Blitz registers a `<style>` whose text or children change whether it is in the document or
/// not: the facade disables a detached one, so it neither styles the page nor fetches its fonts,
/// and the sheet applies once the element is in the page.
#[test]
fn a_detached_style_styles_nothing_until_it_is_in_the_page() {
    let css = "p { color: rgb(255, 0, 0) } @font-face { font-family: f; src: url(/inert.woff) }";
    let res = Rc::new(RefCell::new(Vec::<String>::new()));
    let r = res.clone();
    let host = Mock {
        on_start: Some(Box::new(move |cx, _| {
            let d = &mut *cx.dom;
            let p = d.element_by_id("p").unwrap();
            let color = |d: &mut dyn Dom| {
                d.computed_value(p, None, "color", &mut StyleCache::default())
                    .unwrap_or_default()
            };
            let before = color(d);
            // Text set on a created style, a style created in a parse, text appended to an
            // empty one, and a style moved between detached parents.
            let a = d.create_element("style").unwrap();
            d.set_text(a, css).unwrap();
            let f = d.parse_fragment(&format!("<style>{css}</style>")).unwrap();
            let b = d.create_element("style").unwrap();
            let t = d.create_text(css).unwrap();
            d.insert_before(b, t, None).unwrap();
            let c = d.create_element("style").unwrap();
            d.set_inner_html(c, css).unwrap();
            let holder = d.create_element("div").unwrap();
            d.insert_before(holder, a, None).unwrap();
            r.borrow_mut().push(format!("{}", color(d) == before));
            // In the page the sheet applies.
            let body = d.body().unwrap();
            d.insert_before(body, f, None).unwrap();
            r.borrow_mut().push(format!("{}", color(d) != before));
        })),
        ..Mock::default()
    };
    let b = open(
        Config::default(),
        SiteNet::default().page(URL, "<p id=p>x</p><script>s</script>"),
        host,
        URL,
    );
    assert_eq!(*res.borrow(), ["true", "true"]);
    assert!(
        b.net().urls().iter().all(|u| !u.contains("inert.woff")),
        "{:?}",
        b.net().urls()
    );
}

#[test]
fn template_content_lives_and_goes_with_its_template() {
    let res = Rc::new(RefCell::new(Vec::new()));
    let r = res.clone();
    with_dom(
        r#"<template id=tpl><div class=card>c</div></template><script>s</script>"#,
        move |cx, _| {
            let d = &mut *cx.dom;
            let tpl = d.element_by_id("tpl").unwrap();
            let content = d.template_content(tpl).unwrap();
            let mut r = r.borrow_mut();
            r.push(!d.release(content));
            r.push(d.template_content(tpl) == Some(content) && d.exists(content));
            // A deep clone has its own content.
            let copy = d.clone_node(tpl, true).unwrap();
            let theirs = d.template_content(copy).unwrap();
            r.push(theirs != content && d.inner_html(theirs) == d.inner_html(content));
            // Creating templates and reading their content leaks nothing once released.
            let mut gone = true;
            for _ in 0..100 {
                let t = d.create_element("template").unwrap();
                let c = d.template_content(t).unwrap();
                let p = d.create_element("p").unwrap();
                d.insert_before(c, p, None).unwrap();
                d.release(t);
                gone &= !d.exists(c) && !d.exists(p);
            }
            r.push(gone);
            r.push(d.release(copy) && !d.exists(theirs));
        },
    );
    assert_eq!(*res.borrow(), [true; 5]);
}

#[test]
fn script_attributes_stay_charged_when_parsed_ones_are_detached() {
    let page = format!(
        "<p id=a>a</p><p id=b data-x=\"{}\">b</p><script>s</script>",
        "y".repeat(10 << 10)
    );
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            let d = &mut *cx.dom;
            let a = d.element_by_id("a").unwrap();
            d.set_attr(a, "data-s", &"z".repeat(10 << 10)).unwrap();
            let b = d.element_by_id("b").unwrap();
            d.detach(b);
            assert!(d.release(b));
        })),
        ..Mock::default()
    };
    let b = open(
        Config::default(),
        SiteNet::default().page(URL, &page),
        host,
        URL,
    );
    let charge = b.engine.script_charge();
    assert!(charge >= 20 << 10, "{charge}");
}

type OnDiv = Box<dyn Fn(&mut dyn Dom, NodeHandle)>;

/// The ledger after a host that runs `f` on `<div id=d>`, less the same page's without it.
fn ledger_of(f: impl Fn(&mut dyn Dom, NodeHandle) + Clone + 'static) -> usize {
    let page = "<div id=d></div><script>s</script>";
    let run = |f: Option<OnDiv>| {
        let b = with_dom_config(Config::default(), page, move |cx, _| {
            let d = &mut *cx.dom;
            let div = d.element_by_id("d").unwrap();
            if let Some(f) = &f {
                f(d, div);
            }
        });
        b.engine.ledger()
    };
    run(Some(Box::new(f))) - run(None)
}

#[test]
fn script_text_in_one_block_is_charged_as_one_block() {
    // 256 nodes of 256 bytes in one `div` lay out as one block of 64 KB: on wasm32, 8 000
    // nodes of 64 bytes held 64 MB against 34 MB charged node by node (`measure page-gap`).
    // Words, so that no line is long (`a_line_that_cannot_break_is_charged_for_painting_all_of_it`).
    let s = "x".repeat(255) + " ";
    let w = s.clone();
    let split = ledger_of(move |d, div| {
        for _ in 0..256 {
            let t = d.create_text(&w).unwrap();
            d.insert_before(div, t, None).unwrap();
        }
    });
    let whole = ledger_of(move |d, div| {
        let t = d.create_text(&s.repeat(256)).unwrap();
        d.insert_before(div, t, None).unwrap();
    });
    assert!(split >= whole, "{split} < {whole}");
}

/// The ledger of a page with `body`, less an empty page's, at a page heap it fits.
fn page_ledger(body: &str) -> usize {
    let mut config = Config::default();
    config.limits.page_heap = 64 << 20;
    let ledger = |body: &str| {
        with_dom_config(config.clone(), body, |_, _| {})
            .engine
            .ledger()
    };
    ledger(body) - ledger("")
}

#[test]
fn the_longest_block_of_text_is_charged_for_the_layout_scratch_it_keeps() {
    // On wasm32 a `div` of 16 KB of words held 1.50 MB besides the empty page; it was charged
    // 0.65 MB (`measure page-gap`).
    let words = "lorem ipsum dolor sit amet ".repeat((16 << 10) / 27 + 1);
    let one = page_ledger(&format!("<div>{}</div>", &words[..16 << 10]));
    assert!(one >= 1_500_000, "{one}");
}

#[test]
fn each_font_and_size_is_charged_the_glyphs_the_renderer_keeps() {
    // On wasm32 the alphabet at 20 sizes held 2.34 MB besides the empty page, 2.1 MB of it
    // the renderer's; it was charged 0.15 MB (`measure page-gap`).
    let body: String = (6..26)
        .map(|px| {
            format!(
                "<p style='font-size:{px}px;margin:0'>The quick brown fox jumps over the lazy                  dog 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz</p>"
            )
        })
        .collect();
    let charged = page_ledger(&body);
    assert!(charged >= 2_340_000, "{charged}");
}

#[test]
fn a_line_that_cannot_break_is_charged_for_painting_all_of_it() {
    // Every band a line crosses paints all of its glyphs: on wasm32 a 64 KB word, and 64 KB
    // of `nowrap` text, held 10.4 MB besides the fixed part (`measure page-gap`), the same
    // text in lines 5.5 MB.
    let mut config = Config::default();
    config.limits.page_heap = 64 << 20;
    let ledger = |body: String| {
        let b = with_dom_config(config.clone(), &body, |_, _| {});
        b.engine.ledger()
    };
    let word = ledger(format!("<div>{}</div>", "x".repeat(64 << 10)));
    assert!(word >= 10_400_000, "{word}");
    let nowrap = ledger(format!(
        "<div style='white-space:nowrap'>{}</div>",
        "ab cd ".repeat(64 << 10)[..64 << 10].to_owned()
    ));
    assert!(nowrap >= 10_400_000, "{nowrap}");
    // Every line a screen shows paints so: four lines of 16 KB in a `pre` held 10.4 MB.
    let four = ledger(format!(
        "<pre>{}</pre>",
        vec!["x".repeat(16 << 10); 4].join(
            "
"
        )
    ));
    assert!(four >= 10_450_000, "{four}");
    // And a box wider than any screen is one line: 66 KB of words in one 200 000 px wide held
    // 10.6 MB.
    let wide = ledger(format!(
        "<div style='width:200000px'>{}</div>",
        "ab cd ".repeat(11_000)
    ));
    assert!(wide >= 10_600_000, "{wide}");
    // In lines it is not charged so.
    let lines = ledger(format!(
        "<div>{}</div>",
        "ab cd ".repeat(64 << 10)[..64 << 10].to_owned()
    ));
    assert!(lines < word, "{lines} {word}");
}

#[test]
fn detached_elements_are_charged_their_attributes_and_the_slab_they_grow() {
    // Measured on wasm32 (`measure page-gap`, docs/js/budget-gap.md): 8 000 detached `div`s
    // with one attribute held 781 B each, 4 200 plain ones 740 B each (the slab's buffer
    // doubled to 8 192 slots for them), with their JS wrappers (186 B each, on the JS meter).
    let detached = |n: usize, attr: bool| {
        ledger_of(move |d, _| {
            let keep = d.create_element("div").unwrap();
            for _ in 0..n {
                let e = d.create_element("div").unwrap();
                if attr {
                    d.set_attr(e, "data-a0", "v").unwrap();
                }
                d.insert_before(keep, e, None).unwrap();
            }
        }) / n
    };
    let with_attr = detached(2000, true);
    assert!(with_attr >= 781 - 186, "{with_attr} B a node");
    let grown = detached(4200, false);
    assert!(grown >= 740 - 186, "{grown} B a node");
}

/// The ledger after a host that runs `f` on `<div id=d>`, at a page heap it fits, less the
/// same page's without it; and the cut checks that counted more than the facade held after the
/// host call before them (`Engine::ledger_rises`).
fn big_ledger_of(f: impl Fn(&mut dyn Dom, NodeHandle) + 'static) -> (usize, Vec<(usize, usize)>) {
    let mut config = Config::default();
    config.limits.page_heap = 64 << 20;
    let page = "<div id=d>start</div><script>s</script>";
    let b = with_dom_config(config.clone(), page, move |cx, _| {
        let d = &mut *cx.dom;
        let div = d.element_by_id("d").unwrap();
        f(d, div);
    });
    let empty = with_dom_config(config, page, |_, _| {});
    (
        b.engine.ledger() - empty.engine.ledger(),
        b.engine.ledger_rises(),
    )
}

#[test]
fn text_next_to_text_is_charged_by_where_it_sits_not_by_who_made_it() {
    // A text node alone in its element costs what parsed text does: no unit, however it was
    // made. 2 000 `span`s of one word, cloned by a script, against the same parsed.
    let span = "<span class=n>word</span>";
    let parsed = page_ledger(&span.repeat(2000));
    let (cloned, _) = big_ledger_of(move |d, div| {
        let proto = d.create_element("span").unwrap();
        let t = d.create_text("word").unwrap();
        d.insert_before(proto, t, None).unwrap();
        d.set_attr(proto, "class", "n").unwrap();
        d.set_text(div, "").unwrap();
        for _ in 0..2000 {
            let c = d.clone_node(proto, true).unwrap();
            d.insert_before(div, c, None).unwrap();
        }
    });
    // The script's copies keep their written attribute bytes and detached prototype apart.
    assert!(cloned < parsed + 2000 * 64, "{cloned} against {parsed}");
    // Text right after text is charged the unit, made by calls or copied without a wrapper
    // (on wasm32, 8 000 nodes of `x` in one element held 0.48 KB each).
    let flood = |copy: bool| {
        big_ledger_of(move |d, div| {
            let into = if copy {
                d.create_element("div").unwrap()
            } else {
                div
            };
            for _ in 0..1000 {
                let t = d.create_text("x").unwrap();
                d.insert_before(into, t, None).unwrap();
            }
            if copy {
                let c = d.clone_node(into, true).unwrap();
                d.insert_before(div, c, None).unwrap();
                d.detach(into);
                d.release(into);
            }
        })
        .0
    };
    for copy in [false, true] {
        let f = flood(copy);
        assert!(f >= 1000 * 480, "{f} for 1 000 (copy {copy})");
    }
    // Comments between do not part them (a template library's markers).
    let (commented, _) = big_ledger_of(|d, div| {
        for _ in 0..1000 {
            let t = d.create_text("x").unwrap();
            d.insert_before(div, t, None).unwrap();
            let c = d.create_comment("?lit$1$").unwrap();
            d.insert_before(div, c, None).unwrap();
        }
    });
    assert!(commented >= 1000 * (480 + 380), "{commented}");
}

#[test]
fn the_facade_charges_text_that_becomes_adjacent_before_the_check_counts_it() {
    // Whitespace and content, inserted next to text, separators taken out between text, text
    // set from whitespace to content: the check after the script never counts more.
    let cases: Vec<OnDiv> = vec![
        Box::new(|d, div| {
            for i in 0..500 {
                let t = d.create_text(if i % 2 == 0 { " " } else { "x" }).unwrap();
                d.insert_before(div, t, None).unwrap();
            }
        }),
        Box::new(|d, div| {
            let mut seps = Vec::new();
            for _ in 0..500 {
                let t = d.create_text("x").unwrap();
                d.insert_before(div, t, None).unwrap();
                let b = d.create_element("b").unwrap();
                d.insert_before(div, b, None).unwrap();
                seps.push(b);
            }
            for b in seps {
                d.detach(b);
            }
        }),
        Box::new(|d, div| {
            let mut ts = Vec::new();
            for _ in 0..500 {
                let t = d.create_text("").unwrap();
                d.insert_before(div, t, None).unwrap();
                ts.push(t);
            }
            for t in ts {
                d.set_text(t, "x").unwrap();
            }
        }),
        Box::new(|d, div| {
            let first = d.first_child(div).unwrap();
            for _ in 0..500 {
                let t = d.create_text("y").unwrap();
                d.insert_before(div, t, Some(first)).unwrap();
            }
        }),
    ];
    for (i, f) in cases.into_iter().enumerate() {
        let (_, rises) = big_ledger_of(f);
        assert!(rises.is_empty(), "case {i}: {rises:?}");
    }
}

#[test]
fn runs_of_text_that_blitz_wraps_are_charged_their_anonymous_blocks() {
    // A block container with a block-level child, and a flex container, wrap each run of text
    // in an anonymous block (on wasm32 about 2.5 KB each, `measure page-gap`); hidden elements
    // end runs there. In an inline container the runs stay one layout.
    let runs: String = (0..1000)
        .map(|i| format!("run {i}<span style=display:none>x</span>"))
        .collect();
    let inline = page_ledger(&format!("<div>{runs}</div>"));
    let block = page_ledger(&format!("<div>{runs}<div></div></div>"));
    let flex = page_ledger(&format!("<div style=display:flex>{runs}</div>"));
    assert!(block >= inline + 1000 * 2500, "{block} {inline}");
    assert!(flex >= inline + 1000 * 2500, "{flex} {inline}");
}

/// What the facade held after a host that runs `f` on `<div id=d>` and what the check after it
/// counted, at a page heap it fits.
fn held_and_counted(style: &str, f: impl Fn(&mut dyn Dom, NodeHandle) + 'static) -> (usize, usize) {
    let mut config = Config::default();
    config.limits.page_heap = 64 << 20;
    let page = format!("<div id=d style='{style}'>start</div><script>s</script>");
    let b = with_dom_config(config, &page, move |cx, _| {
        let d = &mut *cx.dom;
        let div = d.element_by_id("d").unwrap();
        f(d, div);
    });
    b.engine.ledger_checks()[0]
}

#[test]
fn the_facade_charges_anonymous_blocks_before_the_check_counts_them() {
    // Each shape with its text and without: what the text adds at the check, the facade held
    // before it. (Inserted elements themselves are charged their weight only by the check.)
    fn hide(d: &mut dyn Dom) -> NodeHandle {
        let h = d.create_element("span").unwrap();
        d.set_attr(h, "hidden", "").unwrap();
        h
    }
    type Shape = fn(&mut dyn Dom, NodeHandle, &'static str);
    let shapes: [Shape; 4] = [
        // Runs between empty `div`s.
        |d, div, text| {
            for _ in 0..300 {
                if !text.is_empty() {
                    let t = d.create_text(text).unwrap();
                    d.insert_before(div, t, None).unwrap();
                }
                let e = d.create_element("div").unwrap();
                d.insert_before(div, e, None).unwrap();
            }
        },
        // Runs between hidden elements, then a block-level child.
        |d, div, text| {
            for _ in 0..300 {
                if !text.is_empty() {
                    let t = d.create_text(text).unwrap();
                    d.insert_before(div, t, None).unwrap();
                }
                let h = hide(d);
                d.insert_before(div, h, None).unwrap();
            }
            let e = d.create_element("div").unwrap();
            d.insert_before(div, e, None).unwrap();
        },
        // The same built apart and copied in.
        |d, div, text| {
            let w = d.create_element("div").unwrap();
            for _ in 0..300 {
                if !text.is_empty() {
                    let t = d.create_text(text).unwrap();
                    d.insert_before(w, t, None).unwrap();
                }
                let h = hide(d);
                d.insert_before(w, h, None).unwrap();
            }
            let e = d.create_element("div").unwrap();
            d.insert_before(w, e, None).unwrap();
            let c = d.clone_node(w, true).unwrap();
            d.insert_before(div, c, None).unwrap();
        },
        // Runs in a flex container (styled as such already).
        |d, div, text| {
            for _ in 0..300 {
                if !text.is_empty() {
                    let t = d.create_text(text).unwrap();
                    d.insert_before(div, t, None).unwrap();
                }
                let h = hide(d);
                d.insert_before(div, h, None).unwrap();
            }
        },
    ];
    for (i, shape) in shapes.into_iter().enumerate() {
        let style = if i == 3 { "display:flex" } else { "" };
        let (held, counted) = held_and_counted(style, move |d, div| shape(d, div, "run"));
        let (held0, counted0) = held_and_counted(style, move |d, div| shape(d, div, ""));
        assert!(
            held - held0 >= counted - counted0,
            "case {i}: held {held} - {held0}, counted {counted} - {counted0}"
        );
        assert!(
            counted - counted0 >= 300 * 2500,
            "case {i}: {counted} - {counted0}"
        );
    }
}

#[test]
fn text_a_script_writes_is_charged_its_layout_before_the_next_check() {
    // Text written into the page is laid out only after the scripts return, so the check that
    // follows counts its layout terms: a 64 KB word costs 10 MB on wasm32 (long lines, the
    // longest block, glyphs). Until then the facade must hold a bound on them, or the scripts'
    // room holds what the layout will take (docs/js/budget-gap.md).
    let word = "x".repeat(64 << 10);
    let cjk: String = (0..3000u32)
        .filter_map(|i| char::from_u32(0x4e00 + i))
        .collect();
    let (w1, w2, w3, w4) = (word.clone(), word.clone(), word.clone(), cjk.clone());
    let cases: Vec<(&str, OnDiv)> = vec![
        (
            "set_text",
            Box::new(move |d, div| {
                let t = d.first_child(div).unwrap();
                d.set_text(t, &w1).unwrap();
            }),
        ),
        (
            "append",
            Box::new(move |d, div| {
                let t = d.create_text(&w2).unwrap();
                d.insert_before(div, t, None).unwrap();
            }),
        ),
        (
            "runs",
            Box::new(|d, div| {
                for _ in 0..64 {
                    let t = d.create_text(&"y".repeat(1 << 10)).unwrap();
                    d.insert_before(div, t, None).unwrap();
                }
            }),
        ),
        (
            "inner_html",
            Box::new(move |d, div| {
                d.set_inner_html(div, &format!("<p>{w3}</p>")).unwrap();
            }),
        ),
        (
            "element text",
            Box::new(move |d, div| {
                d.set_text(div, &w4).unwrap();
            }),
        ),
        (
            "glyphs",
            Box::new(move |d, div| {
                let p = d.create_element("p").unwrap();
                d.insert_before(div, p, None).unwrap();
                let t = d.create_text("").unwrap();
                d.insert_before(p, t, None).unwrap();
                d.set_text(t, &cjk).unwrap();
            }),
        ),
    ];
    for (name, f) in cases {
        let (charged, rises) = big_ledger_of(f);
        assert!(rises.is_empty(), "{name}: {rises:?}");
        assert!(charged > 0, "{name}");
    }
    // Rewriting one node does not add up: a 2 KB line set 1 000 times fits a 4 MB page (its
    // bound, about 0.4 MB, 1 000 times would not).
    let mut config = Config::default();
    config.limits.page_heap = 4 << 20;
    let ok = Rc::new(RefCell::new(0));
    let o = ok.clone();
    with_dom_config(
        config,
        "<div id=d>start</div><script>s</script>",
        move |cx, _| {
            let d = &mut *cx.dom;
            let t = d.first_child(d.element_by_id("d").unwrap()).unwrap();
            for i in 0..1000 {
                if d.set_text(t, &format!("{i:04}{}", "z".repeat(2044)))
                    .is_ok()
                {
                    *o.borrow_mut() += 1;
                }
            }
        },
    );
    assert_eq!(*ok.borrow(), 1000);
}

#[test]
fn a_refused_text_write_is_bounded_again_when_retried() {
    // Refused 12 times while JS holds the room (later refusals recount nothing), then written
    // once JS lets go: it fits, and the check after it counts no more than the facade held.
    let mut config = Config::default();
    config.limits.page_heap = 32 << 20;
    let refused = Rc::new(RefCell::new(0));
    let r = refused.clone();
    let host = metered(move |cx, m| {
        let d = &mut *cx.dom;
        let t = d.first_child(d.element_by_id("d").unwrap()).unwrap();
        let word = "x".repeat(64 << 10);
        let held = m.limit() - (4 << 20);
        m.add(held);
        for _ in 0..12 {
            if d.set_text(t, &word).is_err() {
                *r.borrow_mut() += 1;
            }
        }
        m.sub(held);
        d.set_text(t, &word).unwrap();
    });
    let b = open(
        config,
        SiteNet::default().page(URL, "<div id=d>start</div><script>s</script>"),
        host,
        URL,
    );
    assert_eq!(*refused.borrow(), 12);
    assert!(
        b.engine.ledger_rises().is_empty(),
        "{:?}",
        b.engine.ledger_rises()
    );
}

type OnDom = Box<dyn Fn(&mut dyn Dom)>;

/// The cut checks after a host that runs `f` on `page` (a 64 MB budget) where they counted
/// more than the facade held (`Engine::ledger_rises`), and the ledger less the same page's
/// without it.
fn rises_on(
    page: &'static str,
    f: impl Fn(&mut dyn Dom) + 'static,
) -> (Vec<(usize, usize)>, usize) {
    let mut config = Config::default();
    config.limits.page_heap = 64 << 20;
    let b = with_dom_config(config.clone(), page, move |cx, _| f(&mut *cx.dom));
    let empty = with_dom_config(config, page, |_, _| {});
    (
        b.engine.ledger_rises(),
        b.engine.ledger().saturating_sub(empty.engine.ledger()),
    )
}

#[test]
fn a_text_fields_value_and_placeholder_are_charged_for_their_layout() {
    // A text field's editor lays out its value and its placeholder apart from the tree and
    // paints each whole: on wasm32 a 64 KB value held 10.31 MB, charged 0.012 MB (`measure
    // page-gap`, docs/js/budget-gap.md). 16 KB here: about 2.6 MB.
    let word = "x".repeat(16 << 10);
    let at_least = 2 << 20;
    for (name, html) in [
        ("value", format!("<input value={word}>")),
        ("placeholder", format!("<input placeholder={word}>")),
        (
            "textarea",
            format!("<textarea>{}</textarea>", "ab ".repeat((16 << 10) / 3)),
        ),
    ] {
        let charged = page_ledger(&html) - page_ledger("<input>");
        assert!(charged > at_least, "{name}: {charged}");
    }
    // Set by a script: charged at the write (Blitz lays the value out inside the call), and
    // the check after it counts no more than the facade held.
    let (w1, w2) = (word.clone(), word.clone());
    let cases: Vec<(&str, OnDom)> = vec![
        (
            "set_value",
            Box::new(move |d| {
                let i = d.element_by_id("i").unwrap();
                d.set_value(i, &w1).unwrap();
            }),
        ),
        (
            "placeholder",
            Box::new(move |d| {
                let i = d.element_by_id("i").unwrap();
                d.set_attr(i, "placeholder", &w2).unwrap();
            }),
        ),
    ];
    // A new textarea's text, set in the same call: its editor's, on one line.
    let w3 = "ab ".repeat((16 << 10) / 3);
    let cases: Vec<(&str, OnDom)> = cases
        .into_iter()
        .chain([(
            "textarea text",
            Box::new(move |d: &mut dyn Dom| {
                let dv = d.element_by_id("d").unwrap();
                let t = d.create_element("textarea").unwrap();
                d.insert_before(dv, t, None).unwrap();
                d.set_text(t, &w3).unwrap();
            }) as OnDom,
        )])
        .collect();
    for (name, f) in cases {
        let (rises, charged) = rises_on("<input id=i><div id=d>start</div><script>s</script>", f);
        assert!(rises.is_empty(), "{name}: {rises:?}");
        assert!(charged > at_least, "{name}: {charged}");
    }
}

#[test]
fn typing_into_a_text_field_is_charged_and_refused_past_the_budget() {
    let page = "<input id=i><script>s</script>";
    let open_with = |page_heap: usize| {
        let mut config = Config::default();
        config.limits.page_heap = page_heap;
        let mut b = with_dom_config(config, page, |_, _| {});
        tap(&mut b, "i");
        b
    };
    let mut b = open_with(64 << 20);
    let before = b.engine.ledger();
    b.text_input(&"x".repeat(4 << 10));
    settle(&mut b);
    assert_eq!(
        b.value(b.element_by_id("i").unwrap()).map(|v| v.len()),
        Some(4 << 10)
    );
    // On one line: 4 KB holds about 0.7 MB.
    let grown = b.engine.ledger() - before;
    assert!(grown > 600 << 10, "{grown}");
    // A page with no room for it keeps the field as it was.
    let mut b = open_with(4 << 20);
    b.text_input(&"x".repeat(64 << 10));
    settle(&mut b);
    assert_eq!(b.value(b.element_by_id("i").unwrap()).as_deref(), Some(""));
    // Keystrokes one by one, with and without scripts: each check counts what the last
    // charged, so the charge does not pile up.
    for page in ["<input id=i><script>s</script>", "<input id=i>"] {
        let mut config = Config::default();
        config.limits.page_heap = 4 << 20;
        let mut b = with_dom_config(config, page, |_, _| {});
        tap(&mut b, "i");
        for _ in 0..300 {
            b.text_input("word ");
            b.tick();
        }
        let typed = b.value(b.element_by_id("i").unwrap()).map(|v| v.len());
        assert_eq!(typed, Some(1500), "{page}");
    }
}

#[test]
fn typing_at_the_limit_recovers_after_a_delete() {
    // A refused keystroke leaves the bound as it was, and a delete gets the field counted
    // again: typing goes on once there is room.
    let mut config = Config::default();
    config.limits.page_heap = 4 << 20;
    let mut b = with_dom_config(config, "<input id=i><script>s</script>", |_, _| {});
    tap(&mut b, "i");
    let len = |b: &B| {
        b.value(b.element_by_id("i").unwrap())
            .map_or(0, |v| v.len())
    };
    let mut refused = false;
    for _ in 0..400 {
        let before = len(&b);
        b.text_input(&"word ".repeat(40));
        b.tick();
        if len(&b) == before {
            refused = true;
            break;
        }
    }
    assert!(refused, "the field never filled the page ({} B)", len(&b));
    let full = len(&b);
    for _ in 0..200 {
        b.key(Key::Backspace);
    }
    b.tick();
    b.text_input("x");
    b.tick();
    assert_eq!(len(&b), full - 200 + 1);
}

#[test]
fn a_keystroke_in_a_long_field_is_charged_what_it_adds() {
    // The check counted the field's line; a keystroke adds a byte to it, not the line again
    // (8 KB of it would be 0.6 MB).
    let page: &'static str = Box::leak(
        format!(
            "<input id=i value={}><script>s</script>",
            "x".repeat(8 << 10)
        )
        .into_boxed_str(),
    );
    let mut b = with_dom_config(Config::default(), page, |_, _| {});
    tap(&mut b, "i");
    b.key(Key::End);
    b.tick();
    for _ in 0..5 {
        b.text_input("y");
    }
    let charged = b.engine.typed_charge();
    assert!(charged < 16 << 10, "{charged}");
}

#[test]
fn connected_text_moved_back_and_forth_is_bounded_once() {
    // A reorder moves connected nodes between blocks: their weight is counted already, and
    // the growth they make is charged once per check, however often they move.
    let page: &'static str = Box::leak(
        format!(
            "<div id=a>{}</div><div id=b>start</div><div id=c><p>{}</p></div><script>s</script>",
            "ab ".repeat(16 << 10),
            "cd ".repeat(16 << 10)
        )
        .into_boxed_str(),
    );
    let mut config = Config::default();
    config.limits.page_heap = 8 << 20;
    let refused = Rc::new(RefCell::new(0));
    let r = refused.clone();
    with_dom_config(config, page, move |cx, _| {
        let d = &mut *cx.dom;
        let (a, b, c) = (
            d.element_by_id("a").unwrap(),
            d.element_by_id("b").unwrap(),
            d.element_by_id("c").unwrap(),
        );
        let t = d.first_child(a).unwrap();
        let p = d.first_child(c).unwrap();
        for i in 0..100 {
            let (to_t, to_p) = if i % 2 == 0 { (b, b) } else { (a, c) };
            for (into, n) in [(to_t, t), (to_p, p)] {
                if d.insert_before(into, n, None).is_err() {
                    *r.borrow_mut() += 1;
                }
            }
        }
    });
    assert_eq!(*refused.borrow(), 0);
}

#[test]
fn text_written_while_hidden_is_bounded_before_it_is_shown() {
    // Shown by a style change before the next check: nothing at that change charges the text.
    let (rises, _) = rises_on(
        "<div id=d>start</div><div id=h style='display:none'></div><script>s</script>",
        |d| {
            let h = d.element_by_id("h").unwrap();
            d.set_text(h, &"x".repeat(16 << 10)).unwrap();
            d.set_attr(h, "style", "").unwrap();
        },
    );
    assert!(rises.is_empty(), "{rises:?}");
}

#[test]
fn connected_text_moved_into_another_block_is_bounded() {
    // Two blocks of 32 KB; one's text joins the other: a block of 64 KB, which no write made.
    let page: &'static str = Box::leak(
        format!(
            "<div id=a>{}</div><div id=b>{}</div><script>s</script>",
            "x".repeat(32 << 10),
            "y ".repeat(16 << 10)
        )
        .into_boxed_str(),
    );
    let (rises, _) = rises_on(page, |d| {
        let (a, b) = (d.element_by_id("a").unwrap(), d.element_by_id("b").unwrap());
        let t = d.first_child(a).unwrap();
        d.insert_before(b, t, None).unwrap();
    });
    assert!(rises.is_empty(), "{rises:?}");
}

#[test]
fn removing_text_takes_off_only_what_sat_in_the_block() {
    // Text that was not in the parent's block (hidden, or in a block of its own) leaves; then
    // as much text joins the parent's block, which grows by all of it.
    let page: &'static str = Box::leak(
        format!(
            "<div id=d>{}<span id=h style='display:none'>{}</span><div id=n>{}</div></div>\
             <script>s</script>",
            "a ".repeat(8 << 10),
            "b ".repeat(16 << 10),
            "c ".repeat(12 << 10),
        )
        .into_boxed_str(),
    );
    let (rises, _) = rises_on(page, |d| {
        let dv = d.element_by_id("d").unwrap();
        for id in ["h", "n"] {
            let n = d.element_by_id(id).unwrap();
            d.detach(n);
        }
        let t = d.create_text(&"e ".repeat(28 << 10)).unwrap();
        d.insert_before(dv, t, None).unwrap();
    });
    assert!(rises.is_empty(), "{rises:?}");
}

#[test]
fn a_fragments_text_nodes_are_bounded_as_one_line() {
    // 64 runs of 200 bytes without a break, each short alone: in one element they are one
    // line of 12.8 KB, painted whole.
    let (rises, _) = rises_on("<div id=d>start</div><script>s</script>", |d| {
        let dv = d.element_by_id("d").unwrap();
        let f = d.create_fragment().unwrap();
        for _ in 0..64 {
            let t = d.create_text(&"z".repeat(200)).unwrap();
            d.insert_before(f, t, None).unwrap();
        }
        d.insert_before(dv, f, None).unwrap();
    });
    assert!(rises.is_empty(), "{rises:?}");
}

#[test]
fn set_text_on_an_element_is_all_or_nothing() {
    let page = "<div id=d><p>one</p><p>two</p><p>three</p><p>four</p></div><script>s</script>";
    let (res, kids) = on_small(page, |d| {
        // Fill the room, then free ten nodes' worth: enough for the text node and its layout
        // (a new glyph), beside the children it then detaches.
        let mut made = Vec::new();
        while let Ok(n) = d.create_element("i") {
            made.push(n);
        }
        for _ in 0..10 {
            d.release(made.pop().unwrap());
        }
        let div = d.element_by_id("d").unwrap();
        (Some(d.set_text(div, "x")), d.children(div).len())
    });
    assert_eq!((res, kids), (Some(Ok(())), 1));
}

#[test]
fn set_text_on_an_element_that_does_not_fit_leaves_its_children() {
    // A 64 KB word's layout does not fit a 4 MB page: refused, and the element keeps what it
    // had.
    let mut config = Config::default();
    config.limits.page_heap = 4 << 20;
    let seen = Rc::new(RefCell::new((false, 0)));
    let s = seen.clone();
    with_dom_config(
        config,
        "<div id=d><p>one</p><p>two</p></div><script>s</script>",
        move |cx, _| {
            let d = &mut *cx.dom;
            let div = d.element_by_id("d").unwrap();
            let res = d.set_text(div, &"x".repeat(64 << 10));
            *s.borrow_mut() = (res.is_err(), d.children(div).len());
        },
    );
    assert_eq!(*seen.borrow(), (true, 2));
}

#[test]
fn a_script_cut_before_it_ran_stops_every_script() {
    let mut page = String::from(
        "<style>.h{display:none}.h p::before{content:'a'}.h p::after{content:'b'}</style>\
         <body><script>first</script><p>top</p><link rel=stylesheet href=/late.css>\
         <div class=h>",
    );
    // Cheap while hidden; past the budget once shown (a box and two pseudos each).
    for i in 0..900 {
        page += &format!("<p>{i}</p>");
    }
    page += "</div><script src=/s.js></script>";
    let mut net = SiteNet::default()
        .page(URL, &page)
        .page("http://t/late.css", ".h{display:block}")
        .page("http://t/s.js", "second");
    net.hold.insert("http://t/late.css".into());
    net.hold.insert("http://t/s.js".into());
    // Room for the parse with the stylesheet reserve a body `<link>` holds back.
    let mut config = small();
    config.limits.page_heap = 4 << 20;
    let mut b = browser(config, net, Mock::default());
    b.load(URL);
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(
        b.engine.js_reserve(),
        256 << 10,
        "the first cut kept both scripts"
    );
    // The late sheet reveals the section: the next cut drops the second script.
    b.net_mut().release();
    settle(&mut b);
    assert!(b.element_by_id(CUT_SHORT_ID).is_some());
    assert_eq!(calls(&b).any, 0, "no script ran");
}

#[test]
fn run_tasks_gets_what_the_ticks_other_js_left() {
    let host = Mock {
        on_start: Some(Box::new(|_, _| {
            std::thread::sleep(std::time::Duration::from_millis(40))
        })),
        ..Mock::default()
    };
    let b = open(
        Config::default(),
        SiteNet::default().page(URL, "<script>s</script>"),
        host,
        URL,
    );
    let c = calls(&b);
    assert_eq!(c.budgets[0], 0, "the page script took the tick's 30 ms");
    assert!(c.budgets[1..].iter().all(|&ms| ms > 20), "{:?}", c.budgets);
}

#[test]
fn the_charge_leaves_room_for_the_cut_note() {
    let b = with_dom_config(small(), "<p>x</p><script>s</script>", |cx, _| {
        while cx.dom.create_element("i").is_ok() {}
    });
    // The page shows a glyph, so the note's room leaves out the glyph base.
    let used = b.engine.ledger() + b.engine.js_reserve() + crate::cost::note_room(true);
    assert!(used <= 2 << 20, "{used}");
}

// ---- one budget for the page and its scripts (docs/js/j2-design.md, section 4) ----

/// What a host's allocator does: take `bytes` if they fit under the meter's limit.
fn js_alloc(m: &JsMeter, bytes: usize) -> bool {
    let ok = m.fits(bytes);
    if ok {
        m.add(bytes);
    }
    ok
}

/// A host whose `start` runs `f` with the meter.
fn metered(f: impl FnMut(&mut HostCx, &JsMeter) + 'static) -> Mock {
    let meter = JsMeter::default();
    let m = meter.clone();
    let mut f = f;
    Mock {
        on_start: Some(Box::new(move |cx, _| f(cx, &m))),
        meter,
        ..Mock::default()
    }
}

#[test]
fn the_page_and_its_scripts_never_pass_the_budget_together() {
    let seen = Rc::new(RefCell::new((0usize, 0usize, true)));
    let s = seen.clone();
    let host = metered(move |cx, m| {
        // Both sides grow in one turn, in turns, until neither can.
        let mut ok = true;
        loop {
            let js = js_alloc(m, 64 << 10);
            let mut dom = false;
            for _ in 0..50 {
                let limit = m.limit();
                if cx.dom.create_element("i").is_ok() {
                    dom = true;
                    // The JS limit drops with every charge, before JS runs again.
                    ok &= m.limit() + cost::detached_unit() <= limit;
                }
            }
            ok &= m.used() <= m.limit();
            if !js && !dom {
                break;
            }
        }
        let mut s = s.borrow_mut();
        s.0 = m.used();
        s.1 = m.limit() - m.used();
        s.2 = ok;
    });
    let meter = host.meter.clone();
    let page = long_page(4000, "<script>s</script>", false);
    let mut b = open(small(), SiteNet::default().page(URL, &page), host, URL);
    let (used, gap, ok) = *seen.borrow();
    assert!(ok);
    // Neither side can take one more: the sum is the room, never past it.
    assert!(gap < 64 << 10, "{gap}");
    let charge = b.engine.script_charge();
    assert!(used > 0 && charge > 0, "js {used}, dom {charge}");
    // The cut check that follows leaves the scripts their slack: the page is cut for it.
    let room = b.engine.script_room_for_test();
    let js = meter.used();
    assert!(
        charge + js + js_slack(js) <= room,
        "{charge} + {js} + slack > {room}"
    );
    assert!(b.engine.ledger() + js <= 2 << 20);
}

#[test]
fn a_dom_write_is_refused_while_js_holds_the_room_and_taken_after_a_gc() {
    let res = Rc::new(RefCell::new(Vec::new()));
    let r = res.clone();
    let host = metered(move |cx, m| {
        // JS takes all but a node's worth.
        m.add(m.limit() - cost::detached_unit() / 2);
        let mut r = r.borrow_mut();
        r.push(cx.dom.create_element("i").err());
        // The host collects (here: half its heap was garbage) and retries.
        m.set_used(m.used() / 2);
        r.push(cx.dom.create_element("i").err());
    });
    open(
        small(),
        SiteNet::default().page(URL, "<p>x</p><script>s</script>"),
        host,
        URL,
    );
    assert_eq!(*res.borrow(), [Some(DomError::HeapExhausted), None]);
}

#[test]
fn the_hold_back_goes_once_scripts_start() {
    // A page the cut filled: what the cut held back for scripts is theirs once they run.
    let res = Rc::new(RefCell::new((0usize, None)));
    let r = res.clone();
    let host = metered(move |cx, m| {
        let limit = m.limit();
        let made = (0..50)
            .map(|_| cx.dom.create_element("i"))
            .collect::<Vec<_>>();
        *r.borrow_mut() = (limit, made.into_iter().find_map(Result::err));
    });
    let page = long_page(4000, "<script>s</script>", false);
    let b = open(small(), SiteNet::default().page(URL, &page), host, URL);
    let (limit, err) = res.borrow().clone();
    assert_eq!(err, None);
    assert!(limit > 200 << 10, "JS may use {limit} B at start");
    assert_eq!(b.engine.js_reserve(), 0);
    // The cut itself is the one made with the hold-back: nothing shows less than before.
    assert!(shown(&b).is_some());
}

#[test]
fn a_late_image_after_scripts_filled_the_room_fails_soft() {
    let png = {
        use image::ImageEncoder;
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                &[0u8; 300 * 300 * 3],
                300,
                300,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        out
    };
    let host = metered(|_, m| while js_alloc(m, 16 << 10) {});
    let meter = host.meter.clone();
    let mut net = SiteNet::default().page(URL, "<p>x</p><script>s</script><img src=/a.png>");
    net.pages.insert(
        "http://t/a.png".into(),
        Response::new("http://t/a.png", 200, png),
    );
    net.hold.insert("http://t/a.png".into());
    let mut b = browser(small(), net, host);
    b.load(URL);
    for _ in 0..5 {
        b.tick();
    }
    assert!(meter.used() > 1 << 20, "scripts took {}", meter.used());
    b.net_mut().release();
    settle(&mut b);
    // The image did not fit beside the scripts: the grey placeholder, no abort.
    assert!(b.engine.ledger() + meter.used() <= 2 << 20);
    assert!(b.engine.image_bytes() < 300 * 300 * 4);
}

#[test]
fn gc_runs_before_live_js_bytes_would_cut_the_page() {
    let go = Rc::new(RefCell::new(false));
    let g = go.clone();
    let meter = JsMeter::default();
    let m = meter.clone();
    let host = Mock {
        on_tasks: Some(Box::new(move |cx| {
            if std::mem::take(&mut *g.borrow_mut()) {
                // Garbage fills the room, then the page shows a hidden section.
                while js_alloc(&m, 16 << 10) {}
                let h = cx.dom.element_by_id("h").unwrap();
                cx.dom.remove_attr(h, "style");
            }
        })),
        meter,
        gc_frees: true,
        ..Mock::default()
    };
    let mut page =
        String::from("<body><p>top</p><script>s</script><div id=h style=\"display:none\">");
    for i in 0..200 {
        page += &format!("<p>paragraph {i} with a few words</p>");
    }
    let mut b = open(small(), SiteNet::default().page(URL, &page), host, URL);
    assert_eq!(b.element_by_id(CUT_SHORT_ID), None);
    *go.borrow_mut() = true;
    b.tick();
    settle(&mut b);
    assert!(calls(&b).gcs > 0);
    assert_eq!(
        b.element_by_id(CUT_SHORT_ID),
        None,
        "the garbage cost no content"
    );
}

// ---- repeated writes between two cut checks (js-defect-esphome-log-stop) ----

/// A log grown with `innerHTML +=`, `writes` times in one host call, and the ledger and charge
/// after the cut check that follows. Returns the refused writes and the log's length too.
fn log_page(writes: usize, at_once: bool) -> (usize, usize, usize, usize) {
    let refused = Rc::new(RefCell::new((0, 0)));
    let r = refused.clone();
    let line =
        |i: usize| format!("<span class=\"i\">[12:00:{i:02}][I][sensor:042]: state {i}</span>\n");
    let b = with_dom_config(
        small(),
        "<pre id=log></pre><script>s</script>",
        move |cx, _| {
            let d = &mut *cx.dom;
            let log = d.element_by_id("log").unwrap();
            if at_once {
                let all: String = (0..writes).map(line).collect();
                d.set_inner_html(log, &all).unwrap();
                r.borrow_mut().1 = d.inner_html(log).len();
                return;
            }
            for i in 0..writes {
                let old = d.children(log);
                let html = d.inner_html(log) + &line(i);
                if d.set_inner_html(log, &html).is_err() {
                    r.borrow_mut().0 += 1;
                    continue;
                }
                // What the host's sweep does: the old children, unreachable, are freed.
                for c in old {
                    d.release(c);
                }
            }
            r.borrow_mut().1 = d.inner_html(log).len();
        },
    );
    let (refused, html) = *refused.borrow();
    (refused, b.engine.ledger(), b.engine.script_charge(), html)
}

#[test]
fn a_log_grown_by_inner_html_in_one_call_is_charged_as_written_at_once() {
    // 140 lines fit the small page with room for a copy (a `pre` of 300 held 1.6 MB on
    // wasm32): each write's new copy is charged its layout (about 6 KB a line) beside the old
    // one, which is laid out until it goes. With `shadow-dom` (bigger node slots) the room ends
    // at about 165 lines, without it past 200. Written one at a time in one call, every write
    // re-parses the whole log. Before settling, the charge kept every copy (`fresh` never
    // shrinks between cut checks) and the writes were refused early.
    let (refused, ledger, charge, html) = log_page(140, false);
    assert_eq!(refused, 0);
    let (_, ledger1, charge1, html1) = log_page(140, true);
    assert_eq!(html, html1);
    // Three nodes a line.
    let nodes = 420;
    // The same tree: the same layout term and charge; the slab term differs by the slots the
    // re-parses left emptied.
    let slab = (ledger - charge) as isize - (ledger1 - charge1) as isize;
    assert_eq!(charge, charge1);
    assert!(
        (0..=(2 * nodes * cost::SLOT) as isize).contains(&slab),
        "{ledger} {charge} vs {ledger1} {charge1}"
    );
}

#[test]
fn a_refused_inner_html_write_leaves_the_charge_as_it_was() {
    // Before, the old children came back as `fresh` charge: the JS limit dropped with every
    // refused write, to 0, and the page's scripts ran out of memory.
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    let host = metered(move |cx, m| {
        let d = &mut *cx.dom;
        let log = d.element_by_id("log").unwrap();
        let big = "<b>x</b>".repeat(9000);
        let mut s = s.borrow_mut();
        for _ in 0..3 {
            let before = m.limit();
            let r = d.set_inner_html(log, &big);
            s.push((r, before, m.limit()));
        }
    });
    let page = format!(
        "<pre id=log>{}</pre><script>s</script>",
        "<i>line</i>\n".repeat(200)
    );
    open(small(), SiteNet::default().page(URL, &page), host, URL);
    for (r, before, after) in seen.borrow().iter() {
        assert_eq!(*r, Err(DomError::HeapExhausted));
        assert_eq!(before, after);
    }
}

#[test]
fn facade_creates_stop_at_dom_nodes_slots() {
    let made = Rc::new(RefCell::new(Vec::new()));
    let m = made.clone();
    let mut config = Config::default();
    config.limits.dom_nodes = 600;
    with_dom_config(config, "<p>x</p><script>s</script>", move |cx, _| {
        let d = &mut *cx.dom;
        let mut held = Vec::new();
        while let Ok(n) = d.create_text("t") {
            held.push(n);
        }
        let mut m = m.borrow_mut();
        m.push(held.len());
        // Freed slots are taken again, and no more.
        for n in held.drain(..100) {
            d.release(n);
        }
        let mut again = 0;
        while d.create_text("t").is_ok() {
            again += 1;
        }
        m.push(again);
    });
    let made = made.borrow();
    // The page's own nodes took the first slots.
    assert!((550..600).contains(&made[0]), "{made:?}");
    assert_eq!(made[1], 100);
}

// ---- modules and inserted scripts (feature `js-modules`) ----

#[cfg(feature = "js-modules")]
mod modules {
    use super::*;

    fn host() -> Mock {
        Mock {
            modules: true,
            ..Mock::default()
        }
    }

    #[test]
    fn module_scripts_are_handed_over_and_nomodule_ones_skipped() {
        let page = r#"<script>one</script>
            <script type="module" src="/old/m.js"></script>
            <script type="module">inline</script>
            <script nomodule>legacy</script>
            <script>two</script>"#;
        let net = SiteNet::default()
            .page(URL, page)
            .redirect("http://t/old/m.js", "http://t/new/m.js")
            .page("http://t/new/m.js", "module");
        let b = open(Config::default(), net, host(), URL);
        assert_eq!(sources(&b), ["one", "module", "inline", "two"]);
        let s = &calls(&b).started[0];
        assert_eq!(
            s.iter().map(|s| s.module).collect::<Vec<_>>(),
            [false, true, true, false]
        );
        // A module's imports resolve against where redirects led.
        assert_eq!(s[1].src.as_deref(), Some("http://t/new/m.js"));
        // Without the host's say-so, as before.
        let net = SiteNet::default()
            .page(URL, page)
            .redirect("http://t/old/m.js", "http://t/new/m.js")
            .page("http://t/new/m.js", "module");
        let b = open(Config::default(), net, Mock::default(), URL);
        assert_eq!(sources(&b), ["one", "legacy", "two"]);
    }

    #[test]
    fn a_page_with_only_module_scripts_runs_them_and_holds_the_reservation() {
        let page = r#"<p>x</p><script type="module">m</script>"#;
        let b = open(
            Config::default(),
            SiteNet::default().page(URL, page),
            host(),
            URL,
        );
        assert_eq!(sources(&b), ["m"]);
        let b = open(
            Config::default(),
            SiteNet::default().page(URL, page),
            Mock::default(),
            URL,
        );
        assert_eq!(calls(&b).any, 0);
    }

    #[test]
    fn a_module_lost_to_the_cut_stops_every_script() {
        let page = long_page(4000, "<script type=\"module\">late</script>", true);
        let b = open(small(), SiteNet::default().page(URL, &page), host(), URL);
        assert!(calls(&b).started.is_empty());
    }

    #[test]
    fn scripts_js_inserts_are_reported_once_when_ready() {
        let got = Rc::new(RefCell::new(Vec::<String>::new()));
        let g = got.clone();
        let mut mock = host();
        mock.on_start = Some(Box::new(move |cx, _| {
            let d = &mut *cx.dom;
            let body = d.body().unwrap();
            let names = |d: &mut dyn Dom| {
                let ready = d.inserted_scripts();
                ready
                    .iter()
                    .map(|&n| d.attr(n, "id").unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            // A src set before it is inserted.
            let a = d.create_element("script").unwrap();
            d.set_attr(a, "id", "a").unwrap();
            d.set_attr(a, "src", "/a.js").unwrap();
            g.borrow_mut().push(names(d));
            d.insert_before(body, a, None).unwrap();
            g.borrow_mut().push(names(d));
            // Inserted empty, then a src.
            let b = d.create_element("script").unwrap();
            d.set_attr(b, "id", "b").unwrap();
            d.insert_before(body, b, None).unwrap();
            g.borrow_mut().push(names(d));
            d.set_attr(b, "src", "/b.js").unwrap();
            // Inserted empty, then text.
            let c = d.create_element("script").unwrap();
            d.set_attr(c, "id", "c").unwrap();
            d.insert_before(body, c, None).unwrap();
            d.set_text(c, "code").unwrap();
            // Inside a fragment.
            let f = d.create_fragment().unwrap();
            let e = d.create_element("script").unwrap();
            d.set_attr(e, "id", "e").unwrap();
            d.set_text(e, "code").unwrap();
            d.insert_before(f, e, None).unwrap();
            d.insert_before(body, f, None).unwrap();
            g.borrow_mut().push(names(d));
            // Moving a script that ran does not run it again; markup never runs.
            d.insert_before(body, a, None).unwrap();
            d.set_inner_html(body, "<script id=x>never</script>")
                .unwrap();
            let p = d.parse_fragment("<script id=y>never</script>").unwrap();
            d.insert_before(body, p, None).unwrap();
            // Never inserted.
            let n = d.create_element("script").unwrap();
            d.set_attr(n, "src", "/n.js").unwrap();
            g.borrow_mut().push(names(d));
        }));
        let b = open(
            Config::default(),
            SiteNet::default().page(URL, "<script>s</script>"),
            mock,
            URL,
        );
        drop(b);
        assert_eq!(*got.borrow(), ["", "a", "", "b,c,e", ""]);
    }

    #[test]
    fn script_fetches_follow_the_src_rule() {
        let ids = Rc::new(RefCell::new(Vec::new()));
        let i = ids.clone();
        let mut mock = host();
        mock.on_start = Some(Box::new(move |cx, _| {
            let mut i = i.borrow_mut();
            for u in [
                "/m.js",
                "http://cdn.example/lib.js",
                "http://t/away.js",
                "data:text/javascript,1",
            ] {
                i.push((u, cx.net.fetch_script(u)));
            }
        }));
        let net = SiteNet::default()
            .page(URL, "<script>s</script>")
            .page("http://t/m.js", "m")
            .page("http://cdn.example/lib.js", "lib")
            .redirect("http://t/away.js", "http://cdn.example/lib.js");
        let mut b = browser(Config::default(), net, mock);
        b.load(URL);
        settle(&mut b);
        for _ in 0..5 {
            b.tick();
        }
        let ids = ids.borrow();
        let ok: Vec<_> = ids
            .iter()
            .filter(|(_, r)| r.is_ok())
            .map(|(u, _)| *u)
            .collect();
        assert_eq!(
            ok,
            ["/m.js", "http://cdn.example/lib.js", "http://t/away.js"]
        );
        let c = calls(&b);
        let body = |u: &str| {
            let id = *ids
                .iter()
                .find(|(v, _)| *v == u)
                .unwrap()
                .1
                .as_ref()
                .unwrap();
            c.responses
                .iter()
                .find(|(i, _)| *i == id)
                .and_then(|(_, r)| r.as_ref().ok())
                .map(|r| (r.url.clone(), String::from_utf8_lossy(&r.body).into_owned()))
        };
        assert_eq!(body("/m.js"), Some(("http://t/m.js".into(), "m".into())));
        // Another origin, and a redirect to one, answer: code is not data.
        assert_eq!(
            body("http://t/away.js").unwrap().0,
            "http://cdn.example/lib.js"
        );
        let sent = b
            .net()
            .log
            .iter()
            .find(|r| r.url == "http://cdn.example/lib.js")
            .unwrap();
        assert_eq!(sent.initiator.as_deref(), Some(URL));
        assert_eq!(sent.max_bytes, Limits::default().script_bytes);
    }
}

#[test]
fn hiding_a_subtree_of_script_made_nodes_after_a_tap_does_not_panic() {
    // A script-made node, a tap, then a later task hides its ancestor: the damage pass
    // must not ask a node for a position through a layout parent that is gone.
    let page = "<section id=s><div id=f></div>\
        <button id=b style='width:200px;height:50px'>go</button></section><script>s</script>";
    let tapped = Rc::new(RefCell::new(false));
    let (t1, t2) = (tapped.clone(), tapped.clone());
    let host = Mock {
        on_start: Some(Box::new(|cx, _| {
            let f = cx.dom.element_by_id("f").unwrap();
            let label = cx.dom.create_element("label").unwrap();
            let text = cx.dom.create_text("User").unwrap();
            cx.dom.insert_before(label, text, None).unwrap();
            cx.dom.insert_before(f, label, None).unwrap();
        })),
        on_event: Some(Box::new(move |_, ev| {
            if ev.kind == EventKind::Click {
                *t1.borrow_mut() = true;
            }
            false
        })),
        on_tasks: Some(Box::new(move |cx| {
            if *t2.borrow() {
                let s = cx.dom.element_by_id("s").unwrap();
                cx.dom.set_attr(s, "hidden", "").unwrap();
            }
        })),
        ..Mock::default()
    };
    let mut b = open(
        Config::default(),
        SiteNet::default().page(URL, page),
        host,
        URL,
    );
    tap(&mut b, "b");
    for _ in 0..30 {
        b.tick();
    }
}

#[test]
fn a_rect_query_after_hiding_a_subtree_of_script_made_nodes_does_not_panic() {
    let page = "<section id=s><div id=f></div>        <button id=b style='width:200px;height:50px'>go</button></section><script>s</script>";
    let tapped = Rc::new(RefCell::new(false));
    let label = Rc::new(RefCell::new(None));
    let (t1, t2, l1, l2) = (tapped.clone(), tapped.clone(), label.clone(), label.clone());
    let host = Mock {
        on_start: Some(Box::new(move |cx, _| {
            let f = cx.dom.element_by_id("f").unwrap();
            let el = cx.dom.create_element("label").unwrap();
            let text = cx.dom.create_text("User").unwrap();
            cx.dom.insert_before(el, text, None).unwrap();
            cx.dom.insert_before(f, el, None).unwrap();
            *l1.borrow_mut() = Some(el);
        })),
        on_event: Some(Box::new(move |_, ev| {
            if ev.kind == EventKind::Click {
                *t1.borrow_mut() = true;
            }
            false
        })),
        on_tasks: Some(Box::new(move |cx| {
            if *t2.borrow() {
                let s = cx.dom.element_by_id("s").unwrap();
                cx.dom.set_attr(s, "hidden", "").unwrap();
                let el = l2.borrow().unwrap();
                for h in [
                    el,
                    s,
                    cx.dom.element_by_id("f").unwrap(),
                    cx.dom.element_by_id("b").unwrap(),
                ] {
                    let _ = cx.dom.border_box(h);
                }
            }
        })),
        ..Mock::default()
    };
    let mut b = open(
        Config::default(),
        SiteNet::default().page(URL, page),
        host,
        URL,
    );
    tap(&mut b, "b");
    for _ in 0..30 {
        b.tick();
    }
}

// ---- <noscript> (the HTML spec's scripting flag) ----

/// Where scripts may run, `<noscript>` is raw text and not rendered, and what it holds is not
/// fetched; where they may not (policy `Off`, an origin not listed), it is markup and shown.
#[test]
fn noscript_is_raw_hidden_text_when_scripts_may_run_and_markup_when_not() {
    let page = "<head><noscript><link rel=stylesheet href=/ns.css></noscript></head>\
                <body style=margin:0><noscript><p id=n style=margin:0>Turn on scripts</p></noscript>\
                <p id=after style=margin:0>after</p><script>one</script></body>";
    let policies = [
        (ScriptPolicy::All, true),
        (ScriptPolicy::Off, false),
        (ScriptPolicy::Origins(vec!["http://other".into()]), false),
    ];
    for (scripts, on) in policies {
        let net = SiteNet::default()
            .page(URL, page)
            .page("http://t/ns.css", "p { color: red }");
        let config = Config {
            scripts: scripts.clone(),
            ..Config::default()
        };
        let b = open(config, net, Mock::default(), URL);
        let doc = b.engine.doc().unwrap();
        assert_eq!(b.element_by_id("n").is_none(), on, "{scripts:?}");
        let noscript = doc.query_selector("body noscript").unwrap().unwrap();
        let ns = doc.get_node(noscript).unwrap();
        let want = match on {
            true => "<p id=n style=margin:0>Turn on scripts</p>",
            false => "Turn on scripts",
        };
        assert_eq!(ns.text_content(), want, "{scripts:?}");
        let after = doc.get_element_by_id("after").unwrap();
        let y = doc.get_node(after).unwrap().final_layout().location.y;
        assert_eq!(y == 0.0, on, "{scripts:?}: #after at {y}");
        let css = b.net().urls().iter().any(|u| u.ends_with("/ns.css"));
        assert_eq!(css, !on, "{scripts:?}");
    }
}

/// The page's own CSS cannot show `<noscript>` where scripts run: an `!important` rule and an
/// `!important` inline style both lose to the hiding rule (a user-origin `!important`, which
/// only the UA's own `!important` rules outrank).
#[test]
fn page_css_cannot_show_noscript_where_scripts_run() {
    let page = "<head><style>noscript { display: block !important; height: 40px }</style></head>\
                <body style=margin:0><noscript>sheet</noscript>\
                <noscript style='display: block !important; height: 40px'>inline</noscript>\
                <p id=after style=margin:0>after</p><script>one</script></body>";
    let b = open(
        Config::default(),
        SiteNet::default().page(URL, page),
        Mock::default(),
        URL,
    );
    let doc = b.engine.doc().unwrap();
    let after = doc.get_element_by_id("after").unwrap();
    let y = doc.get_node(after).unwrap().final_layout().location.y;
    assert_eq!(y, 0.0, "a noscript was laid out");
}

// ---- shadow DOM (feature `shadow-dom`; docs/js/shadow-dom.md) ----

#[cfg(feature = "shadow-dom")]
mod shadow {
    use super::*;

    /// The size of a node's box after the last layout.
    fn size(b: &B, h: NodeHandle) -> (f32, f32) {
        let doc = b.engine.doc().unwrap();
        let s = doc
            .get_node(crate::dom::id_of(h))
            .unwrap()
            .final_layout()
            .size;
        (s.width, s.height)
    }

    #[test]
    fn the_facade_attaches_roots_and_reads_the_light_tree() {
        let seen = Rc::new(RefCell::new(Vec::<bool>::new()));
        let r = seen.clone();
        let _b = with_dom(
            r#"<body><div id=h><p id=light>light</p></div>text<script>s</script></body>"#,
            move |cx, _| {
                let d = &mut *cx.dom;
                let mut r = r.borrow_mut();
                let h = d.element_by_id("h").unwrap();
                let light = d.element_by_id("light").unwrap();
                let root = d.attach_shadow(h, true).unwrap();
                // One root per element; only elements host one.
                r.push(d.attach_shadow(h, false) == Err(DomError::Hierarchy));
                r.push(d.attach_shadow(root, true) == Err(DomError::Hierarchy));
                r.push(d.attach_shadow(d.document(), true) == Err(DomError::Hierarchy));
                // A root is a fragment without a tag or parent; the host keeps its light children.
                r.push(d.kind(root) == Some(NodeKind::Fragment) && d.tag(root).is_none());
                r.push(d.parent(root).is_none());
                r.push(d.shadow_root(h) == Some(root) && d.shadow_host(root) == Some(h));
                r.push(d.shadow_root(light).is_none() && d.shadow_host(h).is_none());
                r.push(d.children(h) == [light]);
                // Content of the tree; ids stay out of the document, selectors stay in the tree.
                d.set_inner_html(
                    root,
                    "<slot id=sl></slot><b id=inner class=x>in</b><i>two</i>",
                )
                .unwrap();
                let slot = d.query_selector(root, "slot").unwrap().unwrap();
                let inner = d.query_selector(root, "b").unwrap().unwrap();
                r.push(d.children(root).len() == 3 && d.parent(inner) == Some(root));
                r.push(d.element_by_id("inner").is_none());
                r.push(d.query_selector(d.document(), "b").unwrap().is_none());
                r.push(d.query_selector(h, "b").unwrap().is_none());
                r.push(d.query_selector(h, "p").unwrap() == Some(light));
                r.push(d.closest(inner, "div").unwrap().is_none());
                r.push(d.closest(inner, ".x").unwrap() == Some(inner));
                r.push(d.text(root) == "intwo");
                r.push(d.is_connected(root) && d.is_connected(inner));
                // Slots and the composed path.
                r.push(d.assigned_nodes(slot, false) == [light]);
                r.push(d.assigned_slot(light) == Some(slot));
                r.push(d.composed_parent(light) == Some(slot));
                r.push(d.composed_parent(slot) == Some(root));
                r.push(d.composed_parent(root) == Some(h));
                r.push(d.composed_parent(h) == d.parent(h));
                r.push(d.take_slot_changes().contains(&slot));
                r.push(d.take_slot_changes().is_empty());
                // A root is neither moved nor cloned.
                r.push(d.insert_before(d.body().unwrap(), root, None) == Err(DomError::Hierarchy));
                r.push(d.clone_node(root, true) == Err(DomError::Hierarchy));
                d.detach(root);
                r.push(d.shadow_host(root) == Some(h) && d.parent(root).is_none());
                r.push(!d.release(root));
                r.push(d.matches(root, "*") == Ok(false));
            },
        );
        let seen = seen.borrow();
        assert!(!seen.is_empty());
        for (i, ok) in seen.iter().enumerate() {
            assert!(ok, "check {i} of {seen:?}");
        }
        assert_eq!(seen.len(), 30);
    }

    #[test]
    fn sheets_defined_and_custom_states_restyle_the_host() {
        let page = r#"<body style="margin:0"><x-a id=a></x-a><x-a id=b></x-a>
            <x-a id=c></x-a><script>s</script></body>"#;
        let sheets = Rc::new(RefCell::new(Vec::<bool>::new()));
        let r = sheets.clone();
        let b = with_dom(page, move |cx, _| {
            let d = &mut *cx.dom;
            let mut r = r.borrow_mut();
            let (a, bb, c) = (
                d.element_by_id("a").unwrap(),
                d.element_by_id("b").unwrap(),
                d.element_by_id("c").unwrap(),
            );
            let sheet = d.sheet_new().unwrap();
            d.sheet_replace(
                sheet,
                ":host{display:block;height:10px} :host(:defined){width:50px} \
                 :host(:state(on)){height:30px}",
            )
            .unwrap();
            for h in [a, bb, c] {
                let root = d.attach_shadow(h, true).unwrap();
                r.push(d.adopt_sheets(root, &[sheet]).is_ok());
            }
            d.set_defined(a, true);
            d.set_custom_state(a, "on", true);
            d.set_custom_state(bb, "on", true);
            d.set_custom_state(bb, "on", false);
            // Not a root or the document: nowhere to adopt.
            r.push(d.adopt_sheets(a, &[sheet]) == Err(DomError::Hierarchy));
            // Replacing the sheet reaches every adopter, and its second use after release fails.
            d.sheet_release(sheet);
            r.push(d.sheet_replace(sheet, "").is_err());
            r.push(d.adopt_sheets(d.document(), &[sheet]).is_err());
        });
        assert!(
            sheets.borrow().iter().all(|&ok| ok),
            "{:?}",
            sheets.borrow()
        );
        let h = |id| b.element_by_id(id).unwrap();
        let w = f32::from(Config::default().width);
        assert_eq!(size(&b, h("a")), (50.0, 30.0));
        // Undefined, state cleared again: the block's full width, the base height.
        assert_eq!(size(&b, h("b")), (w, 10.0));
        assert_eq!(size(&b, h("c")), (w, 10.0));
    }

    #[test]
    fn a_shadow_tree_is_counted_with_its_host() {
        let layout = |script: bool| {
            let b = with_dom(
                "<body><div id=h></div><script>s</script></body>",
                move |cx, _| {
                    if !script {
                        return;
                    }
                    let d = &mut *cx.dom;
                    let h = d.element_by_id("h").unwrap();
                    let root = d.attach_shadow(h, true).unwrap();
                    d.set_inner_html(root, &"<p>x</p>".repeat(10)).unwrap();
                },
            );
            (
                cost::layout_cost(b.engine.doc().unwrap()),
                b.engine.ledger(),
            )
        };
        let (plain, plain_ledger) = layout(false);
        let (with, with_ledger) = layout(true);
        // Ten boxes (2910 B each) and their text, besides the root's own weight.
        assert!(with >= plain + 10 * 2910, "{plain} -> {with}");
        assert!(
            with_ledger > plain_ledger,
            "{plain_ledger} -> {with_ledger}"
        );
    }

    #[test]
    fn releasing_a_detached_host_frees_its_shadow_tree() {
        let seen = Rc::new(RefCell::new(Vec::<bool>::new()));
        let r = seen.clone();
        let b = with_dom("<body><script>s</script></body>", move |cx, _| {
            let d = &mut *cx.dom;
            let mut r = r.borrow_mut();
            let host = d.create_element("div").unwrap();
            let root = d.attach_shadow(host, false).unwrap();
            d.set_inner_html(root, "<p>a</p><p>b<i>c</i></p>").unwrap();
            let inner = d.query_selector_all(root, "p, i").unwrap();
            let light = d.create_element("span").unwrap();
            d.insert_before(host, light, None).unwrap();
            // The root is no detached root of its own; the host's charge covers its tree.
            r.push(!d.is_connected(root) && !d.release(root));
            r.push(d.release(host));
            r.push(!d.exists(host) && !d.exists(root) && !d.exists(light));
            r.push(inner.iter().all(|&n| !d.exists(n)));
            // The same, a host and its tree connected, detached and released.
            let host = d.create_element("div").unwrap();
            let root = d.attach_shadow(host, true).unwrap();
            d.set_inner_html(root, "<p>a</p>").unwrap();
            d.insert_before(d.body().unwrap(), host, None).unwrap();
            r.push(d.is_connected(root));
            d.detach(host);
            r.push(!d.is_connected(root));
            r.push(d.release(host) && !d.exists(root));
        });
        assert_eq!(seen.borrow().len(), 7);
        assert!(seen.borrow().iter().all(|&ok| ok), "{:?}", seen.borrow());
        // Nothing of it is charged or kept in the slab.
        assert_eq!(b.engine.script_charge(), 0);
        let live = b.engine.doc().unwrap().tree().len();
        let plain = open(
            Config::default(),
            SiteNet::default().page(URL, "<body><script>s</script></body>"),
            Mock::default(),
            URL,
        );
        assert_eq!(live, plain.engine.doc().unwrap().tree().len());
    }

    /// A page whose hosts hold slotted content and a form.
    fn tap_page() -> (B, Rc<RefCell<Vec<NodeHandle>>>) {
        let handles = Rc::new(RefCell::new(Vec::new()));
        let hs = handles.clone();
        let host = Mock {
            on_start: Some(Box::new(move |cx, _| {
                let d = &mut *cx.dom;
                let h = d.element_by_id("h").unwrap();
                let root = d.attach_shadow(h, true).unwrap();
                d.set_inner_html(
                    root,
                    "<div id=w style='width:300px;height:80px'><slot></slot></div>\
                     <form id=f><button id=sb type=submit style='display:block;width:90px;height:30px'>go</button></form>",
                )
                .unwrap();
                let slot = d.query_selector(root, "slot").unwrap().unwrap();
                let w = d.query_selector(root, "#w").unwrap().unwrap();
                let f = d.query_selector(root, "form").unwrap().unwrap();
                let sb = d.query_selector(root, "button").unwrap().unwrap();
                let s = d.element_by_id("s").unwrap();
                *hs.borrow_mut() = vec![h, root, w, slot, s, f, sb];
            })),
            ..Mock::default()
        };
        let page = r#"<body style="margin:0;font:20px sans-serif">
            <form id=o action="/o"><x-a id=h style="display:block"><b id=s style="display:block;height:40px">slotted</b></x-a></form>
            <script>s</script></body>"#;
        let c = Config {
            keyboard: false,
            ..Config::default()
        };
        let b = open(c, SiteNet::default().page(URL, page), host, URL);
        (b, handles)
    }

    fn tap_at(b: &mut B, at: Point) {
        b.touch(TouchEvent::Down(at));
        b.touch(TouchEvent::Up(at));
        settle(b);
    }

    #[test]
    fn a_tap_on_slotted_content_dispatches_along_the_composed_path() {
        let (mut b, handles) = tap_page();
        let [h, root, w, slot, s, ..] = handles.borrow()[..] else {
            panic!("handles");
        };
        let at = b.engine.center(s);
        tap_at(&mut b, at);
        let c = calls(&b);
        let click = c
            .events
            .iter()
            .position(|e| e.0 == EventKind::Click)
            .expect("a click");
        assert_eq!(c.events[click].1, s, "{:?} {:?}", c.events, c.paths[click]);
        // The slotted node, its slot, the tree's nodes, the root, then the host and above.
        let path = &c.paths[click];
        let tail = &path[path.len() - 5..];
        assert_eq!(tail, [h, root, w, slot, s].as_slice(), "{path:?}");
    }

    #[test]
    fn a_submit_in_a_shadow_tree_goes_to_its_own_form_and_not_across_the_boundary() {
        let (mut b, handles) = tap_page();
        let [h, root, _, _, _, f, sb] = handles.borrow()[..] else {
            panic!("handles");
        };
        let at = b.engine.center(sb);
        tap_at(&mut b, at);
        let c = calls(&b);
        let submit: Vec<_> = (c.events.iter().enumerate())
            .filter(|(_, e)| e.0 == EventKind::Submit)
            .collect();
        // Only the form in the shadow tree, not the light form around the host.
        assert_eq!(submit.len(), 1, "{:?}", c.events);
        assert_eq!(submit[0].1.1, f);
        let path = &c.paths[submit[0].0];
        let n = path.len();
        assert_eq!(&path[n - 3..], [h, root, f].as_slice(), "{path:?}");
    }
}

// ---- the measured check's review fixes (ADR 0026, 0030) ----

#[test]
fn a_typing_burst_after_a_delete_is_recounted_before_it_is_refused() {
    // Keystrokes with no tick between: once the page is full, a delete frees room that only a
    // recount sees. The recount before a refusal counts the field as it is now, with and
    // without scripts.
    for page in ["<input id=i><script>s</script>", "<input id=i>"] {
        let mut config = Config::default();
        config.limits.page_heap = 4 << 20;
        let mut b = with_dom_config(config, page, |_, _| {});
        tap(&mut b, "i");
        let len = |b: &B| {
            b.value(b.element_by_id("i").unwrap())
                .map_or(0, |v| v.len())
        };
        let mut refused = false;
        for _ in 0..400 {
            let before = len(&b);
            b.text_input(&"word ".repeat(40));
            if len(&b) == before {
                refused = true;
                break;
            }
        }
        assert!(
            refused,
            "{page}: the field never filled the page ({} B)",
            len(&b)
        );
        let full = len(&b);
        for _ in 0..200 {
            b.key(Key::Backspace);
        }
        b.text_input("x");
        assert_eq!(len(&b), full - 200 + 1, "{page}");
        b.tick();
        assert!(
            b.engine.ledger() <= 4 << 20,
            "{page}: {} B",
            b.engine.ledger()
        );
    }
}

#[test]
fn refused_keystrokes_do_not_collect_at_each() {
    let mut config = Config::default();
    config.limits.page_heap = 4 << 20;
    let mut b = with_dom_config(config, "<input id=i><script>s</script>", |_, _| {});
    tap(&mut b, "i");
    let len = |b: &B| {
        b.value(b.element_by_id("i").unwrap())
            .map_or(0, |v| v.len())
    };
    for _ in 0..400 {
        let before = len(&b);
        b.text_input(&"word ".repeat(40));
        b.tick();
        if len(&b) == before {
            break;
        }
    }
    let gcs = calls(&b).gcs;
    for _ in 0..50 {
        b.text_input(&"word ".repeat(40));
    }
    let more = calls(&b).gcs - gcs;
    assert!(more <= 1, "{more} collections for 50 refused keystrokes");
}

#[test]
fn typed_text_stays_charged_through_a_check_that_waits_for_a_collection() {
    let meter = JsMeter::default();
    let host = Mock {
        meter: meter.clone(),
        ..Mock::default()
    };
    let mut page = String::from("<input id=i><script>s</script>");
    for i in 0..200 {
        page += &format!("<p>paragraph {i} with a few words</p>");
    }
    let mut b = open(small(), SiteNet::default().page(URL, &page), host, URL);
    tap(&mut b, "i");
    b.text_input("hello");
    let typed = b.engine.typed_charge();
    assert!(typed > 0);
    // Live JS bytes take the page's room: the check waits for a collection.
    meter.set_used(meter.limit());
    b.engine.resolve_for_test();
    assert_eq!(b.engine.typed_charge(), typed, "typed text uncharged");
}
