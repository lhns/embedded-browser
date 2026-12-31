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

// ---- rule identity ----

#[test]
fn a_rule_is_one_object_and_its_style_and_lists_too() {
    let mut p =
        open("<style id=s>p { color: red } @media (min-width: 1px) { i { color: red } }</style>");
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         const m = sh.cssRules[1];
         console.log(sh.cssRules === sh.cssRules, sh.cssRules[0] === sh.cssRules[0],
                     sh.cssRules.item(0) === sh.cssRules[0], sh.cssRules[0].style === sh.cssRules[0].style,
                     m.cssRules === m.cssRules, m.cssRules[0] === m.cssRules[0],
                     m.cssRules[0].parentRule === m, sh.cssRules[0].style.parentRule === sh.cssRules[0],
                     [...sh.cssRules][0] === sh.cssRules[0], sh.media === sh.media);
         const a = [...sh.cssRules], b = [...sh.cssRules];
         console.log(a.every((x, i) => x === b[i]), a[0] !== a[1]);",
    );
    assert_eq!(
        lines,
        [
            "true true true true true true true true true true",
            "true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_held_rule_follows_its_rule_through_inserts_and_deletes() {
    let mut p = open(
        "<style id=s>p { color: red } @media (min-width: 1px) { i { color: red } b { color: red } }</style>
         <p id=p>x</p><i id=i>y</i><b id=b>z</b><u id=u>w</u>",
    );
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         const first = sh.cssRules[0], m = sh.cssRules[1], inner = m.cssRules[1];
         sh.insertRule('u { color: green }', 0);
         console.log(first === sh.cssRules[1], first.selectorText, m === sh.cssRules[2], inner === m.cssRules[1]);
         m.insertRule('em { color: red }', 0);
         console.log(inner === m.cssRules[2], inner.selectorText, m.cssRules[0].selectorText);
         sh.deleteRule(0);
         console.log(first === sh.cssRules[0], m === sh.cssRules[1], first.parentStyleSheet === sh);
         m.deleteRule(0);
         console.log(inner === m.cssRules[1], inner.selectorText);
         sh.deleteRule(0);
         console.log(first.parentStyleSheet, first.selectorText === '', first.cssText, sh.cssRules.length,
                     m === sh.cssRules[0], m.parentStyleSheet === sh);
         m.deleteRule(1);
         console.log(inner.parentStyleSheet, inner.parentRule, inner.cssText, m.cssRules.length);
         sh.deleteRule(0);
         console.log(m.parentStyleSheet, m.cssRules.length, inner.parentStyleSheet);
         try { m.insertRule('a { }', 0); console.log('ok'); } catch (e) { console.log(e.name); }",
    );
    assert_eq!(
        lines,
        [
            "true p true true",
            "true b em",
            "true true true",
            "true b",
            "null true  1 true true",
            "null null  1",
            "null 0 null",
            "InvalidStateError"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_held_rule_styles_its_own_rule_after_others_are_inserted_before_it() {
    // The JSS and MUI v4 pattern: insert, keep the rule, write to it later.
    let mut p = open(
        "<style id=s>s { color: red }</style><p id=a class=a>x</p><p id=b class=b>y</p><p id=c class=c>z</p>",
    );
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         const color = id => getComputedStyle(document.getElementById(id)).color;
         const held = {};
         for (const n of ['a', 'b', 'c']) {
           const at = sh.insertRule('.' + n + ' { color: red }', 0);
           held[n] = sh.cssRules[at];
         }
         held.a.style.setProperty('color', 'blue');
         console.log(color('a'), color('b'), color('c'));
         held.b.style.color = 'green';
         held.c.style.cssText = 'color: rgb(1, 2, 3)';
         console.log(color('a'), color('b'), color('c'), held.a.selectorText, held.c.selectorText);
         sh.deleteRule(0);
         held.a.style.setProperty('color', 'purple');
         held.c.style.color = 'blue';
         console.log(color('a'), color('b'), color('c'), held.c.parentStyleSheet);",
    );
    assert_eq!(
        lines,
        [
            "rgb(0, 0, 255) rgb(255, 0, 0) rgb(255, 0, 0)",
            "rgb(0, 0, 255) rgb(0, 128, 0) rgb(1, 2, 3) .a .c",
            "rgb(128, 0, 128) rgb(0, 128, 0) rgb(0, 0, 0) null"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn new_style_text_detaches_the_rules_of_the_old_sheet() {
    let mut p = open("<style id=s>p { color: red } i { color: red }</style>");
    let lines = p.run(
        "const st = document.getElementById('s');
         const r = st.sheet.cssRules[1], q = st.sheet.cssRules[0].style;
         st.textContent = 'b { color: blue } i { color: red }';
         console.log(r.parentStyleSheet, r.selectorText === '', st.sheet.cssRules[1] !== r,
                     st.sheet.cssRules[1].selectorText);
         q.setProperty('color', 'green');
         console.log(st.sheet.cssRules[0].style.color);",
    );
    assert_eq!(lines, ["null true true i", "blue"], "{:?}", p.lines());
}

// ---- rule.style writes ----

#[test]
fn a_rule_style_takes_set_property_with_a_priority() {
    let mut p = open("<style id=s>p { color: red }</style><p id=p style='color: black'>x</p>");
    let lines = p.run(
        "const st = document.getElementById('s').sheet.cssRules[0].style;
         const color = () => getComputedStyle(document.getElementById('p')).color;
         st.setProperty('color', 'blue');
         console.log(color(), st.getPropertyPriority('color'));
         st.setProperty('color', 'green', 'important');
         console.log(color(), st.getPropertyPriority('color'), st.cssText);
         st.setProperty('color', 'blue', 'bogus');
         console.log(st.getPropertyValue('color'), st.getPropertyPriority('color'));
         console.log(st.removeProperty('color'), st.length, color());",
    );
    assert_eq!(
        lines,
        [
            "rgb(0, 0, 0) ",
            "rgb(0, 128, 0) important color: green !important;",
            "green important",
            "green 0 rgb(0, 0, 0)"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_rule_style_takes_camel_case_assignment_and_css_text() {
    let mut p = open("<style id=s>p { color: red }</style><p id=p>x</p>");
    let lines = p.run(
        "const r = document.getElementById('s').sheet.cssRules[0], st = r.style;
         const cs = () => getComputedStyle(document.getElementById('p'));
         st.backgroundColor = 'blue';
         st.marginLeft = '7px';
         console.log(cs().backgroundColor, cs().marginLeft, st.backgroundColor, st['margin-left'], st.length);
         st.backgroundColor = '';
         st['margin-left'] = '9px';
         console.log(cs().backgroundColor, cs().marginLeft, st.backgroundColor === '', st.cssText);
         st.color = 'not a colour';
         console.log(st.color, cs().color);
         st.cssText = 'color: green; padding-top: 3px';
         console.log(cs().color, cs().paddingTop, cs().marginLeft, st.cssText, st.length);
         st.cssFloat = 'left';
         console.log(st.getPropertyValue('float'));
         r.style = 'color: blue';
         console.log(cs().color, st === r.style, st.length);
         st.notAProperty = 5; st.colour = 'x';
         console.log(st.notAProperty, st.colour, st.cssText, st.zIndex === '', st.unknownThing);",
    );
    assert_eq!(
        lines,
        [
            "rgb(0, 0, 255) 7px blue 7px 3",
            "rgba(0, 0, 0, 0) 9px true color: red; margin-left: 9px;",
            "red rgb(255, 0, 0)",
            "rgb(0, 128, 0) 3px 0px color: green; padding-top: 3px; 2",
            "left",
            "rgb(0, 0, 255) true 1",
            "5 x color: blue; true undefined"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn rule_style_writes_that_cannot_be_kept_throw() {
    let mut p = open("<style id=s>p { color: red }</style>");
    let lines = p.run(
        "const st = document.getElementById('s').sheet.cssRules[0].style;
         const t = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         console.log(t(() => { st.cssText = 'x'.repeat(1 << 20); }),
                     t(() => st.setProperty('--a', 'x'.repeat(1 << 20))),
                     t(() => { st.color = 'x'.repeat(1 << 20); }), st.cssText);",
    );
    assert_eq!(
        lines,
        ["RangeError RangeError RangeError color: red;"],
        "{:?}",
        p.lines()
    );
}

// ---- a refused loop, and the sheet list ----

#[test]
fn a_loop_of_refused_inserts_stays_cheap() {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut p = Page::with_config(
        "<style id=s>p { color: red }</style><p id=p>x</p><script>0</script>",
        HostOptions::default(),
        config,
    );
    p.advance(20);
    let lines = p.run(
        "globalThis.sh = document.getElementById('s').sheet;
         let n = 0, err = '';
         try { for (; n < 100000; n++) sh.insertRule('.c' + n + ' { color: red }', sh.cssRules.length); }
         catch (e) { err = e.name; }
         console.log(err, n > 100);",
    );
    assert_eq!(lines, ["RangeError true"], "{:?}", p.lines());
    // 100 000 refused inserts, in batches within a script's time budget. Each costs about what
    // any binding call does (the baseline: a read of `cssRules.length` and a thrown error), and
    // the refusal is known until the budget moves: no collection or retry per call.
    let loop_ms = |p: &mut Page, body: &str| {
        let started = std::time::Instant::now();
        let lines = p.run(&format!(
            "{{ let k = 0; for (let i = 0; i < 10000; i++) {{ {body} }} console.log(k); }}"
        ));
        // Nearly all are refused: a collection that frees room lets some through.
        let refused: u32 = lines[0].parse().unwrap();
        assert!(lines.len() == 1 && refused >= 9000, "{:?}", p.lines());
        started.elapsed()
    };
    let baseline = loop_ms(
        &mut p,
        "sh.cssRules.length; try { new Array(-1); } catch (e) { k++; }",
    );
    let retries = crate::host::table::retries();
    let mut took = std::time::Duration::ZERO;
    for _ in 0..10 {
        took += loop_ms(
            &mut p,
            "try { sh.insertRule('.z' + (i % 7) + ' { color: red }', 0); } catch (e) { k++; }",
        );
    }
    assert!(
        took < 10 * 6 * baseline,
        "100 000 refused inserts took {took:?}, a call and a throw {baseline:?} per 10 000"
    );
    let again = crate::host::table::retries() - retries;
    assert!(again < 50, "{again} retries for 100 000 refusals");
    // A delete makes room again.
    let lines = p.run(
        "for (let i = 0; i < 40; i++) sh.deleteRule(sh.cssRules.length - 1);
         sh.insertRule('.back { color: red }', 0); console.log(sh.cssRules[0].selectorText);",
    );
    assert_eq!(lines, [".back"], "{:?}", p.lines());
}

#[test]
fn style_sheets_follow_moved_and_removed_owners() {
    let mut p = open(
        "<head><style id=a>p { color: red }</style><style id=b>i { color: red }</style></head>
         <body><div id=d><style id=c>u { color: red }</style></div></body>",
    );
    let lines = p.run(
        "const ids = () => [...document.styleSheets].map(s => s.ownerNode.id).join();
         console.log(ids());
         const d = document.getElementById('d'), head = document.head;
         head.insertBefore(d, document.getElementById('a'));
         console.log(ids(), document.styleSheets.length);
         head.removeChild(document.getElementById('b'));
         console.log(ids(), document.styleSheets.item(0).ownerNode.id);
         const a = document.getElementById('a').sheet;
         for (let i = 0; i < 50; i++) a.insertRule('.k' + i + ' { color: red }', 0);
         console.log(ids(), a === document.styleSheets[1]);",
    );
    assert_eq!(
        lines,
        ["a,b,c", "c,a,b 3", "c,a c", "c,a true"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn holding_the_rules_of_a_big_sheet_is_charged_and_the_page_lives() {
    // Each rule held takes an entry in the core and an object here; a page that holds
    // them all stays within its budget (here a small one), refused with a RangeError at worst.
    let rules: String = (0..1000)
        .map(|i| format!(".c{i} {{ color: red }}\n"))
        .collect();
    let mut config = Config::default();
    config.limits.page_heap = 4 << 20;
    let mut p = Page::with_config(
        &format!("<style id=s>{rules}</style><p id=p>x</p><script>0</script>"),
        HostOptions::default(),
        config,
    );
    p.advance(20);
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         const held = []; let err = '';
         try { for (let i = 0; i < sh.cssRules.length; i++) held.push(sh.cssRules[i]); }
         catch (e) { err = e.name; }
         console.log(sh.cssRules.length > 100, held.length > 100, err === '' || err === 'RangeError',
                     held[held.length - 1].selectorText === '.c' + (held.length - 1));",
    );
    assert_eq!(lines, ["true true true true"], "{:?}", p.lines());
    assert!(p.b.host().is_running());
    let lines = p.run("console.log(document.getElementById('p').textContent)");
    assert_eq!(lines, ["x"], "{:?}", p.lines());
}

#[test]
fn insert_rule_indexes_wrap_modulo_2_32_and_never_append() {
    // -1 and 4294967295 are both 2^32 - 1: out of range, not "append" (where usize is 32 bits
    // they once were; this passes on a 64-bit host before the fix too).
    let mut p = open("<style id=s>p { color: red }</style>");
    let lines = p.run(
        "const sh = document.getElementById('s').sheet;
         const t = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         console.log(t(() => sh.insertRule('p { }', -1)), t(() => sh.insertRule('p { }', 4294967295)),
                     t(() => sh.insertRule('p { }', 4294967296)), sh.cssRules.length,
                     sh.cssRules.item(NaN) !== null, sh.cssRules.item(4294967296) !== null);",
    );
    assert_eq!(
        lines,
        ["IndexSizeError IndexSizeError ok 2 true true"],
        "{:?}",
        p.lines()
    );
}
