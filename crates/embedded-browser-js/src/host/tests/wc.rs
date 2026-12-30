//! Web components (docs/js/j2-design.md section 18): custom elements and their reactions,
//! `ElementInternals`, the tree walker and node import, the shadow shim and its sheets, and a
//! small Lit-style component written for these tests.

use super::Page;

/// The page's info lines, after `html` loaded.
fn run(html: &str) -> (Page, Vec<String>) {
    let p = Page::open(html);
    let lines = p.info();
    (p, lines)
}

#[test]
fn template_inner_html_lands_in_its_content() {
    let (_, lines) = run("<script>
        const t = document.createElement('template');
        t.innerHTML = '<b>x</b><!--m-->';
        console.log(t.childNodes.length, t.content.childNodes.length, t.content.firstChild.tagName,
                    t.content.lastChild.nodeType);
      </script>");
    assert_eq!(lines, ["0 2 B 8"]);
}

#[cfg(feature = "js-custom-elements")]
mod custom {
    use super::*;

    /// A class that logs its reactions to `log`.
    const LOGGER: &str = "
        const log = [];
        class XLog extends HTMLElement {
          static get observedAttributes() { return ['a', 'b']; }
          constructor() { super(); log.push('ctor ' + (this.getAttribute('id') || '')); }
          connectedCallback() { log.push('connected ' + this.id); }
          disconnectedCallback() { log.push('disconnected ' + this.id); }
          attributeChangedCallback(n, o, v) { log.push('attr ' + this.id + ' ' + n + ' ' + o + ' ' + v); }
        }
        const flush = () => { console.log(log.join(' | ')); log.length = 0; };
    ";

    #[test]
    fn define_upgrades_the_document_in_tree_order_then_reactions_follow_changes() {
        let (_, lines) = run(&format!(
            "<x-log id=one a=1 c=3></x-log><div><x-log id=two b=2></x-log></div>
             <script>{LOGGER}
               const one = document.getElementById('one');
               console.log(one instanceof XLog, one instanceof HTMLElement);
               customElements.define('x-log', XLog);
               console.log(one instanceof XLog, customElements.get('x-log') === XLog,
                           customElements.getName(XLog));
               flush();
               one.setAttribute('b', 'x'); one.setAttribute('c', 'y'); one.removeAttribute('a');
               one.id = 'one';
               flush();
               const two = document.getElementById('two');
               two.remove(); flush();
               document.body.appendChild(two); flush();
               document.body.prepend(two); flush();
               one.className = 'k'; one.toggleAttribute && one.toggleAttribute('a'); flush();
             </script>"
        ));
        assert_eq!(
            lines,
            [
                "false true",
                "true true x-log",
                "ctor one | attr one a null 1 | connected one | ctor two | attr two b null 2 | connected two",
                "attr one b null x | attr one a 1 null",
                "disconnected two",
                "connected two",
                "disconnected two | connected two",
                if cfg!(feature = "js-dom-traversal") {
                    "attr one a null "
                } else {
                    ""
                },
            ]
        );
    }

    #[test]
    fn create_element_and_new_construct_at_once_and_when_defined_resolves() {
        let (_, lines) = run(&format!(
            "<script>{LOGGER}
               customElements.whenDefined('x-log').then(c => console.log('defined', c === XLog));
               customElements.define('x-log', XLog);
               const a = document.createElement('x-log');
               const b = new XLog();
               console.log(a instanceof XLog, b instanceof XLog, a.tagName, b.isConnected);
               flush();
               document.body.append(a, b); flush();
               a.setAttribute('a', 'q'); flush();
               for (const [n, f] of [['x', () => customElements.define('nodash', class extends HTMLElement {{}})],
                                     ['dup', () => customElements.define('x-log', class extends HTMLElement {{}})],
                                     ['ctor', () => customElements.define('x-other', XLog)],
                                     ['is', () => customElements.define('x-btn', class extends HTMLElement {{}}, {{ extends: 'button' }})],
                                     ['plain', () => new (class extends HTMLElement {{}})()]]) {{
                 try {{ f(); console.log(n, 'ok'); }} catch (e) {{ console.log(n, e.name); }}
               }}
             </script>"
        ));
        assert_eq!(
            lines,
            [
                "true true X-LOG false",
                "ctor  | ctor ",
                "connected  | connected ",
                "attr  a null q",
                "x SyntaxError",
                "dup NotSupportedError",
                "ctor NotSupportedError",
                "is NotSupportedError",
                "plain TypeError",
                "defined true",
            ]
        );
    }

    #[test]
    fn parsed_and_inserted_elements_upgrade_only_once_connected() {
        let (_, lines) = run(&format!(
            "<div id=host></div>
             <script>{LOGGER}
               customElements.define('x-log', XLog);
               const d = document.createElement('div');
               d.innerHTML = '<x-log id=p a=1></x-log>';
               console.log(d.firstChild instanceof XLog); flush();
               document.body.appendChild(d);
               console.log(d.firstChild instanceof XLog); flush();
               document.getElementById('host').innerHTML = '<x-log id=q></x-log><span><x-log id=r></x-log></span>';
               flush();
               document.getElementById('host').innerHTML = '';
               flush();
               document.getElementById('host').insertAdjacentHTML('beforeend', '<x-log id=s></x-log>');
               flush();
             </script>"
        ));
        assert_eq!(
            lines,
            [
                "false",
                "",
                "true",
                "ctor p | attr p a null 1 | connected p",
                "ctor q | connected q | ctor r | connected r",
                "disconnected q | disconnected r",
                "ctor s | connected s",
            ]
        );
    }

    #[test]
    fn clones_upgrade_but_template_content_stays_inert() {
        let (_, lines) = run(&format!(
            "<template id=t><x-log id=in-tpl></x-log></template>
             <script>{LOGGER}
               customElements.define('x-log', XLog);
               const t = document.getElementById('t');
               console.log(t.content.firstChild instanceof XLog);
               const c = t.content.cloneNode(true);
               console.log(c.firstChild instanceof XLog); flush();
               const e = document.createElement('x-log');
               e.setAttribute('a', '5');
               flush();
               const e2 = e.cloneNode(false);
               console.log(e2 instanceof XLog, e2.getAttribute('a')); flush();
               document.body.appendChild(c); flush();
             </script>"
        ));
        assert_eq!(
            lines,
            [
                "false",
                "false",
                "",
                "ctor  | attr  a null 5",
                "true 5",
                "ctor  | attr  a null 5",
                "ctor in-tpl | connected in-tpl",
            ]
        );
    }

    #[test]
    fn a_throwing_constructor_or_callback_is_reported_and_the_call_goes_on() {
        let (p, lines) = run("<x-bad></x-bad><x-cb id=c></x-cb>
             <script>
               customElements.define('x-bad', class extends HTMLElement { constructor() { super(); throw new Error('boom'); } });
               customElements.define('x-cb', class extends HTMLElement { connectedCallback() { throw new Error('cb'); } });
               const c = document.getElementById('c');
               c.remove(); document.body.appendChild(c);
               console.log('still here', c.isConnected);
             </script>");
        assert_eq!(lines, ["still here true"]);
        assert!(p.has("js: uncaught Error: boom"), "{:?}", p.lines());
        assert_eq!(
            p.lines().iter().filter(|l| l.contains("Error: cb")).count(),
            2,
            "{:?}",
            p.lines()
        );
    }

    #[test]
    fn internals_hold_the_form_value_validity_and_states() {
        let (_, lines) = run("<form id=f><x-field id=x></x-field></form>
             <script>
               class XField extends HTMLElement {
                 static formAssociated = true;
                 constructor() { super(); this.i = this.attachInternals(); }
               }
               customElements.define('x-field', XField);
               class XPlain extends HTMLElement { constructor() { super(); this.i = this.attachInternals(); } }
               customElements.define('x-plain', XPlain);
               const x = document.getElementById('x');
               const i = x.i;
               console.log(i instanceof ElementInternals, i.form === document.getElementById('f'),
                           i.willValidate, i.validity.valid, i.validationMessage === '');
               i.setFormValue('v1');
               i.setValidity({ valueMissing: true }, 'needed');
               let fired = 0;
               x.addEventListener('invalid', () => fired++);
               console.log(i.validity.valid, i.validity.valueMissing, i.validationMessage,
                           i.checkValidity(), i.reportValidity(), fired);
               try { i.setValidity({ customError: true }); } catch (e) { console.log(e.name); }
               i.setValidity({});
               console.log(i.validity.valid, i.checkValidity());
               x.setAttribute('disabled', '');
               console.log(i.willValidate);
               i.states.add('on');
               console.log(i.states instanceof CustomStateSet, i.states.has('on'), i.states.size,
                           x.matches(':state(on)'));
               i.role = 'button';
               console.log(i.role);
               const p = new XPlain();
               try { p.i.setFormValue('x'); } catch (e) { console.log(e.name); }
               try { x.attachInternals(); } catch (e) { console.log(e.name); }
               try { document.createElement('div').attachInternals(); } catch (e) { console.log(e.name); }
             </script>");
        assert_eq!(
            lines,
            [
                "true true true true true",
                "false true needed false false 2",
                "TypeError",
                "true true",
                "false",
                // `:state()` parses but does not match (a Blitz fork follow-up).
                // The shim has no `:state()`; the engine matches it.
                if cfg!(feature = "js-shadow-dom") {
                    "true true 1 true"
                } else {
                    "true true 1 false"
                },
                "button",
                "NotSupportedError",
                "NotSupportedError",
                "NotSupportedError",
            ]
        );
    }
}

#[test]
fn template_inner_html_parses_table_rows_into_its_content() {
    let (_, lines) = run("<script>
        const t = document.createElement('template');
        t.innerHTML = '<tr><td>x</td></tr>';
        console.log(t.content.childNodes.length, t.content.firstChild && t.content.firstChild.tagName);
      </script>");
    assert_eq!(lines, ["1 TR"]);
}

#[cfg(all(feature = "js-custom-elements", feature = "js-dom-traversal"))]
#[test]
fn adopting_a_custom_element_out_of_template_content_runs_adopted_callback() {
    let (_, lines) = run("<template id=t></template>
         <script>
           let n = 0;
           customElements.define('x-ad', class extends HTMLElement { adoptedCallback() { n++; } });
           const t = document.getElementById('t');
           const el = document.createElement('x-ad');
           t.content.appendChild(el);
           document.adoptNode(el);
           const plain = document.createElement('x-ad');
           document.adoptNode(plain);
           console.log(n, el.parentNode);
         </script>");
    assert_eq!(lines, ["1 null"]);
}

#[cfg(feature = "js-dom-traversal")]
mod traversal {
    use super::*;

    #[test]
    fn a_tree_walker_follows_the_dom_algorithms() {
        let (_, lines) = run("<div id=r><p>a<!--c1--><b>x</b></p><!--c2--><i></i></div>
             <script>
               const r = document.getElementById('r');
               const names = n => n ? (n.nodeType === 8 ? '#' + n.data : n.nodeName) : 'null';
               const w = document.createTreeWalker(r, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_COMMENT);
               const seen = [];
               for (let n = w.nextNode(); n; n = w.nextNode()) seen.push(names(n));
               console.log(seen.join(' '), names(w.currentNode), w.root === r, w.whatToShow);
               const back = [];
               for (let n = w.previousNode(); n; n = w.previousNode()) back.push(names(n));
               console.log(back.join(' '));
               w.currentNode = r;
               console.log(names(w.firstChild()), names(w.nextSibling()), names(w.nextSibling()),
                           names(w.nextSibling()), names(w.parentNode()), names(w.lastChild()));
               const f = document.createTreeWalker(r, NodeFilter.SHOW_ALL,
                 { acceptNode: n => n.nodeName === 'P' ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT });
               const s2 = [];
               for (let n = f.nextNode(); n; n = f.nextNode()) s2.push(names(n));
               console.log(s2.join(' '));
               const rj = document.createTreeWalker(r, 1, n => n.nodeName === 'P' ? 2 : 1);
               const s3 = [];
               for (let n = rj.nextNode(); n; n = rj.nextNode()) s3.push(names(n));
               console.log(s3.join(' '), NodeFilter.SHOW_ALL);
             </script>");
        assert_eq!(
            lines,
            [
                "P #c1 B #c2 I I true 129",
                "#c2 B #c1 P DIV",
                "P #c2 I null DIV I",
                "#text #c1 B #text #c2 I",
                "I 4294967295",
            ]
        );
    }

    #[test]
    fn a_walker_over_the_document_walks_a_fragment_set_as_current() {
        // Lit keeps one walker over the document and points it at each template instance.
        let (_, lines) = run("<script>
               const w = document.createTreeWalker(document, 129);
               const t = document.createElement('template');
               t.innerHTML = '<div><!--?m--><span></span></div><!--?n-->';
               const f = document.importNode(t.content, true);
               w.currentNode = f;
               const seen = [];
               for (let n = w.nextNode(); n; n = w.nextNode()) seen.push(n.nodeName);
               console.log(seen.join(' '), f.nodeName, f.childNodes.length);
             </script>");
        assert_eq!(lines, ["DIV #comment SPAN #comment #document-fragment 2"]);
    }

    #[test]
    fn element_members_for_template_code() {
        let (_, lines) = run("<p id=p a=1 b=2></p>
             <script>
               const p = document.getElementById('p');
               console.log(p.getAttributeNames().join(), p.hasAttributes(), p.localName, p.nodeName,
                           document.createElement('i').hasAttributes(), document.createTextNode('x').nodeName);
               console.log(p.toggleAttribute('c'), p.hasAttribute('c'), p.toggleAttribute('c'),
                           p.hasAttribute('c'), p.toggleAttribute('a', true), p.toggleAttribute('z', false));
               const d = document.adoptNode(p);
               console.log(d === p, p.isConnected);
               try { document.importNode(document); } catch (e) { console.log(e.name); }
             </script>");
        assert_eq!(
            lines,
            [
                "id,a,b true p P false #text",
                "true true false false true false",
                "true false",
                "NotSupportedError",
            ]
        );
    }
}

#[cfg(feature = "js-shadow-shim")]
mod shadow {
    use super::*;

    #[test]
    fn attach_shadow_makes_a_root_with_host_mode_and_scoped_root_node() {
        let (_, lines) = run("<div id=h><span id=light>l</span></div><p id=p></p>
             <script>
               const h = document.getElementById('h');
               const r = h.attachShadow({ mode: 'open' });
               r.innerHTML = '<b id=in>s</b>';
               const b = r.getElementById('in');
               console.log(r instanceof ShadowRoot, r instanceof DocumentFragment, r.host === h,
                           r.mode, h.shadowRoot === r, r.nodeType, b.getRootNode() === r,
                           b.getRootNode({ composed: true }) === document, b.isConnected);
               const c = document.getElementById('p').attachShadow({ mode: 'closed' });
               console.log(document.getElementById('p').shadowRoot, c.mode);
               for (const f of [() => h.attachShadow({ mode: 'open' }),
                                () => document.createElement('a').attachShadow({ mode: 'open' }),
                                () => h.attachShadow({})]) {
                 try { f(); } catch (e) { console.log(e.name); }
               }
               const copy = h.cloneNode(true);
               console.log(copy.shadowRoot, copy.children.length, copy.firstElementChild.id);
             </script>");
        assert_eq!(
            lines,
            [
                "true true true open true 11 true true true",
                "null closed",
                "NotSupportedError",
                "NotSupportedError",
                "TypeError",
                "null 1 light",
            ]
        );
    }

    #[cfg(not(feature = "js-shadow-dom"))]
    #[test]
    fn adopted_sheets_become_one_style_per_sheet_and_tag_and_apply() {
        let mut p = Page::open(
            "<style>body { margin: 0 }</style>
             <script>
               const sheet = new CSSStyleSheet();
               sheet.replaceSync(':host { display: block; width: 120px } .in { width: 40px; height: 10px; display: block }');
               globalThis.sheet = sheet;
               for (let i = 0; i < 5; i++) {
                 const h = document.createElement('x-box');
                 h.id = 'b' + i;
                 const r = h.attachShadow({ mode: 'open' });
                 r.adoptedStyleSheets = [sheet];
                 r.innerHTML = '<span class=in></span>';
                 document.body.appendChild(h);
               }
               const outside = document.createElement('span');
               outside.className = 'in'; outside.id = 'out';
               document.body.appendChild(outside);
               console.log(document.querySelectorAll('style').length, sheet.cssRules.length,
                           'adoptedStyleSheets' in Document.prototype, 'replace' in CSSStyleSheet.prototype,
                           document.getElementById('b0').shadowRoot.adoptedStyleSheets[0] === sheet);
             </script>",
        );
        p.advance(20);
        let lines = p.run(
            "{ const r = id => { const b = document.getElementById(id).getBoundingClientRect(); return b.width + 'x' + b.height; };
             const inner = document.getElementById('b3').shadowRoot.firstElementChild;
             console.log(r('b0'), r('b4'), inner.getBoundingClientRect().width,
                         document.getElementById('out').getBoundingClientRect().width); }",
        );
        // The page's own style and one for the sheet in `x-box`es.
        assert_eq!(p.info()[0], "2 2 true true true");
        assert_eq!(lines, ["120x10 120x10 40 0"], "{:?}", p.lines());
        // A change of the sheet rewrites its style; dropping the last use removes it.
        p.run("sheet.replaceSync('.in { width: 70px; height: 5px; display: block }');");
        p.advance(20);
        let lines = p.run(
            "{ const inner = document.getElementById('b3').shadowRoot.firstElementChild;
             console.log(inner.getBoundingClientRect().width, document.querySelectorAll('style').length); }
             for (let i = 0; i < 5; i++) document.getElementById('b' + i).shadowRoot.adoptedStyleSheets = [];
             console.log(document.querySelectorAll('style').length);
             document.adoptedStyleSheets = [sheet];
             console.log(document.querySelectorAll('style').length, document.adoptedStyleSheets.length);",
        );
        assert_eq!(lines, ["70 2", "1", "2 1"], "{:?}", p.lines());
    }
}

/// A small Lit-style component library written for this test (not Lit's code): a reactive
/// base class with observed attributes as properties, batched updates in a microtask, cached
/// `<template>`s with comment markers found by one tree walker over the document, instances
/// made with `importNode`, a shadow root with an adopted sheet, and events.
#[cfg(all(
    feature = "js-custom-elements",
    feature = "js-dom-traversal",
    feature = "js-shadow-shim"
))]
pub(super) mod lit_style {
    use super::*;

    /// The `<style>` elements in the document at the end of `read`.
    const STYLES: &str = if cfg!(feature = "js-shadow-dom") {
        "1"
    } else {
        "3"
    };

    pub(super) const LIB: &str = r#"
      const walker = document.createTreeWalker(document, 129);
      const cache = new Map();
      const MARK = 'm$';
      function html(strings, ...values) { return { strings, values }; }
      function prepare(strings) {
        let t = cache.get(strings);
        if (t) return t;
        const tpl = document.createElement('template');
        tpl.innerHTML = strings.map((s, i) => s + (i < strings.length - 1 ? (s.trimEnd().endsWith('=') ? '"' + MARK + i + '"' : '<!--' + MARK + i + '-->') : '')).join('');
        const parts = [];
        walker.currentNode = tpl.content;
        let index = -1, node;
        while ((node = walker.nextNode()) !== null) {
          index++;
          if (node.nodeType === 1 && node.hasAttributes()) {
            for (const name of node.getAttributeNames()) {
              const v = node.getAttribute(name);
              if (v.startsWith(MARK)) {
                parts.push({ kind: name.startsWith('@') ? 'event' : 'attr', index, name: name.replace(/^[@.?]/, ''),
                             bool: name.startsWith('?'), at: +v.slice(MARK.length) });
                node.removeAttribute(name);
              }
            }
          } else if (node.nodeType === 8 && node.data.startsWith(MARK)) {
            parts.push({ kind: 'child', index, at: +node.data.slice(MARK.length) });
          }
        }
        walker.currentNode = document;
        t = { tpl, parts };
        cache.set(strings, t);
        return t;
      }
      function render(result, root) {
        let inst = root.__inst;
        if (!inst || inst.strings !== result.strings) {
          const { tpl, parts } = prepare(result.strings);
          const frag = document.importNode(tpl.content, true);
          walker.currentNode = frag;
          const nodes = [];
          let index = -1, node;
          while ((node = walker.nextNode()) !== null) nodes[++index] = node;
          walker.currentNode = document;
          inst = { strings: result.strings, parts: parts.map(p => ({ ...p, node: nodes[p.index], text: null })) };
          root.replaceChildren(frag);
          root.__inst = inst;
        }
        for (const p of inst.parts) {
          const v = result.values[p.at];
          if (p.kind === 'child') {
            if (!p.text) { p.text = document.createTextNode(''); p.node.parentNode.insertBefore(p.text, p.node); }
            if (p.text.data !== String(v)) p.text.data = String(v);
          } else if (p.kind === 'event') {
            if (p.fn !== v) { if (p.fn) p.node.removeEventListener(p.name, p.fn); p.node.addEventListener(p.name, v); p.fn = v; }
          } else if (p.bool) {
            p.node.toggleAttribute(p.name, !!v);
          } else {
            p.node.setAttribute(p.name, String(v));
          }
        }
      }
      function css(text) { const s = new CSSStyleSheet(); s.replaceSync(text); return s; }
      class Reactive extends HTMLElement {
        static get observedAttributes() { return Object.keys(this.props || {}); }
        constructor() {
          super();
          this.__values = {};
          this.__pending = false;
          for (const k of Object.keys(this.constructor.props || {})) this.__values[k] = this.constructor.props[k];
        }
        connectedCallback() {
          if (!this.renderRoot) {
            this.renderRoot = this.attachShadow({ mode: 'open' });
            this.renderRoot.adoptedStyleSheets = [this.constructor.styles];
          }
          this.requestUpdate();
        }
        attributeChangedCallback(name, old, value) { this[name] = value; }
        requestUpdate() {
          if (this.__pending) return;
          this.__pending = true;
          Promise.resolve().then(() => { this.__pending = false; if (this.isConnected) { render(this.render(), this.renderRoot); this.updates = (this.updates || 0) + 1; } });
        }
        static define(name) {
          for (const k of Object.keys(this.props || {})) {
            Object.defineProperty(this.prototype, k, {
              get() { return this.__values[k]; },
              set(v) { if (this.__values[k] !== v) { this.__values[k] = v; this.requestUpdate(); } },
            });
          }
          customElements.define(name, this);
        }
      }
      class TCount extends Reactive {
        static props = { label: 'count', count: 0 };
        static styles = css(':host { display: block; width: 200px } button { display: block; box-sizing: border-box; width: 50px; height: 20px } .row[on] { height: 30px; display: block }');
        render() {
          return html`<span class="row" ?on=${this.count > 0}>${this.label}: ${this.count}</span><button @click=${() => this.count++}>+</button><t-badge n=${this.count}></t-badge>`;
        }
      }
      class TBadge extends Reactive {
        static props = { n: '0' };
        static styles = css(':host { display: block } b { display: block; width: 10px; height: 10px }');
        render() { return html`<b>${this.n}</b>`; }
      }
      class TFrame extends Reactive {
        static props = { taps: 0 };
        static styles = css(':host { display: block; width: 200px } .box { display: block; padding: 10px } span { display: block; height: 4px }');
        render() {
          return html`<span>${this.taps}</span><div class="box" @click=${() => this.taps++}><slot><i>empty</i></slot></div>`;
        }
      }
      TCount.define('t-count');
      TBadge.define('t-badge');
      TFrame.define('t-frame');
    "#;

    #[test]
    fn a_lit_style_component_renders_updates_and_handles_events() {
        let mut p = Page::open(&format!(
            "<style>body {{ margin: 0 }}</style><t-count id=c label=Clicks></t-count>
             <script>{LIB}</script>"
        ));
        p.advance(20);
        let read = "{ const c = document.getElementById('c');
             const r = c.shadowRoot;
             const badge = r.querySelector('t-badge');
             console.log(r.querySelector('.row').textContent, badge.shadowRoot.textContent,
                         c.updates, badge.updates, r.querySelector('.row').hasAttribute('on'),
                         document.querySelectorAll('style').length); }";
        // The page's style, and with the shim one per component tag.
        assert_eq!(
            p.run(read),
            [format!("Clicks: 0 0 1 1 false {STYLES}")],
            "{:?}",
            p.lines()
        );
        // A tap on the button: its listener from the template counts up, and the child updates.
        let rect = p.run(
            "{ const b = document.getElementById('c').shadowRoot.querySelector('button').getBoundingClientRect();
             console.log(Math.round(b.x + 5), Math.round(b.y + 5), b.width); }",
        );
        let xy: Vec<i32> = rect[0]
            .split(' ')
            .take(2)
            .map(|v| v.parse().unwrap())
            .collect();
        assert!(rect[0].ends_with(" 50"), "{rect:?}");
        p.tap(xy[0], xy[1]);
        p.advance(20);
        assert_eq!(
            p.run(read),
            [format!("Clicks: 1 1 2 2 true {STYLES}")],
            "{:?}",
            p.lines()
        );
        // An attribute change reaches the property and renders once.
        p.run("document.getElementById('c').setAttribute('label', 'Taps');");
        p.advance(20);
        assert_eq!(
            p.run(read),
            [format!("Taps: 1 1 3 2 true {STYLES}")],
            "{:?}",
            p.lines()
        );
        // The row's `[on]` style from the scoped sheet applies.
        let h = p.run(
            "console.log(document.getElementById('c').shadowRoot.querySelector('.row').getBoundingClientRect().height);",
        );
        assert_eq!(h, ["30"], "{:?}", p.lines());
        assert!(!p.has("uncaught"), "{:?}", p.lines());
    }
}

#[cfg(all(
    feature = "js-custom-elements",
    feature = "js-dom-traversal",
    feature = "js-shadow-dom"
))]
mod lit_slots {
    use super::*;

