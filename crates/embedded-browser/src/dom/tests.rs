use super::*;
use blitz_html::HtmlDocument;

/// A node detached from the page is one root, and so is one detached from a detached
/// parent; no recount runs between detaches to merge a repeat.
#[test]
fn detaching_adds_each_root_once() {
    let mut doc = HtmlDocument::from_html(
        "<div id=a><p id=b></p></div>",
        blitz_dom::DocumentConfig::default(),
    )
    .into_inner();
    let mut st = DomState {
        room: usize::MAX,
        dom_nodes: usize::MAX,
        ..Default::default()
    };
    let queue = crate::engine::Queue::default();
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let a = d.element_by_id("a").unwrap();
    let b = d.element_by_id("b").unwrap();
    d.detach(a);
    assert_eq!(d.st.roots.len(), 1, "connected to detached");
    d.detach(b);
    assert_eq!(d.st.roots.len(), 2, "detached to detached");
}

/// What the CSSOM writes charge: an insert and its delete cancel (whatever the text
/// normalises to), a declaration's growth is charged and given back, and a `<style>`'s new
/// text, which replaces its sheet, drops what was inserted into the old one.
#[test]
fn cssom_writes_are_charged_and_given_back() {
    let mut doc = HtmlDocument::from_html(
        "<style id=s>p { color: red }</style>",
        blitz_dom::DocumentConfig::default(),
    )
    .into_inner();
    let mut st = DomState {
        room: usize::MAX,
        dom_nodes: usize::MAX,
        script_bytes: usize::MAX,
        ..Default::default()
    };
    let queue = crate::engine::Queue::default();
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    assert_eq!(d.st.cssom_bytes, 0);
    // `a{}` is kept as `a { }`.
    for _ in 0..50 {
        d.cssom_insert_rule(s, &[], "a{}", 0).unwrap();
        d.cssom_delete_rule(s, &[], 0).unwrap();
    }
    assert_eq!(d.st.cssom_bytes, 0, "an insert and a delete cancel");
    for i in 0..10 {
        d.cssom_insert_rule(s, &[], &format!(".c{i}{{color:red}}"), 0)
            .unwrap();
    }
    let ten = d.st.cssom_bytes;
    assert!(ten >= 10 * cost::RULE_COST, "{ten}");
    d.cssom_style_set(s, &[0], "--x", &"y".repeat(1000), false)
        .unwrap();
    assert!(d.st.cssom_bytes >= ten + 1000, "{}", d.st.cssom_bytes);
    d.cssom_style_remove(s, &[0], "--x").unwrap();
    assert_eq!(d.st.cssom_bytes, ten);
    // New text replaces the sheet: the next write sees the pool above what the rules hold.
    d.set_text(s, "b { color: blue }").unwrap();
    d.cssom_insert_rule(s, &[], "i { color: red }", 0).unwrap();
    assert!(
        d.st.cssom_bytes < 3 * cost::RULE_COST,
        "{}",
        d.st.cssom_bytes
    );
}
