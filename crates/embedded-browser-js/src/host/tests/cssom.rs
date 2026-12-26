//! CSSOM style sheet access (docs/js/web-apis.md, roadmap node `js-cssom-sheet`): `<style>.sheet`,
//! `document.styleSheets`, rules and their `style`, `insertRule` and `deleteRule` changing the page.

use embedded_browser::Config;

use super::{HostOptions, Page};

fn open(html: &str) -> Page {
    let mut p = Page::open(&format!("{html}<script>0</script>"));
    p.advance(20);
    p
}

#[test]
fn a_style_has_one_sheet_with_the_members() {
    let mut p = open("<style id=s>p { color: red }</style><p id=p>x</p>");
    let lines = p.run(
        "const st = document.getElementById('s');
         const a = st.sheet;
         console.log(a === st.sheet, a.ownerNode === st, a instanceof CSSStyleSheet, a.type, a.href,
                     a.parentStyleSheet, a.ownerRule, a.disabled, a.cssRules.length, a.rules.length,
                     typeof a.media.mediaText, a.title);
         console.log(Object.prototype.toString.call(a), a.cssRules[0] === undefined, a.cssRules.item(0) !== null,
                     a.cssRules.item(5), a.cssRules[5], a.cssRules.length);",
    );
    assert_eq!(
        lines,
        [
            "true true true text/css null null null false 1 1 string null",
            "[object CSSStyleSheet] false true null undefined 1"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn rules_read_their_selector_text_css_text_and_declarations() {
    let mut p = open(
        "<style id=s>p.a, p.b { color: red; margin: 1px !important; background-color: blue }
           @media (min-width: 100px) { div { color: blue } }
           @font-face { font-family: x; src: local(Arial) }
           @keyframes k { from { color: red } to { color: blue } }
           @import url(http://dev.local/s.css);</style>",
    );
    let lines = p.run(
        "const r = document.getElementById('s').sheet.cssRules;
         console.log(r.length, [...r].map(x => x.constructor.name).join());
         const a = r[0];
         console.log(a instanceof CSSRule, a instanceof CSSStyleRule, a.type, a.selectorText);
         console.log(a.cssText);
         const s = a.style;
         console.log(s.length, s.item(0), s.item(1), s.item(2), s.getPropertyValue('color'),
                     s.getPropertyValue('margin-top'), s.getPropertyPriority('margin-top'),
                     s.getPropertyPriority('color'), s.color, s.backgroundColor, s.margin);
         console.log(s.cssText);
         console.log(a.parentStyleSheet === document.getElementById('s').sheet, a.parentRule);
         console.log(r[1] instanceof CSSMediaRule, r[1].type, r[2] instanceof CSSFontFaceRule,
                     r[3] instanceof CSSKeyframesRule, r[3].name, r[1].conditionText);",
    );
    assert_eq!(lines.len(), 7, "{:?}", p.lines());
    assert!(lines[0].starts_with("4 CSSStyleRule,CSSMediaRule,CSSFontFaceRule,CSSKeyframesRule"));
    assert_eq!(lines[1], "true true 1 p.a, p.b");
    assert!(lines[2].starts_with("p.a, p.b {"), "{}", lines[2]);
    assert!(lines[2].contains("color: red"), "{}", lines[2]);
    assert!(lines[2].contains("margin: 1px !important"), "{}", lines[2]);
    assert!(
        lines[3].starts_with("6 color margin-top margin-right red 1px important  red blue 1px"),
        "{}",
        lines[3]
    );
    assert_eq!(lines[5], "true null");
    assert_eq!(lines[6], "true 4 true true k (min-width: 100px)");
}

#[test]
fn insert_rule_styles_the_page_and_delete_rule_undoes_it() {
    let mut p = open(
        "<style id=s>p { color: red }</style><p id=p style='margin:0'>x</p>
         <div id=d style='height:10px'></div>",
    );
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         const p = document.getElementById('p'), d = document.getElementById('d');
         console.log(getComputedStyle(p).color);
         console.log(sh.insertRule('p { color: blue }', sh.cssRules.length), sh.cssRules.length);
         console.log(getComputedStyle(p).color);
         console.log(sh.insertRule('p { color: green }', 0), sh.cssRules[0].cssText.includes('green'));
         console.log(getComputedStyle(p).color);
         console.log(sh.insertRule('#d { display: none }'), d.offsetHeight);",
    );
    assert_eq!(
        lines,
        [
            "rgb(255, 0, 0)",
            "1 2",
            "rgb(0, 0, 255)",
            "0 true",
            "rgb(0, 0, 255)",
            "0 10"
        ],
        "{:?}",
        p.lines()
    );
    // The layout effect shows after a tick.
    p.advance(20);
    let lines = p.run("console.log(document.getElementById('d').offsetHeight)");
    assert_eq!(lines, ["0"], "{:?}", p.lines());
    let lines = p.run(
        "const sh2 = document.getElementById('s').sheet;
         sh2.deleteRule(0); sh2.deleteRule(sh2.cssRules.length - 1);
         console.log(sh2.cssRules.length, getComputedStyle(document.getElementById('d')).display);",
    );
    assert_eq!(lines, ["2 block"], "{:?}", p.lines());
    p.advance(20);
    let lines = p.run("console.log(document.getElementById('d').offsetHeight)");
    assert_eq!(lines, ["10"], "{:?}", p.lines());
}

#[test]
fn bad_rules_and_indexes_throw_the_dom_exceptions() {
    let mut p = open("<style id=s>p { color: red } @media print { p { color: blue } }</style>");
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         const t = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         console.log(t(() => sh.insertRule('this is not css')),
                     t(() => sh.insertRule('p { color: red }', 99)),
                     t(() => sh.deleteRule(99)),
                     t(() => sh.deleteRule(-1)),
                     t(() => sh.insertRule('@import url(x.css) print;', 1)),
                     t(() => sh.cssRules[1].insertRule('p { }', 7)),
                     sh.cssRules.length);",
    );
    assert_eq!(
        lines,
        [
            "SyntaxError IndexSizeError IndexSizeError IndexSizeError HierarchyRequestError IndexSizeError 2"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_media_rule_has_nested_rules() {
    let mut p = open(
        "<style id=s>@media (min-width: 1px) { div { color: red } p { color: blue } }</style>
         <p id=p>x</p>",
    );
    let lines = p.run(
        "const m = document.getElementById('s').sheet.cssRules[0];
         console.log(m.cssRules.length, m.cssRules[1].selectorText, m.cssRules[0].parentRule.cssText === m.cssText);
         console.log(m.insertRule('p { color: green }', 1), m.cssRules.length, m.cssRules[1].style.color);
         console.log(getComputedStyle(document.getElementById('p')).color);
         m.deleteRule(2);
         console.log(m.cssRules.length, getComputedStyle(document.getElementById('p')).color);",
    );
    assert_eq!(
        lines,
        [
            "2 p true",
            "1 3 green",
            // The inserted rule comes before the blue one: the later wins.
            "rgb(0, 0, 255)",
            "2 rgb(0, 128, 0)"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_rule_style_reads_and_writes_through_the_sheet() {
    let mut p = open("<style id=s>p { color: red }</style><p id=p>x</p>");
    let lines = p.run(
        "const r = document.getElementById('s').sheet.cssRules[0];
         r.style.setProperty('color', 'blue');
         console.log(r.style.getPropertyValue('color'), getComputedStyle(document.getElementById('p')).color);
         console.log(r.style.removeProperty('color'), r.style.length,
                     getComputedStyle(document.getElementById('p')).color);",
    );
    assert_eq!(
        lines,
        ["blue rgb(0, 0, 255)", "blue 0 rgb(0, 0, 0)"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn document_style_sheets_lists_the_sheets_in_tree_order() {
    let mut p = Page::open(
        "<style id=a>p { color: red }</style>
         <link id=l rel=stylesheet href=/s.css>
         <style id=c>em { color: blue }</style>
         <link id=ic rel=icon href=/s.css>
         <p>x</p><script>0</script>",
    );
    p.advance(200);
    let lines = p.run(
        "const ids = [...Array(document.styleSheets.length).keys()].map(i => document.styleSheets[i].ownerNode.id);
         console.log(document.styleSheets.length, ids.join());
         console.log(document.styleSheets.item(1).href, document.styleSheets.item(0).href,
                     document.styleSheets instanceof StyleSheetList, document.styleSheets[3]);
         console.log(document.getElementById('l').sheet.cssRules.length, document.getElementById('ic').sheet);
         // Emotion's lookup.
         function sheetForTag(tag) {
           for (let i = 0; i < document.styleSheets.length; i++)
             if (document.styleSheets[i].ownerNode === tag) return document.styleSheets[i];
         }
         const c = document.getElementById('c');
         const sh = sheetForTag(c);
         sh.insertRule('p { color: green }', sh.cssRules.length);
         console.log(sh === c.sheet, sh.cssRules.length, getComputedStyle(document.querySelector('p')).color);
         const late = document.createElement('style'); document.head.appendChild(late);
         console.log(document.styleSheets.length, document.styleSheets[3].ownerNode === late);",
    );
    assert_eq!(
        lines,
        [
            "3 a,l,c",
            "http://dev.local/s.css null true undefined",
            "1 null",
            "true 2 rgb(0, 128, 0)",
            "4 true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn sheet_is_null_without_a_connected_sheet() {
    let mut p = open("<style id=s>p { color: red }</style>");
    let lines = p.run(
        "const d = document.createElement('style'); d.textContent = 'a { color: red }';
         const s = document.getElementById('s');
         const before = s.sheet;
         console.log(d.sheet, before !== null);
         s.remove();
         console.log(s.sheet, document.styleSheets.length);
         document.head.appendChild(s);
         console.log(s.sheet !== null, document.styleSheets.length);",
    );
    assert_eq!(lines, ["null true", "null 0", "true 1"], "{:?}", p.lines());
}

#[test]
fn changing_the_style_text_resets_its_sheet() {
    let mut p = open("<style id=s>p { color: red }</style><p id=p>x</p>");
    let lines = p.run(
        "const st = document.getElementById('s');
         st.sheet.insertRule('p { color: green }', 1);
         console.log(st.sheet.cssRules.length);
         st.textContent = 'b { color: blue } i { color: red } u { color: red }';
         console.log(st.sheet.cssRules.length, st.sheet.cssRules[0].selectorText,
                     getComputedStyle(document.getElementById('p')).color);",
    );
    assert_eq!(lines, ["2", "3 b rgb(0, 0, 0)"], "{:?}", p.lines());
}

#[test]
fn a_disabled_sheet_does_not_apply() {
    let mut p = open("<style id=s>p { color: red }</style><p id=p>x</p>");
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         sh.disabled = true;
         console.log(sh.disabled, getComputedStyle(document.getElementById('p')).color);
         sh.disabled = false;
         console.log(sh.disabled, getComputedStyle(document.getElementById('p')).color);",
    );
    assert_eq!(
        lines,
        ["true rgb(0, 0, 0)", "false rgb(255, 0, 0)"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn the_interfaces_exist_without_a_sheet() {
    let mut p = open("<p>x</p>");
    let lines = p.run(
        "console.log(typeof CSSStyleSheet, typeof CSSRule, typeof CSSStyleRule, typeof CSSMediaRule,
                     typeof CSSRuleList, typeof StyleSheetList, typeof CSSStyleDeclaration,
                     CSSStyleRule.prototype instanceof CSSRule, document.styleSheets.length);",
    );
    assert_eq!(
        lines,
        ["function function function function function function function true 0"],
        "{:?}",
        p.lines()
    );
}

#[cfg(feature = "js-shadow-shim")]
#[test]
fn constructed_sheets_stay_what_they_were() {
    let mut p = open("<style id=s>p { color: red }</style>");
    let lines = p.run(
        "const c = new CSSStyleSheet();
         c.replaceSync('a { color: red } b { color: blue }');
         c.insertRule('i { color: green }', 0);
         console.log(c instanceof CSSStyleSheet, c.cssRules.length, c.cssRules[0].cssText.includes('i'),
                     c.ownerNode, document.styleSheets.length, c !== document.getElementById('s').sheet);",
    );
    assert_eq!(lines, ["true 3 true null 1 true"], "{:?}", p.lines());
}

#[test]
fn an_insert_rule_loop_is_refused_at_the_budget_and_the_page_lives() {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut p = Page::with_config(
        "<style id=s>p { color: red }</style><p id=p>x</p><script>0</script>",
        HostOptions::default(),
        config,
    );
    p.advance(20);
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         let n = 0, err = '';
         try { for (; n < 20000; n++) sh.insertRule('.c' + n + ' { color: red }', sh.cssRules.length); }
         catch (e) { err = e.name; }
         console.log(n > 100, n < 20000, err, sh.cssRules.length === n + 1);",
    );
    assert_eq!(lines, ["true true RangeError true"], "{:?}", p.lines());
    assert!(p.b.host().is_running());
    let lines = p.run("console.log(document.getElementById('p').textContent)");
    assert_eq!(lines, ["x"], "{:?}", p.lines());
}

#[test]
fn a_sheet_holds_16384_rules_at_most() {
    // The budget alone would not stop it on the desktop (a 64 MB page).
    let mut config = Config::default();
    config.limits.page_heap = 64 << 20;
    let mut p = Page::with_config(
        "<style id=s>p { color: red }</style><script>0</script>",
        HostOptions::default(),
        config,
    );
    p.advance(20);
    // In batches, each within a script's time budget.
    let mut last = Vec::new();
    for _ in 0..30 {
        last = p.run(
            "globalThis.sh ??= document.getElementById('s').sheet;
             globalThis.err ??= '';
             try { for (let k = 0; k < 1000 && !err; k++) sh.insertRule('a{}', sh.cssRules.length); }
             catch (e) { err = e.name; }
             console.log(sh.cssRules.length, err);",
        );
        if !last[0].ends_with(' ') {
            break;
        }
    }
    assert_eq!(last, ["16384 RangeError"], "{:?}", p.lines());
    // A deletion makes room again.
    let lines =
        p.run("sh.deleteRule(0); sh.insertRule('b{}', 0); console.log(sh.cssRules.length);");
    assert_eq!(lines, ["16384"], "{:?}", p.lines());
}

#[test]
fn an_oversized_rule_is_refused() {
    let mut p = open("<style id=s>p { color: red }</style>");
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         let err = '';
         try { sh.insertRule('p { content: \"' + 'x'.repeat(1 << 20) + '\" }', 0); } catch (e) { err = e.name; }
         console.log(err, sh.cssRules.length);",
    );
    assert_eq!(lines, ["RangeError 1"], "{:?}", p.lines());
}

#[test]
fn a_media_list_reads_the_attribute_when_asked() {
    let mut p = open("<style id=s media='print, (min-width: 10px)'>p { color: red }</style>");
    let lines = p.run(
        "const m = document.getElementById('s').sheet.media;
         console.log(m.mediaText, m.length, m.item(1), m.item(2), String(m));
         document.getElementById('s').setAttribute('media', 'screen');
         console.log(m.mediaText, m.length);",
    );
    assert_eq!(
        lines,
        [
            "print, (min-width: 10px) 2 (min-width: 10px) null print, (min-width: 10px)",
            "screen 1"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_created_style_takes_rules_as_emotion_does() {
    // Emotion's path: an empty style with an empty text node, appended, then its sheet.
    let mut p = open("<p id=p>x</p>");
    let lines = p.run(
        "const tag = document.createElement('style');
         tag.setAttribute('data-emotion', 'css');
         tag.appendChild(document.createTextNode(''));
         document.head.appendChild(tag);
         const sheet = tag.sheet;
         console.log(sheet !== null, sheet.cssRules.length);
         sheet.insertRule('#p { color: green }', sheet.cssRules.length);
         sheet.insertRule('@media (min-width: 1px) { #p { margin-left: 7px } }', sheet.cssRules.length);
         const cs = getComputedStyle(document.getElementById('p'));
         console.log(cs.color, cs.marginLeft, sheet.cssRules.length);",
    );
    assert_eq!(lines, ["true 0", "rgb(0, 128, 0) 7px 2"], "{:?}", p.lines());
}

#[test]
fn rule_declarations_cannot_grow_without_a_charge() {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut p = Page::with_config(
        "<style id=s>p { color: red }</style><script>0</script>",
        HostOptions::default(),
        config,
    );
    p.advance(20);
    let lines = p.run(
        "const st = document.getElementById('s').sheet.cssRules[0].style;
         const big = 'x'.repeat(4000);
         let n = 0, err = '';
         try { for (; n < 100000; n++) st.setProperty('--p' + n, big); } catch (e) { err = e.name; }
         console.log(n > 50, n < 100000, err);
         // The room comes back with the declarations.
         for (let i = 0; i < n; i++) st.removeProperty('--p' + i);
         console.log(st.length);
         st.setProperty('--again', big); console.log(st.length);",
    );
    assert_eq!(lines, ["true true RangeError", "1", "2"], "{:?}", p.lines());
}
