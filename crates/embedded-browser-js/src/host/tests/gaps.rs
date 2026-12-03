//! Members a large component site needed (Home Assistant's frontend on the host,
//! docs/js/ha-stock-real-host.md): `crypto`, `replaceWith`, `compareDocumentPosition`, the style
//! declaration's methods, control setters, `dialog`, `Window`, `getClientRects`, unhandled
//! rejections in the log, and the user agent option.

use super::super::HostOptions;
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
fn the_user_agent_can_be_set_for_measurement() {
    let options = HostOptions {
        user_agent: Some("Test/1.0".into()),
        ..HostOptions::default()
    };
    let mut p = Page::with("<script>0</script>", options);
    assert_eq!(p.run("console.log(navigator.userAgent)"), ["Test/1.0"]);
    let mut q = Page::open("<script>0</script>");
    assert!(q.run("console.log(navigator.userAgent)")[0].contains("embedded-browser"));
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
