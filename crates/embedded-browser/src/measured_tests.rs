//! The measured-bytes check (ADR 0026, ADR 0030) on the modelled heap reading of
//! `scenario_tests`: the page's bytes are what the estimate says plus what the test adds, so the
//! check's decisions are exact.

use std::cell::RefCell;
use std::rc::Rc;

use crate::scenario_tests::{config, model};
use crate::*;

const MB: usize = 1 << 20;

pub(crate) fn page(name: &str, rows: usize) -> String {
    let mut html = String::from("<!doctype html><body>");
    for i in 0..rows {
        html += &format!(
            "<p>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
    write_page(name, &html)
}

pub(crate) fn write_page(name: &str, html: &str) -> String {
    let dir = std::env::temp_dir().join(format!("eb-measured-{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), html).unwrap();
    url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string()
}

pub(crate) fn settle<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

pub(crate) fn rows<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) -> usize {
    (b.engine.doc_mut().tree().iter())
        .filter_map(|(_, n)| n.text_data())
        .filter(|t| t.content.contains("end of row"))
        .count()
}

fn logs(b: &mut Browser<FileNet>) -> Rc<RefCell<Vec<String>>> {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let sink = lines.clone();
    b.set_logger(move |l| sink.borrow_mut().push(l.message));
    lines
}

#[test]
fn bytes_within_the_budget_change_nothing() {
    let url = page("within", 400);
    let mut plain = Browser::new(Config::default(), FileNet::default());
    plain.load(&url);
    settle(&mut plain);
    let mut b = Browser::new(config(), FileNet::default());
    b.load(&url);
    settle(&mut b);
    // 4 MB of bytes off the tree beside a 2.8 MB page: well within 9 MB.
    model::set_rust(4 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(rows(&mut b), rows(&mut plain));
    assert_eq!(rows(&mut b), 400);
    assert!(b.element_by_id(engine::CUT_SHORT_ID).is_none());
}

fn measured(lines: &Rc<RefCell<Vec<String>>>) -> usize {
    lines
        .borrow()
        .iter()
        .filter(|l| l.contains("heap budget by measurement"))
        .count()
}

/// A page the estimate finds small but whose bytes pass the budget (bytes it does not count)
/// is cut by the overshoot, once. Bytes that stay (a cache the cut cannot give back) do not
/// empty the page, nor make later checks walk and cut again.
#[test]
fn a_reading_that_stays_over_cuts_once_and_keeps_what_fits() {
    let url = page("over", 400);
    let mut b = Browser::new(config(), FileNet::default());
    let lines = logs(&mut b);
    b.load(&url);
    settle(&mut b);
    assert_eq!(rows(&mut b), 400);
    // The page now holds 7 MB beyond what the estimate charges, and they do not fall when the
    // page is cut: 2.8 MB of page beside them is over the 9 MB budget.
    model::set_rust(7 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    let shown = rows(&mut b);
    assert!((100..400).contains(&shown), "{shown} rows shown");
    assert!(
        b.element_by_id(engine::CUT_SHORT_ID).is_some(),
        "the cut note"
    );
    assert_eq!(measured(&lines), 1, "{:?}", lines.borrow());
    // Later checks (a frame drawn between, as a board does): no more cuts, walks or lines.
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    b.engine.count_cut_walks(true);
    for _ in 0..50 {
        b.engine.mark_dirty();
        b.tick();
        b.render_raw(&mut fb, 1024);
    }
    assert_eq!(rows(&mut b), shown);
    assert_eq!(measured(&lines), 1);
    assert!(!b.engine.count_cut_walks(false), "a check walked the tree");
    // The bytes off the tree grow by 600 KB since: that much is given back (the strip cache,
    // filled since, is not the page's and costs nothing).
    model::set_rust(7 * MB + 600 * 1024);
    b.engine.mark_dirty();
    b.engine.invalidate();
    settle(&mut b);
    let again = rows(&mut b);
    assert!(again < shown && again > 0, "{again} of {shown} rows");
    assert_eq!(measured(&lines), 2);
}

/// The reading before the first layout: a page whose parse alone already holds most of the
/// budget is cut at its first check, before it is laid out, and keeps what fits.
#[test]
fn the_first_cut_counts_the_bytes_the_parse_holds() {
    // As if the parse had taken 7.5 MB: the layout to come would pass 9 MB.
    let mut html = String::from("<!doctype html><body>");
    for i in 0..400 {
        html += &format!(
            "<p>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
    let url = write_page("first", &html);
    let mut b = Browser::new(config(), FileNet::default());
    b.load(&url);
    model::set_rust(7_500_000);
    settle(&mut b);
    let shown = rows(&mut b);
    assert!((1..400).contains(&shown), "{shown} rows shown");
    assert!(b.element_by_id(engine::CUT_SHORT_ID).is_some());
}

/// A cut after a layout (the bytes over only once the layout is made) that drops as many
/// nodes as its note adds is still laid out before the next paint: paint walks the layout's
/// children, and a stale list panicked in Blitz.
#[test]
fn a_cut_after_a_layout_is_laid_out_before_it_is_painted() {
    let url = page("few", 3);
    let mut b = Browser::new(config(), FileNet::default());
    b.load(&url);
    settle(&mut b);
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    // The check before the layout reads under, the one after it over.
    model::arm(2, 10 * MB);
    b.engine.mark_dirty();
    b.engine.invalidate();
    for _ in 0..4 {
        b.tick();
        b.render_raw(&mut fb, 1024);
    }
    assert!(rows(&mut b) < 3);
    assert!(b.element_by_id(engine::CUT_SHORT_ID).is_some());
}

/// After a measured cut, the page stays over by bytes no cut gives back. A section shown later
/// (a late stylesheet, `:hover`, `<details>`) is checked for what its layout adds: the cut takes
/// it, instead of letting megabytes past the budget because the bytes did not grow yet.
#[test]
fn a_section_shown_after_a_measured_cut_is_checked_before_its_layout() {
    let mut html = String::from("<!doctype html><body><div id=h style=\"display:none\">");
    for i in 0..2000 {
        html += &format!("<p>Hidden {i}: a few words that were not shown, hidden {i}.</p>");
    }
    html += "</div>";
    for i in 0..400 {
        html += &format!(
            "<p>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
    let url = write_page("reveal", &html);
    let mut b = Browser::new(config(), FileNet::default());
    let lines = logs(&mut b);
    b.load(&url);
    settle(&mut b);
    model::set_rust(7 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(measured(&lines), 1, "{:?}", lines.borrow());
    let hidden = {
        let doc = b.engine.doc_mut();
        doc.query_selector("#h").unwrap().unwrap()
    };
    {
        use blitz_dom::{QualName, ns};
        let doc = b.engine.doc_mut();
        doc.mutate()
            .clear_attribute(hidden, QualName::new(None, ns!(), "style".into()));
    }
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(measured(&lines), 2, "{:?}", lines.borrow());
    let shown = (b.engine.doc_mut().tree().iter())
        .filter_map(|(_, n)| n.text_data())
        .filter(|t| t.content.starts_with("Hidden"))
        .count();
    assert!(shown < 2000, "all {shown} hidden rows shown");
}

/// Bytes over the budget on a page with nothing to cut: the check notes the level once. Later
/// checks neither walk the tree again nor redraw the whole page.
#[test]
fn an_overshoot_no_cut_can_take_is_checked_once() {
    let url = write_page("nocut", "<!doctype html><body></body>");
    let mut b = Browser::new(config(), FileNet::default());
    b.load(&url);
    settle(&mut b);
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    model::set_rust(10 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    b.render_raw(&mut fb, 1024);
    b.engine.count_cut_walks(true);
    for _ in 0..20 {
        b.engine.mark_dirty();
        b.tick();
        assert!(!b.engine.full_redraw_due(), "a full redraw after a check");
        b.render_raw(&mut fb, 1024);
    }
    assert!(!b.engine.count_cut_walks(false), "a check walked the tree");
}
