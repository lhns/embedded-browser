//! `MutationObserver` (host/mutation.rs): the core records what the page's writes change, the
//! host matches the records to registrations and delivers them from a microtask.

use embedded_browser::ScriptHost;

use super::super::HostOptions;
use super::Page;

/// A small tree and the helpers the tests share: `fmt` names a record, `watch` observes.
const PAGE: &str = "<body><div id=a><p id=b>t</p><i id=c></i></div><div id=d></div>
  <script>
    globalThis.out = [];
    globalThis.$ = id => document.getElementById(id);
    const n = x => x ? (x.id || x.nodeName || x.tagName || (x.nodeType === 3 ? '#text' : '?')) : '-';
    const ids = l => Array.from(l).map(n).join(',');
    globalThis.fmt = r => r.type === 'childList'
      ? `C ${n(r.target)} +[${ids(r.addedNodes)}] -[${ids(r.removedNodes)}] ${n(r.previousSibling)}^${n(r.nextSibling)}`
      : r.type === 'attributes' ? `A ${n(r.target)} ${r.attributeName} ${r.oldValue}`
      : `D ${n(r.target)} ${r.oldValue}`;
    globalThis.watch = (target, opts) => {
      const o = new MutationObserver((rs, self) => { for (const r of rs) out.push(fmt(r)); });
      o.observe(target, opts);
      return o;
    };
    globalThis.el = (id, tag = 'u') => Object.assign(document.createElement(tag), { id });
  </script></body>";

const SUBTREE: &str = "{ childList: true, attributes: true, characterData: true, subtree: true, attributeOldValue: true, characterDataOldValue: true }";

/// What the host's observers are charged, and what the meter holds beside the JS heap and the
/// node wrappers (after a collection).
fn charges(p: &mut Page) -> (usize, usize) {
    let st = p.b.host_mut().stats().expect("a page");
    let extra = st
        .meter
        .saturating_sub(st.heap + st.wrappers * super::super::node::WRAPPER_BYTES);
    let page = p.b.host().page.as_ref().unwrap();
    let charged = page.shared.mutations.borrow().charged();
    (charged, extra)
}

fn page() -> Page {
    Page::open(PAGE)
}

/// The records `act` makes, observing the body with `opts`, as `fmt` writes them.
fn seen(opts: &str, act: &str) -> String {
    let mut p = page();
    seen_in(&mut p, opts, act)
}

fn seen_in(p: &mut Page, opts: &str, act: &str) -> String {
    p.run(&format!("watch(document.body, {opts});"));
    p.run(act);
    p.run("console.log('seen ' + out.join(' ; '))")
        .pop()
        .and_then(|l| l.strip_prefix("seen ").map(str::to_owned))
        .expect("a seen line")
}

#[test]
fn paths_that_change_the_tree_make_one_record_each() {
    let cases: &[(&str, &str)] = &[
        ("$('a').appendChild(el('x'))", "C a +[x] -[] c^-"),
        ("$('a').insertBefore(el('x'), $('c'))", "C a +[x] -[] b^c"),
        (
            "const f = document.createDocumentFragment(); f.append(el('x'), el('y')); $('a').insertBefore(f, $('c'))",
            "C a +[x,y] -[] b^c",
        ),
        // A move: the removal at the old parent first, then the addition.
        (
            "$('d').appendChild($('c'))",
            "C a +[] -[c] b^- ; C d +[c] -[] -^-",
        ),
        ("$('a').removeChild($('b'))", "C a +[] -[b] -^c"),
        ("$('c').remove()", "C a +[] -[c] b^-"),
        (
            "$('a').append(el('x'), el('y'))",
            "C a +[x] -[] c^- ; C a +[y] -[] x^-",
        ),
        (
            "$('a').innerHTML = '<u id=x></u><u id=y></u>'",
            "C a +[x,y] -[b,c] -^-",
        ),
        ("$('a').textContent = 'hi'", "C a +[#text] -[b,c] -^-"),
        // Nothing to remove or add: no record.
        ("$('d').textContent = ''", ""),
        ("$('d').innerHTML = ''", ""),
        // Detached trees are not observed.
        ("const x = el('x'); x.appendChild(el('y')); x.remove()", ""),
    ];
    for (act, want) in cases {
        assert_eq!(seen(SUBTREE, act), *want, "{act}");
    }
}

#[test]
fn replace_paths_record_what_they_change() {
    // `replaceChild`, `replaceWith` and `replaceChildren` are built from an insertion and a
    // removal here, so they make one record for each (the spec has one): both are there.
    let got = seen(SUBTREE, "$('a').replaceChild(el('x'), $('b'))");
    assert!(got.contains("+[x]") && got.contains("-[b]"), "{got}");
    let got = seen(SUBTREE, "$('b').replaceWith(el('x'))");
    assert!(got.contains("+[x]") && got.contains("-[b]"), "{got}");
    let got = seen(SUBTREE, "$('a').replaceChildren(el('x'))");
    assert!(
        got.contains("+[x]") && got.contains("-[b,c]") || got.contains("-[b]"),
        "{got}"
    );
}

