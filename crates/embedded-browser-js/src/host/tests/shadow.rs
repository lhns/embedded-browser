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
         (async () => {
           h.append(document.createElement('s'), document.createElement('s'));
           console.log(events.length);
           await null;
           console.log(events.join(' '));
           events.length = 0;
           h.appendChild(Object.assign(document.createElement('q'), { slot: 'x' }));
           await null;
           console.log(events.join(' '));
           events.length = 0;
           a.slot = '';
           await null;
           console.log(events.join(' '), sx.assignedNodes().length);
         })();",
    );
    assert_eq!(
        lines,
        [
            "x a #text,c c #text,c a",
            "true true null x",
            "0",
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

// ---- review fixes (PR #101) ----

/// `document.activeElement` is the focused node retargeted against the document (its
/// outermost host), never a node inside a shadow tree; a root's `activeElement` is the focused
/// node retargeted against that root.
#[test]
fn active_element_is_retargeted_out_of_shadow_trees() {
    let mut p = open("<div id=h></div><div id=o></div>");
    let lines = p.run(
        "const h = document.getElementById('h');
         const r = h.attachShadow({ mode: 'closed' });
         r.innerHTML = '<div id=inner></div><input id=secret>';
         const inner = r.getElementById('inner');
         const r2 = inner.attachShadow({ mode: 'open' });
         r2.innerHTML = '<input id=deep>';
         r.getElementById('secret').focus();
         console.log(document.activeElement === h, r.activeElement.id, r2.activeElement);
         r2.firstChild.focus();
         console.log(document.activeElement === h, r.activeElement === inner, r2.activeElement.id);
         const o = document.getElementById('o').attachShadow({ mode: 'open' });
         console.log(o.activeElement);
         r2.firstChild.blur();
         console.log(document.activeElement === document.body, r.activeElement, r2.activeElement);",
    );
    assert_eq!(
        lines,
        [
            "true secret null",
            "true true deep",
            "null",
            "true null null"
        ],
        "{:?}",
        p.lines()
    );
}

/// A slot moved from one root to another before anything asked for its nodes takes the new
/// host's children (and lays them out).
#[test]
fn a_slot_moved_between_roots_takes_the_new_hosts_children() {
    let mut p = open(
        "<div id=a><b id=la>A</b></div><div id=b><b id=lb style='display:block;width:20px;height:5px'>B</b></div>",
    );
    let lines = p.run(
        "const a = document.getElementById('a'), b = document.getElementById('b');
         const ra = a.attachShadow({ mode: 'open' }), rb = b.attachShadow({ mode: 'open' });
         const s = document.createElement('slot');
         ra.appendChild(s);
         console.log(s.assignedNodes().map(n => n.id).join());
         rb.appendChild(s);
         console.log(s.assignedNodes().map(n => n.id).join(),
                     document.getElementById('lb').assignedSlot === s,
                     document.getElementById('la').assignedSlot);",
    );
    p.advance(20);
    let later = p.run(
        "console.log(document.getElementById('b').shadowRoot.firstChild.assignedNodes().length,
                     document.getElementById('lb').getBoundingClientRect().width);",
    );
    assert_eq!(lines, ["la", "lb true null"], "{:?}", p.lines());
    assert_eq!(later, ["1 20"], "{:?}", p.lines());
}

/// An id'd element moved into a detached host's shadow tree leaves the document's id map:
/// once the host is collected, `getElementById` finds nothing (it panicked on the freed node).
#[test]
fn ids_moved_into_detached_shadow_trees_are_not_found_after_a_collection() {
    for (case, script) in [
        (
            "freed with its root's children",
            "const host = document.createElement('div');
             const r = host.attachShadow({ mode: 'open' });
             r.appendChild(document.getElementById('zz'));
             console.log('moved', document.getElementById('zz'));
             r.innerHTML = '';",
        ),
        (
            "parked in a detached element",
            "const host = document.createElement('div');
             const r = host.attachShadow({ mode: 'open' });
             const x = document.getElementById('zz');
             r.appendChild(x);
             const d = document.createElement('div');
             d.appendChild(x);
             console.log('moved', document.getElementById('zz'));
             d.removeChild(x);
             window.keepd = d;",
        ),
        (
            "freed with its host",
            "const host = document.createElement('div');
             host.attachShadow({ mode: 'open' }).appendChild(document.getElementById('zz'));
             console.log('moved', document.getElementById('zz'));",
        ),
    ] {
        let mut p = open("<div id=keep></div><i id=zz>x</i>");
        let lines = p.run(&format!(
            "document.getElementById('keep').attachShadow({{ mode: 'open' }});
             (() => {{ {script} }})();"
        ));
        for _ in 0..5 {
            p.b.host_mut().gc();
            p.advance(50);
        }
        let after = p.run("console.log('after', document.getElementById('zz'));");
        assert_eq!(lines, ["moved null"], "{case}: {:?}", p.lines());
        assert_eq!(after, ["after null"], "{case}: {:?}", p.lines());
    }
}

/// `slotchange` is fired from a microtask, once per slot for the changes before it, and a
/// listener that changes the assignment again gets the next event in a later microtask, not
/// from inside its own call.
#[test]
fn slotchange_is_batched_in_a_microtask_without_recursion() {
    let mut p = open("<div id=h><b id=c>c</b></div>");
    let lines = p.run(
        "const h = document.getElementById('h'), c = document.getElementById('c');
         const r = h.attachShadow({ mode: 'open' });
         r.innerHTML = '<slot name=a></slot><slot></slot>';
         globalThis.n = 0; globalThis.depth = 0; globalThis.deepest = 0;
         r.addEventListener('slotchange', () => {
           n++; depth++; deepest = Math.max(deepest, depth);
           if (n < 50) c.slot = c.slot === 'a' ? '' : 'a';
           depth--;
         });
         c.slot = 'a';
         c.slot = '';
         c.slot = 'a';
         console.log('sync', n);",
    );
    // Each move changes both slots: two events per microtask.
    let after = p.run("console.log('after', n >= 50 && n <= 52, deepest);");
    assert_eq!(lines, ["sync 0"], "{:?}", p.lines());
    assert_eq!(after, ["after true 1"], "{:?}", p.lines());
}

/// Each distinct adopted list builds its own cascade data: the page is charged per list and
/// refused past its room, while roots sharing one list cost one.
#[test]
fn distinct_adopted_lists_are_charged_and_refused_past_the_room() {
    let run = |mode: &str| {
        let mut p = open("<div id=app></div>");
        let lines = p.run(&format!(
            "const MODE = '{mode}';
             const app = document.getElementById('app');
             const big = new CSSStyleSheet();
             let css = '';
             for (let r = 0; r < 400; r++) css += '.c' + r + ' > .d' + r + ':hover span.x' + r + ' {{ color: red; margin: ' + (r % 7) + 'px }} ';
             big.replaceSync(css);
             const keep = [];
             let made = 0, refused = 0, kind = '';
             for (let i = 0; i < 150; i++) {{
               try {{
                 const h = document.createElement('div');
                 const r = h.attachShadow({{ mode: 'open' }});
                 if (MODE === 'dup') {{ const e = new CSSStyleSheet(); keep.push(e); r.adoptedStyleSheets = [big, e]; }}
                 else r.adoptedStyleSheets = [big];
                 r.innerHTML = '<span class=\"x1\">t</span>';
                 app.appendChild(h);
                 made++;
               }} catch (e) {{ refused++; kind = e.name; }}
             }}
             console.log(made, refused, kind);"
        ));
        assert_eq!(lines.len(), 1, "{:?}", p.lines());
        let words: Vec<String> = lines[0].split(' ').map(String::from).collect();
        (
            words[0].parse::<usize>().unwrap(),
            words[1].parse::<usize>().unwrap(),
            p,
        )
    };
    let (made, refused, p) = run("shared");
    assert_eq!((made, refused), (150, 0), "{:?}", p.lines());
    let (made, refused, p) = run("dup");
    assert!(
        refused > 0 && made > 10,
        "made {made}, refused {refused}: {:?}",
        p.lines()
    );
}

/// `<style>` elements with distinct text in shadow trees build distinct sheets and cascade data
/// too: past the room the write that makes one is refused (its sheet is charged at the write),
/// and the engine builds no cascade data past what is left (here the sheets, written in one
/// task, take it all before the first flush).
#[test]
fn distinct_shadow_styles_stop_building_cascade_data_past_the_room() {
    let mut p = open("<div id=app></div>");
    let lines = p.run(
        "const app = document.getElementById('app');
         let css = '';
         for (let r = 0; r < 400; r++) css += '.c' + r + ' > .d' + r + ':hover span.x' + r + ' { color: red } ';
         let made = 0;
         for (let i = 0; i < 150; i++) {
           try {
             const h = document.createElement('div');
             h.attachShadow({ mode: 'open' }).innerHTML =
               '<style>' + css + '.u' + i + ' { display: block; width: 33px; height: 7px }</style><span class=u' + i + '>t</span>';
             app.appendChild(h);
             made++;
           } catch (e) {}
         }
         console.log(made);",
    );
    assert_eq!(lines.len(), 1, "{:?}", p.lines());
    p.advance(20);
    let after = p.run(
        "const hosts = document.getElementById('app').children;
         const w = h => h.shadowRoot.lastChild.getBoundingClientRect().width;
         console.log(hosts.length, w(hosts[0]), w(hosts[hosts.length - 1]) === 33);",
    );
    let made: usize = lines[0].parse().unwrap();
    assert!(made > 10 && made < 150, "{:?}", p.lines());
    assert!(after[0].starts_with(&format!("{made} ")), "{:?}", p.lines());
    assert!(after[0].ends_with(" false"), "{:?}", p.lines());
}

/// The review's random shadow DOM operations (attach, move, slots, sheets, events, clones,
/// collection) run without a panic.
#[test]
fn random_shadow_operations_do_not_panic() {
    let mut p = open("<div id=top></div>");
    for round in 0..12 {
        let src = r#"(() => {
              let seed = ROUND * 7919 + 13;
              const rnd = n => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed % n; };
              window.pool = window.pool || [document.getElementById('top')];
              window.sheets = window.sheets || [];
              const pool = window.pool;
              const tags = ['div', 'slot', 'span', 'x-a', 'style', 'p', 'section'];
              for (let i = 0; i < 300; i++) {
                try {
                  const op = rnd(16);
                  const x = pool[rnd(pool.length)], y = pool[rnd(pool.length)];
                  if (op === 0) { const e = document.createElement(tags[rnd(tags.length)]); if (e.localName === 'style') e.textContent = ':host { display:block } ::slotted(*) { color: red } :host-context(div) b { color: blue }'; pool.push(e); x.appendChild(e); }
                  else if (op === 1) { if (x.attachShadow) pool.push(x.attachShadow({ mode: rnd(2) ? 'open' : 'closed' })); }
                  else if (op === 2) { y.appendChild(x); }
                  else if (op === 3) { if (x.remove) x.remove(); }
                  else if (op === 4) { if (x.setAttribute) x.setAttribute(rnd(2) ? 'slot' : 'name', ['', 'a', 'b'][rnd(3)]); }
                  else if (op === 5) { if (x.assignedNodes) x.assignedNodes({ flatten: !!rnd(2) }); }
                  else if (op === 6) { if (x.insertBefore && y.parentNode) y.parentNode.insertBefore(x, y); }
                  else if (op === 7) { x.dispatchEvent(new Event('e', { bubbles: true, composed: !!rnd(2) })); }
                  else if (op === 8) { x.addEventListener('e', ev => ev.composedPath()); x.addEventListener('slotchange', () => {}); }
                  else if (op === 9) { if (x.innerHTML !== undefined) x.innerHTML = '<slot name=a><b slot=a id=q>f</b></slot><slot></slot><i>t</i>'; }
                  else if (op === 10) { const s = new CSSStyleSheet(); s.replaceSync(':host { color: red } ::slotted(b) { color: blue } :host-context(.k) { top: 1px }'); sheets.push(s); }
                  else if (op === 11) { if ('adoptedStyleSheets' in x) x.adoptedStyleSheets = sheets.slice(rnd(sheets.length + 1)); }
                  else if (op === 12) { if (x.cloneNode) pool.push(x.cloneNode(true)); }
                  else if (op === 13) { if (x.getBoundingClientRect) x.getBoundingClientRect(); document.getElementById('q'); document.activeElement; }
                  else if (op === 14) { if (x.textContent !== undefined && rnd(4) === 0) x.textContent = 'z'; }
                  else { document.body.appendChild(x); }
                } catch (e) {}
              }
              if (pool.length > 400) pool.splice(1, 200);
              if (sheets.length > 30) sheets.splice(0, 15);
              console.log('round', ROUND);
            })()"#
            .replace("ROUND", &round.to_string());
        let lines = p.run(&src);
        assert_eq!(lines, [format!("round {round}")], "{:?}", p.lines());
        p.advance(20);
    }
    p.b.host_mut().gc();
    p.advance(20);
    p.run("window.pool = null; window.sheets = null;");
    p.b.host_mut().gc();
    p.advance(20);
    let last = p.run("document.getElementById('q'); console.log('done');");
    assert_eq!(last, ["done"], "{:?}", p.lines());
}

