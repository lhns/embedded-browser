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
fn attributes_are_listed_and_found_by_qualified_name() {
    recording(
        "<svg id=s viewBox='0 0 1 1'><a id=a href=h xlink:href=x></a></svg>",
        |d| {
            let a = d.element_by_id("a").unwrap();
            let names: Vec<_> = d.attrs(a).into_iter().map(|(n, _)| n).collect();
            assert_eq!(names, ["id", "href", "xlink:href"]);
            assert_eq!(d.attr_count(a), 3);
            assert_eq!(d.attr_at(a, 2), Some(("xlink:href".into(), "x".into())));
            assert_eq!(d.attr_at(a, 3), None);
            assert_eq!(d.attr(a, "href").as_deref(), Some("h"));
            assert_eq!(d.attr(a, "xlink:href").as_deref(), Some("x"));
            // A write finds the parsed attribute, not a second one.
            d.set_attr(a, "xlink:href", "y").unwrap();
            d.remove_attr(a, "href");
            assert_eq!(d.attrs(a)[1], ("xlink:href".into(), "y".into()));
            assert_eq!(d.attr_count(a), 2);
            let s = d.element_by_id("s").unwrap();
            assert_eq!(d.attr(s, "viewBox").as_deref(), Some("0 0 1 1"));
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
        d.set_style_property(a, "color", "red", false);
        d.set_style_property(a, "color", "blue", false);
        d.set_style_property(a, "color", "blue", false);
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
fn inline_style_writes_update_the_style_attribute() {
    recording("<p id=a></p><p id=b style='width:1px'></p>", |d| {
        let a = d.element_by_id("a").unwrap();
        let b = d.element_by_id("b").unwrap();
        assert_eq!(d.attr(a, "style"), None);
        d.set_style_property(a, "color", "red", false);
        assert_eq!(d.attr(a, "style").as_deref(), Some("color: red;"));
        assert_eq!(
            d.attrs(a)[1],
            ("style".to_owned(), "color: red;".to_owned())
        );
        assert_eq!(d.attr_count(a), 2);
        assert_eq!(d.attr_at(a, 1).unwrap().1, "color: red;");
        assert_eq!(d.outer_html(a), "<p id=\"a\" style=\"color: red;\" />");
        // The attribute the parser made stays as written until the block changes.
        assert_eq!(d.attr(b, "style").as_deref(), Some("width:1px"));
        d.set_style_property(b, "color", "red", false);
        assert_eq!(
            d.attr(b, "style").as_deref(),
            Some("width: 1px; color: red;")
        );
        // Removing the last property leaves an empty attribute; a no-op leaves it alone.
        d.remove_style_property(a, "width");
        assert_eq!(d.attr(a, "style").as_deref(), Some("color: red;"));
        d.remove_style_property(a, "color");
        assert_eq!(d.attr(a, "style").as_deref(), Some(""));
        assert_eq!(d.attr_count(a), 2);
        // A clone carries the current text.
        d.set_style_property(a, "color", "blue", false);
        let c = d.clone_node(a, false).unwrap();
        assert_eq!(d.attr(c, "style").as_deref(), Some("color: blue;"));
    });
}

#[test]
fn inline_style_writes_follow_cssom_update_rules() {
    recording("<p id=a></p>", |d| {
        let a = d.element_by_id("a").unwrap();
        d.record_mutations(true);
        d.set_style_property(a, "width", "1px", false);
        d.set_style_property(a, "height", "2px", false);
        // The same value changes nothing; a changed one keeps its position.
        d.set_style_property(a, "width", "1px", false);
        assert_eq!(d.take_mutations().records.len(), 2);
        d.set_style_property(a, "width", "3px", false);
        assert_eq!(
            d.attr(a, "style").as_deref(),
            Some("width: 3px; height: 2px;")
        );
        assert_eq!(d.take_mutations().records.len(), 1);
        // Priority: set with it, and a normal write replaces it.
        d.set_style_property(a, "color", "red", true);
        assert_eq!(
            d.attr(a, "style").as_deref(),
            Some("width: 3px; height: 2px; color: red !important;")
        );
        d.set_style_property(a, "color", "blue", false);
        assert_eq!(
            d.attr(a, "style").as_deref(),
            Some("width: 3px; height: 2px; color: blue;")
        );
        d.take_mutations();
        d.set_style_property(a, "color", "blue", false);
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

/// What the CSSOM writes charge: an insert and its delete cancel (whatever the text
/// normalises to), a declaration's growth is charged and given back, and a `<style>`'s new
/// text, which replaces its sheet, drops what was inserted into the old one.
#[test]
fn the_budget_epoch_moves_when_a_free_does_not_sync() {
    let (mut doc, mut st, queue) = sheet_page("<style id=s>p { color: red }</style>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    d.cssom_insert_rule(s, &[], ".a { color: blue }", 0)
        .unwrap();
    assert!(d.st.cssom_bytes > 0);
    d.set_text(s, "b { color: blue }").unwrap();
    // The old sheet's rule is given back by the next look at the owner, with no sync.
    let before = d.budget_epoch();
    d.st.cssom_check(d.doc, super::id_of(s));
    assert_eq!(d.st.cssom_bytes, 0, "the replaced sheet's rule was freed");
    assert_ne!(d.budget_epoch(), before, "a refused retry must reopen");
    // A recount moves it even where no charge changed.
    let before = d.budget_epoch();
    d.st.recount(d.doc);
    assert_ne!(d.budget_epoch(), before);
}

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

/// A facade over `html` with a finite room, so that a recount runs.
fn sheet_page(html: &str) -> (BaseDocument, DomState, crate::engine::Queue) {
    let doc = HtmlDocument::from_html(html, blitz_dom::DocumentConfig::default()).into_inner();
    let st = DomState {
        room: 1 << 30,
        dom_nodes: usize::MAX,
        script_bytes: usize::MAX,
        ..Default::default()
    };
    (doc, st, crate::engine::Queue::default())
}

/// Each rule carries its own charge: deleting an original rule (never charged) gives nothing
/// back, deleting an inserted one gives back what it took, and a recount or a replaced sheet
/// never gives back what was already given.
#[test]
fn cssom_charges_belong_to_their_rules() {
    let (mut doc, mut st, queue) =
        sheet_page("<style id=s>p { color: red } i { color: red }</style>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    d.cssom_insert_rule(s, &[], ".a { color: blue }", 1)
        .unwrap();
    let one = d.st.cssom_bytes;
    assert!(one >= cost::RULE_COST, "{one}");
    // An original rule was never charged: deleting it gives back nothing.
    d.cssom_delete_rule(s, &[], 0).unwrap();
    assert_eq!(d.st.cssom_bytes, one, "deleting an original rule");
    d.cssom_delete_rule(s, &[], 0).unwrap();
    assert_eq!(d.st.cssom_bytes, 0, "deleting the inserted rule");
    // Insert, replace the sheet's text, recount: what the old sheet's rule took is gone once.
    d.cssom_insert_rule(s, &[], ".a { color: blue }", 0)
        .unwrap();
    d.set_text(s, "b { color: blue } u { color: red }").unwrap();
    d.settle();
    assert_eq!(d.st.cssom_bytes, 0, "a replaced sheet gives its rules back");
    d.cssom_insert_rule(s, &[], ".b { color: blue }", 0)
        .unwrap();
    let new = d.st.cssom_bytes;
    assert!(new >= cost::RULE_COST, "{new}");
    d.st.changes += 1;
    d.settle();
    d.st.changes += 1;
    d.settle();
    assert_eq!(
        d.st.cssom_bytes, new,
        "a recount takes nothing off a live rule"
    );
    d.cssom_delete_rule(s, &[], 0).unwrap();
    assert_eq!(d.st.cssom_bytes, 0);
    // A text reset first, then the delete of what it dropped: nothing to give back twice.
    d.cssom_insert_rule(s, &[], ".c { color: blue }", 0)
        .unwrap();
    d.cssom_insert_rule(s, &[], ".d { color: blue }", 0)
        .unwrap();
    let two = d.st.cssom_bytes;
    d.set_text(s, "b { color: blue }").unwrap();
    d.cssom_insert_rule(s, &[], ".e { color: blue }", 0)
        .unwrap();
    assert!(d.st.cssom_bytes < two, "{} {two}", d.st.cssom_bytes);
    d.cssom_delete_rule(s, &[], 0).unwrap();
    assert_eq!(d.st.cssom_bytes, 0);
}

/// A rule's id keeps naming it as rules are inserted and deleted around it, and ends with the
/// rule (or its list, or its sheet).
#[test]
fn cssom_rule_ids_follow_their_rules() {
    let (mut doc, mut st, queue) = sheet_page(
        "<style id=s>p { color: red } @media (min-width: 1px) { a { color: red } b { color: red } } i { color: red }</style>",
    );
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    let (p, media, b, i) = (
        d.cssom_rule_id(s, &[0]).unwrap().unwrap(),
        d.cssom_rule_id(s, &[1]).unwrap().unwrap(),
        d.cssom_rule_id(s, &[1, 1]).unwrap().unwrap(),
        d.cssom_rule_id(s, &[2]).unwrap().unwrap(),
    );
    assert_eq!(
        d.cssom_rule_id(s, &[1]).unwrap(),
        Some(media),
        "one id for one rule"
    );
    assert_eq!(d.cssom_rule_id(s, &[3]).unwrap(), None, "no rule there");
    d.cssom_insert_rule(s, &[], "u { color: red }", 0).unwrap();
    let path = |d: &mut DomFacade, id| d.cssom_rule_path(s, id);
    assert_eq!(path(&mut d, p), Some(vec![1]));
    assert_eq!(path(&mut d, b), Some(vec![2, 1]));
    assert_eq!(path(&mut d, i), Some(vec![3]));
    // Into the media rule, before b.
    d.cssom_insert_rule(s, &[2], "c { color: red }", 0).unwrap();
    assert_eq!(path(&mut d, b), Some(vec![2, 2]));
    assert_eq!(path(&mut d, media), Some(vec![2]));
    // After b: nothing moves.
    d.cssom_insert_rule(s, &[2], "e { color: red }", 3).unwrap();
    assert_eq!(path(&mut d, b), Some(vec![2, 2]));
    // Delete before: later rules move down.
    d.cssom_delete_rule(s, &[], 0).unwrap();
    assert_eq!(path(&mut d, p), Some(vec![0]));
    assert_eq!(path(&mut d, b), Some(vec![1, 2]));
    assert_eq!(path(&mut d, i), Some(vec![2]));
    // Delete b: it is gone, its siblings after it move.
    d.cssom_delete_rule(s, &[1], 2).unwrap();
    assert_eq!(path(&mut d, b), None);
    // Delete the media rule: it and what it held are gone.
    let c = d.cssom_rule_id(s, &[1, 0]).unwrap().unwrap();
    d.cssom_delete_rule(s, &[], 1).unwrap();
    assert_eq!((path(&mut d, media), path(&mut d, c)), (None, None));
    assert_eq!(path(&mut d, i), Some(vec![1]));
    // New text replaces the sheet: no id survives it, and ids are not reused.
    d.set_text(s, "p { color: red } i { color: red }").unwrap();
    assert_eq!((path(&mut d, p), path(&mut d, i)), (None, None));
    let fresh = d.cssom_rule_id(s, &[0]).unwrap().unwrap();
    assert!(![p, media, b, i, c].contains(&fresh));
}

/// A tracked rule is charged for its entry only, and its declarations' growth by the rule.
#[test]
fn cssom_tracking_a_rule_does_not_make_it_cost_what_inserted_ones_do() {
    let (mut doc, mut st, queue) = sheet_page("<style id=s>p { color: red }</style>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    d.cssom_rule_id(s, &[0]).unwrap().unwrap();
    let tracked = d.st.cssom_bytes;
    assert!(tracked > 0 && tracked < cost::RULE_COST, "{tracked}");
    d.cssom_style_set(s, &[0], "--x", &"y".repeat(500), false)
        .unwrap();
    assert!(d.st.cssom_bytes >= tracked + 500);
    d.cssom_style_set_text(s, &[0], "color: blue").unwrap();
    assert_eq!(d.cssom_style_get(s, &[0], "color").unwrap().0, "blue");
    assert!(d.st.cssom_bytes <= tracked + 20, "{}", d.st.cssom_bytes);
    assert!(d.cssom_property_known("background-color"));
    assert!(!d.cssom_property_known("colour"));
    d.cssom_delete_rule(s, &[], 0).unwrap();
    assert_eq!(d.st.cssom_bytes, 0);
}

/// `document.styleSheets` is made once per sheet generation, and follows a moved owner.
#[test]
fn cssom_sheets_are_listed_once_per_generation() {
    let (mut doc, mut st, queue) = sheet_page(
        "<head><style id=a>p { color: red }</style><style id=b>i { color: red }</style></head><body><div id=d><style id=c>u { color: red }</style></div></body>",
    );
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let [a, b, c] = ["a", "b", "c"].map(|i| d.element_by_id(i).unwrap());
    assert_eq!(d.cssom_sheets(), [a, b, c]);
    let key = |d: &DomFacade| d.st.cssom_sheets.borrow().as_ref().map(|c| (c.0, c.1));
    let cached = key(&d);
    assert_eq!(cached, Some((d.doc.stylesheet_generation(), d.st.tree)));
    // Writes into sheets do not change the list or its key.
    d.cssom_insert_rule(a, &[], "q { color: red }", 0).unwrap();
    assert_eq!(d.cssom_sheets(), [a, b, c]);
    assert_eq!(key(&d), cached, "an insert does not remake the list");
    // A tree holding an owner moves before the others: the order follows.
    let div = d.element_by_id("d").unwrap();
    let head = d.query_selector(d.document(), "head").unwrap().unwrap();
    d.insert_before(head, div, Some(a)).unwrap();
    assert_eq!(d.cssom_sheets(), [c, a, b]);
    // An owner leaving.
    d.detach(b);
    assert_eq!(d.cssom_sheets(), [c, a]);
}

/// Reading a rule makes an entry the budget pays for: past the room, `cssom_rule_id` is
/// refused, and a delete (which drops the entry) makes room again.
#[test]
fn cssom_reading_rules_is_charged_and_refused_past_the_room() {
    let rules: String = (0..200)
        .map(|i| format!(".c{i} {{ color: red }}"))
        .collect();
    let (mut doc, mut st, queue) = sheet_page(&format!("<style id=s>{rules}</style>"));
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    let entry = cssom::entry_bytes(1);
    d.st.room = d.st.charge() + d.st.claim(d.st.meter.used()) + 10 * entry;
    let mut read = 0;
    let mut refused = 0;
    for i in 0..200 {
        match d.cssom_rule_id(s, &[i]) {
            Ok(Some(_)) => read += 1,
            Err(DomError::HeapExhausted) => refused += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((read, refused), (10, 190));
    assert!(d.st.cssom_bytes <= 10 * entry, "{}", d.st.cssom_bytes);
    // A rule read twice is one entry; a deleted rule's entry goes.
    assert!(d.cssom_rule_id(s, &[0]).unwrap().is_some());
    d.cssom_delete_rule(s, &[], 0).unwrap();
    assert!(d.cssom_rule_id(s, &[100]).unwrap().is_some());
}

/// A loop of refused inserts does not recount the page per call.
#[test]
fn cssom_refused_inserts_do_not_recount_per_call() {
    let (mut doc, mut st, queue) = sheet_page("<style id=s>p { color: red }</style><p>x</p>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    d.st.room = d.st.charge() + d.st.claim(d.st.meter.used()) + cost::RULE_COST / 2;
    d.st.changes += 1;
    let before = RECOUNTS.with(|r| r.get());
    for _ in 0..5000 {
        assert_eq!(
            d.cssom_insert_rule(s, &[], "a { color: red }", 0),
            Err(DomError::HeapExhausted)
        );
    }
    let recounts = RECOUNTS.with(|r| r.get()) - before;
    assert!(recounts <= 1, "{recounts} recounts for 5000 refusals");
    // Room again (a delete elsewhere, a wider room): the insert goes through.
    d.st.room = usize::MAX / 2;
    assert!(d.cssom_insert_rule(s, &[], "a { color: red }", 0).is_ok());
}

/// A `<style>` a script fills is charged its sheet (`charge.rs`, `style_room`): by its text,
/// by a text child it gains or whose data changes, by `innerHTML`, and when a `<style>` with
/// text joins the page; past the room the write is refused, and new text gives the old back.
#[test]
fn a_style_a_script_fills_is_charged_its_sheet() {
    let (mut doc, mut st, queue) = sheet_page("<style id=s></style><p id=p>x</p>");
    seed_styles(&mut st, &doc);
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let s = d.element_by_id("s").unwrap();
    let rules = |n: usize| {
        (0..n)
            .map(|i| format!(".c{i} {{ border: 0 }}"))
            .collect::<String>()
    };
    let base = d.st.charge();
    d.set_text(s, &rules(100)).unwrap();
    let hundred = d.st.charge() - base;
    assert!(hundred >= 100 * cost::RULE_COST, "{hundred}");
    // New text gives the old back.
    d.set_text(s, &rules(10)).unwrap();
    assert!(
        d.st.charge() - base < hundred / 3,
        "{}",
        d.st.charge() - base
    );
    // A text child it gains, and a change of that child's data.
    let t = d.create_text(&rules(50)).unwrap();
    d.insert_before(s, t, None).unwrap();
    let sixty = d.st.charge() - base;
    assert!(sixty >= 60 * cost::RULE_COST, "{sixty}");
    d.set_text(t, "").unwrap();
    assert!(d.st.charge() - base < hundred / 3);
    // A detached `<style>` (Blitz parses its sheet all the same) that joins the page, and one
    // `innerHTML` makes.
    let made = d.create_element("style").unwrap();
    let text = d.create_text(&rules(40)).unwrap();
    let before = d.st.charge();
    d.insert_before(made, text, None).unwrap();
    assert!(d.st.charge() >= before + 40 * cost::RULE_COST);
    let body = d.body().unwrap();
    let before = d.st.charge();
    d.insert_before(body, made, None).unwrap();
    assert!(d.st.charge() <= before + cost::RULE_COST, "charged once");
    let p = d.element_by_id("p").unwrap();
    let before = d.st.charge();
    d.set_inner_html(p, &format!("<style>{}</style>", rules(30)))
        .unwrap();
    assert!(d.st.charge() >= before + 30 * cost::RULE_COST);
    // Past the room: refused, the text as it was.
    d.st.room = d.st.charge() + d.st.claim(d.st.meter.used()) + 10 * cost::RULE_COST;
    assert_eq!(d.set_text(s, &rules(200)), Err(DomError::HeapExhausted));
    assert_eq!(d.text(s), rules(10));
}

/// A `<style>` filled while detached and then put into a shadow root (what Lit does) is
/// charged once, as a shadow tree's sheet: its fill as a page sheet, then the lower charge.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_style_filled_then_put_in_a_shadow_root_is_charged_once() {
    let (mut doc, mut st, queue) = sheet_page("<div id=h></div>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let rules: String = (0..100).map(|i| format!(".c{i} {{ border: 0 }}")).collect();
    let h = d.element_by_id("h").unwrap();
    let root = d.attach_shadow(h, true).unwrap();
    let base = d.st.styles.bytes;
    let s = d.create_element("style").unwrap();
    d.set_text(s, &rules).unwrap();
    let filled = d.st.styles.bytes - base;
    d.insert_before(root, s, None).unwrap();
    let put = d.st.styles.bytes - base;
    assert!(put < filled, "{put} {filled}");
    let b = rules.as_bytes();
    assert_eq!(
        put,
        cost::shadow_style_cost(b) + cost::shadow_style_use_cost(b)
    );
}

/// Style text a script writes is charged as text where all text is; the sheet's charge holds no
/// text of its own.
#[test]
fn a_written_styles_text_is_not_charged_twice() {
    let (mut doc, mut st, queue) = sheet_page("<p id=p>x</p>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let css: String = (0..50).map(|i| format!(".c{i} {{ color: red }}")).collect();
    let s = d.create_element("style").unwrap();
    d.set_text(s, &css).unwrap();
    assert_eq!(d.st.styles.bytes, cost::style_sheet_cost(css.as_bytes()));
}

/// The engine shares one sheet among a shadow tree's `<style>`s of one text: 300 roots with the
/// same 5 KB `<style>` are charged one sheet, and each root what it holds beside it.
#[cfg(feature = "shadow-dom")]
#[test]
fn identical_shadow_styles_are_charged_one_sheet() {
    let (mut doc, mut st, queue) = sheet_page("<div id=c></div>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let css: String = (0..200).map(|i| format!(".k{i}{{color:red}}")).collect();
    let c = d.element_by_id("c").unwrap();
    for _ in 0..300 {
        let h = d.create_element("div").unwrap();
        d.insert_before(c, h, None).unwrap();
        let root = d.attach_shadow(h, true).unwrap();
        let s = d.create_element("style").unwrap();
        d.set_text(s, &css).unwrap();
        d.insert_before(root, s, None).unwrap();
    }
    let b = css.as_bytes();
    let (one, uses) = (cost::shadow_style_cost(b), cost::shadow_style_use_cost(b));
    assert_eq!(d.st.styles.bytes, one + 300 * uses);
}

/// A parsed `<style>` is in the engine's rules: moving it (or what holds it) charges nothing
/// again, and needs no room.
#[test]
fn moving_a_parsed_style_charges_nothing_again() {
    let css: String = (0..2000)
        .map(|i| format!(".c{i} {{ border: 0 }}"))
        .collect();
    let html =
        format!("<div id=a><style>{css}</style><style>{css} p {{}}</style></div><p id=p>x</p>");
    let (mut doc, mut st, queue) = sheet_page(&html);
    seed_styles(&mut st, &doc);
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    assert_eq!(d.st.styles.bytes, 0);
    d.st.room = d.st.charge() + d.st.claim(d.st.meter.used()) + (64 << 10);
    let (a, body) = (d.element_by_id("a").unwrap(), d.body().unwrap());
    d.insert_before(body, a, None).unwrap();
    assert_eq!(d.st.styles.bytes, 0);
}

/// Every way a script changes a `<style>`'s text is charged: a fragment of text nodes, a text
/// child removed (given back at once), markup parsed into a detached element, and a clone.
#[test]
fn every_way_into_a_style_is_charged() {
    let (mut doc, mut st, queue) = sheet_page("<p id=p>x</p>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let rules = |n: usize, k: &str| {
        (0..n)
            .map(|i| format!(".{k}{i} {{ border: 0 }}"))
            .collect::<String>()
    };
    let s = d.create_element("style").unwrap();
    let f = d.create_fragment().unwrap();
    let (t1, t2) = (
        d.create_text(&rules(40, "a")).unwrap(),
        d.create_text(&rules(40, "b")).unwrap(),
    );
    d.insert_before(f, t1, None).unwrap();
    d.insert_before(f, t2, None).unwrap();
    d.insert_before(s, f, None).unwrap();
    let both = d.st.styles.bytes;
    assert!(both >= 80 * cost::RULE_COST, "{both}");
    d.detach(t2);
    assert!(d.st.styles.bytes < both * 3 / 5, "{}", d.st.styles.bytes);
    let before = d.st.styles.bytes;
    let div = d.create_element("div").unwrap();
    d.set_inner_html(div, &format!("<style>{}</style>", rules(40, "c")))
        .unwrap();
    assert!(d.st.styles.bytes >= before + 40 * cost::RULE_COST);
    let before = d.st.styles.bytes;
    d.clone_node(div, true).unwrap();
    assert!(d.st.styles.bytes >= before + 40 * cost::RULE_COST);
    // A template's content is inert: no sheet.
    let before = d.st.styles.bytes;
    let t = d.create_element("template").unwrap();
    d.set_inner_html(t, &format!("<style>{}</style>", rules(40, "d")))
        .unwrap();
    assert_eq!(d.st.styles.bytes, before);
}

/// Moving shadow hosts (a list re-sort) keeps their shadow `<style>`s priced as the shared
/// shadow sheet they are: nothing more is charged, and nothing is refused.
#[cfg(feature = "shadow-dom")]
#[test]
fn moving_hosts_keeps_their_shadow_styles_shared() {
    let (mut doc, mut st, queue) = sheet_page("<div id=c></div>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let css: String = (0..200).map(|i| format!(".k{i}{{color:red}}")).collect();
    let c = d.element_by_id("c").unwrap();
    let mut hosts = Vec::new();
    for _ in 0..300 {
        let h = d.create_element("x-item").unwrap();
        d.insert_before(c, h, None).unwrap();
        let root = d.attach_shadow(h, true).unwrap();
        let s = d.create_element("style").unwrap();
        d.set_text(s, &css).unwrap();
        d.insert_before(root, s, None).unwrap();
        hosts.push(h);
    }
    let before = d.st.styles.bytes;
    d.st.room = d.st.charge() + d.st.claim(d.st.meter.used()) + (16 << 10);
    for &h in hosts.iter().rev() {
        let first = d.first_child(c);
        d.insert_before(c, h, first).unwrap();
    }
    assert_eq!(d.st.styles.bytes, before);
}

/// A write that makes a `<style>`'s sheet smaller is not refused on a nearly full page.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_shrinking_style_write_is_not_refused_near_the_limit() {
    let (mut doc, mut st, queue) = sheet_page("<div id=h></div>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let css = |n: usize| {
        (0..n)
            .map(|i| format!(".k{i}{{color:red}}"))
            .collect::<String>()
    };
    let h = d.element_by_id("h").unwrap();
    let root = d.attach_shadow(h, true).unwrap();
    let s = d.create_element("style").unwrap();
    d.insert_before(root, s, None).unwrap();
    let t = d.create_text(&css(400)).unwrap();
    d.insert_before(s, t, None).unwrap();
    d.st.room = d.st.charge() + d.st.claim(d.st.meter.used()) + 1024;
    d.st.changes += 1;
    // The text child's data, as a script shrinks it (setting the element's text makes a new
    // text node beside the old one first).
    d.set_text(t, &css(300)).unwrap();
}

/// `innerHTML` that makes a shadow `<style>` is checked like setting its text: the sheet, its
/// use and the new list's cascade data must all fit.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_shadow_style_made_by_inner_html_is_checked_whole() {
    let (mut doc, mut st, queue) = sheet_page("<div id=h></div>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let css: String = (0..400).map(|i| format!(".k{i}{{color:red}}")).collect();
    let h = d.element_by_id("h").unwrap();
    let root = d.attach_shadow(h, true).unwrap();
    let html = format!("<style>{css}</style>");
    // Room for the markup and the sheet with 48 KB to spare, not for its use and the new list's
    // cascade data (about 120 KB): refused.
    let sheet = cost::shadow_style_cost(css.as_bytes());
    d.st.room = d.st.charge() + d.st.claim(d.st.meter.used()) + sheet + (48 << 10);
    d.st.changes += 1;
    assert_eq!(d.set_inner_html(root, &html), Err(DomError::HeapExhausted));
}

/// A `<style>` a script fills in a template's content is inert, as parsed template content is;
/// cloning the template and putting a copy of its content in the page charges it then.
#[test]
fn template_content_styles_are_charged_when_they_join_the_page() {
    let (mut doc, mut st, queue) = sheet_page("<p id=p>x</p>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let css: String = (0..100).map(|i| format!(".k{i}{{border:0}}")).collect();
    let t = d.create_element("template").unwrap();
    let content = d.template_content(t).unwrap();
    let s = d.create_element("style").unwrap();
    d.insert_before(content, s, None).unwrap();
    d.set_text(s, &css).unwrap();
    assert_eq!(d.st.styles.bytes, 0, "inert");
    let copy = d.clone_node(t, true).unwrap();
    let inner = d.template_content(copy).unwrap();
    let frag = d.clone_node(inner, true).unwrap();
    let body = d.body().unwrap();
    d.insert_before(body, frag, None).unwrap();
    assert!(d.st.styles.bytes >= cost::style_sheet_cost(css.as_bytes()));
}

/// A shadow `<style>` moved out into the page becomes a page sheet: charged its own sheet and
/// the document's cascade data, no longer the shared shadow sheet.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_shadow_style_moved_into_the_page_is_a_page_sheet() {
    let (mut doc, mut st, queue) = sheet_page("<div id=h></div><p id=p>x</p>");
    let mut d = DomFacade {
        doc: &mut doc,
        st: &mut st,
        loads: &queue,
    };
    let css: String = (0..200).map(|i| format!(".k{i}{{color:red}}")).collect();
    let h = d.element_by_id("h").unwrap();
    let root = d.attach_shadow(h, true).unwrap();
    let s = d.create_element("style").unwrap();
    d.insert_before(root, s, None).unwrap();
    d.set_text(s, &css).unwrap();
    let body = d.body().unwrap();
    d.insert_before(body, s, None).unwrap();
    assert_eq!(d.st.styles.bytes, cost::style_sheet_cost(css.as_bytes()));
}
