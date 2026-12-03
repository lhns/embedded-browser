//! Members a large component site needed (Home Assistant's frontend on the host,
//! docs/js/ha-stock-real-host.md): `crypto`, `replaceWith`, `compareDocumentPosition`, the style
//! declaration's methods, control setters, `dialog`, `Window`, `getClientRects`, unhandled
//! rejections in the log.

use super::Page;

#[test]
fn crypto_fills_integer_arrays_and_makes_uuids() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const a = new Uint8Array(64); crypto.getRandomValues(a);
         const b = new Uint32Array(4); const r = crypto.getRandomValues(b);
         const errs = [];
         try { crypto.getRandomValues(new Float32Array(2)) } catch (e) { errs.push(e.name) }
         try { crypto.getRandomValues(new Uint8Array(65537)) } catch (e) { errs.push(e.name) }
         const u = crypto.randomUUID();
         console.log(a.some(x => x !== 0), r === b, b.some(x => x !== 0), errs.join(),
                     /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(u),
                     u !== crypto.randomUUID())",
    );
    assert_eq!(
        got,
        ["true true true TypeMismatchError,QuotaExceededError true true"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn replace_with_puts_the_nodes_in_its_place() {
    let mut p =
        Page::open("<div id=box><i id=a></i><b id=x></b><i id=c></i></div><script>0</script>");
    let got = p.run(
        "const x = document.getElementById('x'), box = document.getElementById('box');
         x.replaceWith('t', document.createElement('u'), x);
         console.log(box.innerHTML);
         x.replaceWith(document.createElement('s'));
         console.log(box.innerHTML, x.parentNode);
         x.replaceWith('nothing happens to a detached node');",
    );
    assert_eq!(
        got,
        [
            "<i id=\"a\" />t<u /><b id=\"x\" /><i id=\"c\" />",
            "<i id=\"a\" />t<u /><s /><i id=\"c\" /> null"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn compare_document_position_orders_nodes() {
    let mut p =
        Page::open("<div id=r><p id=a><i id=ai></i></p><p id=b></p></div><script>0</script>");
    let got = p.run(
        "const $ = id => document.getElementById(id);
         const d = document.createElement('div');
         console.log($('a').compareDocumentPosition($('b')), $('b').compareDocumentPosition($('a')),
                     $('a').compareDocumentPosition($('ai')), $('ai').compareDocumentPosition($('a')),
                     $('a').compareDocumentPosition($('a')),
                     $('a').compareDocumentPosition(d) & Node.DOCUMENT_POSITION_DISCONNECTED,
                     Node.DOCUMENT_POSITION_FOLLOWING, document.DOCUMENT_POSITION_CONTAINED_BY)",
    );
    assert_eq!(got, ["4 2 20 10 0 1 4 16"], "{:?}", p.lines());
}

#[test]
fn crypto_takes_typed_array_subclasses_and_all_integer_kinds() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "class Bytes extends Uint8Array {}
         const a = new Bytes(32); crypto.getRandomValues(a);
         const c = new Uint8ClampedArray(32); crypto.getRandomValues(c);
         const big = new BigUint64Array(4); crypto.getRandomValues(big);
         const part = new Uint8Array(new ArrayBuffer(16), 4, 8); crypto.getRandomValues(part);
         const errs = [];
         for (const bad of [[1, 2], new Float64Array(2), new DataView(new ArrayBuffer(4)), {}])
           try { crypto.getRandomValues(bad) } catch (e) { errs.push(e.name) }
         const whole = new Uint8Array(part.buffer);
         console.log(a.some(x => x), c.some(x => x), big.some(x => x),
                     whole.slice(0, 4).every(x => x === 0), whole.slice(12).every(x => x === 0),
                     errs.join())",
    );
    assert_eq!(
        got,
        [
            "true true true true true TypeMismatchError,TypeMismatchError,TypeMismatchError,TypeMismatchError"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn replace_with_reads_the_parent_after_converting_its_arguments() {
    let mut p = Page::open("<div id=a><i id=c></i></div><div id=b></div><script>0</script>");
    let got = p.run(
        "const c = document.getElementById('c');
         c.replaceWith({ toString() { document.getElementById('b').appendChild(c); return 'x' } });
         console.log(document.getElementById('a').innerHTML, document.getElementById('b').innerHTML)",
    );
    assert_eq!(got, [" x"], "{:?}", p.lines());
}

#[test]
fn replace_with_an_ancestor_throws_and_leaves_the_tree_alone() {
    let mut p = Page::open("<div id=a><p id=p><i id=c></i></p></div><script>0</script>");
    let got = p.run(
        "const [a, pp, c] = ['a', 'p', 'c'].map(id => document.getElementById(id));
         let name = '';
         try { c.replaceWith(a) } catch (e) { name = e.name }
         try { c.replaceWith(pp) } catch (e) { name += ',' + e.name }
         console.log(name, a.innerHTML)",
    );
    assert_eq!(
        got,
        ["HierarchyRequestError,HierarchyRequestError <p id=\"p\"><i id=\"c\" /></p>"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn style_set_property_ignores_bad_names_and_oversized_values() {
    let mut p = Page::open("<div id=d></div><script>0</script>");
    let got = p.run(
        "const s = document.getElementById('d').style;
         s.setProperty('COLOR', 'red');
         for (const bad of ['', '--', 'a;b', 'color:blue;x', 'x{y', 'a'.repeat(65), '--' + 'a'.repeat(70)])
           s.setProperty(bad, 'green');
         s.setProperty('--big', 'x'.repeat(9000));
         s.setProperty('--ok', '1');
         console.log(s.cssText, JSON.stringify(s.removeProperty('a;b')), s.removeProperty('color'))",
    );
    assert_eq!(got, ["color: red; --ok: 1; \"\" red"], "{:?}", p.lines());
}

#[test]
fn style_declaration_methods_set_custom_and_plain_properties() {
    let mut p = Page::open("<div id=d></div><script>0</script>");
    let got = p.run(
        "const s = document.getElementById('d').style;
         s.setProperty('--size', '16px'); s.setProperty('color', 'red');
         console.log(s.getPropertyValue('--size'), s.color, s.removeProperty('color'),
                     JSON.stringify(s.color));
         s.setProperty('--size', null);
         console.log(JSON.stringify(s.getPropertyValue('--size')))",
    );
    assert_eq!(got, ["16px red red \"\"", "\"\""], "{:?}", p.lines());
}

#[test]
fn controls_take_type_required_and_read_only() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "const i = Object.assign(document.createElement('input'),
                                 { type: 'checkbox', required: true, readOnly: true, placeholder: 'p' });
         console.log(i.type, i.required, i.readOnly, i.outerHTML);
         i.required = false;
         console.log(i.hasAttribute('required'))",
    );
    assert_eq!(
        got,
        [
            "checkbox true true <input type=\"checkbox\" required=\"\" readonly=\"\" placeholder=\"p\" />",
            "false"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn dialog_opens_and_closes_with_a_close_event() {
    let mut p = Page::open("<dialog id=d><p>hi</p></dialog><script>0</script>");
    let got = p.run(
        "const d = document.getElementById('d');
         d.addEventListener('close', () => console.log('close', d.open));
         console.log(d instanceof HTMLDialogElement, d.open, typeof d.showModal);
         d.showModal(); console.log(d.open, d.hasAttribute('open'));
         d.close(); d.close();
         d.show(); console.log(d.open)",
    );
    assert_eq!(
        got,
        ["true false function", "true true", "close false", "true"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn window_is_an_interface_only_the_global_is_an_instance_of() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "let e; try { new Window() } catch (x) { e = x.name }
         console.log(window instanceof Window, self instanceof Window, ({}) instanceof Window,
                     document instanceof Window, e)",
    );
    assert_eq!(got, ["true true false false TypeError"], "{:?}", p.lines());
}

#[test]
fn client_rects_are_empty_without_a_box() {
    let mut p = Page::open(
        "<div id=a style='height:10px'></div><div id=b style='display:none'></div><script>0</script>",
    );
    p.settle();
    let got = p.run(
        "const $ = id => document.getElementById(id);
         console.log($('a').getClientRects().length, $('a').getClientRects()[0].height,
                     $('b').getClientRects().length)",
    );
    assert_eq!(got, ["1 10 0"], "{:?}", p.lines());
}

#[test]
fn window_scrolling_is_a_logged_stub() {
    let mut p = Page::open("<div id=a></div><script>0</script>");
    p.run(
        "scrollTo({ top: 0 }); scrollBy(0, 10);
         const a = document.getElementById('a').animate([{ opacity: 0 }], 100); a.cancel();",
    );
    assert!(
        p.has("js: scrollTo is not supported (stub)"),
        "{:?}",
        p.lines()
    );
    assert!(
        p.has("js: Element.animate is not supported (stub)"),
        "{:?}",
        p.lines()
    );
}

#[test]
fn unhandled_rejections_are_logged_once_the_jobs_ran() {
    let mut p = Page::open("<script>0</script>");
    p.run(
        "Promise.reject(new TypeError('boom'));
         Promise.reject({ code: 3, message: 'lost' });
         const late = Promise.reject(new Error('handled in the same jobs'));
         Promise.resolve().then(() => late.catch(() => {}));",
    );
    let errors: Vec<_> = p
        .lines()
        .into_iter()
        .filter(|l| l.starts_with("js: unhandled rejection"))
        .collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].starts_with("js: unhandled rejection TypeError: boom (at "));
    assert_eq!(
        errors[1],
        "js: unhandled rejection {\"code\":3,\"message\":\"lost\"}"
    );
}

#[test]
fn a_rejection_reason_that_rejects_again_does_not_panic() {
    let mut p = Page::open("<script>0</script>");
    p.run("Promise.reject({ toString() { Promise.reject(2); return 'x' } })");
    let errors: Vec<_> = p
        .lines()
        .into_iter()
        .filter(|l| l.starts_with("js: unhandled rejection"))
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    p.run("1");
    assert!(p.lines().iter().any(|l| l == "js: unhandled rejection 2"));
}

#[test]
fn rejections_past_the_cap_are_counted() {
    let mut p = Page::open("<script>0</script>");
    p.run("for (let i = 0; i < 70; i++) Promise.reject(i)");
    let lines = p.lines();
    let n = lines
        .iter()
        .filter(|l| l.starts_with("js: unhandled rejection "))
        .count();
    assert_eq!(n, 64, "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("6 more unhandled rejections"))
    );
}

#[test]
fn an_uncaught_error_is_logged_with_where_it_was_thrown() {
    let p = Page::open("<script>function f() { null.x } f()</script>");
    assert!(
        p.lines()
            .iter()
            .any(|l| l.starts_with("js: uncaught TypeError") && l.contains("(at f (")),
        "{:?}",
        p.lines()
    );
}

#[test]
fn local_storage_entries_seed_a_store() {
    let (key, blob) = super::super::local_storage_entry(
        "http://dev.local",
        &[("hassTokens".into(), "{\"a\":1}".into())],
    );
    assert_eq!(key, "ls.http_3a_2f_2fdev.local");
    assert_eq!(&blob[..4], &10u32.to_le_bytes());
}

#[cfg(feature = "js-custom-elements")]
#[test]
fn internals_states_and_style_are_kept_apart() {
    let mut p = Page::open("<script>0</script>");
    let got = p.run(
        "class XS extends HTMLElement { constructor() { super(); this.i = this.attachInternals(); } }
         customElements.define('x-s', XS);
         const x = new XS(); x.i.states.add('on');
         x.style.setProperty('--a', '1');
         console.log(x.i.states.has('on'), x.style.getPropertyValue('--a'), x.i.states === x.style)",
    );
    assert_eq!(got, ["true 1 false"], "{:?}", p.lines());
}

#[cfg(all(feature = "js-shadow-shim", feature = "js-custom-elements"))]
#[test]
fn slots_report_the_light_children_they_would_get() {
    let mut p = Page::open("<x-h id=h><b slot=s>named</b><i>plain</i>text</x-h><script>0</script>");
    let got = p.run(
        "class XH extends HTMLElement {
           constructor() { super();
             this.attachShadow({ mode: 'open' }).innerHTML =
               '<slot></slot><slot name=s></slot><slot name=none><u>fallback</u></slot>'; } }
         customElements.define('x-h', XH);
         const [d, s, none] = document.getElementById('h').shadowRoot.querySelectorAll('slot');
         const tags = l => Array.from(l).map(n => n.nodeType === 1 ? n.localName : '#text').join();
         console.log(d instanceof HTMLSlotElement, s.name, tags(d.assignedNodes()),
                     tags(d.assignedElements()), tags(s.assignedElements()),
                     none.assignedNodes().length, tags(none.assignedElements({ flatten: true })))",
    );
    assert_eq!(got, ["true s i,#text i b 0 u"], "{:?}", p.lines());
}
