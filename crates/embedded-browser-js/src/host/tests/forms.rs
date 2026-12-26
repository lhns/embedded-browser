//! `form.submit()`, `form.requestSubmit()` and `SubmitEvent.submitter`.

use embedded_browser::{Config, Key};

use super::super::HostOptions;
use super::{Page, URL};

/// A form of an input and two buttons at fixed places, another form's button, and a
/// listener that logs the submit event (`prevent`: and prevents it).
fn form_page(prevent: bool) -> Page {
    let config = Config {
        keyboard: false,
        ..Config::default()
    };
    Page::with_config(
        &format!(
            "<body style='margin:0'><form id=f action=/two method=get>
               <input id=q name=q value=1 style='display:block;width:200px;height:40px'>
               <button id=sb style='display:block;width:200px;height:40px'>go</button>
               <button id=pl type=button>plain</button>
               <input id=img type=image>
             </form>
             <form id=g><button id=gb>other</button></form>
             <script>
               const [f, pl, q, gb, img] = ['f', 'pl', 'q', 'gb', 'img'].map(id => document.getElementById(id));
               f.addEventListener('submit', e => {{
                 console.log('submit', e instanceof SubmitEvent, e.bubbles, e.cancelable,
                             e.submitter === null ? 'null' : e.submitter.id, e.target.id);
                 {}
               }});
             </script></body>",
            if prevent { "e.preventDefault();" } else { "" }
        ),
        HostOptions::default(),
        config,
    )
}

#[test]
fn submitter_is_an_accessor_on_the_prototype() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "const d = Object.getOwnPropertyDescriptor(SubmitEvent.prototype, 'submitter');
         const e = new SubmitEvent('submit');
         console.log(typeof d.get, d.set, e.submitter, 'submitter' in e,
                     Object.getOwnPropertyNames(e).includes('submitter'),
                     e instanceof Event, e.type, e.bubbles);",
    );
    assert_eq!(
        got,
        ["function undefined null true false true submit false"]
    );
}

#[test]
fn new_submit_event_honours_the_submitter_of_its_init_dictionary() {
    let mut p = Page::open("<form id=f><button id=b>b</button></form><script>0</script>");
    let got = p.run(
        "const b = document.getElementById('b');
         console.log(new SubmitEvent('submit', { submitter: b }).submitter === b,
                     new SubmitEvent('submit', { submitter: null }).submitter,
                     new SubmitEvent('submit', { submitter: undefined }).submitter);
         try { new SubmitEvent('submit', { submitter: {} }); } catch (e) { console.log(e.name); }
         try { new SubmitEvent('submit', { submitter: 1 }); } catch (e) { console.log(e.name); }",
    );
    assert_eq!(got, ["true null null", "TypeError", "TypeError"]);
}

#[test]
fn a_click_on_a_submit_button_fires_submit_with_it_as_submitter() {
    let mut p = form_page(true);
    p.tap(10, 60);
    assert_eq!(p.info(), ["submit true true true sb f"], "{:?}", p.lines());
    assert_eq!(p.b.url(), Some(URL), "prevented");
}

#[test]
fn enter_in_a_field_fires_submit_with_the_default_button_as_submitter() {
    let mut p = form_page(true);
    p.tap(10, 20);
    p.b.key(Key::Enter);
    p.settle();
    assert_eq!(p.info(), ["submit true true true sb f"], "{:?}", p.lines());
}

#[test]
fn request_submit_without_a_button_has_a_null_submitter_and_navigates() {
    let mut p = form_page(false);
    let got = p.run("f.requestSubmit(); console.log('returned')");
    assert_eq!(got, ["submit true true true null f", "returned"]);
    p.settle();
    assert_eq!(p.b.url(), Some("http://dev.local/two?q=1"));
}

#[test]
fn request_submit_with_a_button_names_it_and_the_button_name_joins_the_query() {
    let mut p = Page::open(
        "<form id=f action=/two><input name=q value=1><button id=b name=go value=x>b</button>
         <input id=i type=submit name=s value=y></form>
         <script>const f = document.getElementById('f'), i = document.getElementById('i');
         f.addEventListener('submit', e => console.log(e.submitter.id))</script>",
    );
    assert_eq!(p.run("f.requestSubmit(i)"), ["i"]);
    p.settle();
    assert_eq!(p.b.url(), Some("http://dev.local/two?q=1"));
    // The fork's entry list leaves out an `<input type=submit>` even as submitter.
    let mut p = Page::open(
        "<form id=f action=/two><input name=q value=1><button id=b name=go value=x>b</button></form>
         <script>0</script>",
    );
    p.run("document.getElementById('f').requestSubmit(document.getElementById('b'))");
    p.settle();
    assert_eq!(p.b.url(), Some("http://dev.local/two?q=1&go=x"));
}