#[test]
fn character_data_and_attribute_writes_make_records_with_old_values() {
    let cases: &[(&str, &str)] = &[
        ("$('b').firstChild.data = 'new'", "D #text t"),
        // The same value is a record too.
        ("$('b').firstChild.data = 't'", "D #text t"),
        ("$('b').setAttribute('title', 'x')", "A b title null"),
        (
            "$('b').setAttribute('title', 'x'); $('b').setAttribute('title', 'x')",
            "A b title null ; A b title x",
        ),
        (
            "$('b').setAttribute('title', 'x'); $('b').removeAttribute('title')",
            "A b title null ; A b title x",
        ),
        // Removing what is not there is no change.
        ("$('b').removeAttribute('title')", ""),
        ("$('b').id = 'z'", "A z id b"),
        ("$('b').className = 'k'", "A b class null"),
        ("$('b').classList.add('k')", "A b class null"),
        ("$('b').dataset.foo = '1'", "A b data-foo null"),
        ("$('b').style.color = 'red'", "A b style null"),
        (
            "$('b').style.color = 'red'; $('b').style.color = 'blue'",
            "A b style null ; A b style color: red;",
        ),
        ("$('b').style.cssText = 'width: 1px'", "A b style null"),
    ];
    for (act, want) in cases {
        assert_eq!(seen(SUBTREE, act), *want, "{act}");
    }
}

