//! The documents `createHTMLDocument` and `DOMParser` make (docs/js/web-apis.md): detached,
//! inert trees in the page's arena that answer as documents.

use embedded_browser::{Config, ScriptHost};

use super::super::HostOptions;
use super::Page;

const PAGE: &str = "<p id=x>x</p><script>0</script>";

fn requests(p: &Page) -> Vec<String> {
    p.b.net().requests.iter().map(|r| r.url.clone()).collect()
}

fn asked(p: &Page, path: &str) -> usize {
    requests(p).iter().filter(|u| u.ends_with(path)).count()
}

#[test]
fn a_made_document_has_the_shape_of_a_document() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = document.implementation.createHTMLDocument('t');
         console.log(doc.nodeType, doc.nodeName, doc.documentElement.tagName, doc.head.tagName,
                     doc.body.tagName, doc.title, doc.URL, doc.documentURI, doc.readyState,
                     doc.defaultView, doc.childNodes.length, doc.firstChild === doc.documentElement,
                     doc.children.length, doc.parentNode, doc instanceof Document);
         console.log(doc.documentElement.parentNode === doc, doc.body.ownerDocument === doc,
                     doc.documentElement.ownerDocument === doc, document.body.ownerDocument === document,
                     document.documentElement.parentNode === document);
         doc.title = 'u'; console.log(doc.title, doc.head.querySelector('title').textContent);",
    );
    assert_eq!(
        got,
        [
            "9 #document HTML HEAD BODY t about:blank about:blank complete null 1 true 1 null true",
            "true true true true true",
            "u u"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_made_document_without_a_title_has_none() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = document.implementation.createHTMLDocument();
         console.log(JSON.stringify(doc.title), doc.head.children.length);",
    );
    assert_eq!(got, ["\"\" 0"], "{:?}", p.lines());
}

#[test]
fn jquery_parse_html_pattern() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = document.implementation.createHTMLDocument('');
         const base = doc.createElement('base'); base.href = document.location.href;
         doc.head.appendChild(base);
         doc.body.innerHTML = '<div id=a><img src=/jq.png></div><span class=c></span>';
         console.log(doc.body.children.length, doc.head.children.length,
                     doc.getElementById('a').tagName, document.getElementById('a'),
                     doc.querySelectorAll('div, span').length, doc.getElementsByTagName('img').length,
                     doc.getElementsByClassName('c').length, document.getElementsByTagName('img').length,
                     doc.querySelector('#x'), doc.getElementById('x'));",
    );
    assert_eq!(got, ["2 2 DIV null 2 1 1 0 null null"], "{:?}", p.lines());
    p.settle();
    assert_eq!(asked(&p, "/jq.png"), 0, "{:?}", requests(&p));
}

#[test]
fn dom_parser_places_head_and_body_content() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = new DOMParser().parseFromString(
           '<!doctype html><title>T</title><meta name=a><p id=a>hi</p><b>x</b>', 'text/html');
         console.log(doc.nodeType, doc.documentElement.tagName, doc.head.children.length,
                     doc.head.firstChild.tagName, doc.body.children.length, doc.body.firstChild.id,
                     doc.title, doc.getElementById('a').textContent, document.getElementById('a'),
                     doc.body.ownerDocument === doc, doc instanceof Document, doc.URL,
                     doc.querySelector('p').parentNode === doc.body);
         const bare = new DOMParser().parseFromString('<p>only</p>', 'text/html');
         console.log(bare.head.children.length, bare.body.innerHTML, bare.title === '');",
    );
    assert_eq!(
        got,
        [
            "9 HTML 2 TITLE 2 a T hi null true true about:blank true",
            "0 <p>only</p> true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn dom_parser_parses_other_types_as_html_and_warns_once() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "for (const t of ['text/xml', 'image/svg+xml', 'application/xhtml+xml', 'bogus', undefined]) {
           const d = new DOMParser().parseFromString('<p id=q>hi</p>', t);
           console.log(d.nodeType, d.body.firstChild.id);
         }",
    );
    assert_eq!(got, ["9 q"; 5], "{:?}", p.lines());
    let warns = p.lines().iter().filter(|l| l.contains("DOMParser")).count();
    assert_eq!(warns, 1, "{:?}", p.lines());
}