#[test]
fn request_submit_checks_its_submitter() {
    let mut p = form_page(true);
    let got = p.run(
        "const name = fn => { try { fn(); return 'ok'; } catch (e) { return e.name + ':' + (e instanceof DOMException); } };
         console.log(name(() => f.requestSubmit(pl)), name(() => f.requestSubmit(q)),
                     name(() => f.requestSubmit(gb)), name(() => f.requestSubmit({})),
                     name(() => f.requestSubmit(document.body)), name(() => f.requestSubmit(img)),
                     name(() => f.requestSubmit(null)));",
    );
    // The two valid calls fire the (prevented) submit event first.
    assert_eq!(
        got,
        [
            "submit true true true img f",
            "submit true true true null f",
            "TypeError:false TypeError:false NotFoundError:true TypeError:false TypeError:false ok ok"
        ]
    );
}

#[test]
fn a_prevented_submit_navigates_nowhere() {
    let mut p = form_page(true);
    p.run("f.requestSubmit()");
    p.settle();
    assert_eq!(p.b.url(), Some(URL));
}

#[test]
fn form_submit_navigates_without_an_event() {
    let mut p = form_page(false);
    let got = p.run("f.submit(); console.log('returned')");
    assert_eq!(got, ["returned"]);
    p.settle();
    assert_eq!(p.b.url(), Some("http://dev.local/two?q=1"));
}

#[test]
fn a_nested_request_submit_in_the_handler_does_nothing() {
    let mut p = Page::open(
        "<form id=f action=/two><input name=q value=1></form>
         <script>const f = document.getElementById('f'); let n = 0; f.addEventListener('submit', e => { n++; f.requestSubmit(); console.log('in', n); e.preventDefault(); })</script>",
    );
    let got = p.run("f.requestSubmit(); f.requestSubmit(); console.log('n', n)");
    assert_eq!(got, ["in 1", "in 2", "n 2"]);
}

#[test]
fn nested_submit_events_of_many_forms_end_cleanly() {
    const DEPTH: usize = 6;
    let forms: String = (0..DEPTH)
        .map(|i| format!("<form id=f{i} action=/two></form>"))
        .collect();
    let mut p = Page::open(&format!(
        "{forms}<script>
           for (let i = 0; i < {DEPTH}; i++) {{
             document.getElementById('f' + i).addEventListener('submit', e => {{
               e.preventDefault();
               if (i + 1 < {DEPTH}) document.getElementById('f' + (i + 1)).requestSubmit();
               else console.log('deepest');
             }});
           }}
         </script>"
    ));
    let got = p.run("document.getElementById('f0').requestSubmit(); console.log('done')");
    assert_eq!(got, ["deepest", "done"], "{:?}", p.lines());
    // Every form's flag was cleared: the last one fires again. (Deeper nesting hits the
    // host's small JS stack: an uncaught error, with the flags cleared as well.)
    let again = p.run(&format!(
        "document.getElementById('f{}').requestSubmit(); console.log('again')",
        DEPTH - 1
    ));
    assert_eq!(again, ["deepest", "again"], "{:?}", p.lines());
}

/// What a link and form guard script (Shopify's, on allbirds.com) reads before it does
/// anything: accessors and methods found by walking the prototype chain and calling the
/// descriptor's `get`, `set` or `value`. Whatever is missing is listed.
#[test]
fn the_accessors_a_form_guard_reads_are_reachable_along_the_prototype_chains() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got = p.run(
        "const find = (o, k) => { for (let g = o; g; g = Object.getPrototypeOf(g)) { const d = Object.getOwnPropertyDescriptor(g, k); if (d) return d; } return null; };
         const gets = {
           DOMException: ['name'], Document: ['URL', 'documentElement'],
           Element: ['assignedSlot', 'localName', 'namespaceURI', 'shadowRoot'],
           Event: ['bubbles', 'cancelBubble', 'cancelable', 'composed', 'defaultPrevented', 'target', 'type'],
           HTMLButtonElement: ['form', 'type'], HTMLInputElement: ['files', 'form', 'type'],
           HTMLTemplateElement: ['content'], HTMLTextAreaElement: ['value'],
           MouseEvent: ['button', 'ctrlKey', 'metaKey', 'shiftKey'],
           Node: ['baseURI', 'firstChild', 'isConnected', 'lastChild', 'nextSibling', 'nodeName', 'ownerDocument', 'parentNode'],
           NodeList: ['length'], ShadowRoot: ['host', 'mode'], SubmitEvent: ['submitter'],
           Text: ['assignedSlot'], URL: ['hostname', 'href', 'origin', 'protocol', 'search'],
         };
         const fns = {
           Document: ['createElement', 'querySelector', 'querySelectorAll'],
           Element: ['closest', 'getAttribute', 'getAttributeNS', 'matches', 'querySelector', 'remove', 'setAttribute'],
           Event: ['composedPath', 'preventDefault', 'stopImmediatePropagation'],
           EventTarget: ['addEventListener', 'dispatchEvent', 'removeEventListener'],
           FormData: ['forEach'], HTMLDialogElement: ['close'], HTMLElement: ['click'], HTMLFormElement: ['submit', 'requestSubmit'],
           Node: ['appendChild', 'contains', 'getRootNode'], NodeList: ['item'],
           URLSearchParams: ['append', 'toString'],
         };
         const missing = [];
         for (const [c, ks] of Object.entries(gets)) for (const k of ks) {
           const d = typeof globalThis[c] === 'function' ? find(globalThis[c].prototype, k) : null;
           if (!d || typeof d.get !== 'function') missing.push(c + '.' + k);
         }
         for (const [c, ks] of Object.entries(fns)) for (const k of ks) {
           const d = typeof globalThis[c] === 'function' ? find(globalThis[c].prototype, k) : null;
           if (!d || typeof d.value !== 'function') missing.push(c + '.' + k + '()');
         }
         console.log(missing.join(' '));",
    );
    assert_eq!(got, [""]);
}

