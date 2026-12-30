//! Phase 3 (docs/js/j2-design.md section 5): `location`, `history`, storage, `CSS.escape`,
//! XPath, the select and form members, layout reads and focus.

use embedded_browser::fixture::FixtureNet;
use embedded_browser::{Browser, Config};

use super::super::{HostOptions, QuickJsHost};
use super::{MapStore, Page};

#[test]
fn location_reads_the_page_url() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "console.log(location.href, location.origin, location.protocol, location.host, location.hostname,
                     JSON.stringify(location.port), location.pathname, JSON.stringify(location.search),
                     JSON.stringify(location.hash), String(location), document.location === location,
                     window.location === location)",
    );
    assert_eq!(
        got,
        [
            "http://dev.local/ http://dev.local http: dev.local dev.local \"\" / \"\" \"\" http://dev.local/ true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_hash_change_stays_in_the_document_and_history_changes_the_url() {
    let mut p = Page::open("<script>console.log('ran')</script>");
    let got = p.run(
        "location.hash = 'top'; location.href = '#second';
         history.pushState({ a: 1 }, '', '/b?x=1');
         console.log(location.href, history.length, JSON.stringify(history.state));
         history.replaceState({ a: 2 }, '', '/c');
         console.log(location.pathname, history.length, history.state.a);
         try { history.pushState(null, '', 'http://other.example/') } catch (e) { console.log(e.name) }",
    );
    assert_eq!(
        got,
        [
            "http://dev.local/b?x=1 2 {\"a\":1}",
            "/c 2 2",
            "SecurityError"
        ],
        "{:?}",
        p.lines()
    );
    // Nothing loaded: the page's script ran once.
    assert_eq!(p.info().iter().filter(|l| *l == "ran").count(), 1);
}

#[test]
fn setting_href_navigates_and_reload_reloads() {
    let mut p = Page::open("<p id=one>one</p><script>console.log('one ran')</script>");
    p.run("location.href = '/two'");
    p.settle();
    assert!(p.has("two ran"), "{:?}", p.lines());
    assert!(p.run("console.log(location.pathname)") == ["/two"]);
    // `back` goes to the first page again, which reloads itself. `reload` adds a history
    // entry (a deviation: the core's navigation always pushes).
    p.run("history.back()");
    p.settle();
    assert_eq!(
        p.info().iter().filter(|l| *l == "one ran").count(),
        2,
        "{:?}",
        p.lines()
    );
    p.run("location.reload()");
    p.settle();
    assert_eq!(
        p.info().iter().filter(|l| *l == "one ran").count(),
        3,
        "{:?}",
        p.lines()
    );
}

#[test]
fn storage_without_a_store_lives_in_memory_and_session_storage_survives_a_navigation() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "localStorage.setItem('a', '1'); localStorage.setItem('b', 'two'); localStorage.setItem('a', 'one');
         sessionStorage.setItem('s', 'kept');
         console.log(localStorage.length, localStorage.key(0), localStorage.key(1), localStorage.key(2),
                     localStorage.getItem('a'), localStorage.getItem('zz'), sessionStorage.getItem('a'));
         localStorage.removeItem('a');
         console.log(localStorage.length, localStorage.getItem('b'));
         localStorage.clear();
         console.log(localStorage.length)",
    );
    assert_eq!(
        got,
        ["2 a b null one null null", "1 two", "0"],
        "{:?}",
        p.lines()
    );
    p.run("location.href = '/two'");
    p.settle();
    assert_eq!(p.run("console.log(sessionStorage.getItem('s'))"), ["kept"]);
}

