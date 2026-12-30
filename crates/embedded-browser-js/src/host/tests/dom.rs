//! Chunk 4 (`js-j2-dom-bindings`): wrappers and identity, tree anchors and the sweep, the phase
//! 1 DOM core and events, inline handlers, the stub table, and the dashboard's `render()`.

use embedded_browser::{Config, ScriptHost};

use super::super::HostOptions;
use super::Page;

/// Collects garbage now and sweeps (as the host does every 10 s of engine clock).
fn collect(p: &mut Page) {
    p.b.host_mut().gc();
    p.advance(10_001);
}

#[test]
fn a_node_keeps_one_wrapper_and_its_expandos() {
    let mut p = Page::open(
        "<div id=a class=c><span>x</span></div>
         <script>
           const a = document.getElementById('a');
           a.foo = 1;
           a['htmx-internal-data'] = { n: 2 };
           console.log(a === document.querySelector('.c'), a === document.body.firstElementChild,
                       a.firstChild.parentNode === a, document.body.children[0] === a);
           setTimeout(() => {}, 20_000);
         </script>",
    );
    collect(&mut p);
    p.b.host_mut().gc();
    let p2 = p.run(
        "{ const a = document.getElementById('a'); console.log(a.foo, a['htmx-internal-data'].n) }",
    );
    assert_eq!(p.info()[0], "true true true true");
    assert_eq!(p2, ["1 2"], "{:?}", p.lines());
}

#[test]
fn a_detached_tree_lives_while_any_member_is_reached_and_goes_as_a_whole() {
    let mut p = Page::open(
        "<script>
           let div = document.createElement('div');
           div.foo = 'kept';
           div.innerHTML = '<p><span>s</span></p>';
           globalThis.keep = div.querySelector('span');
           div = null;
           setTimeout(() => {}, 30_000);
         </script>",
    );
    collect(&mut p);
    let lines = p.run(
        "console.log(keep.parentNode.parentNode.foo, keep.getRootNode().foo, keep.isConnected);
         globalThis.keep = null;",
    );
    assert_eq!(lines, ["kept kept false"]);
    let before = p.b.host().wrappers();
    collect(&mut p);
    assert!(
        p.b.host().wrappers() < before,
        "the tree's wrappers were freed"
    );
    assert_eq!(p.b.host().detached_roots(), 0, "{:?}", p.lines());
}

#[test]
fn a_cycle_through_a_listener_does_not_keep_a_detached_tree() {
    // Each turn makes a detached subtree whose listener closes over it; without collecting
    // and sweeping them, their charge passes a 2 MB page's room within the run.
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut p = Page::with_config(
        "<script>
           let n = 0;
           const t = setInterval(() => {
             const d = document.createElement('div');
             d.innerHTML = '<i></i>'.repeat(40);
             d.addEventListener('click', () => d.remove());
             if (++n === 300) { clearInterval(t); console.log('done'); }
           }, 50);
         </script>",
        HostOptions::default(),
        config,
    );
    p.advance(20_000);
    assert!(p.has("done"), "{:?}", p.lines());
    assert!(!p.has("RangeError"), "{:?}", p.lines());
}