const CLICK_LOG: &str = "<script>
  const log = e => console.log(e.type, e.target.id);
  document.addEventListener('click', log); document.addEventListener('submit', log);
</script>";

#[test]
fn click_on_a_disabled_control_does_nothing() {
    let mut p = Page::open(&format!(
        "<form id=f action=/two><input name=q value=1>
           <button id=b disabled>b</button>
           <input id=i disabled type=checkbox>
           <fieldset disabled>
             <legend><button id=inleg>l</button></legend>
             <button id=fs>f</button>
             <fieldset><button id=deep>d</button></fieldset>
             <legend><button id=second>s</button></legend>
           </fieldset>
           <button id=ok>ok</button></form>{CLICK_LOG}"
    ));
    let got = p.run(
        "for (const id of ['b', 'i', 'fs', 'deep', 'second'])
           document.getElementById(id).click();
         console.log('done');",
    );
    assert_eq!(got, ["done"], "{:?}", p.lines());
    p.settle();
    assert_eq!(p.b.url(), Some(URL));
    // The first legend's controls and enabled ones still click and submit.
    let got = p.run("document.getElementById('inleg').click()");
    assert_eq!(got, ["click inleg", "submit f"]);
}

#[test]
fn a_click_in_progress_makes_a_nested_click_of_the_same_element_a_no_op() {
    let mut p = Page::open(
        "<button id=a type=button>a</button><button id=b type=button>b</button>
         <script>
           const [a, b] = ['a', 'b'].map(id => document.getElementById(id));
           let n = 0;
           a.addEventListener('click', () => { n++; a.click(); b.click(); });
           b.addEventListener('click', () => console.log('b clicked'));
         </script>",
    );
    let got = p.run("a.click(); console.log('n', n); a.click(); console.log('n', n)");
    // `a.click()` inside its own handler does nothing; another element's click goes through;
    // the flag is gone afterwards.
    assert_eq!(got, ["b clicked", "n 1", "b clicked", "n 2"]);
}

#[test]
fn a_submit_the_user_made_blocks_a_nested_request_submit() {
    let config = Config {
        keyboard: false,
        ..Config::default()
    };
    let mut p = Page::with_config(
        "<body style='margin:0'><form id=f action=/two>
           <button id=b style='display:block;width:200px;height:40px'>go</button></form>
         <script>
           const f = document.getElementById('f'); let n = 0;
           f.addEventListener('submit', e => { n++; f.requestSubmit(); console.log('submit', n); e.preventDefault(); });
         </script></body>",
        HostOptions::default(),
        config,
    );
    p.tap(10, 20);
    assert_eq!(p.info(), ["submit 1"], "{:?}", p.lines());
    // The flag was cleared with the dispatch.
    let got = p.run("f.requestSubmit()");
    assert_eq!(got, ["submit 2"]);
}

#[test]
fn range_is_not_a_global_since_none_can_be_made() {
    let mut p = Page::open("<p>x</p><script>0</script>");
    let got =
        p.run("console.log(typeof Range, typeof document.createRange, typeof globalThis.Range)");
    assert_eq!(got, ["undefined undefined undefined"]);
}

#[test]
fn a_keydown_handler_that_navigates_survives_the_enter_submit_bookkeeping() {
    let mut p = form_page(false);
    p.run(
        "q.addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); location.href = '/two'; } })",
    );
    p.tap(10, 20);
    p.b.key(Key::Enter);
    p.settle();
    assert_eq!(p.b.url(), Some("http://dev.local/two"));
}