#[test]
fn dom_parser_keeps_the_html_head_and_body_attributes() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const d = new DOMParser().parseFromString(
           '<!doctype html><html lang=\"en\" class=\"x\"><head id=h><title>T</title></head><body class=\"b\" data-k=v>hi</body></html>', 'text/html');
         console.log(d.documentElement.lang, d.documentElement.className, d.body.className,
                     d.body.getAttribute('data-k'), d.head.id, d.title, d.body.textContent, d.head.children.length);
         const e = new DOMParser().parseFromString('<p class=z>x</p>', 'text/html');
         console.log(JSON.stringify(e.documentElement.className), e.body.firstChild.className);
         const f = new DOMParser().parseFromString('<!doctype html><!-- c --> <HTML data-q=\"a>b\" id=r><p>x</p>', 'text/html');
         console.log(f.documentElement.getAttribute('data-q'), f.documentElement.id, f.body.firstChild.tagName);",
    );
    assert_eq!(
        got,
        ["en x b v h T hi 1", "\"\" z", "a>b r P"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn nodes_in_a_made_document_are_connected_to_it() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = new DOMParser().parseFromString('<div id=a><b>x</b></div>', 'text/html');
         const a = doc.getElementById('a'), made = doc.createElement('i');
         console.log(doc.isConnected, a.isConnected, a.firstChild.isConnected, doc.body.isConnected,
                     made.isConnected, a.getRootNode() === doc);
         doc.body.appendChild(made);
         const out = a.removeChild(a.firstChild);
         console.log(made.isConnected, out.isConnected, document.body.isConnected,
                     document.createElement('p').isConnected);
         document.body.appendChild(a);
         console.log(a.isConnected, a.getRootNode() === document);",
    );
    assert_eq!(
        got,
        [
            "true true true true false true",
            "true false true false",
            "true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn made_documents_make_nodes_and_move_them() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = document.implementation.createHTMLDocument('t');
         const e = doc.createElement('em'); e.textContent = 'a';
         const ns = doc.createElementNS('http://www.w3.org/1999/xhtml', 'i');
         const t = doc.createTextNode('t'), c = doc.createComment('c'), f = doc.createDocumentFragment();
         f.append(e, ns, t, c);
         doc.body.appendChild(f);
         console.log(doc.body.childNodes.length, doc.body.innerHTML, e.ownerDocument === doc);
         document.body.appendChild(e);
         console.log(e.ownerDocument === document, doc.body.contains(e), document.body.lastChild === e);
         try { document.body.appendChild(doc); console.log('no error'); } catch (x) { console.log(x.name); }
         try { doc.body.appendChild(document); console.log('no error'); } catch (x) { console.log(x.name); }",
    );
    assert_eq!(
        got,
        [
            "4 <em>a</em><i />t true",
            "true false true",
            "HierarchyRequestError",
            "HierarchyRequestError"
        ],
        "{:?}",
        p.lines()
    );
}

#[cfg(feature = "js-dom-traversal")]
#[test]
fn made_documents_import_and_adopt() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = document.implementation.createHTMLDocument('t');
         doc.body.innerHTML = '<b id=m>m</b>';
         const moved = document.importNode(doc.getElementById('m'), true);
         document.body.appendChild(moved);
         const adopted = doc.adoptNode(document.getElementById('x'));
         doc.body.appendChild(adopted);
         console.log(moved.ownerDocument === document, doc.body.contains(doc.getElementById('m')),
                     adopted.ownerDocument === doc, document.getElementById('x'), doc.getElementById('x') === adopted);
         try { document.importNode(doc, true); console.log('no error'); } catch (x) { console.log(x.name); }",
    );
    assert_eq!(
        got,
        ["true true true null true", "NotSupportedError"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn images_in_made_documents_load_only_in_the_page() {
    for parsed in [false, true] {
        let mut p = Page::open("<div id=host></div><script>0</script>");
        let make = if parsed {
            "new DOMParser().parseFromString('<img id=i src=/a.png><img srcset=\"/s.png 2x\"><picture><source srcset=/p.webp><img src=/q.png></picture>', 'text/html')"
        } else {
            "document.implementation.createHTMLDocument('')"
        };
        p.run(&format!(
            "globalThis.doc = {make};
             if (!doc.getElementById('i')) doc.body.innerHTML = '<img id=i src=/a.png><img srcset=\"/s.png 2x\"><picture><source srcset=/p.webp><img src=/q.png></picture>';
             const o = doc.createElement('img'); o.src = '/made.png'; doc.body.appendChild(o);
             const c = doc.getElementById('i').cloneNode(true);"
        ));
        p.settle();
        assert!(
            requests(&p)
                .iter()
                .all(|u| !u.ends_with(".png") && !u.ends_with(".webp")),
            "parsed={parsed}: {:?}",
            requests(&p)
        );
        p.run("document.getElementById('host').appendChild(doc.getElementById('i'))");
        p.settle();
        assert_eq!(
            asked(&p, "/a.png"),
            1,
            "parsed={parsed}: {:?}",
            requests(&p)
        );
        assert_eq!(asked(&p, "/s.png"), 0);
        p.run("document.getElementById('host').appendChild(doc.querySelector('picture').cloneNode(true))");
        p.settle();
        // The picture's chosen source is the one that loads.
        assert_eq!(
            asked(&p, "/p.webp"),
            1,
            "parsed={parsed}: {:?}",
            requests(&p)
        );
    }
}

#[test]
fn stylesheets_in_made_documents_neither_load_nor_style_the_page() {
    for parsed in [false, true] {
        let mut p = Page::open("<p id=p>x</p><script>0</script>");
        let before = p.run("console.log(getComputedStyle(document.getElementById('p')).color)");
        let make = if parsed {
            "new DOMParser().parseFromString('<style>p, body, html {color: red !important}</style><link rel=stylesheet href=/inert.css><p>q</p>', 'text/html')"
        } else {
            "document.implementation.createHTMLDocument('')"
        };
        p.run(&format!(
            "globalThis.doc = {make};
             doc.head.insertAdjacentHTML('beforeend', '<style>p, body, html {{color: red !important}}</style><link rel=stylesheet href=/inert2.css>');
             doc.body.innerHTML = '<style>p {{color: red !important}}</style><p>in doc</p>';
             const s = doc.createElement('style'); s.textContent = 'p {{color: red !important}}'; doc.head.appendChild(s);
             const l = doc.createElement('link'); l.rel = 'stylesheet'; l.href = '/inert3.css'; doc.head.appendChild(l);"
        ));
        p.settle();
        let after = p.run("console.log(getComputedStyle(document.getElementById('p')).color)");
        assert_eq!(before, after, "parsed={parsed}");
        assert!(
            requests(&p).iter().all(|u| !u.contains("inert")),
            "parsed={parsed}: {:?}",
            requests(&p)
        );
        // Moved into the page, the style applies.
        p.run("document.head.appendChild(doc.head.querySelector('style') || doc.body.querySelector('style'))");
        p.settle();
        let moved = p.run("console.log(getComputedStyle(document.getElementById('p')).color)");
        assert_ne!(
            before, moved,
            "parsed={parsed}: a style moved into the page applies"
        );
    }
}

#[test]
fn a_parsed_script_moved_into_the_page_does_not_run() {
    for parsed in [false, true] {
        let mut p = Page::open("<div id=host></div><script>0</script>");
        let make = if parsed {
            "new DOMParser().parseFromString('<script>console.log(\"head ran\")</script><script src=/s.js></script><p>x</p><script>console.log(\"body ran\")</script>', 'text/html')"
        } else {
            "document.implementation.createHTMLDocument('')"
        };
        p.run(&format!(
            "globalThis.doc = {make};
             doc.body.innerHTML += '<script>console.log(\"inner ran\")</script><script src=/s2.js></script>';
             const h = document.getElementById('host');
             for (const s of [...doc.querySelectorAll('script')]) h.appendChild(s);
             "
        ));
        p.settle();
        assert!(!p.has("ran"), "parsed={parsed}: {:?}", p.lines());
        assert_eq!(
            asked(&p, "/s.js") + asked(&p, "/s2.js"),
            0,
            "{:?}",
            requests(&p)
        );
    }
}

#[test]
fn a_script_made_by_a_made_document_runs_once_it_is_in_the_page() {
    // Without `js-modules` no script made by script runs at all; with it, createElement does.
    if !cfg!(feature = "js-modules") {
        return;
    }
    let mut p = Page::open("<div id=host></div><script>0</script>");
    p.run(
        "const doc = document.implementation.createHTMLDocument('');
         const s = doc.createElement('script'); s.textContent = 'console.log(\"made ran\")';
         doc.body.appendChild(s);
         document.getElementById('host').appendChild(s);",
    );
    p.settle();
    assert!(p.has("made ran"), "{:?}", p.lines());
}

#[test]
fn a_made_document_survives_its_own_garbage_and_is_kept_by_its_nodes() {
    let mut p = Page::open(PAGE);
    p.run(
        "globalThis.keep = document.implementation.createHTMLDocument('k').body;
         keep.innerHTML = '<p id=in>x</p>';",
    );
    p.b.host_mut().gc();
    let got = p.run(
        "console.log(keep.ownerDocument.nodeType, keep.ownerDocument.getElementById('in').tagName,
                     keep.ownerDocument.body === keep)",
    );
    assert_eq!(got, ["9 P true"], "{:?}", p.lines());
}

#[test]
fn ten_thousand_made_documents_are_reclaimed() {
    let mut p = Page::open(PAGE);
    p.run("for (let i = 0; i < 100; i++) document.implementation.createHTMLDocument('w').body.innerHTML = '<i>x</i>';");
    p.b.host_mut().gc();
    let start = p.b.host().meter().unwrap().used();
    for _ in 0..10 {
        let got = p.run(
            "for (let i = 0; i < 1000; i++) {
               const d = i % 2 ? document.implementation.createHTMLDocument('t')
                               : new DOMParser().parseFromString('<p>a</p>', 'text/html');
               d.body.appendChild(d.createElement('b'));
             }
             console.log('batch')",
        );
        assert_eq!(got, ["batch"], "{:?}", p.lines());
    }
    p.settle();
    p.b.host_mut().gc();
    p.settle();
    p.b.host_mut().gc();
    let end = p.b.host().meter().unwrap().used();
    assert!(end < start + (64 << 10), "{start} -> {end}");
    assert!(p.b.host().is_running(), "{:?}", p.lines());
    assert!(!p.has("uncaught"), "{:?}", p.lines());
}