#[test]
fn the_tree_and_node_members_read_and_change_the_document() {
    let p = Page::open(
        "<ul id=l><li>a</li><li class='x y'>b</li></ul><p id=t>text</p>
         <table id=tb><tbody><tr><td>1</td></tr><tr><td>2</td></tr></tbody></table>
         <template id=tp><b>t</b></template>
         <form id=f><input name=q value=v><input type=checkbox id=cb checked><button>go</button></form>
         <script>
           const l = document.getElementById('l');
           const li = document.createElement('LI');
           li.textContent = 'c';
           l.appendChild(li);
           l.insertBefore(document.createTextNode('t'), l.firstChild);
           console.log(l.childNodes.length, l.children.length, l.lastChild === li, li.tagName,
                       l.firstChild.nodeType);
           l.removeChild(l.firstChild);
           const b = l.children[1];
           console.log(b.className, b.classList.contains('y'), b.classList.length, b.matches('li.x'),
                       b.closest('ul') === l, b.parentElement === l, l.contains(b), b.contains(l));
           b.classList.add('z'); b.classList.remove('x'); b.classList.toggle('y');
           console.log(b.getAttribute('class'), b.classList.value, b.classList[0]);
           const c2 = li.cloneNode(true);
           l.replaceChild(c2, li);
           console.log(li.isConnected, c2.isConnected, c2.textContent, li.getRootNode() === li);
           l.insertAdjacentHTML('beforeend', '<li id=n>n</li>');
           console.log(l.children[3].id, l.innerHTML.length > 0, c2.nextElementSibling === document.getElementById('n'));
           document.getElementById('n').outerHTML = '<li id=m>m</li>';
           console.log(document.getElementById('n'), document.getElementById('m').textContent);
           l.append('x', document.createElement('li'));
           l.prepend(document.createComment('c'));
           console.log(l.firstChild.nodeType, l.childNodes.length);
           l.replaceChildren();
           console.log(l.childNodes.length, l.firstChild === null);
           const t = document.getElementById('t');
           t.setAttribute('data-entity', 'light.x');
           t.dataset.fooBar = 'q';
           console.log(t.dataset.entity, t.getAttribute('data-foo-bar'), t.hasAttribute('data-foo-bar'),
                       t.attributes.length, t.attributes[0].name);
           t.style.opacity = '0.5';
           t.style.backgroundColor = 'red';
           console.log(t.style.opacity, t.style.cssText.includes('opacity'), t.style.cssText.length > 0);
           t.hidden = true;
           console.log(t.hidden, t.hasAttribute('hidden'));
           console.log(document.getElementById('tb').rows.length, document.getElementById('tp').content.firstChild.tagName,
                       document.getElementById('tp').content === document.getElementById('tp').content);
           const f = document.getElementById('f');
           const q = f.elements.q;
           console.log(f.elements.length, q.value, q.form === f, q.type, document.getElementById('cb').checked,
                       f.querySelector('button').type, f instanceof HTMLFormElement, q instanceof HTMLInputElement,
                       q instanceof HTMLElement, q instanceof Element, q instanceof Node, document.createTextNode('x') instanceof Text);
           q.value = 'w';
           console.log(q.value, document.title === '', document.readyState, document.documentElement.tagName,
                       document.head.tagName);
           const doc = new DOMParser().parseFromString('<p id=pp>x</p><template><i>y</i></template>', 'text/html');
           console.log(doc.body.querySelector('#pp').textContent, doc.querySelector('template').content.firstChild.tagName,
                       doc instanceof DocumentFragment, document instanceof Document);
           const frag = new DocumentFragment();
           frag.append(document.createElement('i'), document.createElement('b'));
           document.body.appendChild(frag);
           console.log(frag.childNodes.length, document.body.lastChild.tagName);
         </script>",
    );
    assert_eq!(
        p.info(),
        [
            "4 3 true LI 3",
            "x y true 2 true true true true false",
            "z z z",
            "false true c true",
            "n true true",
            "null m",
            "8 7",
            "0 true",
            "light.x q true 3 id",
            "0.5 true true",
            "true true",
            "2 B true",
            "3 v true text true submit true true true true true true",
            "w true interactive HTML HEAD",
            "x I false true",
            "0 B",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn events_run_capture_target_then_bubble() {
    let mut p = Page::open(
        "<div id=o><button id=b style='display:block;width:200px;height:80px'>b</button><span id=i>in</span></div>
         <script>
           const log = [];
           const b = document.getElementById('b');
           addEventListener('click', e => log.push('w cap'), true);
           document.addEventListener('click', () => log.push('d cap'), { capture: true });
           document.body.addEventListener('click', e => log.push('body bub ' + (e.currentTarget === document.body)));
           addEventListener('click', e => log.push('w bub ' + (e.currentTarget === window)));
           addEventListener('click', e => console.log(log.splice(0).join(',')));
           b.addEventListener('click', e => log.push('t1'), { once: true });
           const t2 = () => log.push('t2');
           b.addEventListener('click', t2);
           b.addEventListener('click', t2, true);
           b.onclick = e => log.push('prop ' + (e instanceof MouseEvent) + ' ' + e.bubbles);
           document.getElementById('o').addEventListener('custom', e => console.log('custom', e.detail.n, e.target.id, e.bubbles));
           const ok = document.getElementById('i').dispatchEvent(new CustomEvent('custom', { detail: { n: 7 }, bubbles: true }));
           console.log('dispatched', ok);
           const stop = e => { e.stopImmediatePropagation(); console.log('stopped'); };
           window.addEventListener('stopme', stop);
           window.addEventListener('stopme', () => console.log('not reached'));
           window.dispatchEvent(new Event('stopme'));
           b.removeEventListener('click', t2);
         </script>",
    );
    p.tap(50, 40);
    p.tap(50, 40);
    assert_eq!(
        p.info(),
        [
            "custom 7 i true",
            "dispatched true",
            "stopped",
            "w cap,d cap,prop true true,t1,t2,body bub true,w bub true",
            "w cap,d cap,prop true true,t2,body bub true,w bub true",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn inline_handlers_have_their_element_form_and_document_in_scope() {
    let mut p = Page::open(
        "<form id=f><input id=v name=v value=5 style='display:block;width:200px;height:50px'
              onclick=\"console.log(value, name, typeof getElementById, this.id, event.type, form.id)\">
           <input type=hidden name=f2 value=other></form>
         <a id=a href=two style='display:block;width:200px;height:50px' onclick='console.log(\"link\"); return false'>go</a>
         <script>
           console.log(typeof document.getElementById('v').onclick);
           addEventListener('load', () => console.log('load listener'));
         </script>",
    );
    p.tap(50, 25);
    p.tap(50, 75);
    p.settle();
    let info = p.info();
    assert_eq!(
        info,
        [
            "function",
            "load listener",
            "5 v function v click f",
            "link"
        ],
        "{:?}",
        p.lines()
    );
    assert!(
        p.b.url().is_some_and(|u| u == super::URL),
        "return false prevented the link"
    );
}

#[test]
fn body_onload_and_window_onload_run_at_load() {
    let p = Page::open(
        "<body onload=\"console.log('body onload', document.readyState)\"><p>x</p>
         <script>console.log(typeof onload, document.readyState)</script></body>",
    );
    assert_eq!(p.info(), ["function interactive", "body onload complete"]);
}

#[test]
fn unmodelled_apis_are_stubs_that_log_once() {
    let p = Page::open(
        "<p id=p>x</p><script>
           const io = new IntersectionObserver(() => {});
           io.observe(document.getElementById('p'));
           console.log(typeof ResizeObserver, matchMedia('(prefers-color-scheme: dark)').matches,
                       typeof matchMedia('x').addListener, document.body instanceof Blob,
                       ({}) instanceof File, document instanceof ShadowRoot, typeof Foo, typeof window.Foo,
                       getComputedStyle(document.getElementById('p')).color, document.createElement('input').willValidate);
           const el = document.createElement('input');
           console.log(el.checkValidity(), el.selectionStart, typeof el.animate().finished);
         </script>",
    );
    assert_eq!(
        p.info(),
        [
            "function false function false false false undefined undefined rgb(0, 0, 0) false",
            "true null function"
        ],
        "{:?}",
        p.lines()
    );
    let stubs: Vec<_> = p
        .lines()
        .into_iter()
        .filter(|l| l.contains("(stub)"))
        .collect();
    assert_eq!(
        stubs,
        [
            "js: willValidate is not supported (stub)",
            "js: checkValidity is not supported (stub)",
            "js: selectionStart is not supported (stub)",
            "js: Element.animate is not supported (stub)",
        ]
    );
}

#[test]
fn dom_errors_are_dom_exceptions() {
    let p = Page::open(
        "<div id=a><p id=b></p></div><script>
           const a = document.getElementById('a'), b = document.getElementById('b');
           const err = f => { try { f(); return 'none'; } catch (e) { return e.name; } };
           console.log(err(() => b.appendChild(a)), err(() => a.removeChild(document.body)),
                       err(() => a.appendChild('x')), err(() => a.classList.add('')),
                       err(() => a.querySelector('[')), err(() => new HTMLElement()), err(() => Node()));
         </script>",
    );
    assert_eq!(
        p.info(),
        [
            "HierarchyRequestError NotFoundError TypeError SyntaxError SyntaxError TypeError TypeError"
        ],
        "{:?}",
        p.lines()
    );
}

/// The page and its scripts stay within the page budget together while scripts make many
/// wrappers, nodes and strings (docs/js/j2-design.md section 4): the core keeps the JS limit at
/// what the charge leaves, and wrappers count their bytes outside the JS heap on the meter.
#[test]
fn many_wrappers_nodes_and_strings_stay_within_the_shared_budget() {
    let mut config = Config::default();
    config.limits.page_heap = 3 << 20;
    let html = format!(
        "{}<script>
           const keep = [], all = [];
           let refusals = 0;
           for (let round = 0; round < 400; round++) {{
             try {{
               for (const e of document.querySelectorAll('i')) all.push(e);
               const d = document.createElement('div');
               d.setAttribute('data-x', 'y'.repeat(2000));
               document.body.appendChild(d);
               keep.push('z'.repeat(8 << 10));
             }} catch (e) {{ refusals++; if (refusals > 20) break; }}
           }}
           console.log('refused', refusals > 0);
         </script>",
        "<i>x</i>".repeat(300)
    );
    let p = Page::with_config(&html, HostOptions::default(), config);
    assert!(p.has("refused true"), "{:?}", p.lines());
    let meter = p.b.host().meter().unwrap();
    assert!(
        meter.used() <= meter.limit(),
        "{} > {}",
        meter.used(),
        meter.limit()
    );
    assert_eq!(
        super::super::budget_violations(),
        0,
        "a write passed the shared budget"
    );
    assert!(
        p.b.host().wrappers() >= 300,
        "the wrappers are counted: {}",
        p.b.host().wrappers()
    );
}

/// The dashboard's `render()` (testpages/js/dashboard): a template card is cloned, a click
/// listener is added to a button inside the clone, then the card is appended. The listener
/// survives the function and a collection. `fetch` and `WebSocket` are stand-ins here; the corpus
/// tests run the real ones against the fixtures.
#[test]
fn the_dashboard_renders_its_cards_from_the_template_and_their_toggles_work() {
    let index = include_str!("../../../../../testpages/js/dashboard/index.html");
    let body = &index[index.find("<header>").unwrap()..index.find("<script").unwrap()];
    let script = include_str!("../../../../../testpages/js/dashboard/dashboard.js");
    let fixtures = include_str!("../../../../../testpages/js/dashboard/fixtures.json");
    let states = {
        let start = fixtures.find("[\"/api/states\", \"").unwrap() + "[\"/api/states\", \"".len();
        let end = start + fixtures[start..].find("\", \"application/json\"").unwrap();
        fixtures[start..end].replace("\\\"", "\"")
    };
    let html = format!(
        "<style>body{{margin:0}} header,footer{{display:none}} #cards{{display:block;padding:0}}
           .card{{display:block;height:50px;margin:0;padding:0;overflow:hidden}} .card h2,.card p{{display:none}}
           .toggle:not([hidden]){{display:block;width:200px;height:50px;margin:0}}</style>
         {body}
         <script>
           globalThis.WebSocket = class {{ send() {{}} addEventListener() {{}} }};
           globalThis.fetch = (url, opts) => {{
             console.log('fetch', (opts && opts.method) || 'GET', url.replace(location.origin, ''), (opts && opts.body) || '');
             return Promise.resolve({{ ok: true, status: 200, json: () => Promise.resolve({states}) }});
           }};
         </script>
         <script>{script}</script>"
    );
    let mut p = Page::open(&html);
    let cards = p.run(
        "const cards = document.querySelectorAll('#cards .card');
         console.log(cards.length, cards.map(c => c.dataset.entity + '=' + c.querySelector('.state').textContent).join(),
                     cards.map(c => c.querySelector('.toggle').hidden).join(), cards.map(c => c.className).join(),
                     cards[3].style.opacity, cards[0].id)",
    );
    assert_eq!(
        cards,
        [
            "4 sensor.temperature=20.0 °C,light.ceiling=off,switch.fan=on,sensor.humidity=unavailable % \
             true,false,false,true card,card,card on,card 0.5 card-sensor.temperature"
        ],
        "{:?}",
        p.lines()
    );
    collect(&mut p);
    p.tap(50, 75);
    p.settle();
    assert!(
        p.has("fetch POST /api/services/light/toggle {\"entity_id\":\"light.ceiling\"}"),
        "{:?}",
        p.lines()
    );
    assert!(!p.has("uncaught"), "{:?}", p.lines());
}

#[test]
fn template_content_keeps_its_template_while_js_reaches_it() {
    // The core frees a template's content with the template: a wrapper inside the content must
    // keep the (otherwise unreachable) template from the sweep.
    let mut p = Page::open(
        "<script>
           function h(s) { const d = document.createElement('div'); d.innerHTML = '<template>' + s + '</template>'; return d.firstChild.content.firstChild }
           globalThis.kept = h('<b id=k>kept</b>');
           console.log(kept.tagName);
           setTimeout(() => {}, 30_000);
         </script>",
    );
    collect(&mut p);
    collect(&mut p);
    let lines = p.run(
        "document.body.appendChild(kept); console.log(document.getElementById('k').textContent)",
    );
    assert_eq!(p.info()[0], "B");
    assert_eq!(lines, ["kept"], "{:?}", p.lines());
}

#[test]
fn after_skips_its_own_arguments() {
    let p = Page::open(
        "<p id=a></p><p id=b></p><p id=c></p><script>
           const [a, b, c] = ['a', 'b', 'c'].map(i => document.getElementById(i));
           a.after(b, document.createElement('i'));
           const ids = () => [...document.body.children].filter(e => e.tagName !== 'SCRIPT').map(e => e.id || e.tagName).join();
           console.log(ids());
           c.after(c, b);
           console.log(ids());
         </script>",
    );
    assert_eq!(p.info(), ["a,b,I,c", "a,I,c,b"], "{:?}", p.lines());
}

#[test]
fn network_events_are_instances_of_event() {
    let p = Page::open(
        "<script>
           const c = new AbortController();
           c.signal.addEventListener('abort', e => console.log(e instanceof Event, e.type, e.target === c.signal));
           c.abort();
         </script>",
    );
    assert_eq!(p.info(), ["true abort true"], "{:?}", p.lines());
}

/// ESPHome v1's log, without ESPHome (js-defect-esphome-log-stop): every line is appended with
/// `log.innerHTML += ...` and nothing trims it, four lines per server push, and a second
/// handler keeps the page's state. The log grows until the page's budget refuses a write;
/// from then on the appends fail (`RangeError`, uncaught, as in `www.js`), the log stays
/// as it is, and the rest of the page keeps working.
#[test]
fn a_log_appended_with_inner_html_stops_growing_and_the_page_keeps_running() {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut p = Page::with_config(
        r#"<p id=state>0</p><pre id=log></pre>
         <script>
           let n = 0, pushes = 0; const NL = String.fromCharCode(10);
           function line() {
             document.getElementById('log').innerHTML +=
               '<span class="i">[12:00:00][I][sensor:123]: Sending state 21.5 C ' + (n++) + '</span>' + NL;
           }
           setInterval(() => { line(); line(); line(); }, 1000);
           setInterval(() => { document.getElementById('log').innerHTML += 'plain ' + (n++) + NL }, 1000);
           setInterval(() => { document.getElementById('state').textContent = String(++pushes) }, 1000);
         </script>"#,
        HostOptions::default(),
        config,
    );
    let spans = |p: &mut Page| -> usize {
        p.run("console.log(document.querySelectorAll('#log span').length)")[0]
            .parse()
            .unwrap()
    };
    let mut seen = Vec::new();
    for _ in 0..12 {
        p.advance(30_000);
        assert!(
            p.b.host().is_running(),
            "{:?}",
            &p.lines()[p.lines().len().saturating_sub(6)..]
        );
        seen.push(spans(&mut p));
    }
    assert!(
        p.has("page heap exhausted"),
        "the log never filled the page: {seen:?}"
    );
    assert!(!p.has("out of memory"), "{:?}", p.lines());
    assert!(!p.has("scripts stopped"));
    // Bounded: once full, the log no longer grows.
    let end = &seen[seen.len() - 3..];
    assert!(end.iter().all(|&s| s == end[0]), "{seen:?}");
    // The page still follows: the state handler ran to the end.
    let state = p.run("console.log(document.getElementById('state').textContent)");
    assert_eq!(state, ["360"]);
}

/// Thousands of tiny text nodes appended to one element (heap-cap's attached flood): each is
/// charged its run's weight and a bound on its layout as it is written, so the flood ends in a
/// `RangeError` before its layout could pass the budget: the check after it keeps the page
/// whole, and the JS limit never falls under what JS holds.
#[test]
fn an_attached_text_flood_is_refused_before_its_layout_passes_the_budget() {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut p = Page::with_config(
        "<div id=box>x</div><p>after</p>
         <script>
           const box = document.getElementById('box'); let n = 0;
           try { for (;;) { box.appendChild(document.createTextNode(' t' + n)); n++ } }
           catch (e) { console.log(e.name + ' ' + (n < 1500)) }
         </script>",
        HostOptions::default(),
        config,
    );
    p.advance(1000);
    assert!(p.has("RangeError true"), "{:?}", p.lines());
    assert!(
        p.b.element_by_id("embedded-browser-cut-short").is_none(),
        "the flood was cut"
    );
    let meter = p.b.host().meter().unwrap();
    assert!(
        meter.used() <= meter.limit(),
        "{} > {}",
        meter.used(),
        meter.limit()
    );
    assert_eq!(super::super::budget_violations(), 0);
    assert!(!p.has("uncaught"), "{:?}", p.lines());
    assert!(p.b.host().is_running());
}

#[test]
fn class_list_add_and_remove_rewrite_the_attribute() {
    // The update steps always run: `class="a a"` becomes `a`, and an observer sees it.
    let p = Page::open(
        "<p id=p class='a a'>x</p><script>
           const p = document.getElementById('p');
           const seen = [];
           new MutationObserver(rs => seen.push(...rs.map(r => r.attributeName))).observe(p, { attributes: true });
           p.classList.add('a');
           console.log(p.getAttribute('class'));
           p.setAttribute('class', 'b  b');
           p.classList.remove('x');
           console.log(p.getAttribute('class'));
           const q = document.createElement('i');
           q.classList.add(); q.classList.remove('x');
           console.log(q.hasAttribute('class'));
           Promise.resolve().then(() => console.log(seen.join()));
         </script>",
    );
    assert_eq!(
        p.info(),
        ["a", "b", "false", "class,class,class"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn style_writes_update_the_style_attribute_everywhere_it_is_read() {
    let p = Page::open(
        "<div id=d><p id=p>x</p></div><script>
           const p = document.getElementById('p'), d = document.getElementById('d');
           console.log(p.getAttribute('style'), p.hasAttribute('style'));
           p.style.color = 'red';
           console.log(p.getAttribute('style'), p.attributes.length, p.attributes[1].name, p.attributes.getNamedItem('style').value);
           p.style.backgroundColor = 'blue';
           p.style.setProperty('width', '1px');
           console.log(p.getAttribute('style'));
           console.log(d.innerHTML, '|', p.outerHTML);
           console.log(p.cloneNode().getAttribute('style'), Array.from(p.attributes).map(a => a.name).join());
           console.log(document.querySelector('[style*=\"width\"]') === p);
           p.style.removeProperty('width'); p.style.removeProperty('background-color'); p.style.removeProperty('color');
           console.log(JSON.stringify(p.getAttribute('style')), p.hasAttribute('style'), d.innerHTML);
         </script>",
    );
    assert_eq!(
        p.info(),
        [
            "null false",
            "color: red; 2 style color: red;",
            "color: red; background-color: blue; width: 1px;",
            "<p id=\"p\" style=\"color: red; background-color: blue; width: 1px;\">x</p> | <p id=\"p\" style=\"color: red; background-color: blue; width: 1px;\">x</p>",
            "color: red; background-color: blue; width: 1px; id,style",
            "true",
            "\"\" true <p id=\"p\" style=\"\">x</p>",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn style_writes_restyle_by_attribute_selectors() {
    // The attribute follows the declarations with the invalidation of an attribute write.
    let mut p = Page::open(
        "<style>
           p { background-color: rgb(1, 2, 3) }
           p[style] { background-color: rgb(10, 10, 10) }
           p[style*=\"color\"] { background-color: rgb(255, 255, 0) }
           p:not([style]) { margin-top: 5px }
         </style><p id=p>x</p><script>0</script>",
    );
    let got = p.run(
        "const p = document.getElementById('p');
         const bg = () => getComputedStyle(p).backgroundColor + '/' + getComputedStyle(p).marginTop;
         console.log(bg());
         p.style.width = '10px';
         console.log(bg());
         p.style.color = 'red';
         console.log(bg());
         p.style.removeProperty('color');
         console.log(bg());
         p.style.removeProperty('width');
         console.log(bg());",
    );
    assert_eq!(
        got,
        [
            "rgb(1, 2, 3)/5px",
            "rgb(10, 10, 10)/0px",
            "rgb(255, 255, 0)/0px",
            "rgb(10, 10, 10)/0px",
            "rgb(10, 10, 10)/0px",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn style_set_property_takes_a_priority_and_no_ops_stay_no_ops() {
    let p = Page::open(
        "<p id=p>x</p><script>
           const p = document.getElementById('p');
           const seen = [];
           new MutationObserver(rs => seen.push(rs.length)).observe(p, { attributes: true });
           p.style.setProperty('color', 'red', 'important');
           console.log(p.getAttribute('style'));
           p.style.setProperty('color', 'blue');
           console.log(p.getAttribute('style'));
           p.style.setProperty('color', 'blue');
           p.style.setProperty('color', 'green', 'bogus');
           p.style.width = '1px'; p.style.height = '2px'; p.style.width = '3px';
           console.log(p.getAttribute('style'));
           Promise.resolve().then(() => console.log('records', seen.join()));
         </script>",
    );
    assert_eq!(
        p.info(),
        [
            "color: red !important;",
            "color: blue;",
            "color: blue; width: 3px; height: 2px;",
            "records 5"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_shadow_hosts_markup_does_not_show_the_shims_inline_style() {
    let p = Page::open(
        "<div id=h>a</div><script>
           const h = document.getElementById('h');
           h.attachShadow({ mode: 'open' }).innerHTML = '<b>x</b>';
           console.log(h.innerHTML.includes('display'), h.outerHTML.includes('display'),
                       document.body.innerHTML.includes('display'));
         </script>",
    );
    assert_eq!(p.info(), ["false false false"], "{:?}", p.lines());
}