/// A constructed sheet's rules live in the engine only: `replaceSync` of a text the page drops
/// keeps nothing of it in the JS heap, and `cssRules` serializes the parsed rules when read.
#[test]
fn a_sheet_keeps_no_copy_of_its_text_in_the_js_heap() {
    let mut p = open("<script>globalThis.sheet = new CSSStyleSheet();</script>");
    p.b.host_mut().gc();
    let before = p.b.host_mut().stats().unwrap().heap;
    p.run(
        "sheet.replaceSync(Array.from({ length: 3000 }, (_, i) => '.r' + i + ' { width: ' + i + 'px }').join(' '));",
    );
    let after = p.b.host_mut().stats().unwrap().heap;
    // The text is about 70 KB; the rules kept as JS strings took more than that.
    assert!(after < before + 24 * 1024, "{before} -> {after}");
    let got = p.run(
        "const r = sheet.cssRules;
         console.log(r.length, r[0].cssText, r[2999].cssText);
         sheet.insertRule('.x { top: 1px }', 1); sheet.deleteRule(0);
         console.log(sheet.cssRules.length, sheet.cssRules[0].cssText, sheet.cssRules[1].cssText);
         sheet.replaceSync('@import \"a.css\"; /* c */ p { color: red } %% { top: 1px }');
         console.log(sheet.cssRules.length, sheet.cssRules[0].cssText);",
    );
    assert_eq!(
        got,
        [
            "3000 .r0 { width: 0px; } .r2999 { width: 2999px; }",
            "3000 .x { top: 1px; } .r1 { width: 1px; }",
            "1 p { color: red; }",
        ],
        "{:?}",
        p.lines()
    );
}