    /// The Lit-style component with a `<slot>`: its light child is laid out inside the
    /// component, a real tap on it is counted by the listener in the component's template
    /// (the event path goes slot, box, root, host), and the re-render keeps the slotted child.
    #[test]
    fn a_slotted_light_child_is_laid_out_inside_and_taps_reach_the_component() {
        let mut p = Page::open(&format!(
            "<style>body {{ margin: 0 }}</style>
             <t-frame id=f><button id=b style='display:block;width:50px;height:20px'>go</button></t-frame>
             <script>{}</script>",
            super::lit_style::LIB
        ));
        p.advance(20);
        let rects = p.run(
            "{ const r = e => { const b = e.getBoundingClientRect(); return [b.x, b.y, b.width].join(','); };
             const f = document.getElementById('f');
             console.log(r(document.getElementById('b')), r(f.shadowRoot.querySelector('.box')),
                         f.shadowRoot.querySelector('span').textContent,
                         document.getElementById('b').assignedSlot === f.shadowRoot.querySelector('slot'),
                         f.shadowRoot.querySelector('slot').assignedElements().length); }",
        );
        // 10px of the box's padding around the button (content-box: 50px plus its own padding and
        // border), below the 4px counter row.
        assert_eq!(rects, ["10,14,64 0,4,200 0 true 1"], "{:?}", p.lines());
        p.tap(15, 20);
        p.advance(20);
        let after = p.run(
            "{ const f = document.getElementById('f');
             console.log(f.shadowRoot.querySelector('span').textContent, f.updates,
                         f.firstElementChild === document.getElementById('b'),
                         f.shadowRoot.querySelector('slot').assignedElements().length); }",
        );
        assert_eq!(after, ["1 2 true 1"], "{:?}", p.lines());
        assert!(!p.has("uncaught"), "{:?}", p.lines());
    }
}