/// A page on a store, as the board has one: `localStorage` is one blob per origin.
fn with_store(store: MapStore, url: &str) -> Browser<FixtureNet, MapStore, QuickJsHost> {
    let mut net = FixtureNet::new();
    let ct = [("content-type", "text/html")];
    net.page("http://dev.local/", 200, &ct, b"<p>a</p><script>0</script>");
    net.page(
        "http://other.local/",
        200,
        &ct,
        b"<p>b</p><script>0</script>",
    );
    net.page(
        "http://dev.local:8080/",
        200,
        &ct,
        b"<p>c</p><script>0</script>",
    );
    let mut b = Browser::with_store(Config::default(), net, store)
        .with_scripts(QuickJsHost::new(HostOptions::default()));
    b.set_clock(0.0);
    b.load(url);
    for _ in 0..50 {
        b.tick();
    }
    b
}

fn eval(b: &mut Browser<FixtureNet, MapStore, QuickJsHost>, src: &str) {
    b.host_mut().queue_eval(src);
    b.tick();
}

#[test]
fn local_storage_on_a_store_is_per_origin_and_kept_across_pages() {
    let store = MapStore::default();
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let mut b = with_store(store.clone(), "http://dev.local/");
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    eval(
        &mut b,
        "localStorage.setItem('theme', 'dark'); sessionStorage.setItem('s', '1')",
    );
    // One blob, under a key a store accepts: `[0-9a-z._-]`.
    let keys: Vec<String> = store
        .0
        .borrow()
        .keys()
        .filter(|k| k.starts_with("ls."))
        .cloned()
        .collect();
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(
        keys[0].starts_with("ls.")
            && keys[0]
                .bytes()
                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase() || b".-_".contains(&c)),
        "{keys:?}"
    );
    // Another origin, and the same host on another port, see nothing of it.
    for url in ["http://other.local/", "http://dev.local:8080/"] {
        b.load(url);
        for _ in 0..50 {
            b.tick();
        }
        eval(
            &mut b,
            "console.log('theme', localStorage.getItem('theme'), localStorage.length)",
        );
    }
    // Back on the first origin the value is there, and so is its `sessionStorage`: the host
    // keeps each origin's session across the visits to others.
    b.load("http://dev.local/");
    for _ in 0..50 {
        b.tick();
    }
    eval(
        &mut b,
        "console.log('theme', localStorage.getItem('theme'), sessionStorage.getItem('s'))",
    );
    let lines = log.borrow().clone();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.starts_with("theme"))
            .cloned()
            .collect::<Vec<_>>(),
        ["theme null 0", "theme null 0", "theme dark 1"],
        "{lines:?}"
    );
    // The store may forget it at any time: the page sees an empty area.
    store.0.borrow_mut().retain(|k, _| !k.starts_with("ls."));
    eval(
        &mut b,
        "console.log('after', localStorage.getItem('theme'))",
    );
    assert!(log.borrow().iter().any(|l| l == "after null"));
    // Clearing the last item removes the blob.
    eval(
        &mut b,
        "localStorage.setItem('k', 'v'); localStorage.removeItem('k')",
    );
    assert!(!store.0.borrow().keys().any(|k| k.starts_with("ls.")));
}

#[test]
fn an_area_stops_at_64_kb_and_says_so() {
    for store in [Some(MapStore::default()), None] {
        let lines = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let l = lines.clone();
        let script = "
          let n = 0, err = '';
          try { for (;;) { localStorage.setItem('k' + n, 'x'.repeat(1000)); n++; } } catch (e) { err = e.name }
          let total = 0; for (let i = 0; i < localStorage.length; i++) total += localStorage.key(i).length + localStorage.getItem(localStorage.key(i)).length;
          localStorage.setItem('k0', 'y'.repeat(100));
          console.log('quota', err, n, total <= 65536, total > 60000, localStorage.getItem('k0').length);";
        match store {
            Some(s) => {
                let mut b = with_store(s, "http://dev.local/");
                b.set_logger(move |line| l.borrow_mut().push(line.message));
                eval(&mut b, script);
            }
            None => {
                let mut p = Page::open("<p>x</p><script>0</script>");
                p.run(script);
                l.borrow_mut().extend(p.info());
            }
        }
        let got = lines
            .borrow()
            .iter()
            .find(|l| l.starts_with("quota"))
            .cloned();
        assert_eq!(
            got.as_deref(),
            Some("quota QuotaExceededError 61 true true 100"),
            "{:?}",
            lines.borrow()
        );
    }
}

