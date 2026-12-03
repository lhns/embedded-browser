//! Shadow DOM in the engine (docs/js/j2-design.md section 20, feature `js-shadow-dom`): the
//! host's `attachShadow` on real shadow roots, slots, scoped and shared styles, retargeted
//! events, `:defined` and `:state()`.

use embedded_browser::ScriptHost;

use super::Page;

/// JS helpers the tests share: a rect as text, and a name for the nodes of a path.
const HELPERS: &str = "
  const R = e => { const b = e.getBoundingClientRect(); return [b.x, b.y, b.width, b.height].join(','); };
  const nm = n => n === window ? 'window' : n === document ? 'document'
    : n.nodeType === 11 ? 'root-' + n.mode : n.id || n.localName;
";

fn open(html: &str) -> Page {
    let mut p = Page::open(&format!(
        "<style>body {{ margin: 0 }}</style>{html}<script>{HELPERS}</script>"
    ));
    p.advance(20);
    p
}

#[test]
fn the_light_dom_does_not_see_the_root() {
    let mut p = open("<div id=h><b id=l>light</b></div>");
    let lines = p.run(
        "const h = document.getElementById('h');
         const r = h.attachShadow({ mode: 'open' });
         r.innerHTML = '<i id=s>shadow</i>';
         console.log(h.childNodes.length, h.children.length, h.innerHTML, h.textContent,
                     h.querySelector('#s'), document.querySelector('#s'), document.getElementById('s'));
         console.log(r.parentNode, r.parentElement, r.host === h, r.childNodes.length, r.querySelector('#l'),
                     r.getElementById('s').textContent, r.firstChild.id);
         const s = r.getElementById('s');
         console.log(s.getRootNode() === r, s.getRootNode({ composed: true }) === document,
                     h.getRootNode() === document, r.getRootNode() === r, r.getRootNode({ composed: true }) === document,
                     s.isConnected, document.contains(s), h.contains(s), r.contains(s), s.parentNode === r);
         h.innerHTML = '<u>new</u>';
         console.log(h.shadowRoot === r, r.innerHTML, h.children.length);
         const copy = h.cloneNode(true);
         console.log(copy.shadowRoot, copy.children.length);",
    );
    assert_eq!(
        lines,
        [
            "1 1 <b id=\"l\">light</b> light null null null",
            "null null true 1 null shadow s",
            "true true true true true true false false true true",
            "true <i id=\"s\">shadow</i> 1",
            "null 1",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn slots_distribute_the_light_children_and_fall_back_when_unassigned() {
    let mut p = open(
        "<div id=h><span id=a style='display:block;width:30px;height:10px'></span></div>
         <div id=g></div>
         <script>
           const h = document.getElementById('h');
           h.attachShadow({ mode: 'open' }).innerHTML =
             '<div style=\"display:block;padding:7px\"><slot></slot></div>';
           const g = document.getElementById('g');
           g.attachShadow({ mode: 'open' }).innerHTML =
             '<div style=\"display:block\"><slot><i id=fb style=\"display:block;width:5px;height:6px\"></i></slot></div>';
         </script>",
    );
    let lines = p.run(
        "console.log(R(document.getElementById('a')));
         const fb = g.shadowRoot.getElementById('fb');
         console.log(R(fb));
         const late = document.createElement('p');
         late.style.cssText = 'display:block;width:9px;height:9px';
         g.appendChild(late);
         globalThis.late = late; globalThis.fb = fb;",
    );
    p.advance(20);
    // The `p`'s margin collapses through its host; the fallback no longer takes room.
    let more = p.run("console.log(R(late), g.getBoundingClientRect().height, R(fb));");
    // The slotted child sits inside the wrapper's padding; the fallback shows when empty and
    // gives way to an assigned child.
    assert_eq!(lines[0], "7,7,30,10", "{:?}", p.lines());
    assert_eq!(lines[1], "0,24,5,6", "{:?}", p.lines());
    // The fallback left the flat tree: no box (not its last one).
    assert_eq!(more, ["0,40,9,9 9 0,0,0,0"], "{:?}", p.lines());
}

#[test]
fn assigned_nodes_elements_slots_and_slotchange() {
    let mut p = open(
        "<div id=h><b id=a slot=x>a</b>text<i id=c>c</i></div>
         <script>
           const h = document.getElementById('h');
           const r = h.attachShadow({ mode: 'open' });
           r.innerHTML = '<slot name=x id=sx></slot><slot id=sd><u id=fb>fb</u></slot>';
           globalThis.sx = r.getElementById('sx'); globalThis.sd = r.getElementById('sd');
           globalThis.events = [];
           for (const s of [sx, sd]) s.addEventListener('slotchange', e =>
             events.push(s.id + ':' + e.bubbles + ':' + e.composed + ':' + e.target.id + ':' + s.assignedNodes().length));
         </script>",
    );
    let lines = p.run(
        "const ids = l => l.map(n => n.id || n.nodeName).join(',');
         console.log(sx.name, ids(sx.assignedNodes()), ids(sd.assignedNodes()), ids(sd.assignedElements()),
                     ids(sd.assignedNodes({ flatten: true })), ids(sx.assignedElements()));
         const a = document.getElementById('a');
         console.log(a.assignedSlot === sx, document.getElementById('c').assignedSlot === sd,
                     h.assignedSlot, a.slot);
         h.append(document.createElement('s'), document.createElement('s'));
         console.log(events.join(' '));
         events.length = 0;
         h.appendChild(Object.assign(document.createElement('q'), { slot: 'x' }));
         console.log(events.join(' '));
         events.length = 0;
         a.slot = '';
         console.log(events.join(' '), sx.assignedNodes().length);",
    );
    assert_eq!(
        lines,
        [
            "x a #text,c c #text,c a",
            "true true null x",
            "sd:true:false:sd:4",
            "sx:true:false:sx:2",
            "sx:true:false:sx:1 sd:true:false:sd:5 1",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn closed_roots_hide_their_slot_from_assigned_slot() {
    let mut p = open("<div id=h><b id=a></b></div>");
    let lines = p.run(
        "const h = document.getElementById('h');
         const r = h.attachShadow({ mode: 'closed' });
         r.innerHTML = '<slot></slot>';
         console.log(h.shadowRoot, document.getElementById('a').assignedSlot,
                     r.querySelector('slot').assignedNodes().length);",
    );
    assert_eq!(lines, ["null null 1"], "{:?}", p.lines());
}

#[test]
fn styles_are_scoped_to_their_root() {
    let mut p = open(
        "<style>.o { display: block; width: 11px; height: 3px }
                x-p::part(lbl) { display: block; width: 44px; height: 4px }
                </style>
         <div class=o id=out></div>
         <x-p id=p><span id=sl></span></x-p>
         <script>
           const sheet = new CSSStyleSheet();
           sheet.replaceSync(`:host { display: block; width: 77px; height: 9px }
             .o { display: block; width: 20px; height: 5px }
             ::slotted(span) { display: block; width: 33px; height: 4px }
             b { display: block }`);
           const p = document.getElementById('p');
           const r = p.attachShadow({ mode: 'open' });
           r.adoptedStyleSheets = [sheet];
           r.innerHTML = '<div class=o id=in></div><b part=lbl id=pt></b><slot></slot><div id=nest></div>';
           const n = r.getElementById('nest').attachShadow({ mode: 'open' });
           n.innerHTML = '<div class=o id=deep></div>';
           globalThis.r = r; globalThis.n = n;
         </script>",
    );
    let lines = p.run(
        "console.log(R(document.getElementById('out')), R(document.getElementById('p')),
                     R(r.getElementById('in')), R(n.getElementById('deep')));
         console.log(R(r.getElementById('pt')), R(document.getElementById('sl')));",
    );
    // A document rule does not match inside; the root's rule not outside or in a nested root;
    // `:host`, `::part` (from the document) and `::slotted` apply.
    assert_eq!(
        lines[0].split(' ').collect::<Vec<_>>().len(),
        4,
        "{lines:?}"
    );
    let parts: Vec<&str> = lines[0].split(' ').collect();
    assert!(parts[0].ends_with(",11,3"), "{lines:?}");
    assert!(parts[1].ends_with(",77,9"), "{lines:?}");
    assert!(parts[2].ends_with(",20,5"), "{lines:?}");
    assert!(parts[3].ends_with(",0"), "{lines:?}");
    let parts: Vec<&str> = lines[1].split(' ').collect();
    assert!(parts[0].ends_with(",44,4"), "{lines:?}");
    assert!(parts[1].ends_with(",33,4"), "{lines:?}");
}

#[test]
fn one_sheet_serves_many_roots_and_replace_sync_restyles_them() {
    let mut p = open(
        "<script>
           const sheet = new CSSStyleSheet();
           sheet.replaceSync(':host { display: block } i { display: block; width: 10px; height: 2px }');
           globalThis.sheet = sheet;
           globalThis.roots = [];
           for (let i = 0; i < 20; i++) {
             const h = document.createElement('x-box'); document.body.appendChild(h);
             const r = h.attachShadow({ mode: 'open' });
             r.adoptedStyleSheets = [sheet];
             r.innerHTML = '<i></i>';
             roots.push(r);
           }
           const o = document.createElement('i'); o.id = 'outside'; document.body.appendChild(o);
         </script>",
    );
    let w = |p: &mut Page| {
        p.run("console.log(roots.map(r => r.firstChild.getBoundingClientRect().width).join(','), document.getElementById('outside').getBoundingClientRect().width);")
    };
    let first = w(&mut p);
    assert_eq!(
        first,
        [format!("{} 0", vec!["10"; 20].join(","))],
        "{:?}",
        p.lines()
    );
    p.run("sheet.replaceSync('i { display: block; width: 25px; height: 2px }');");
    p.advance(20);
    let second = w(&mut p);
    assert_eq!(
        second,
        [format!("{} 0", vec!["25"; 20].join(","))],
        "{:?}",
        p.lines()
    );
    // A root swaps its own sheet; a sheet on the document applies to the document only.
    p.run("const own = new CSSStyleSheet(); own.replaceSync('i { display: block; width: 5px; height: 2px }'); roots[0].adoptedStyleSheets = [own];");
    p.advance(20);
    let swapped = w(&mut p);
    assert_eq!(
        swapped,
        [format!("5,{} 0", vec!["25"; 19].join(","))],
        "{:?}",
        p.lines()
    );
    p.run("document.adoptedStyleSheets = [sheet];");
    p.advance(20);
    let third = w(&mut p);
    assert_eq!(
        third,
        [format!("5,{} 25", vec!["25"; 19].join(","))],
        "{:?}",
        p.lines()
    );
    // Sheet objects that are collected give their engine sheets back at the next bound call;
    // what is adopted stays.
    p.run("for (let i = 0; i < 30; i++) { const t = new CSSStyleSheet(); t.replaceSync('b { width: ' + i + 'px }'); } globalThis.sheet = null;");
    p.b.host_mut().gc();
    p.run("document.body.appendChild(document.createElement('u'));");
    p.advance(20);
    assert_eq!(w(&mut p), third, "{:?}", p.lines());
    assert!(!p.has("uncaught"), "{:?}", p.lines());
}

#[test]
fn adopting_no_sheets_restyles_the_root() {
    // `i` keeps its block box and loses its width; `b` turns from a block into an empty
    // inline, so the `p` after it moves up.
    let mut p = open(
        "<script>
           const sheet = new CSSStyleSheet();
           sheet.replaceSync('i { width: 10px } b { display: block; height: 2px }');
           globalThis.roots = [];
           for (let i = 0; i < 2; i++) {
             const h = document.createElement('x-box'); h.style.display = 'block';
             document.body.appendChild(h);
             const r = h.attachShadow({ mode: 'open' });
             r.adoptedStyleSheets = [sheet];
             r.innerHTML = '<i style=\"display: block; height: 1px\"></i><b></b><p style=\"margin: 0; height: 3px\"></p>';
             roots.push(r);
           }
         </script>",
    );
    let w = |p: &mut Page| {
        p.run("console.log(roots.map(r => { const t = r.host.getBoundingClientRect().y; return r.firstChild.getBoundingClientRect().width + '/' + (r.lastChild.getBoundingClientRect().y - t); }).join(','));")
    };
    assert_eq!(w(&mut p), ["10/3,10/3"], "{:?}", p.lines());
    p.run("roots[0].adoptedStyleSheets = [];");
    p.advance(20);
    assert_eq!(w(&mut p), ["1024/1,10/3"], "{:?}", p.lines());
    p.run("roots[0].adoptedStyleSheets = [sheet];");
    p.advance(20);
    assert_eq!(w(&mut p), ["10/3,10/3"], "{:?}", p.lines());
    assert!(!p.has("uncaught"), "{:?}", p.lines());
}

#[test]
fn events_are_retargeted_and_composed_paths_hide_closed_roots() {
    let mut p = open(
        "<div id=ho></div><div id=hc></div>
         <script>
           globalThis.log = [];
           document.addEventListener('click', e => log.push('doc ' + e.target.id + ' ' + e.eventPhase + ' ' +
             e.composedPath().map(nm).join('>')));
           for (const [id, mode] of [['ho', 'open'], ['hc', 'closed']]) {
             const h = document.getElementById(id);
             const r = h.attachShadow({ mode });
             r.innerHTML = '<button id=' + id + '-in style=\"display:block;width:50px;height:20px\">x</button>';
             r.addEventListener('click', e => log.push('root ' + mode + ' ' + e.target.id + ' ' + e.eventPhase + ' ' +
               e.composedPath().map(nm).join('>')));
             h.addEventListener('click', e => log.push('host ' + id + ' ' + e.target.id + ' ' + e.eventPhase + ' ' +
               (e.currentTarget === h) + ' ' + e.composed));
           }
         </script>",
    );
    let rect = p.run(
        "const b = document.getElementById('ho').shadowRoot.firstChild.getBoundingClientRect();
         const c = document.getElementById('hc').getBoundingClientRect();
         console.log(Math.round(b.x + 5), Math.round(b.y + 5), Math.round(c.x + 5), Math.round(c.y + 5));",
    );
    let xy: Vec<i32> = rect[0].split(' ').map(|v| v.parse().unwrap()).collect();
    p.tap(xy[0], xy[1]);
    p.tap(xy[2], xy[3]);
    let lines = p.run("console.log(log.join('\\n'));");
    let all = lines.join("\n");
    assert_eq!(
        all,
        "root open ho-in 3 ho-in>root-open>ho>body>html>document>window
host ho ho 2 true true
doc ho 3 ho-in>root-open>ho>body>html>document>window
root closed hc-in 3 hc-in>root-closed>hc>body>html>document>window
host hc hc 2 true true
doc hc 3 hc>body>html>document>window",
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_composed_false_event_stops_at_its_root_and_a_composed_one_goes_on() {
    let mut p = open(
        "<div id=h></div>
         <script>
           const h = document.getElementById('h');
           const r = h.attachShadow({ mode: 'open' });
           r.innerHTML = '<p id=in></p>';
           globalThis.log = [];
           for (const [t, name] of [[r, 'root'], [h, 'host'], [document, 'doc']])
             t.addEventListener('ping', e => log.push(name + ':' + e.target.id + ':' + e.composed));
         </script>",
    );
    let lines = p.run(
        "const p = document.getElementById('h').shadowRoot.firstChild;
         p.dispatchEvent(new Event('ping', { bubbles: true }));
         console.log(log.join(' ')); log.length = 0;
         p.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));
         console.log(log.join(' ')); log.length = 0;
         const e = new Event('ping', { bubbles: true, composed: true });
         p.dispatchEvent(e);
         console.log(e.target, e.composedPath().length, e.eventPhase);
         document.getElementById('h').dispatchEvent(new Event('ping', { bubbles: true }));
         console.log(log.slice(-2).join(' '));",
    );
    assert_eq!(
        lines,
        [
            "root:in:false",
            "root:in:true host:h:true doc:h:true",
            "null 0 0",
            "host:h:false doc:h:false",
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_related_target_is_retargeted_per_listener() {
    let mut p = open(
        "<div id=h></div><div id=o></div>
         <script>
           const h = document.getElementById('h');
           const r = h.attachShadow({ mode: 'open' });
           r.innerHTML = '<p id=in></p>';
           globalThis.log = [];
           document.addEventListener('over', e => log.push('doc ' + e.target.id + ' ' + e.relatedTarget.id));
           r.addEventListener('over', e => log.push('root ' + e.target.id + ' ' + e.relatedTarget.id));
         </script>",
    );
    let lines = p.run(
        "const e = new Event('over', { bubbles: true, composed: true });
         e.relatedTarget = document.getElementById('o');
         document.getElementById('h').shadowRoot.firstChild.dispatchEvent(e);
         const f = new Event('over', { bubbles: true, composed: true });
         f.relatedTarget = document.getElementById('h').shadowRoot.firstChild;
         document.getElementById('o').dispatchEvent(f);
         console.log(log.join(' | '));",
    );
    assert_eq!(lines, ["root in o | doc h o | doc o h"], "{:?}", p.lines());
}

#[test]
fn defined_and_state_follow_the_page() {
    let mut p = open(
        "<style>x-a { display: block; width: 10px; height: 10px }
                x-a:not(:defined) { display: none }
                x-s { display: block; width: 10px; height: 10px }
                x-s:state(on) { width: 40px }
                x-s:state(off) { height: 30px }</style>
         <x-a id=a></x-a><x-s id=s></x-s>
         <script>
           class XS extends HTMLElement { constructor() { super(); this.i = this.attachInternals(); } }
           globalThis.XS = XS;
         </script>",
    );
    let mut lines = p.run(
        "console.log(R(document.getElementById('a')), document.getElementById('a').matches(':defined'),
                     document.createElement('div').matches(':defined'));
         customElements.define('x-a', class extends HTMLElement {});
         customElements.define('x-s', XS);",
    );
    let mut step = |p: &mut Page, js: &str| {
        p.advance(20);
        lines.extend(p.run(js));
    };
    step(
        &mut p,
        "console.log(R(document.getElementById('a')), document.getElementById('a').matches(':defined'));
         const s = document.getElementById('s');
         s.i.states.add('on'); s.i.states.add('off');",
    );
    step(&mut p, "console.log(R(s)); s.i.states.delete('on');");
    step(&mut p, "console.log(R(s)); s.i.states.clear();");
    step(&mut p, "console.log(R(s));");
    assert_eq!(
        lines,
        [
            "0,0,0,0 false true",
            "0,0,10,10 true",
            "0,10,40,30",
            "0,10,10,30",
            "0,10,10,10",
        ],
        "{:?}",
        p.lines()
    );
}
