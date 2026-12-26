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