#[test]
fn style_property_writes_record_the_serialised_attribute_as_old_value() {
    // The parsed attribute is the old value of the first write; later ones see the block's text.
    let mut p = Page::open(
        "<body><p id=b style='width:1px'>t</p><i id=c></i>
         <script>
           globalThis.out = [];
           new MutationObserver(rs => rs.forEach(r => out.push(r.attributeName + '=' + r.oldValue)))
             .observe(document.body, { attributes: true, attributeOldValue: true, subtree: true });
         </script></body>",
    );
    let got = p.run(
        "const b = document.getElementById('b');
         b.style.color = 'red'; b.style.removeProperty('width'); b.style.removeProperty('color');
         b.style.removeProperty('color');
         document.getElementById('c').style.setProperty('height', '2px');
         Promise.resolve().then(() => console.log(out.join(' | ')));",
    );
    assert_eq!(
        got,
        ["style=width:1px | style=width: 1px; color: red; | style=color: red; | style=null"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn the_options_choose_what_is_reported() {
    // No oldValue unless asked.
    assert_eq!(
        seen("{ attributes: true, subtree: true }", "$('b').id = 'z'"),
        "A z id null"
    );
    assert_eq!(
        seen(
            "{ characterData: true, subtree: true }",
            "$('b').firstChild.data = 'n'; $('b').id = 'z'"
        ),
        "D #text null"
    );
    // The filter.
    assert_eq!(
        seen(
            "{ attributeFilter: ['title'], subtree: true }",
            "const b = $('b'); b.id = 'z'; b.setAttribute('title', 'x')"
        ),
        "A z title null"
    );
    // attributeOldValue and attributeFilter imply attributes; characterDataOldValue implies
    // characterData.
    assert_eq!(
        seen(
            "{ attributeOldValue: true, subtree: true }",
            "$('b').id = 'z'"
        ),
        "A z id b"
    );
    assert_eq!(
        seen(
            "{ characterDataOldValue: true, subtree: true }",
            "$('b').firstChild.data = 'n'"
        ),
        "D #text t"
    );
    // childList alone sees no attributes.
    assert_eq!(
        seen(
            "{ childList: true, subtree: true }",
            "$('b').id = 'z'; $('a').append(el('x'))"
        ),
        "C a +[x] -[] c^-"
    );
}

#[test]
fn subtree_reaches_descendants_and_without_it_only_the_target_is_seen() {
    let mut p = page();
    let got = seen_in(
        &mut p,
        "{ childList: true }",
        "$('a').appendChild(el('x')); document.body.appendChild(el('y'));",
    );
    assert!(
        got.ends_with("C BODY +[y] -[] script^-") || got.contains("C BODY +[y]"),
        "{got}"
    );
    assert!(!got.contains("C a"), "{got}");
    // On an element: its own children, not its descendants'.
    p.run("globalThis.out = []; globalThis.o1 = watch($('a'), { childList: true, attributes: true });");
    p.run("$('b').appendChild(el('z')); $('a').appendChild(el('w')); $('b').id = 'q';");
    assert_eq!(
        p.run("console.log(out.join(' ; '))"),
        ["C a +[w] -[] x^-"],
        "{:?}",
        p.lines()
    );
    // A node moved out of the subtree is seen leaving, and its later changes are not.
    p.run("o1.disconnect(); globalThis.out = []; watch($('a'), { childList: true, attributes: true, subtree: true });");
    p.run("const w = $('w'); $('d').appendChild(w); w.id = 'w2';");
    assert_eq!(
        p.run("console.log(out.join(' ; '))"),
        ["C a +[] -[w2] x^-"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn observers_are_called_in_creation_order_with_one_call_per_batch() {
    let mut p = page();
    p.run(
        "globalThis.calls = [];
         const mk = name => { const o = new MutationObserver((rs, self) => calls.push(name + ':' + rs.length + ':' + (self === o)));
                              o.observe(document.body, { childList: true, subtree: true, attributes: true }); return o; };
         mk('first'); mk('second');",
    );
    p.run(
        "$('a').appendChild(el('x')); $('b').id = 'z'; $('d').remove(); console.log('sync done');",
    );
    assert_eq!(
        p.run("console.log(calls.join(' '))"),
        ["first:3:true second:3:true"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn delivery_waits_for_the_script_to_end_and_comes_before_timers() {
    let mut p = page();
    let got = p.run(
        "const o = new MutationObserver(() => console.log('delivered'));
         o.observe($('a'), { childList: true });
         setTimeout(() => console.log('timer'), 0);
         Promise.resolve().then(() => console.log('promise before'));
         $('a').appendChild(el('x'));
         console.log('sync');",
    );
    p.advance(5);
    let got: Vec<_> = got.into_iter().chain(p.info()).collect();
    assert_eq!(
        &got[..3],
        ["sync", "promise before", "delivered"],
        "{:?}",
        p.lines()
    );
    assert!(p.info().contains(&"timer".to_string()));
}

#[test]
fn take_records_returns_the_queue_and_leaves_nothing_to_deliver() {
    let mut p = page();
    let got = p.run(
        "const o = new MutationObserver(() => console.log('called'));
         o.observe($('a'), { childList: true });
         $('a').appendChild(el('x'));
         const rs = o.takeRecords();
         console.log(rs.length, rs[0].type, rs[0] instanceof MutationRecord, o.takeRecords().length);",
    );
    assert_eq!(got, ["1 childList true 0"], "{:?}", p.lines());
    p.advance(5);
    assert!(!p.has("called"), "{:?}", p.lines());
}

#[test]
fn disconnect_drops_the_queue_and_stops_reports_and_observe_starts_again() {
    let mut p = page();
    let got = p.run(
        "const o = new MutationObserver(rs => console.log('called', rs.length));
         o.observe($('a'), { childList: true });
         $('a').appendChild(el('x'));
         o.disconnect();
         $('a').appendChild(el('y'));
         console.log('after disconnect', o.takeRecords().length);",
    );
    assert_eq!(got, ["after disconnect 0"], "{:?}", p.lines());
    let got = p.run(
        "const o2 = new MutationObserver(rs => console.log('again', rs.length));
         o2.observe($('a'), { childList: true }); o2.disconnect(); o2.observe($('a'), { childList: true });
         $('a').appendChild(el('z'));",
    );
    assert_eq!(got, ["again 1"], "{:?}", p.lines());
}

#[test]
fn observing_a_target_again_replaces_its_options() {
    let mut p = page();
    p.run(
        "globalThis.seen = [];
         const o = new MutationObserver(rs => rs.forEach(r => seen.push(r.type)));
         o.observe($('a'), { childList: true });
         o.observe($('a'), { attributes: true });
         $('a').appendChild(el('x')); $('a').id = 'a2';",
    );
    assert_eq!(
        p.run("console.log(seen.join())"),
        ["attributes"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn an_observer_with_two_matching_registrations_gets_a_record_once() {
    let mut p = page();
    p.run(
        "globalThis.seen = [];
         $('a').setAttribute('title', 'was');
         const o = new MutationObserver(rs => rs.forEach(r => seen.push(r.type + ':' + r.oldValue)));
         o.observe(document.body, { attributes: true, subtree: true });
         o.observe($('a'), { attributes: true, attributeOldValue: true });
         const q = new MutationObserver(rs => rs.forEach(r => seen.push('q:' + r.oldValue)));
         q.observe(document.body, { attributes: true, subtree: true });
         $('a').setAttribute('title', 'x');",
    );
    // One record, with the old value because one registration asked for it.
    assert_eq!(
        p.run("console.log(seen.join())"),
        ["attributes:was,q:null"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn bad_options_and_targets_throw_type_errors() {
    let mut p = page();
    let got = p.run(
        "const o = new MutationObserver(() => {});
         const t = f => { try { f(); return 'ok'; } catch (e) { return e.constructor.name; } };
         console.log([
           t(() => new MutationObserver()), t(() => new MutationObserver(1)),
           t(() => o.observe($('a'), {})), t(() => o.observe($('a'))),
           t(() => o.observe($('a'), { attributes: false, attributeOldValue: true })),
           t(() => o.observe($('a'), { attributes: false, attributeFilter: ['x'] })),
           t(() => o.observe($('a'), { characterData: false, characterDataOldValue: true })),
           t(() => o.observe({}, { childList: true })),
           t(() => o.observe(null, { childList: true })),
           t(() => o.observe($('a'), { attributeOldValue: true })),
           t(() => o.observe($('a'), { attributeFilter: ['x'] })),
           t(() => o.observe($('a'), { characterDataOldValue: true })),
           t(() => o.observe($('a'), { childList: true })),
           typeof MutationObserver.prototype.observe, MutationObserver.name,
           Array.isArray(o.takeRecords()), typeof MutationRecord,
         ].join(' '));",
    );
    assert_eq!(
        got,
        [
            "TypeError TypeError TypeError TypeError TypeError TypeError TypeError TypeError TypeError ok ok ok ok function MutationObserver true function"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_throwing_callback_is_reported_and_the_next_observer_still_runs() {
    let mut p = page();
    let got = p.run(
        "new MutationObserver(() => { throw new Error('boom'); }).observe($('a'), { childList: true });
         new MutationObserver(rs => console.log('second', rs.length)).observe($('a'), { childList: true });
         $('a').appendChild(el('x'));",
    );
    assert_eq!(got, ["second 1"], "{:?}", p.lines());
    assert!(p.has("js: uncaught Error: boom"), "{:?}", p.lines());
}

#[test]
fn records_made_by_a_callback_are_delivered_in_a_later_microtask() {
    let mut p = page();
    let got = p.run(
        "let k = 0;
         const o = new MutationObserver(rs => {
           console.log('call', ++k, rs.length, rs[0].target.id);
           if (k < 3) $('a').appendChild(el('x' + k));
           else $('a').setAttribute('title', 'ignored by childList');
         });
         o.observe($('a'), { childList: true });
         $('a').appendChild(el('x0'));",
    );
    assert_eq!(
        got,
        ["call 1 1 a", "call 2 1 a", "call 3 1 a"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_callback_that_mutates_its_target_forever_is_stopped_by_the_budget() {
    let options = HostOptions {
        callback_ms: 20,
        script_ms: 50,
        ..HostOptions::default()
    };
    let mut p = Page::with(PAGE, options);
    p.run(
        "globalThis.calls = 0;
         globalThis.o = new MutationObserver(() => { calls++; $('a').setAttribute('t', calls); });
         o.observe($('a'), { attributes: true });
         $('a').setAttribute('t', 0);",
    );
    // The host came back: the drain that ran out of time lost its records (the interrupt
    // itself surfaces at the page's next JS operation, not as that binding's error).
    assert!(!p.has("scripts stopped"), "{:?}", p.lines());
    let calls = p.run("console.log(calls)");
    let n = calls[0].parse::<u32>().unwrap();
    assert!(n > 10, "{calls:?}");
    // The loop is over: no further callbacks.
    p.advance(50);
    assert_eq!(
        p.run("console.log(calls)"),
        [n.to_string()],
        "{:?}",
        p.lines()
    );
    p.advance(50);
    assert_eq!(p.run("console.log('alive')"), ["alive"], "{:?}", p.lines());
    // Records an interrupt left queued go with the observer.
    p.run("o.disconnect()");
    assert_eq!(charges(&mut p).0, 0);
}

#[test]
fn a_full_queue_drops_the_oldest_records_with_one_warning() {
    let mut p = page();
    let got = p.run(
        "globalThis.o = new MutationObserver(rs => console.log('got', rs.length, rs[0].oldValue, rs[rs.length - 1].oldValue));
         o.observe($('a'), { attributes: true, attributeOldValue: true });
         for (let i = 0; i < 1100; i++) $('a').setAttribute('n', i);
         for (let i = 0; i < 10; i++) $('a').setAttribute('n', 'x' + i);",
    );
    // 1110 changes: the oldest 86 went (the first old value is null, then 0, 1, ...).
    assert_eq!(got, ["got 1024 85 x8"], "{:?}", p.lines());
    let warnings: Vec<_> = p
        .lines()
        .into_iter()
        .filter(|l| l.contains("MutationObserver") && l.contains("dropped"))
        .collect();
    assert_eq!(warnings.len(), 1, "{:?}", p.lines());
    // Delivered: it warns again when it fills again.
    p.run("for (let i = 0; i < 1100; i++) $('a').setAttribute('n', i);");
    let warnings = p
        .lines()
        .into_iter()
        .filter(|l| l.contains("MutationObserver") && l.contains("dropped"))
        .count();
    assert_eq!(warnings, 2, "{:?}", p.lines());
    p.run("o.disconnect()");
    assert_eq!(charges(&mut p).0, 0);
}

#[test]
fn queued_records_cannot_hold_more_than_the_node_cap() {
    // The records hold the nodes they name, so the page needs room for them.
    let mut config = embedded_browser::Config::default();
    config.limits.page_heap = 96 << 20;
    config.limits.js_heap = 48 << 20;
    // A debug build is slow at 4900-node writes: the entry's time must not be what ends it.
    let options = HostOptions {
        script_ms: 120_000,
        callback_ms: 120_000,
        ..HostOptions::default()
    };
    let mut p = Page::with_config(PAGE, options, config);
    let got = p.run(
        "let calls = [];
         globalThis.o = new MutationObserver(rs => console.log('got', rs.length, rs.reduce((n, r) => n + r.removedNodes.length, 0)));
         const box = document.createElement('div'); document.body.appendChild(box);
         o.observe(box, { childList: true });
         for (let i = 0; i < 3; i++) {
           box.innerHTML = '<br>'.repeat(4900);
           box.innerHTML = '';
         }",
    );
    // Each pair queues one record adding 4900 and one removing 4900: the oldest go, so that no
    // more than 16 384 nodes are referenced.
    assert_eq!(got.len(), 1, "{:?}", p.lines());
    let nodes: usize = got[0].split(' ').nth(2).unwrap().parse().unwrap();
    assert!(nodes <= 16_384, "{got:?}");
    assert!(p.has("dropped"), "{:?}", p.lines());
    p.run("o.disconnect()");
    assert_eq!(charges(&mut p).0, 0);
}

#[test]
fn registrations_past_the_cap_are_ignored_with_one_warning() {
    let mut p = page();
    let got = p.run(
        "globalThis.calls = 0;
         const els = [];
         for (let i = 0; i < 1100; i++) els.push(document.createElement('u'));
         const o = new MutationObserver(rs => { calls += rs.length; });
         els.forEach(e => { document.body.appendChild(e); o.observe(e, { attributes: true }); });
         els.forEach(e => e.setAttribute('x', 1));
         console.log('done');",
    );
    assert_eq!(got, ["done"], "{:?}", p.lines());
    assert_eq!(p.run("console.log(calls)"), ["1024"], "{:?}", p.lines());
    let warnings = p
        .lines()
        .into_iter()
        .filter(|l| l.contains("MutationObserver") && l.contains("registrations"))
        .count();
    assert_eq!(warnings, 1, "{:?}", p.lines());
}

#[test]
fn records_hold_the_nodes_they_name_until_delivered() {
    let mut p = page();
    let got = p.run(
        "const o = new MutationObserver(rs => {
           const r = rs[0];
           console.log(r.removedNodes[0].id, r.removedNodes[0].parentNode, r.removedNodes[0].firstChild.nodeType,
                       r.addedNodes.length, r.attributeName, r.attributeNamespace, r.oldValue, r.nextSibling && r.nextSibling.id);
         });
         o.observe($('a'), { childList: true });
         (function () { const x = $('b'); x.appendChild(el('deep')); x.remove(); })();",
    );
    // `b` left with its child; nothing but the record held it.
    assert_eq!(got, ["b null 3 0 null null null c"], "{:?}", p.lines());
}

#[test]
fn the_meter_returns_after_a_disconnect() {
    let mut p = page();
    let (zero, base) = charges(&mut p);
    assert_eq!(zero, 0);
    p.run(
        "globalThis.o = new MutationObserver(() => {});
         for (const id of ['a', 'b', 'c', 'd']) o.observe($(id), { attributes: true, attributeFilter: ['x', 'y'] });
         o.observe($('a'), { attributes: true, attributeFilter: ['x', 'y', 'z'] });",
    );
    let (held, extra) = charges(&mut p);
    assert!(held > 0 && extra >= base + held, "{held} {extra} {base}");
    // Queued records are charged too, and leave with `takeRecords` and `disconnect`.
    p.run(
        "o.observe($('a'), { attributes: true });
         $('a').setAttribute('title', 'r'); $('a').setAttribute('title', 's');
         console.log(o.takeRecords().length);
         $('a').setAttribute('title', 't');",
    );
    p.run("o.disconnect(); globalThis.o = null;");
    let (held, extra) = charges(&mut p);
    assert_eq!((held, extra), (0, base), "{:?}", p.lines());
}

#[test]
fn stats_report_observers_registrations_and_records() {
    let mut p = page();
    p.run(
        "const o = new MutationObserver(() => {});
         o.observe($('a'), { attributes: true }); o.observe($('b'), { attributes: true });
         $('a').setAttribute('title', 'x'); $('b').setAttribute('title', 'y');",
    );
    let pressure = p.b.host().pressure().unwrap();
    assert!(
        pressure.contains(
            "mutation observers 1, registrations 2, records delivered 2, records dropped 0"
        ),
        "{pressure}"
    );
}

#[test]
fn alpines_pattern_stays_sane() {
    // Alpine observes the document, reacts to added elements and changed attributes, and sets
    // attributes of its own from the callback.
    let mut p = page();
    p.run(
        "globalThis.calls = 0; globalThis.added = []; globalThis.changed = [];
         const mo = new MutationObserver(rs => {
           calls++;
           for (const r of rs) {
             if (r.type === 'childList') {
               for (const n of r.addedNodes) {
                 if (n.nodeType !== 1) continue;
                 added.push(n.id);
                 if (!n.hasAttribute('x-init')) n.setAttribute('x-init', '1');
               }
             } else if (r.type === 'attributes') {
               changed.push(r.attributeName + ':' + r.oldValue);
             }
           }
         });
         mo.observe(document, { subtree: true, childList: true, attributes: true, attributeOldValue: true });
         document.body.appendChild(el('one')); $('one').appendChild(el('two'));
         $('d').setAttribute('data-k', 'v');",
    );
    p.advance(20);
    assert_eq!(
        p.run("console.log(calls, added.join(), changed.join())"),
        ["2 one,two data-k:null,x-init:null,x-init:null"],
        "{:?}",
        p.lines()
    );
    assert!(!p.has("interrupted"), "{:?}", p.lines());
}

#[test]
fn script_made_nodes_of_the_host_make_no_records() {
    // `attachShadow` (the shim's container, the engine's root) and what is written in the root
    // are not changes to the light tree an observer of the body sees.
    let mut p = page();
    let got = seen_in(
        &mut p,
        SUBTREE,
        "const r = $('d').attachShadow({ mode: 'open' }); r.innerHTML = '<b id=in>x</b>'; r.getElementById('in').id = 'in2';",
    );
    assert_eq!(got, "", "{:?}", p.lines());
    // The light tree still reports.
    let got = seen_in(&mut p, SUBTREE, "$('d').appendChild(el('l'))");
    assert!(got.contains("C d +[l]"), "{got}");
}

#[cfg(feature = "js-shadow-shim")]
#[test]
fn adopted_style_sheets_of_the_shim_make_no_records() {
    let mut p = page();
    let got = seen_in(
        &mut p,
        SUBTREE,
        "const r = $('d').attachShadow({ mode: 'open' });
         const s = new CSSStyleSheet(); s.replaceSync('b { color: red }');
         r.adoptedStyleSheets = [s]; r.adoptedStyleSheets = [];",
    );
    assert_eq!(got, "", "{:?}", p.lines());
}

#[test]
fn input_values_and_the_selected_state_are_not_attribute_changes() {
    let mut p = page();
    let got = seen_in(
        &mut p,
        SUBTREE,
        "const i = document.createElement('input'); $('d').appendChild(i); i.value = 'typed';",
    );
    assert_eq!(got, "C d +[INPUT] -[] -^-", "{:?}", p.lines());
}

#[test]
fn nothing_is_recorded_while_no_observer_exists() {
    let mut p = page();
    // Nothing is held for a page that never observes.
    p.run("for (let i = 0; i < 20000; i++) $('a').setAttribute('n', i);");
    assert!(p.b.host().meter().unwrap().used() < 4 << 20);
    let got = p.run(
        "const o = new MutationObserver(() => {}); o.observe($('a'), { attributes: true });
         console.log(o.takeRecords().length);",
    );
    assert_eq!(got, ["0"]);
}

#[test]
fn unload_drops_the_observers() {
    let mut p = page();
    p.run("new MutationObserver(() => {}).observe($('a'), { attributes: true });");
    p.b.load("http://dev.local/two");
    p.settle();
    assert!(p.has("two ran"), "{:?}", p.lines());
    let got = p.run("const o = new MutationObserver(() => console.log('x')); console.log(o.takeRecords().length)");
    assert_eq!(got, ["0"]);
}

/// `toggleAttribute` comes with `js-dom-traversal`.
#[cfg(feature = "js-dom-traversal")]
#[test]
fn toggle_attribute_makes_records() {
    assert_eq!(
        seen(SUBTREE, "$('b').toggleAttribute('hidden')"),
        "A b hidden null"
    );
    assert_eq!(
        seen(
            SUBTREE,
            "$('b').toggleAttribute('hidden'); $('b').toggleAttribute('hidden')"
        ),
        "A b hidden null ; A b hidden "
    );
}

// ---- review fixes: weak targets, caps while building, swallowed drains, delivery turns ----

#[test]
fn registrations_do_not_pin_their_targets_and_the_cap_does_not_lock_up() {
    let mut p = page();
    let got = p.run(
        "globalThis.calls = 0;
         globalThis.o = new MutationObserver(rs => { calls += rs.length; });
         for (let i = 0; i < 1100; i++) {
           const e = el('q' + i);
           document.body.appendChild(e);
           o.observe(e, { attributes: true });
           e.remove();
         }
         console.log('done');",
    );
    assert_eq!(got, ["done"], "{:?}", p.lines());
    // Nothing references the removed targets: their registrations went with them.
    p.settle();
    let (held, _) = charges(&mut p);
    assert!(held < 4096, "{held}");
    // A live target is still accepted, and reports.
    p.run("o.observe($('a'), { attributes: true }); $('a').setAttribute('t', 1);");
    assert_eq!(p.run("console.log(calls)"), ["1"], "{:?}", p.lines());
    assert!(!p.has("registrations"), "{:?}", p.lines());
}

#[test]
fn the_1100th_registration_of_a_dropped_target_is_accepted_within_one_script() {
    let mut p = page();
    let got = p.run(
        "globalThis.calls = 0;
         const o = new MutationObserver(rs => { calls += rs.length; });
         for (let i = 0; i < 1100; i++) {
           const e = el('q' + i);
           document.body.appendChild(e);
           o.observe(e, { attributes: true });
           e.remove();
         }
         const last = el('last');
         document.body.appendChild(last);
         o.observe(last, { attributes: true });
         last.setAttribute('x', 1);
         console.log('done');",
    );
    assert_eq!(got, ["done"], "{:?}", p.lines());
    assert_eq!(p.run("console.log(calls)"), ["1"], "{:?}", p.lines());
    assert!(!p.has("registrations"), "{:?}", p.lines());
}

#[test]
fn a_huge_append_with_many_observers_is_cut_by_the_caps_and_the_deadline() {
    let options = HostOptions {
        callback_ms: 200,
        script_ms: 500,
        ..HostOptions::default()
    };
    let mut p = Page::with(PAGE, options);
    p.run(
        "globalThis.obs = [];
         for (let i = 0; i < 1024; i++) {
           const o = new MutationObserver(() => {});
           o.observe(document.body, { childList: true, subtree: true });
           obs.push(o);
         }",
    );
    let start = std::time::Instant::now();
    p.run(
        "const nodes = [];
         for (let i = 0; i < 16000; i++) nodes.push(document.createElement('u'));
         document.body.append(...nodes);",
    );
    p.run("console.log(obs[0].takeRecords().length)");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    let used = p.b.host().meter().unwrap().used();
    assert!(used < 64 << 20, "{used}");
    // The page is alive.
    assert_eq!(p.run("console.log('alive')"), ["alive"], "{:?}", p.lines());
    p.run("obs.forEach(o => o.disconnect())");
    assert_eq!(charges(&mut p).0, 0);
}

#[test]
fn a_failed_drain_is_not_the_calls_error() {
    let mut p = page();
    p.run("globalThis.o = new MutationObserver(() => {}); o.observe(document.body, { childList: true });");
    super::super::mutation::fail_next_drain();
    let got = p.run(
        "let threw = null, ret = null;
         try { ret = document.body.appendChild(el('z')); } catch (e) { threw = String(e); }
         console.log('threw ' + threw + ' ret ' + (ret && ret.id) + ' in ' + !!$('z'));
         ",
    );
    assert_eq!(got, ["threw null ret z in true"], "{:?}", p.lines());
    // The call's own exception stays the call's result.
    super::super::mutation::fail_next_drain();
    let got = p.run(
        "try { document.body.appendChild({}); } catch (e) { console.log('own error kept ' + (e instanceof TypeError)); }
         document.body.setAttribute('t', 1);",
    );
    assert_eq!(got, ["own error kept true"], "{:?}", p.lines());
    assert!(p.has("records lost"), "{:?}", p.lines());
}

#[test]
fn an_observer_disconnected_by_an_earlier_callback_gets_nothing() {
    let mut p = page();
    let got = p.run(
        "const o1 = new MutationObserver(() => { console.log('first'); o2.disconnect(); });
         const o2 = new MutationObserver(() => console.log('second'));
         o1.observe($('a'), { childList: true }); o2.observe($('a'), { childList: true });
         $('a').appendChild(el('x'));",
    );
    assert_eq!(got, ["first"], "{:?}", p.lines());
}

#[test]
fn records_made_by_a_callback_join_a_later_observers_batch_of_the_same_delivery() {
    let mut p = page();
    let got = p.run(
        "let once = true;
         const o1 = new MutationObserver(rs => { console.log('first ' + rs.length); if (once) { once = false; $('a').appendChild(el('y')); } });
         const o2 = new MutationObserver(rs => console.log('second ' + rs.length));
         o1.observe($('a'), { childList: true }); o2.observe($('a'), { childList: true });
         $('a').appendChild(el('x'));",
    );
    assert_eq!(got, ["first 1", "second 2", "first 1"], "{:?}", p.lines());
}

#[test]
fn take_records_in_a_callback_returns_the_current_queue() {
    let mut p = page();
    let got = p.run(
        "const o1 = new MutationObserver(() => {
           $('a').appendChild(el('y'));
           console.log('own ' + o1.takeRecords().length + ' other ' + o2.takeRecords().length);
         });
         const o2 = new MutationObserver(() => console.log('second called'));
         o1.observe($('a'), { childList: true }); o2.observe($('a'), { childList: true });
         $('a').appendChild(el('x'));",
    );
    assert_eq!(got, ["own 1 other 2"], "{:?}", p.lines());
}

#[cfg(feature = "js-shadow-dom")]
#[test]
fn a_subtree_registration_on_a_host_does_not_see_its_shadow_tree() {
    let mut p = page();
    p.run("globalThis.sr = $('d').attachShadow({ mode: 'open' });");
    let got = seen_in(
        &mut p,
        "{ childList: true, subtree: true }",
        "sr.appendChild(el('inside')); $('d').appendChild(el('light'));",
    );
    // `watch` observes the body: the light child is seen, the shadow tree's is not.
    assert_eq!(got, "C d +[light] -[] -^-", "{:?}", p.lines());
}

#[test]
fn a_page_dropped_without_a_reset_leaves_recording_off() {
    let mut p = page();
    p.run("new MutationObserver(() => {}).observe($('a'), { attributes: true });");
    assert_eq!(super::super::mutation::active(), 1);
    drop(p);
    assert_eq!(super::super::mutation::active(), 0);
}

#[test]
fn attribute_filters_are_capped_by_count_and_name_length() {
    let mut p = page();
    let got = p.run(
        "const names = ['x'.repeat(300)]; for (let i = 0; i < 100; i++) names.push('n' + i);
         const o = new MutationObserver(rs => console.log(rs.map(r => r.attributeName).join(',')));
         o.observe($('a'), { attributes: true, attributeFilter: names });
         $('a').setAttribute('n3', 1); $('a').setAttribute('n80', 1); $('a').setAttribute('x'.repeat(300), 1);",
    );
    assert_eq!(got, ["n3"], "{:?}", p.lines());
    assert!(p.has("attributeFilter"), "{:?}", p.lines());
}

// ---- review fixes: the callback must not root its target through the observer ----

#[test]
fn an_observer_whose_callback_closes_over_its_removed_target_does_not_lock_the_cap() {
    let mut p = page();
    let got = p.run(
        "globalThis.calls = 0;
         for (let i = 0; i < 1100; i++) {
           const e = document.createElement('div');
           document.body.append(e);
           new MutationObserver(() => e.id).observe(e, { attributes: true });
           e.remove();
         }
         const last = el('last');
         document.body.append(last);
         new MutationObserver(rs => { calls += rs.length; }).observe(last, { attributes: true });
         last.setAttribute('x', 1);
         console.log('done');",
    );
    assert_eq!(got, ["done"], "{:?}", p.lines());
    assert_eq!(p.run("console.log(calls)"), ["1"], "{:?}", p.lines());
    assert!(!p.has("registrations"), "{:?}", p.lines());
    // Only the live registration is left once the garbage is collected and swept.
    p.b.host_mut().gc();
    p.run("document.body.append(el('s'))");
    let (held, _) = charges(&mut p);
    assert!(held < 2048, "{held}");
}

#[test]
fn an_observer_only_its_registration_on_a_live_node_references_still_delivers() {
    let mut p = page();
    p.run(
        "globalThis.calls = 0;
         (() => { new MutationObserver(rs => { calls += rs.length; }).observe($('a'), { attributes: true }); })();",
    );
    p.b.host_mut().gc();
    p.b.host_mut().gc();
    p.run("$('a').setAttribute('t', 1);");
    p.advance(20);
    assert_eq!(p.run("console.log(calls)"), ["1"], "{:?}", p.lines());
    // And after delivery (no queue left) it is still held by the node.
    p.b.host_mut().gc();
    p.run("$('a').setAttribute('t', 2);");
    p.advance(20);
    assert_eq!(p.run("console.log(calls)"), ["2"], "{:?}", p.lines());
}

#[test]
fn an_observer_nothing_references_is_dropped_from_the_list_with_its_charge() {
    let mut p = page();
    p.run(
        "globalThis.keep = [];
         for (let i = 0; i < 20; i++) {
           const e = document.createElement('div');
           document.body.append(e);
           new MutationObserver(() => e.id).observe(e, { attributes: true });
           e.remove();
         }",
    );
    p.b.host_mut().gc();
    p.run("document.body.append(el('s'))");
    p.b.host_mut().gc();
    p.run("document.body.append(el('t'))");
    let (held, _) = charges(&mut p);
    assert_eq!(held, 0, "{:?}", p.lines());
}

#[test]
fn a_view_write_is_recorded_before_the_node_leaves() {
    // `style`, `dataset` and `classList` are exotic objects: their writes must reach the
    // observers like any other attribute write, even when the node is removed right after.
    for write in [
        "c.style.color = 'red'",
        "c.style.cssText = 'color: red'",
        "c.dataset.x = '1'",
        "c.classList.value = 'k'",
    ] {
        let got = seen(
            "{ attributes: true, subtree: true }",
            &format!("const c = $('c'); {write}; c.remove();"),
        );
        assert!(got.starts_with("A c "), "{write}: {got}");
    }
    let got = seen(
        "{ attributes: true, subtree: true }",
        "const c = $('c'); c.dataset.x = '1'; delete c.dataset.x; c.remove();",
    );
    assert_eq!(got.matches("A c data-x").count(), 2, "{got}");
}

#[test]
fn a_view_write_in_a_promise_job_is_delivered_in_the_same_entry() {
    let mut p = page();
    let got = p.run(
        "new MutationObserver(rs => console.log('got ' + rs.length)).observe($('c'), { attributes: true });
         Promise.resolve().then(() => { $('c').style.color = 'red'; });",
    );
    assert_eq!(got, ["got 1"], "{:?}", p.lines());
}

#[test]
fn a_failed_delivery_loses_its_records_but_not_the_other_observers() {
    let mut p = page();
    p.run(
        "globalThis.o1 = new MutationObserver(() => console.log('first'));
         globalThis.o2 = new MutationObserver(() => console.log('second'));
         o1.observe($('a'), { childList: true }); o2.observe($('a'), { childList: true });",
    );
    super::super::mutation::fail_next_delivery();
    let got = p.run("$('a').appendChild(el('x'));");
    assert_eq!(got, ["second"], "{:?}", p.lines());
    assert!(p.has("records lost"), "{:?}", p.lines());
    // The page's observers still work.
    let got = p.run("$('a').appendChild(el('y'));");
    assert_eq!(got, ["first", "second"], "{:?}", p.lines());
}

#[test]
fn a_mutation_observer_is_not_a_layout_observer() {
    let mut p = page();
    let got = p.run(
        "try { IntersectionObserver.prototype.observe.call(new MutationObserver(() => {}), $('a')); console.log('no throw'); }
         catch (e) { console.log(e.name); }",
    );
    assert_eq!(got, ["TypeError"], "{:?}", p.lines());
}

#[test]
fn a_failed_delivery_counts_every_record_it_loses() {
    let mut p = page();
    p.run(
        "globalThis.o = new MutationObserver(rs => console.log('got ' + rs.length));
         o.observe($('a'), { childList: true });",
    );
    super::super::mutation::fail_next_delivery();
    let got = p.run(
        "$('a').appendChild(el('x')); $('a').appendChild(el('y')); $('a').appendChild(el('z'));",
    );
    assert!(got.is_empty(), "{got:?}");
    let page = p.b.host().page.as_ref().unwrap();
    assert!(
        page.shared
            .mutations
            .borrow()
            .summary()
            .ends_with("records dropped 3")
    );
    // The observer is still registered and nothing is left queued.
    let got = p.run("$('a').appendChild(el('w'));");
    assert_eq!(got, ["got 1"], "{:?}", p.lines());
}