#[test]
fn held_made_documents_reach_the_page_budget_and_are_refused_cleanly() {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut p = Page::with_config(PAGE, HostOptions::default(), config);
    let got = p.run(
        "const held = []; let refused = null;
         try {
           for (let i = 0; i < 100000; i++) {
             const d = i % 2 ? document.implementation.createHTMLDocument('t')
                             : new DOMParser().parseFromString('<p>a</p><p>b</p>', 'text/html');
             held.push(d);
           }
         } catch (e) { refused = e.name; }
         console.log(refused !== null, held.length > 10)",
    );
    assert_eq!(got, ["true true"], "{:?}", p.lines());
    let meter = p.b.host().meter().unwrap();
    assert!(
        meter.used() <= meter.limit(),
        "{} > {}",
        meter.used(),
        meter.limit()
    );
    assert_eq!(super::super::budget_violations(), 0);
    assert!(p.b.host().is_running());
    let alive = p.run("console.log(document.getElementById('x').textContent)");
    assert_eq!(alive, ["x"], "{:?}", p.lines());
}

#[test]
fn a_huge_parse_from_string_is_refused_by_the_parse_caps() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "try { new DOMParser().parseFromString('<i>'.repeat(200000), 'text/html'); console.log('parsed'); }
         catch (e) { console.log('refused', e.name) }
         try { new DOMParser().parseFromString('<b></b>'.repeat(200000), 'text/html'); console.log('parsed'); }
         catch (e) { console.log('refused', e.name) }
         console.log(document.getElementById('x').textContent)",
    );
    assert!(
        got[0].starts_with("refused") && got[1].starts_with("refused"),
        "{got:?}"
    );
    assert_eq!(got[2], "x");
    assert!(p.b.host().is_running());
}