/// Regressions from the review of the first version.
#[cfg(all(
    feature = "js-custom-elements",
    feature = "js-dom-traversal",
    feature = "js-shadow-shim"
))]
mod review {
    use super::*;

    #[test]
    fn broken_page_css_in_an_adopted_sheet_does_not_panic() {
        let (p, lines) = run(r"<script>
          const r = document.createElement('x-c'); document.body.appendChild(r);
          const h = r.attachShadow({mode:'open'});
          for (const css of ['@media x {', '.a\\é {color:red}', '@media x { é',
                             '@media a{'.repeat(20000) + 'p{}' + '}'.repeat(20000)]) {
            // The engine refuses a text it would charge too much for (RangeError).
            try { const t = new CSSStyleSheet(); t.replaceSync(css); h.adoptedStyleSheets = [t]; }
            catch (e) { if (!(e instanceof RangeError)) throw e; }
          }
          console.log('ok');
        </script>");
        assert_eq!(lines, ["ok"], "{:?}", p.lines());
    }

    #[test]
    fn a_frozen_constructor_defines_and_later_definitions_work() {
        let (p, lines) = run("<script>
          const A = class extends HTMLElement {}; Object.freeze(A);
          customElements.define('x-a', A);
          console.log(customElements.get('x-a') === A, customElements.getName(A));
          class B extends HTMLElement {}
          customElements.define('x-b', B);
          document.body.innerHTML = '<x-a></x-a><x-b></x-b>';
          console.log(document.body.firstChild instanceof A, document.body.lastChild instanceof B,
                      document.createElement('x-a') instanceof A);
        </script>");
        assert_eq!(lines, ["true x-a", "true true true"], "{:?}", p.lines());
    }

    #[test]
    fn define_from_a_getter_of_define_is_refused_once() {
        let (_, lines) = run("<script>
          class D extends HTMLElement {
            static get observedAttributes() { customElements.define('x-d', class extends HTMLElement {}); return []; }
            attributeChangedCallback() {}
          }
          try { customElements.define('x-d', D); } catch (e) { console.log(e.name); }
          console.log(customElements.get('x-d') === D, typeof customElements.get('x-d'));
          document.body.innerHTML = '<x-d></x-d>';
          console.log(document.body.firstChild instanceof D);
        </script>");
        assert_eq!(lines, ["NotSupportedError", "false function", "false"]);
    }

    #[test]
    fn a_refused_template_write_keeps_the_content_and_inner_html_reads_it() {
        let (_, lines) = run("<script>
          const t = document.createElement('template'); t.innerHTML = '<p>keep</p>';
          console.log(t.innerHTML, t.content.childNodes.length);
          try { t.innerHTML = '<i>'.repeat(100000); } catch (e) { console.log('threw', e.name); }
          console.log(t.innerHTML, t.content.childNodes.length);
        </script>");
        assert_eq!(
            lines,
            ["<p>keep</p> 1", "threw RangeError", "<p>keep</p> 1"]
        );
    }

    #[cfg(not(feature = "js-shadow-dom"))]
    #[test]
    fn a_sheet_per_instance_adds_one_style_and_distinct_ones_are_capped() {
        let (p, lines) = run("<script>
          class C extends HTMLElement { constructor() { super(); const r = this.attachShadow({mode:'open'});
            const s = new CSSStyleSheet(); s.replaceSync('p{color:red}'); r.adoptedStyleSheets = [s]; } }
          customElements.define('x-c', C);
          for (let i = 0; i < 300; i++) { const e = document.createElement('x-c'); document.body.appendChild(e); e.remove(); }
          console.log(document.querySelectorAll('style').length);
          for (let i = 0; i < 300; i++) {
            const e = document.createElement('x-c'); document.body.appendChild(e);
            const s = new CSSStyleSheet(); s.replaceSync('p{width:' + i + 'px}');
            e.shadowRoot.adoptedStyleSheets = [s];
          }
          console.log(document.querySelectorAll('style').length);
          try { new CSSStyleSheet().replaceSync('a{}'.repeat(100000)); } catch (e) { console.log(e.name); }
        </script>");
        assert_eq!(lines, ["1", "256", "RangeError"], "{:?}", p.lines());
        assert!(p.has("more than 256 distinct adopted style sheets"));
    }

    #[test]
    fn attribute_callbacks_only_for_real_changes() {
        let (_, lines) = run("<script>
          class Q extends HTMLElement { static get observedAttributes() { return ['a', 'hidden']; }
            attributeChangedCallback(n, o, v) { console.log('cb', n, o, v); } }
          customElements.define('x-q', Q);
          const e = document.createElement('x-q'); document.body.appendChild(e);
          e.removeAttribute('a'); e.hidden = false; e.toggleAttribute('a', false);
          e.hidden = true; e.setAttribute('a', '1'); e.setAttribute('a', '1');
        </script>");
        assert_eq!(lines, ["cb hidden null ", "cb a null 1", "cb a 1 1"]);
    }

    #[test]
    fn css_text_reaches_attribute_changed_callback() {
        let (_, lines) = run("<script>
          class S extends HTMLElement { static get observedAttributes() { return ['style']; }
            attributeChangedCallback(n, o, v) { console.log('cb', n, o, v); } }
          customElements.define('x-s', S);
          const e = document.createElement('x-s'); document.body.appendChild(e);
          e.style.cssText = 'height: 2px';
          e.style.cssText = 'width: 1px';
        </script>");
        assert_eq!(
            lines,
            [
                "cb style null height: 2px",
                "cb style height: 2px width: 1px"
            ]
        );
    }

    #[test]
    fn style_property_writes_reach_attribute_changed_callback() {
        let (_, lines) = run("<script>
          class S extends HTMLElement { static get observedAttributes() { return ['style']; }
            attributeChangedCallback(n, o, v) { console.log('cb', n, o, v); } }
          customElements.define('x-s', S);
          const e = document.createElement('x-s'); document.body.appendChild(e);
          e.style.color = 'red';
          e.style.setProperty('width', '1px');
          e.style.backgroundColor = 'blue';
          e.style.removeProperty('width');
          e.style.removeProperty('width');
          e.style.color = 'red';
          delete e.style.color;
          e.style.removeProperty('background-color');
        </script>");
        assert_eq!(
            lines,
            [
                "cb style null color: red;",
                "cb style color: red; color: red; width: 1px;",
                "cb style color: red; width: 1px; color: red; width: 1px; background-color: blue;",
                "cb style color: red; width: 1px; background-color: blue; color: red; background-color: blue;",
                "cb style color: red; background-color: blue; background-color: blue;",
                "cb style background-color: blue; ",
            ]
        );
    }

    #[test]
    fn a_shadow_hosts_markup_does_not_show_the_shims_inline_style() {
        let (_, lines) = run("<div id=h>a</div><script>
          const w = 'style=' + String.fromCharCode(34);
          const h = document.getElementById('h');
          h.attachShadow({ mode: 'open' }).innerHTML = '<b>x</b>';
          console.log(h.innerHTML.includes(w), h.outerHTML.includes(w),
                      document.body.innerHTML.includes(w), h.innerHTML);
        </script>");
        assert_eq!(lines, ["false false false a"]);
    }

    #[test]
    fn a_name_with_a_dot_upgrades_only_its_own_elements() {
        let (_, lines) = run("<x-a class=b></x-a><script>
          customElements.define('x-a.b', class extends HTMLElement { constructor() { super(); console.log('ctor', this.localName); } });
          document.body.appendChild(document.createElement('x-a.b'));
          console.log('done');
        </script>");
        assert_eq!(lines, ["ctor x-a.b", "done"]);
    }

    #[test]
    fn imports_are_ignored_in_any_case() {
        let (_, lines) = run("<script>
          const s = new CSSStyleSheet();
          s.replaceSync('@IMPORT \"x.css\"; p { color: red }');
          console.log(s.cssRules.length);
          try { s.insertRule('@Import \"y.css\"'); } catch (e) { console.log(e.name); }
        </script>");
        assert_eq!(lines, ["1", "SyntaxError"]);
    }
}
