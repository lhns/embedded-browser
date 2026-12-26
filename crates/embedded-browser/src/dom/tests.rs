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