#[test]
fn a_made_documents_adopted_sheet_does_not_style_the_page() {
    let mut p = Page::open(PAGE);
    let got = p.run(
        "const doc = new DOMParser().parseFromString('<p id=x>in</p>', 'text/html');
         const before = getComputedStyle(document.getElementById('x')).color;
         try { const sh = new CSSStyleSheet(); sh.replaceSync('p { color: red !important }'); doc.adoptedStyleSheets = [sh]; } catch (e) {}
         console.log(getComputedStyle(document.getElementById('x')).color === before);
         doc.adoptedStyleSheets;",
    );
    assert_eq!(got, ["true"], "{:?}", p.lines());
}

/// CSSOM meets inert documents: a detached `<style>` has no sheet to read or enable, on every
/// way of making one, and a page style's old sheet object cannot come back once it is removed.
#[test]
fn a_detached_styles_sheet_is_null_unlisted_and_cannot_be_enabled() {
    for parsed in [false, true] {
        let mut p =
            Page::open("<style id=ps>p { color: red }</style><p id=p>x</p><script>0</script>");
        p.advance(20);
        let make = if parsed {
            "new DOMParser().parseFromString('<p>q</p>', 'text/html')"
        } else {
            "document.implementation.createHTMLDocument('')"
        };
        let got = p.run(&format!(
            "const made = {make}; globalThis.made = made;
             const n0 = document.styleSheets.length;
             const s = made.createElement('style'); made.head.appendChild(s);
             const r = [String(s.sheet)];
             s.textContent = 'p {{ color: blue }}';
             r.push(String(s.sheet));
             made.body.innerHTML = '<style>p {{ color: blue }}</style>';
             r.push(String(made.querySelector('style').sheet));
             made.head.insertAdjacentHTML('beforeend', '<style>p {{ color: blue }}</style>');
             r.push(String(made.querySelector('style').sheet));
             r.push(document.styleSheets.length === n0, document.styleSheets.length);
             console.log(r.join(' '))"
        ));
        assert_eq!(
            got,
            ["null null null null true 1"],
            "parsed={parsed} {:?}",
            p.lines()
        );
    }
    // The page's own style: its sheet object, kept across a removal, stays off.
    let mut p = Page::open("<style id=ps>p { color: red }</style><p id=p>x</p><script>0</script>");
    p.advance(20);
    let color = "getComputedStyle(document.getElementById('p')).color";
    let got = p.run(&format!(
        "const ps = document.getElementById('ps'); const sheet = ps.sheet;
         const c0 = {color};
         ps.remove(); const c1 = {color};
         sheet.disabled = false; const c2 = {color};
         document.head.appendChild(ps); const c3 = {color};
         console.log([c0, c1, c2, c3].join('|'), String(ps.sheet === sheet))"
    ));
    let (colors, _) = got[0].rsplit_once(' ').expect("two fields");
    let c: Vec<&str> = colors.split('|').collect();
    assert_eq!(c[0], "rgb(255, 0, 0)", "{got:?} {:?}", p.lines());
    assert_ne!(c[1], c[0], "a removed style stops applying: {got:?}");
    assert_eq!(
        c[2], c[1],
        "enabling a removed style's sheet changes nothing: {got:?}"
    );
    assert_eq!(c[3], c[0], "re-inserted, it applies again: {got:?}");
}