#[test]
fn css_escape_follows_the_specification() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "console.log(CSS.escape('Desk lamp'), CSS.escape('1a'), CSS.escape('-1'), CSS.escape('-'), CSS.escape('a.b#c'),
                     CSS.escape('é_-'), JSON.stringify(CSS.escape('\\u0001x')))",
    );
    assert_eq!(
        got,
        [r#"Desk\ lamp \31 a -\31  \- a\.b\#c é_- "\\1 x""#],
        "{:?}",
        p.lines()
    );
}

#[test]
fn xpath_finds_nothing_and_the_loops_over_it_end() {
    let mut p = Page::open("<div hx-on:click=x></div><script>0</script>");
    let got = p.run(
        "const ex = new XPathEvaluator().createExpression('.//*[@*[starts-with(name(), \"hx-on:\")]]');
         const r = ex.evaluate(document.body); let n = 0; while (r.iterateNext()) n++;
         const d = document.evaluate('//a', document); console.log(n, d.snapshotLength, d.iterateNext())",
    );
    assert_eq!(got, ["0 0 null"], "{:?}", p.lines());
}

#[test]
fn select_value_options_and_selected_index() {
    let mut p = Page::open(
        "<select id=s><option>Auto</option><option value=m>Manual</option><option selected> Off  now </option></select>
         <select id=t><option>One</option><option>Two</option></select><script>0</script>",
    );
    let got = p.run(
        "const s = document.getElementById('s'), t = document.getElementById('t');
         const o = () => [s.value, s.selectedIndex, s.options.map(x => x.selected ? 1 : 0).join('')].join('/');
         console.log(o(), t.value, t.selectedIndex, s.options.length, s.options[2].text, s.options[1].value, s.options[2].index);
         s.value = 'm'; console.log(o());
         s.selectedIndex = 0; console.log(o());
         s.options[1].selected = true; console.log(o());
         s.value = 'nope'; console.log(s.selectedIndex === 0 || s.selectedIndex === -1);
         s.value = 'Auto'; s.dispatchEvent(new Event('change')); console.log(s.value, s instanceof HTMLSelectElement, s.options[0] instanceof HTMLOptionElement)",
    );
    assert_eq!(
        got,
        [
            "Off now/2/001 One 0 3 Off now m 2",
            "m/1/010",
            "Auto/0/100",
            "m/1/010",
            "true",
            "Auto true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_form_answers_to_its_field_names() {
    let mut p = Page::open(
        "<form id=f><input name=a value=1><input id=bid value=2><input type=radio name=r value=x><input type=radio name=r value=y>
           <button name=go>Go</button></form>
         <form id=g name=gname><input name=id value=x><input name=remove><input name=sub value=s></form><script>0</script>",
    );
    let got = p.run(
        "const f = document.getElementById('f');
         f.expando = 5;
         console.log(f.a.value, f.bid.value, f.go.tagName, f.r.length, f.r[1].value, f.nope, f.expando,
                     f.elements.a === f.a, f instanceof HTMLElement, f instanceof HTMLFormElement,
                     typeof f.addEventListener, f.name === '', f.querySelector('input') === f.a);
         f.a.value = '9'; console.log(f.a.value);
         const late = document.createElement('input'); late.name = 'late'; f.appendChild(late); console.log(f.late === late);
         const g = document.getElementById('g');
         console.log(g.id, typeof g.remove, g.name, g.sub.value, typeof g.addEventListener)",
    );
    assert_eq!(
        got,
        [
            "1 2 BUTTON 2 y undefined 5 true true true function true true",
            "9",
            "true",
            // A member wins over a control of the same name; a name that is no member is the
            // control's.
            "g function gname s function"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn layout_reads_focus_and_the_small_globals() {
    let mut p = Page::open(
        "<style>#b{display:block;margin:0;width:120px;height:30px}</style><div id=b>box</div><input id=i><script>0</script>",
    );
    let got = p.run(
        "const r = document.getElementById('b').getBoundingClientRect();
         console.log(r.width, r.height, r.right - r.left, r.bottom - r.top);
         document.getElementById('i').focus(); console.log(document.activeElement.id);
         document.getElementById('i').blur(); console.log(document.activeElement.tagName);
         console.log(navigator.userAgent.includes('embedded-browser'), navigator.onLine, typeof navigator.language);
         requestAnimationFrame(() => console.log('frame'));",
    );
    assert_eq!(
        got,
        ["120 30 120 30", "i", "BODY", "true true string"],
        "{:?}",
        p.lines()
    );
    p.advance(20);
    assert!(p.has("frame"), "{:?}", p.lines());
}

#[test]
fn animation_frame_callbacks_get_the_frame_time() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    p.run(
        "const before = performance.now();
         requestAnimationFrame(t => console.log(typeof t, t >= before, t <= performance.now()));
         setTimeout((a, b) => console.log('args', a, b), 0, 1, 2);",
    );
    p.advance(20);
    assert!(p.has("number true true"), "{:?}", p.lines());
    assert!(p.has("args 1 2"), "{:?}", p.lines());
}

#[test]
fn cancel_animation_frame_still_cancels() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    p.run(
        "const id = requestAnimationFrame(() => console.log('cancelled ran'));
         cancelAnimationFrame(id);
         requestAnimationFrame(() => console.log('kept ran'));",
    );
    p.advance(20);
    assert!(
        p.has("kept ran") && !p.has("cancelled ran"),
        "{:?}",
        p.lines()
    );
}

#[test]
fn node_type_constants_exist() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "console.log(Node.TEXT_NODE, Node.ELEMENT_NODE, document.body.TEXT_NODE, document.body.firstChild.nodeType === Node.ELEMENT_NODE,
                     String(new Event('x')), Object.prototype.toString.call(document.body))",
    );
    assert_eq!(
        got,
        ["3 1 3 true [object Event] [object HTMLBodyElement]"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn tiny_items_are_charged_their_overhead_against_the_quota() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let t = std::time::Instant::now();
    let got = p.run(
        "let n = 0, err = '';
         try { for (let i = 0; i < 60000; i++) { localStorage.setItem(i.toString(36), ''); n++ } } catch (e) { err = e.name }
         console.log(err, n < 1100, n > 500, localStorage.length === n)",
    );
    assert_eq!(
        got,
        ["QuotaExceededError true true true"],
        "{:?}",
        p.lines()
    );
    assert!(t.elapsed().as_secs() < 5);
}

#[test]
fn a_file_page_may_push_state_to_another_file_path() {
    let mut net = FixtureNet::new();
    net.page(
        "file:///sd/a.html",
        200,
        &[("content-type", "text/html")],
        b"<script>try { history.pushState({}, '', '/sd/b.html'); console.log('ok ' + location.href) }
          catch (e) { console.log('threw ' + e.message) }</script>",
    );
    let mut b =
        Browser::new(Config::default(), net).with_scripts(QuickJsHost::new(HostOptions::default()));
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let l = log.clone();
    b.set_logger(move |line| l.borrow_mut().push(line.message));
    b.set_clock(0.0);
    b.load("file:///sd/a.html");
    for _ in 0..50 {
        b.tick();
    }
    assert_eq!(*log.borrow(), ["ok file:///sd/b.html"]);
}

#[test]
fn a_password_field_gives_scripts_its_real_value() {
    let mut p = Page::open("<input id=i type=password value=hunter2><script>0</script>");
    let got = p.run(
        "const i = document.getElementById('i');
         console.log(i.value, i.type);
         i.value = 'pässwörd';
         console.log(i.value, i.value.length);",
    );
    assert_eq!(got, ["hunter2 password", "pässwörd 8"]);
}
