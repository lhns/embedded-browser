use super::*;
use crate::script::{Mutation, Mutations};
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

/// A facade over `html` with room for anything, recording.
fn recording<R>(html: &str, f: impl FnOnce(&mut DomFacade<'_>) -> R) -> R {
    let mut doc = HtmlDocument::from_html(html, blitz_dom::DocumentConfig::default()).into_inner();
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
    f(&mut d)
}

fn child_list(
    target: NodeHandle,
    added: &[NodeHandle],
    removed: &[NodeHandle],
    previous_sibling: Option<NodeHandle>,
    next_sibling: Option<NodeHandle>,
) -> Mutation {
    Mutation::ChildList {
        target,
        added: added.to_vec(),
        removed: removed.to_vec(),
        previous_sibling,
        next_sibling,
    }
}

#[test]
fn nothing_is_recorded_until_asked_and_detached_creations_make_no_records() {
    recording("<div id=a><p id=b></p></div>", |d| {
        let a = d.element_by_id("a").unwrap();
        let x = d.create_element("u").unwrap();
        d.insert_before(a, x, None).unwrap();
        d.set_attr(a, "k", "v").unwrap();
        assert_eq!(d.take_mutations(), Mutations::default());
        assert!(!d.record_mutations(true));
        // Made detached: no records. Parsed and cloned: none.
        let t = d.create_text("t").unwrap();
        let c = d.clone_node(a, true).unwrap();
        d.parse_fragment("<i></i>").unwrap();
        assert_eq!(d.take_mutations().records, []);
        // The state before is returned, so a guard can restore it.
        assert!(d.record_mutations(false));
        d.set_attr(a, "k", "w").unwrap();
        assert_eq!(d.take_mutations().records, []);
        let _ = (t, c);
    });
}

#[test]
fn tree_changes_make_the_records_an_observer_needs() {
    recording(
        "<div id=a><p id=b></p><i id=c></i></div><div id=d></div>",
        |d| {
            let (a, b, c, e) = (
                d.element_by_id("a").unwrap(),
                d.element_by_id("b").unwrap(),
                d.element_by_id("c").unwrap(),
                d.element_by_id("d").unwrap(),
            );
            d.record_mutations(true);
            // An insertion: the siblings after it.
            let x = d.create_element("u").unwrap();
            d.insert_before(a, x, Some(c)).unwrap();
            assert_eq!(
                d.take_mutations().records,
                [child_list(a, &[x], &[], Some(b), Some(c))]
            );
            // A fragment's children together, and no record for the fragment's own removal.
            let f = d.create_fragment().unwrap();
            let (y, z) = (
                d.create_element("u").unwrap(),
                d.create_element("u").unwrap(),
            );
            d.insert_before(f, y, None).unwrap();
            d.insert_before(f, z, None).unwrap();
            d.take_mutations();
            d.insert_before(a, f, None).unwrap();
            assert_eq!(
                d.take_mutations().records,
                [child_list(a, &[y, z], &[], Some(c), None)]
            );
            // A move: the removal first, at the old parent.
            d.insert_before(e, b, None).unwrap();
            assert_eq!(
                d.take_mutations().records,
                [
                    child_list(a, &[], &[b], None, Some(x)),
                    child_list(e, &[b], &[], None, None)
                ]
            );
            // `detach`, once; a detached node has no parent to leave.
            d.detach(x);
            d.detach(x);
            assert_eq!(
                d.take_mutations().records,
                [child_list(a, &[], &[x], None, Some(c))]
            );
            // The same child where it is, with itself as the reference: no change.
            d.insert_before(a, c, Some(c)).unwrap();
            assert_eq!(d.take_mutations().records, []);
            // A refused insertion changes nothing and records nothing.
            assert!(d.insert_before(c, a, None).is_err());
            assert_eq!(d.take_mutations().records, []);
        },
    );
}

#[test]
fn replacing_children_is_one_record() {
    recording(
        "<div id=a><p id=b>t</p><i id=c></i></div><div id=d></div>",
        |d| {
            let (a, b, c, e) = (
                d.element_by_id("a").unwrap(),
                d.element_by_id("b").unwrap(),
                d.element_by_id("c").unwrap(),
                d.element_by_id("d").unwrap(),
            );
            d.record_mutations(true);
            d.set_inner_html(a, "<u></u><u></u>").unwrap();
            let kids = d.children(a);
            assert_eq!(kids.len(), 2);
            assert_eq!(
                d.take_mutations().records,
                [child_list(a, &kids, &[b, c], None, None)]
            );
            // Text: the removed children and the new text node; empty on empty is no change.
            d.set_text(a, "hi").unwrap();
            let t = d.first_child(a).unwrap();
            assert_eq!(
                d.take_mutations().records,
                [child_list(a, &[t], &kids, None, None)]
            );
            d.set_text(e, "").unwrap();
            d.set_inner_html(e, "").unwrap();
            assert_eq!(d.take_mutations().records, []);
            d.set_text(a, "").unwrap();
            assert_eq!(
                d.take_mutations().records,
                [child_list(a, &[], &[t], None, None)]
            );
        },
    );
}

#[test]
fn data_attribute_and_style_writes_keep_the_old_value() {
    recording("<p id=a class=k>t</p>", |d| {
        let a = d.element_by_id("a").unwrap();
        let t = d.first_child(a).unwrap();
        d.record_mutations(true);
        d.set_text(t, "u").unwrap();
        d.set_text(t, "u").unwrap();
        d.set_attr(a, "class", "j").unwrap();
        d.set_attr(a, "class", "j").unwrap();
        d.set_attr(a, "title", "x").unwrap();
        d.remove_attr(a, "title");
        d.remove_attr(a, "title");
        let attr = |name: &str, old: Option<&str>| Mutation::Attributes {
            target: a,
            name: name.into(),
            old_value: old.map(str::to_owned),
        };
        let data = |old: &str| Mutation::CharacterData {
            target: t,
            old_value: old.into(),
        };
        assert_eq!(
            d.take_mutations().records,
            [
                data("t"),
                data("u"),
                attr("class", Some("k")),
                attr("class", Some("j")),
                attr("title", None),
                attr("title", Some("x")),
            ]
        );
        // The inline style: the text before, and no record for a change that is none.
        d.set_style_property(a, "color", "red");
        d.set_style_property(a, "color", "blue");
        d.set_style_property(a, "color", "blue");
        d.remove_style_property(a, "width");
        d.remove_style_property(a, "color");
        assert_eq!(
            d.take_mutations().records,
            [
                attr("style", None),
                attr("style", Some("color: red;")),
                attr("style", Some("color: blue;")),
            ]
        );
        // `value` is not the attribute.
        d.set_value(a, "v").unwrap();
        assert_eq!(d.take_mutations().records, []);
    });
}

#[test]
fn the_log_has_a_cap_and_counts_what_it_dropped() {
    recording("<p id=a></p>", |d| {
        let a = d.element_by_id("a").unwrap();
        d.record_mutations(true);
        for i in 0..16_400 {
            d.set_attr(a, "k", &i.to_string()).unwrap();
        }
        let m = d.take_mutations();
        assert_eq!((m.records.len(), m.dropped), (16_384, 16));
        // Old values are bounded in bytes too.
        let big = "x".repeat(200_000);
        for _ in 0..8 {
            d.set_attr(a, "k", &big).unwrap();
        }
        let m = d.take_mutations();
        assert!(m.dropped > 0 && m.records.len() < 8, "{}", m.records.len());
        assert_eq!(d.take_mutations(), Mutations::default());
    });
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
