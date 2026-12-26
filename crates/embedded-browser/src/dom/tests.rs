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

fn facade_over<'a>(
    doc: &'a mut blitz_dom::BaseDocument,
    st: &'a mut DomState,
    queue: &'a crate::engine::Queue,
) -> DomFacade<'a> {
    DomFacade {
        doc,
        st,
        loads: queue,
    }
}

fn page() -> blitz_dom::BaseDocument {
    HtmlDocument::from_html(
        "<style id=s>p { color: red }</style><style id=e></style><div id=h></div><p id=p>x</p>",
        blitz_dom::DocumentConfig::default(),
    )
    .into_inner()
}

/// A clone of a page's `<style>` is detached: Blitz registers it as it is built, and it must
/// not style the page (nor be listed among its sheets) until it is inserted.
#[test]
fn a_cloned_style_is_quiet_until_it_joins_the_page() {
    let mut doc = page();
    let mut st = DomState {
        room: usize::MAX,
        script_bytes: 1 << 20,
        dom_nodes: usize::MAX,
        ..Default::default()
    };
    let queue = crate::engine::Queue::default();
    let mut d = facade_over(&mut doc, &mut st, &queue);
    let s = d.element_by_id("s").unwrap();
    let copy = d.clone_node(s, true).unwrap();
    let id = id_of(copy);
    assert!(
        !d.doc.node_has_stylesheet(id) || d.doc.stylesheet_disabled(id),
        "a detached clone's sheet must be off"
    );
    let body = d.body().unwrap();
    d.insert_before(body, copy, None).unwrap();
    assert!(d.doc.node_has_stylesheet(id) && !d.doc.stylesheet_disabled(id));
}

/// Whatever turns a detached style's sheet back on (the CSSOM's `disabled`), the next style
/// resolution turns it off again; a style in the page is left alone.
#[test]
fn a_detached_styles_sheet_stays_off() {
    let mut doc = page();
    let mut st = DomState {
        top: doc.tree().len() as u32,
        room: usize::MAX,
        script_bytes: 1 << 20,
        dom_nodes: usize::MAX,
        ..Default::default()
    };
    let queue = crate::engine::Queue::default();
    let mut d = facade_over(&mut doc, &mut st, &queue);
    let a = d.element_by_id("e").unwrap();
    let holder = d.element_by_id("h").unwrap();
    d.detach(a);
    d.detach(holder);
    d.set_text(a, "p { color: blue }").unwrap();
    d.insert_before(holder, a, None).unwrap();
    let id = id_of(a);
    assert!(d.doc.node_has_stylesheet(id) && d.doc.stylesheet_disabled(id));
    d.doc.set_stylesheet_disabled(id, false);
    d.st.style_stale = true;
    d.flush_style();
    assert!(d.doc.stylesheet_disabled(id), "re-applied by the resolve");
    let page_style = id_of(d.element_by_id("s").unwrap());
    assert!(d.doc.node_has_stylesheet(page_style) && !d.doc.stylesheet_disabled(page_style));
}

/// A node moved out of a detached `<style>` into the page re-registers that style in Blitz
/// (its text changed): the sheet must stay off.
#[test]
fn moving_text_out_of_a_detached_style_leaves_it_off() {
    let mut doc = HtmlDocument::from_html(
        "<style id=e></style><p id=p>x</p>",
        blitz_dom::DocumentConfig::default(),
    )
    .into_inner();
    let mut st = DomState {
        top: doc.tree().len() as u32,
        room: usize::MAX,
        script_bytes: 1 << 20,
        dom_nodes: usize::MAX,
        ..Default::default()
    };
    let queue = crate::engine::Queue::default();
    let mut d = facade_over(&mut doc, &mut st, &queue);
    let style = d.element_by_id("e").unwrap();
    d.detach(style);
    let (one, two) = (
        d.create_text("p { color: blue }").unwrap(),
        d.create_text(" ").unwrap(),
    );
    d.insert_before(style, one, None).unwrap();
    d.insert_before(style, two, None).unwrap();
    let id = id_of(style);
    assert!(d.doc.node_has_stylesheet(id) && d.doc.stylesheet_disabled(id));
    let body = d.body().unwrap();
    d.insert_before(body, two, None).unwrap();
    assert!(d.doc.stylesheet_disabled(id), "moved out into the page");
}
