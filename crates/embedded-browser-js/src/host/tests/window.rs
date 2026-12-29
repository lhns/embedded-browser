//! The window's view and the page-level members the failure census found missing
//! (docs/js/web-apis.md): viewport geometry, `screen`, `matchMedia` and its `change`,
//! `resize`, `requestIdleCallback`, `EventTarget`, `document.cookie`, `currentScript`,
//! `getElementsBy*`, `ownerDocument`, the element interfaces React and rustdoc test for.

use std::cell::RefCell;
use std::rc::Rc;

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config, LogLevel};

use super::super::{HostOptions, QuickJsHost};
use super::Page;

#[test]
fn the_window_reports_the_viewport_and_is_its_own_top() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "console.log(innerWidth, innerHeight, outerWidth, scrollX, scrollY, pageYOffset,
                     devicePixelRatio, screen.width, screen.height, screen.availWidth,
                     screen.colorDepth, top === window, parent === window, frames === window,
                     frameElement, document.defaultView === window)",
    );
    assert_eq!(
        got,
        ["1024 600 1024 0 0 0 1 1024 600 1024 24 true true true null true"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn match_media_evaluates_as_media_rules_do() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const q = s => matchMedia(s).matches;
         console.log(q('(min-width: 800px)'), q('(max-width: 800px)'), q('screen'), q('print'),
                     q('(orientation: landscape)'), q('(prefers-color-scheme: dark)'),
                     q('(min-width: 500px) and (max-width: 2000px)'), q('not all'),
                     q('(not-a-feature: 1)'), q('garbage((('), q(''));
         const m = matchMedia('(min-width: 800px)');
         console.log(m.media, m instanceof MediaQueryList, m instanceof EventTarget,
                     typeof m.addListener, m.onchange)",
    );
    assert_eq!(
        got,
        [
            "true false true false true false true false false false true",
            "(min-width: 800px) true true function null"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_resize_fires_resize_and_change_where_the_state_changed() {
    let mut p = Page::open("<script>0</script>");
    p.run(
        "const wide = matchMedia('(min-width: 800px)');
         const narrow = matchMedia('(max-width: 300px)');
         wide.addEventListener('change', e => console.log('wide', e.matches, e.media, wide.matches));
         narrow.onchange = e => console.log('narrow', e.matches);
         const legacy = e => console.log('legacy', e.matches);
         wide.addListener(legacy);
         addEventListener('resize', () => console.log('resize', innerWidth, innerHeight))",
    );
    p.b.resize(600, 400);
    p.b.tick();
    assert_eq!(
        p.info()[p.info().len() - 3..],
        [
            "resize 600 400",
            "wide false (min-width: 800px) false",
            "legacy false"
        ],
        "{:?}",
        p.lines()
    );
    // The same size again: nothing; a change of height only: `resize`, no `change`.
    let before = p.info().len();
    p.run("wide.removeListener(legacy)");
    p.b.resize(600, 400);
    p.b.tick();
    p.b.resize(600, 500);
    p.b.tick();
    p.b.resize(1000, 500);
    p.b.tick();
    assert_eq!(
        p.info()[before..],
        [
            "resize 600 500",
            "resize 1000 500",
            "wide true (min-width: 800px) true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn request_idle_callback_runs_with_a_deadline_and_can_be_cancelled() {
    let mut p = Page::open("<script>0</script>");
    p.run(
        "requestIdleCallback(d => console.log('idle', d.didTimeout,
             d.timeRemaining() > 0 && d.timeRemaining() <= 50, this === window));
         const id = requestIdleCallback(() => console.log('cancelled ran'));
         cancelIdleCallback(id)",
    );
    p.advance(20);
    assert!(p.has("idle false true true"), "{:?}", p.lines());
    assert!(!p.has("cancelled ran"), "{:?}", p.lines());
}

#[test]
fn style_get_property_value_lowercases_standard_names_only() {
    let mut p = Page::open("<div id=a></div><script>0</script>");
    let got = p.run(
        "const s = document.getElementById('a').style;
         s.setProperty('color', 'red'); s.setProperty('--myVar', '5px');
         console.log(s.getPropertyValue('COLOR'), s.getPropertyValue('--myVar'), '[' + s.getPropertyValue('--MYVAR') + ']')",
    );
    assert_eq!(got, ["red 5px []"], "{:?}", p.lines());
}

#[test]
fn style_get_property_value_reads_a_declared_non_ascii_custom_property() {
    let mut p = Page::open("<div id=a style='--café:1'></div><script>0</script>");
    let got = p.run(
        "console.log('[' + document.getElementById('a').style.getPropertyValue('--café') + ']')",
    );
    assert_eq!(got, ["[1]"], "{:?}", p.lines());
}

#[test]
fn idle_deadline_ignores_a_patched_performance_now() {
    let mut p = Page::open("<script>0</script>");
    p.run(
        "performance.now = () => NaN;
         requestIdleCallback(d => { const t = d.timeRemaining(); console.log('left', t > 0 && t <= 50) })",
    );
    p.advance(20);
    assert!(p.has("left true"), "{:?}", p.lines());
}

#[test]
fn is_equal_node_handles_deep_trees() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const deep = n => { const top = document.createElement('div'); let cur = top;
           for (let i = 0; i < n; i++) { const c = document.createElement('div'); cur.appendChild(c); cur = c }
           return [top, cur] };
         const [a, al] = deep(1500), [b, bl] = deep(1500);
         console.log(a.isEqualNode(b));
         bl.setAttribute('x', '1');
         console.log(a.isEqualNode(b));
         al.setAttribute('x', '1');
         console.log(a.isEqualNode(b))",
    );
    assert_eq!(got, ["true", "false", "true"], "{:?}", p.lines());
}

#[test]
fn event_target_is_constructible_and_extendable() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const t = new EventTarget();
         t.addEventListener('ping', e => console.log('t', e.type, e.target === t, this === window));
         t.dispatchEvent(new Event('ping'));
         class Bus extends EventTarget { send() { this.dispatchEvent(new CustomEvent('msg', { detail: 7 })) } }
         const b = new Bus();
         b.addEventListener('msg', function (e) { console.log('bus', e.detail, this === b, b instanceof EventTarget) });
         b.send();
         let hits = 0; addEventListener('ping', () => hits++);
         t.dispatchEvent(new Event('ping'));
         console.log('window hits', hits)",
    );
    assert_eq!(
        got,
        [
            "t ping true true",
            "bus 7 true true",
            "t ping true true",
            "window hits 0"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn current_script_is_the_running_classic_script_only() {
    let mut p = Page::open(
        "<script id=first>console.log('first', document.currentScript.id)</script>
         <script id=second>console.log('second', document.currentScript.id);
           setTimeout(() => console.log('timer', document.currentScript), 0)</script>",
    );
    p.advance(5);
    assert!(p.has("first first"), "{:?}", p.lines());
    assert!(p.has("second second"), "{:?}", p.lines());
    assert!(p.has("timer null"), "{:?}", p.lines());
    let got = p.run("console.log(document.currentScript)");
    assert_eq!(got, ["null"]);
}

#[cfg(feature = "js-modules")]
#[test]
fn an_inserted_script_sees_itself_and_a_module_sees_null() {
    let mut p = Page::open("<script>0</script>");
    p.run(
        "const s = document.createElement('script'); s.id = 'ins';
         s.textContent = 'console.log(\"inserted\", document.currentScript.id)';
         document.body.appendChild(s);
         const m = document.createElement('script'); m.type = 'module';
         m.textContent = 'console.log(\"module\", document.currentScript)';
         document.body.appendChild(m)",
    );
    p.advance(5);
    assert!(p.has("inserted ins"), "{:?}", p.lines());
    assert!(p.has("module null"), "{:?}", p.lines());
}

#[test]
fn elements_by_tag_and_class_and_owner_document() {
    let mut p = Page::open(
        "<div id=a class='x y'><p class=x>1</p><p class='y x z'>2</p><span class=x>3</span></div>
         <p id=out class=y>4</p>text<!--c--><b>5</b><script>0</script>",
    );
    let got = p.run(
        "const ids = l => Array.from(l, e => e.textContent).join('|');
         const a = document.getElementById('a'), out = document.getElementById('out');
         console.log(ids(document.getElementsByTagName('p')), ids(a.getElementsByTagName('P')),
                     document.getElementsByTagName('*').length > 6, ids(a.getElementsByTagName('x y')),
                     ids(document.getElementsByClassName('x')), ids(document.getElementsByClassName(' y  x ')),
                     ids(a.getElementsByClassName('y')), document.getElementsByClassName('').length,
                     ids(document.getElementsByClassName('a\"]')));
         const t = out.nextSibling, c = t.nextSibling;
         console.log(a.ownerDocument === document, t.ownerDocument === document,
                     document.ownerDocument, document.createElement('i').ownerDocument === document,
                     t.nextElementSibling.tagName, c.previousElementSibling.id,
                     out.previousElementSibling.id, c.nextElementSibling.textContent)",
    );
    assert_eq!(
        got,
        [
            "1|2|4 1|2 true  123|1|2|3 123|2 2 0 ",
            "true true null true B out a 5"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn element_interfaces_answer_instanceof() {
    let mut p = Page::open(
        "<iframe></iframe><link rel=x href=/a.css><img alt=x><div></div><script>0</script>",
    );
    let got = p.run(
        "const q = s => document.querySelector(s);
         console.log(q('iframe') instanceof HTMLIFrameElement, q('link') instanceof HTMLLinkElement,
                     q('img') instanceof HTMLImageElement, q('div') instanceof HTMLIFrameElement,
                     q('img') instanceof HTMLElement, String(q('link')),
                     q('div') instanceof HTMLDivElement, document.body instanceof HTMLBodyElement, typeof SVGElement,
                     document.visibilityState, document.hidden, JSON.stringify(document.referrer))",
    );
    assert_eq!(
        got,
        [
            "true true true false true [object HTMLLinkElement] true true function visible false \"\""
        ],
        "{:?}",
        p.lines()
    );
}

type CookieBrowser = Browser<FixtureNet, embedded_browser::NoStore, QuickJsHost>;

/// A page whose response sets a script-visible and an `HttpOnly` cookie.
fn cookie_page() -> (CookieBrowser, Rc<RefCell<Vec<String>>>) {
    let mut net = FixtureNet::new();
    net.page(
        "http://dev.local/",
        200,
        &[
            ("content-type", "text/html"),
            ("set-cookie", "seen=1; Path=/"),
            ("set-cookie", "sid=secret; Path=/; HttpOnly"),
        ],
        b"<script>console.log('cookie', document.cookie)</script>",
    );
    net.page("http://dev.local/check", 200, &[], b"ok");
    let mut b =
        Browser::new(Config::default(), net).with_scripts(QuickJsHost::new(HostOptions::default()));
    let log = Rc::new(RefCell::new(Vec::new()));
    let l = log.clone();
    b.set_logger(move |line| {
        if line.level == LogLevel::Info {
            l.borrow_mut().push(line.message)
        }
    });
    b.set_clock(0.0);
    b.load("http://dev.local/");
    for _ in 0..50 {
        b.tick();
    }
    (b, log)
}

#[test]
fn document_cookie_reads_and_writes_the_jar_but_never_http_only() {
    let (mut b, log) = cookie_page();
    assert_eq!(log.borrow()[0], "cookie seen=1");
    b.host_mut().queue_eval(
        "document.cookie = 'theme=dark; path=/';
         document.cookie = 'sid=stolen';
         document.cookie = 'hidden=1; HttpOnly';
         document.cookie = 'seen=; Max-Age=0';
         console.log(document.cookie);
         fetch('/check')",
    );
    for _ in 0..50 {
        b.tick();
    }
    assert_eq!(log.borrow()[1], "theme=dark", "{:?}", log.borrow());
    // The request carries the script's cookie and the HttpOnly one, which the script did not
    // replace.
    let sent = b
        .net()
        .requests
        .iter()
        .find(|r| r.url.ends_with("/check"))
        .map(|r| {
            r.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        });
    let sent = sent.expect("the fetch was sent");
    assert!(
        sent.contains("theme=dark") && sent.contains("sid=secret"),
        "{sent}"
    );
    assert!(
        !sent.contains("hidden") && !sent.contains("stolen") && !sent.contains("seen"),
        "{sent}"
    );
}

#[test]
fn text_encoder_and_decoder_round_trip_utf8() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const enc = new TextEncoder(), dec = new TextDecoder();
         const b = enc.encode('hé€\u{1F600}');
         console.log(enc.encoding, dec.encoding, b instanceof Uint8Array, b.length, Array.from(b).join(','));
         console.log(dec.decode(b), dec.decode(b.buffer), dec.decode(), dec.decode(new DataView(b.buffer, 1, 2)));
         console.log(dec.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x61, 0xFF])),
                     new TextDecoder('utf-8', { ignoreBOM: true }).decode(new Uint8Array([0xEF, 0xBB, 0xBF])).length);
         const into = new Uint8Array(4);
         console.log(JSON.stringify(enc.encodeInto('a€b', into)), Array.from(into).join(','));
         const s = new TextDecoder();
         console.log(s.decode(new Uint8Array([0xE2, 0x82]), { stream: true }) + '|' +
                     s.decode(new Uint8Array([0xAC]), { stream: true }) + '|' + s.decode());
         const err = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         console.log(err(() => new TextDecoder('latin2')),
                     err(() => new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([0xFF]))),
                     new TextDecoder('UTF8', { fatal: true }).fatal)",
    );
    assert_eq!(
        got,
        [
            "utf-8 utf-8 true 10 104,195,169,226,130,172,240,159,152,128",
            "h\u{e9}\u{20ac}\u{1F600} h\u{e9}\u{20ac}\u{1F600}  \u{e9}",
            "a\u{FFFD} 1",
            "{\"read\":2,\"written\":4} 97,226,130,172",
            "|\u{20ac}|",
            "RangeError TypeError true",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn performance_marks_and_measures() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "performance.mark('a', { startTime: 10, detail: { x: 1 } });
         performance.mark('b', { startTime: 25 });
         const m = performance.measure('a-b', 'a', 'b');
         const o = performance.measure('opt', { start: 'a', duration: 5 });
         console.log(m.entryType, m.startTime, m.duration, o.duration,
                     performance.getEntriesByName('a')[0].detail.x,
                     performance.getEntriesByType('mark').length, performance.getEntries().length,
                     performance.getEntriesByName('a-b', 'mark').length);
         performance.clearMarks('a');
         console.log(performance.getEntriesByType('mark').map(e => e.name).join());
         performance.clearMarks(); performance.clearMeasures();
         console.log(performance.getEntries().length, typeof performance.now());
         try { performance.measure('x', 'nope'); } catch (e) { console.log(e.name); }",
    );
    assert_eq!(
        got,
        ["measure 10 15 5 1 2 4 0", "b", "0 number", "SyntaxError"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn dataset_entries_can_be_deleted_and_tested() {
    let mut p = Page::open("<div id=d data-dpl-id=7 data-x=1></div><script>0</script>");
    let got = p.run(
        "const d = document.getElementById('d');
         console.log('dplId' in d.dataset, 'nope' in d.dataset, delete d.dataset.dplId,
                     d.getAttribute('data-dpl-id'), 'dplId' in d.dataset, d.dataset.x);
         d.style.color = 'red'; delete d.style.color;
         console.log(JSON.stringify(d.style.color), typeof d.scrollTo, d.scrollTo({ top: 5 }))",
    );
    assert_eq!(
        got,
        ["true false true null false 1", "\"\" function undefined"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn element_geometry_namespaces_and_equal_nodes() {
    let mut p = Page::open(
        "<body style='margin:0'><div id=a style='width:120.4px;height:30px;margin-top:10px'></div>
         <svg id=s><g id=g></g><foreignObject><p id=f></p></foreignObject></svg>
         <ul id=l1><li class=x title=t>1</li></ul><ul id=l2><li title=t class=x>1</li></ul>
         <ul id=l3><li class=x>2</li></ul><script>0</script></body>",
    );
    let got = p.run(
        "const $ = id => document.getElementById(id), a = $('a'), root = document.documentElement;
         console.log(a.offsetWidth, a.offsetHeight, a.offsetTop, a.offsetLeft, a.clientWidth,
                     a.clientTop, a.scrollTop, a.offsetParent === document.body, document.body.offsetParent,
                     root.clientWidth, root.clientHeight, root.scrollTop);
         a.scrollTop = 50;
         console.log(a.scrollTop, a.namespaceURI, $('s').namespaceURI === $('g').namespaceURI,
                     $('g').namespaceURI, $('f').namespaceURI);
         const c = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
         $('s').appendChild(c);
         const h = document.createElementNS('http://www.w3.org/1999/xhtml', 'DIV');
         console.log(c.tagName.toLowerCase(), c.namespaceURI, h.tagName, h.namespaceURI);
         console.log($('l1').isEqualNode($('l1').cloneNode(true)), $('l1').isEqualNode($('l2')), a.isEqualNode(a),
                     a.isEqualNode(null), $('l1').firstChild.isEqualNode($('l2').firstChild))",
    );
    assert_eq!(
        got,
        [
            "120 30 10 0 120 0 0 true null 1024 600 0",
            "0 http://www.w3.org/1999/xhtml true http://www.w3.org/2000/svg http://www.w3.org/1999/xhtml",
            "circle http://www.w3.org/2000/svg DIV http://www.w3.org/1999/xhtml",
            "true false true false true",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn measure_takes_navigation_timing_names() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const m = performance.measure('since', 'navigationStart');
         console.log(m.startTime, m.duration >= 0)",
    );
    assert_eq!(got, ["0 true"], "{:?}", p.lines());
}

#[test]
fn legacy_create_event_and_storage_interface() {
    let mut p = Page::open("<div id=d></div><script>0</script>");
    let got = p.run(
        "const d = document.getElementById('d');
         d.addEventListener('ping', e => console.log('got', e.type, e.bubbles, e.cancelable, e.detail));
         const e = document.createEvent('Events');
         console.log(e instanceof Event, JSON.stringify(e.type));
         e.initEvent('ping', true, false);
         d.dispatchEvent(e);
         const c = document.createEvent('CustomEvent');
         c.initCustomEvent('ping', false, true, 7);
         d.dispatchEvent(c);
         console.log(c instanceof CustomEvent, localStorage instanceof Storage,
                     sessionStorage instanceof Storage);
         try { new Storage(); } catch (x) { console.log(x.name); }",
    );
    assert_eq!(
        got,
        [
            "true \"\"",
            "got ping true false undefined",
            "got ping false true 7",
            "true true true",
            "TypeError"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn base_uri_origin_name_and_scripts() {
    let mut p = Page::open("<head><base href='/app/'></head><p>x</p><script>0</script>");
    let got = p.run(
        "console.log(document.baseURI, document.body.baseURI === document.baseURI, origin,
                     JSON.stringify(name), document.scripts.length,
                     new URL('x', document.baseURI).pathname);
         name = 'w'; console.log(window.name)",
    );
    assert_eq!(
        got,
        [
            "http://dev.local/app/ true http://dev.local \"\" 1 /app/x",
            "w"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn create_html_document_makes_a_detached_tree_for_jquery() {
    let mut p = Page::open("<p id=x>x</p><script>0</script>");
    let got = p.run(
        "const doc = document.implementation.createHTMLDocument('t');
         const body = doc.body;
         body.innerHTML = '<form></form><form></form>';
         const el = doc.createElement('base');
         doc.head.appendChild(el);
         console.log(body.childNodes.length, doc.head.firstChild.tagName, doc.title === undefined ? 'u' : 'd',
                     doc.documentElement === doc, doc.head.children.length,
                     document.getElementsByTagName('form').length, document.implementation === document.implementation,
                     document.implementation.hasFeature())",
    );
    assert_eq!(got, ["2 TITLE d false 2 0 true true"], "{:?}", p.lines());
}

#[test]
fn the_views_numbers_and_parent_are_replaceable() {
    let mut p = Page::open("<script>var origin = 1; var scrollY = 'mine';</script>");
    let got = p.run(
        "'use strict';
         parent = 5; devicePixelRatio = 2;
         console.log(origin, scrollY, parent, devicePixelRatio, top === window)",
    );
    assert_eq!(got, ["1 mine 5 2 true"], "{:?}", p.lines());
}

#[test]
fn text_and_comment_are_constructible() {
    let mut p = Page::open("<p id=p></p><script>0</script>");
    let got = p.run(
        "const t = new Text('hi'), c = new Comment(), e = new Text();
         document.getElementById('p').append(t, c);
         console.log(t instanceof Text, t.nodeType, t.data, c.nodeType, JSON.stringify(c.data),
                     JSON.stringify(e.data), document.getElementById('p').textContent)",
    );
    assert_eq!(got, ["true 3 hi 8 \"\" \"\" hi"], "{:?}", p.lines());
}

#[test]
fn document_cookie_follows_the_path_push_state_sets() {
    let (mut b, log) = cookie_page();
    b.host_mut().queue_eval(
        "document.cookie = 'deep=1; path=/app';
         const before = document.cookie;
         history.pushState(null, '', '/app/page');
         console.log('paths', before, '|', document.cookie)",
    );
    for _ in 0..50 {
        b.tick();
    }
    assert!(
        log.borrow()
            .iter()
            .any(|l| l == "paths seen=1 | deep=1; seen=1"),
        "{:?}",
        log.borrow()
    );
}

/// One order in every build (with and without `js-modules`): classic scripts, then `defer`
/// ones; `async` wins over `defer`.
#[test]
fn defer_scripts_run_after_the_classic_ones_and_async_wins() {
    let p = Page::open(
        "<script id=d defer src=/said.js></script>
         <script>console.log('classic a')</script>
         <script id=ad async defer src=/said.js></script>
         <script>console.log('classic b')</script>",
    );
    let said: Vec<_> = p
        .info()
        .into_iter()
        .filter(|l| l.starts_with("said") || l.starts_with("classic"))
        .collect();
    assert_eq!(
        said,
        ["classic a", "said ad", "classic b", "said d"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn event_init_does_not_shadow_the_events_own_members() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const e = new Event('real', { type: 'fake', target: 1, currentTarget: 2, bubbles: true,
                                     extra: 3 });
         const c = new CustomEvent('c', { detail: 7, type: 'x' });
         console.log(e.type, e.target, e.bubbles, e.extra, Object.keys(e).join(),
                     c.type, c.detail)",
    );
    assert_eq!(got, ["real null true 3 extra c 7"], "{:?}", p.lines());
}

#[test]
fn node_value_is_the_data_of_text_and_comments_and_null_elsewhere() {
    // React's hydration compares `textInstance.nodeValue` with its text and commits text
    // updates by assigning it: without it every server text mismatched (error 418/425).
    let mut p = Page::open("<p id=p>hi<!--c--></p><script>0</script>");
    let got = p.run(
        "const p = document.getElementById('p'), t = p.firstChild, c = p.lastChild;
         console.log(t.nodeValue, c.nodeValue, p.nodeValue, document.nodeValue,
                     document.createDocumentFragment().nodeValue, 'nodeValue' in Text.prototype);
         t.nodeValue = 'there'; c.nodeValue = 7; p.nodeValue = 'ignored';
         console.log(t.data, c.data, p.textContent, p.childNodes.length);
         t.nodeValue = null;
         console.log(JSON.stringify(t.data), p.textContent)",
    );
    assert_eq!(
        got,
        ["hi c null null null true", "there 7 there 2", "\"\" "],
        "{:?}",
        p.lines()
    );
}

#[test]
fn link_and_anchor_reflect_their_attributes() {
    // React's container clear reads `link.rel`; routers and preloaders read `href`.
    let mut p = Page::open(
        "<head><base href='/app/'>
         <link id=l rel=Stylesheet href=s.css media=print type=text/css as=style>
         </head><a id=a href='../x?q#f' target=_blank rel=noopener>a</a><a id=b>b</a>
         <script>0</script>",
    );
    let got = p.run(
        "const l = document.getElementById('l'), a = document.getElementById('a'),
               b = document.getElementById('b');
         console.log(l.rel, l.href, l.media, l.type, l.as);
         console.log(a.href, a.target, a.rel, JSON.stringify(b.href), JSON.stringify(b.rel));
         l.rel = 'preload'; a.href = 'https://example.com/'; b.target = '_top';
         console.log(l.getAttribute('rel'), a.getAttribute('href'), a.href, b.getAttribute('target'),
                     a instanceof HTMLAnchorElement)",
    );
    assert_eq!(
        got,
        [
            "Stylesheet http://dev.local/app/s.css print text/css style",
            "http://dev.local/x?q#f _blank noopener \"\" \"\"",
            "preload https://example.com/ https://example.com/ _top true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn attributes_is_a_live_named_node_map() {
    // React 19 clears `<html>`/`<body>` with `for (e = b.attributes; e.length;)
    // b.removeAttributeNode(e[0])`: the map must be one live object.
    let mut p = Page::open("<p id=p class=c data-x=1>x</p><script>0</script>");
    let got = p.run(
        "const p = document.getElementById('p'), a = p.attributes;
         console.log(a === p.attributes, a.length, a[0].name, a[1].value, a[3], a.item(5),
                     a.getNamedItem('nope'), a.getNamedItem('ID').value, a.item(2).name);
         p.setAttribute('title', 't'); p.removeAttribute('class');
         console.log(a.length, Array.from(a, x => x.name).join(), [...a].length);
         const names = []; for (const x of a) names.push(x.name + '=' + x.value);
         console.log(names.join(), '0' in a, 'length' in a, '9' in a);
         a[0] = 'z'; a.length = 0;
         console.log(a.length, a[0].name);
         const at = a[0];
         console.log(at.localName, at.namespaceURI, at.specified, at.ownerElement === p);
         for (; a.length;) p.removeAttributeNode(a[0]);
         console.log(a.length, p.hasAttribute('id'), a[0]);",
    );
    assert_eq!(
        got,
        [
            "true 3 id c undefined null null p data-x",
            "3 id,data-x,title 3",
            "id=p,data-x=1,title=t true true false",
            "3 id",
            "id null true true",
            "0 false undefined"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn remove_attribute_node_returns_the_attr_and_throws_when_absent() {
    let mut p = Page::open("<p id=p class=c>x</p><script>0</script>");
    let got = p.run(
        "const p = document.getElementById('p'), at = p.attributes.getNamedItem('class');
         console.log(p.removeAttributeNode(at) === at, p.hasAttribute('class'));
         try { p.removeAttributeNode(at); console.log('no throw'); }
         catch (e) { console.log(e.name, e instanceof DOMException); }",
    );
    assert_eq!(got, ["true false", "NotFoundError true"], "{:?}", p.lines());
}

#[test]
fn remove_attribute_node_makes_an_attribute_record() {
    let mut p = Page::open("<p id=p class=c>x</p><script>0</script>");
    p.run(
        "globalThis.out = [];
         const p = document.getElementById('p');
         new MutationObserver(rs => rs.forEach(r =>
           out.push(r.type + ':' + r.attributeName + ':' + r.oldValue)))
           .observe(p, { attributes: true, attributeOldValue: true });
         p.removeAttributeNode(p.attributes[1]);",
    );
    let got = p.run("console.log(out.join())");
    assert_eq!(got, ["attributes:class:c"], "{:?}", p.lines());
}

#[test]
fn get_elements_by_name_matches_the_name_attribute_exactly_in_tree_order() {
    let mut p = Page::open(
        "<head><meta name=x content=1></head>
         <body><input id=i name=x><div id=d name=X></div><my-tag id=m name=x></my-tag>
         <p id=n name='x y'><span id=s name=x></span></p><script>0</script></body>",
    );
    let got = p.run(
        "const l = document.getElementsByName('x');
         console.log(l.length, Array.from(l, e => e.tagName.toLowerCase() + (e.id ? '#' + e.id : '')).join());
         console.log(document.getElementsByName('nope').length, document.getElementsByName('').length,
                     document.getElementsByName('x y').length)",
    );
    assert_eq!(
        got,
        ["4 meta,input#i,my-tag#m,span#s", "0 0 1"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn remove_attribute_node_checks_the_attr_and_its_owner() {
    let mut p = Page::open("<p id=p class=c>x</p><p id=q class=d>y</p><script>0</script>");
    let got = p.run(
        "const p = document.getElementById('p'), q = document.getElementById('q');
         const t = (f) => { try { f(); return 'no throw'; }
                            catch (e) { return e.name + ' ' + (e instanceof DOMException); } };
         console.log(t(() => p.removeAttributeNode(q.attributes[0])), p.attributes.length, q.attributes.length);
         console.log(t(() => p.removeAttributeNode({ name: 'id' })), p.id);
         console.log(t(() => p.removeAttributeNode(null)), t(() => p.removeAttributeNode('id')));
         const at = p.attributes.getNamedItem('class');
         p.setAttribute('class', 'z'); console.log(at.value);
         p.removeAttribute('class');
         console.log(t(() => p.removeAttributeNode(at)), at.value);",
    );
    assert_eq!(
        got,
        [
            "NotFoundError true 2 2",
            "TypeError false p",
            "TypeError false TypeError false",
            "z",
            "NotFoundError true z"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn svg_attributes_keep_their_case_and_their_namespaces() {
    let mut p = Page::open(
        "<p id=p ID2=1></p>
         <svg id=s viewBox='0 0 1 1'><a id=a href=h xlink:href=x xml:lang=en></a></svg><script>0</script>",
    );
    let got = p.run(
        "const $ = id => document.getElementById(id), s = $('s'), a = $('a');
         console.log(s.attributes.getNamedItem('viewBox').value, 
                     s.attributes.getNamedItem('viewbox'), s.getAttribute('viewBox'),
                     s.hasAttribute('viewBox'), s.getAttribute('viewbox'));
         console.log($('p').getAttribute('ID2'), $('p').attributes.getNamedItem('ID2').value,
                     $('p').hasAttribute('Id2'));
         console.log(Array.from(a.attributes, x => x.name).join());
         const at = a.attributes;
         const x = at.getNamedItem('xlink:href'), h = at.getNamedItem('href');
         console.log(x.value, x.localName, x.prefix, x.namespaceURI, x.nodeValue, h.value,
                     h.localName, h.prefix, h.namespaceURI);
         console.log(a.getAttributeNS('http://www.w3.org/1999/xlink', 'href'), at.getNamedItem('xml:lang').prefix);
         a.removeAttributeNode(h);
         console.log(Array.from(a.attributes, x => x.name + '=' + x.value).join());
         a.setAttribute('href', 'h2');
         a.removeAttributeNode(a.attributes.getNamedItem('xlink:href'));
         console.log(Array.from(a.attributes, x => x.name + '=' + x.value).join());",
    );
    assert_eq!(
        got,
        [
            "0 0 1 1 null 0 0 1 1 true null",
            "1 1 true",
            "id,href,xlink:href,xml:lang",
            "x href xlink http://www.w3.org/1999/xlink x h href null null",
            "x xml",
            "id=a,xlink:href=x,xml:lang=en",
            "id=a,xml:lang=en,href=h2"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn get_attribute_ns_matches_the_local_name_exactly() {
    let mut p = Page::open(
        "<p id=p data-x=1></p><svg id=s viewBox='0 0 1 1'><a id=a xlink:href=x></a></svg><script>0</script>",
    );
    let got = p.run(
        "const $ = id => document.getElementById(id), xl = 'http://www.w3.org/1999/xlink';
         console.log($('s').getAttributeNS(null, 'viewBox'), $('s').getAttributeNS(null, 'viewbox'),
                     $('p').getAttributeNS(null, 'data-x'), $('p').getAttributeNS(null, 'DATA-X'),
                     $('a').getAttributeNS(xl, 'href'), $('a').getAttributeNS(xl, 'HREF'));
         // A namespace no attribute is in, and a qualified name, find nothing.
         console.log($('p').getAttributeNS('urn:x', 'data-x'), $('a').getAttributeNS('urn:x', 'href'),
                     $('a').getAttributeNS(null, 'xlink:href'), $('p').getAttributeNS('', 'data-x'))",
    );
    assert_eq!(
        got,
        ["0 0 1 1 null 1 null x null", "null null null 1"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn an_attr_is_known_by_its_host_slot_not_its_properties() {
    // A copy or a forgery carries the same visible properties but is not an `Attr` of ours.
    let mut p = Page::open("<p id=p class=c title=t>x</p><script>0</script>");
    let got = p.run(
        "const p = document.getElementById('p'), at = p.attributes[1];
         const t = (f) => { try { f(); return 'no throw'; }
                            catch (e) { return e.name; } };
         const copy = { ...at }, forged = Object.create(Object.getPrototypeOf(at));
         Object.defineProperty(forged, 'ownerElement', { value: p });
         Object.defineProperty(forged, 'name', { value: 'class' });
         console.log(Object.getOwnPropertyNames(at).length, Object.getOwnPropertySymbols(at).length,
                     Object.keys(copy).length);
         console.log(t(() => p.removeAttributeNode(copy)), t(() => p.removeAttributeNode(forged)),
                     t(() => p.removeAttributeNode(Object.create(at))), p.getAttribute('class'));
         console.log(at.name, at.localName, at.prefix, at.namespaceURI, at.specified,
                     at.ownerElement === p, at.value, at.nodeValue);
         at.value = 'd';
         console.log(p.className, t(() => forged.value), p.removeAttributeNode(at) === at,
                     p.hasAttribute('class'), at.value)",
    );
    assert_eq!(
        got,
        [
            "0 0 0",
            "TypeError TypeError TypeError c",
            "class class null null true true c c",
            "d TypeError true false d"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn named_node_map_items_are_read_only_and_not_deletable() {
    let mut p = Page::open("<p id=p class=c>x</p><script>0</script>");
    let got = p.run(
        "const a = document.getElementById('p').attributes;
         const t = (f) => { try { return String(f()); } catch (e) { return e.name; } };
         console.log(delete a[0], delete a[5], a.length, a[0].name);
         console.log(t(() => { 'use strict'; return delete a[0]; }),
                     t(() => { 'use strict'; a[0] = 'z'; }), t(() => { 'use strict'; a.length = 0; }),
                     t(() => { 'use strict'; a[7] = 1; }), a.length, a[0].name);
         console.log(t(() => { a[0] = 'z'; return a[0].name; }), Reflect.set(a, 0, 1))",
    );
    assert_eq!(
        got,
        [
            "false true 2 id",
            "TypeError TypeError TypeError TypeError 2 id",
            "id false"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn navigator_languages_is_one_frozen_list_starting_with_the_language() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const l = navigator.languages;
         console.log(Array.isArray(l), l.join(), l[0] === navigator.language, Object.isFrozen(l),
                     l === navigator.languages, 'languages' in navigator)",
    );
    assert_eq!(got, ["true en true true true true"], "{:?}", p.lines());
}

#[test]
fn noscript_holds_its_markup_as_text_when_scripts_run() {
    let mut p = Page::open(
        "<noscript><p id=n>Turn on <b>scripts</b> &amp; reload</p></noscript><div id=d></div><script>0</script>",
    );
    let got = p.run(
        "const ns = document.querySelector('noscript'), d = document.getElementById('d');
         console.log(document.getElementById('n'), ns.childNodes.length, ns.firstChild.nodeType);
         console.log(ns.textContent, '|', ns.innerHTML);
         d.innerHTML = '<noscript><i id=i>x</i></noscript>';
         console.log(document.getElementById('i'), d.innerHTML)",
    );
    assert_eq!(
        got,
        [
            "null 1 3",
            "<p id=n>Turn on <b>scripts</b> &amp; reload</p> | <p id=n>Turn on <b>scripts</b> &amp; reload</p>",
            "null <noscript><i id=i>x</i></noscript>"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn attr_values_are_live() {
    let mut p = Page::open("<p id=p class=c>x</p><script>0</script>");
    let got = p.run(
        "const p = document.getElementById('p'), at = p.attributes.getNamedItem('class');
         at.value = 'd'; console.log(p.className, at.nodeValue);
         at.nodeValue = 'e'; console.log(p.className, at.value);
         p.className = 'f'; console.log(at.value);",
    );
    assert_eq!(got, ["d d", "e e", "f"], "{:?}", p.lines());
}

#[test]
fn named_node_map_indices_length_and_writes() {
    let mut p = Page::open("<p id=p class=c>x</p><script>0</script>");
    let got = p.run(
        "const p = document.getElementById('p'), a = p.attributes;
         console.log(a['+0'], a['00'], a['1.0'], a[' 1'], a['-1'], a['4294967295'], a[1].name, typeof a['item']);
         try { a.item(); console.log('no throw'); } catch (e) { console.log(e.name); }
         console.log(a.item(undefined).name, a.hasOwnProperty('0'), String(a).length > 0,
                     'toString' in a, a.length);
         a.length = 5; a[0] = 1; a[7] = 1; console.log(a.length, a[0].name, a[7]);
         // Ignored, and a TypeError in strict code (the QuickJS fork applies the throw flags to
         // an exotic refusal).
         for (const f of [() => { 'use strict'; a.length = 0; }, () => { 'use strict'; a[0] = 1; },
                          () => { 'use strict'; a[9] = 1; }]) {
           try { f(); console.log('no throw'); } catch (e) { console.log(e.name); }
         }
         console.log(a.length);",
    );
    assert_eq!(
        got,
        [
            "undefined undefined undefined undefined undefined undefined class function",
            "TypeError",
            "id false true true 2",
            "2 id undefined",
            "TypeError",
            "TypeError",
            "TypeError",
            "2"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn attrs_count_their_strings_on_the_meter_while_they_live() {
    use embedded_browser::ScriptHost;
    let mut p = Page::open("<p id=p>x</p><script>0</script>");
    p.run("document.getElementById('p').setAttribute('data-long', 'v'.repeat(4000))");
    let held = |p: &Page| {
        let host = p.b.host();
        host.meter().expect("a page").used() - host.heap_bytes().expect("a page")
    };
    let used0 = held(&p);
    p.run(
        "const a = document.getElementById('p').attributes;
         window.kept = []; for (let i = 0; i < 200; i++) kept.push(a[1]);",
    );
    let used1 = held(&p);
    assert!(used1 >= used0 + 200 * 4000, "{used0} {used1}");
    p.run("window.kept = null");
    p.b.host_mut().gc();
    p.advance(10_001);
    let used2 = held(&p);
    assert!(used2 + 200 * 4000 <= used1, "{used0} {used1} {used2}");
}
