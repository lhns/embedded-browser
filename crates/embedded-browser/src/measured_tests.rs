//! The measured-bytes check (ADR 0026) with a scripted heap reading: the page's bytes are what
//! the test says, so the check's decisions are exact.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::*;

const MB: usize = 1 << 20;

fn page(name: &str, rows: usize) -> String {
    let mut html = String::from("<!doctype html><body>");
    for i in 0..rows {
        html += &format!(
            "<p>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
    let dir = std::env::temp_dir().join(format!("eb-measured-{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), html).unwrap();
    url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string()
}

fn settle(b: &mut Browser<FileNet>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn rows(b: &mut Browser<FileNet>) -> usize {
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
    static USED: AtomicUsize = AtomicUsize::new(3 * MB);
    let url = page("within", 400);
    let mut plain = Browser::new(Config::default(), FileNet::default());
    plain.load(&url);
    settle(&mut plain);
    let config = Config {
        heap_used: Some(|| USED.load(Relaxed)),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.load(&url);
    settle(&mut b);
    // The page holds 4 MB by the reading: well within 9 MB.
    USED.store(3 * MB + 4 * MB, Relaxed);
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(rows(&mut b), rows(&mut plain));
    assert_eq!(rows(&mut b), 400);
    assert!(b.element_by_id(engine::CUT_SHORT_ID).is_none());
}

/// A page the estimate finds small but whose bytes pass the budget (a shape it under-counts)
/// is cut at its next check instead of growing on.
#[test]
fn a_page_whose_bytes_pass_the_budget_is_cut() {
    static USED: AtomicUsize = AtomicUsize::new(MB);
    let url = page("over", 400);
    let config = Config {
        heap_used: Some(|| USED.load(Relaxed)),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    let lines = logs(&mut b);
    b.load(&url);
    settle(&mut b);
    assert_eq!(rows(&mut b), 400);
    // The page now holds more than its 9 MB budget, whatever the estimate charges.
    USED.store(MB + engine::DOC_FIXED + 10 * MB, Relaxed);
    b.engine.mark_dirty();
    settle(&mut b);
    let shown = rows(&mut b);
    assert!(shown < 400, "{shown} rows shown");
    assert!(
        b.element_by_id(engine::CUT_SHORT_ID).is_some(),
        "the cut note"
    );
    assert!(
        lines.borrow().iter().any(|l| l.contains("by measurement")),
        "{:?}",
        lines.borrow()
    );
}

/// The reading before the first layout: a page whose parse alone already holds the budget is
/// cut at its first check, before it is laid out.
#[test]
fn the_first_cut_counts_the_bytes_the_parse_holds() {
    static USED: AtomicUsize = AtomicUsize::new(MB);
    let url = page("first", 400);
    fn reading() -> usize {
        USED.load(Relaxed)
    }
    let config = Config {
        heap_used: Some(reading),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.load(&url);
    // As if the parse had taken 8.9 MB: the layout to come would pass 9 MB.
    USED.store(MB + engine::DOC_FIXED + 8_900_000, Relaxed);
    settle(&mut b);
    let shown = rows(&mut b);
    assert!(shown < 400, "{shown} rows shown");
    assert!(b.element_by_id(engine::CUT_SHORT_ID).is_some());
}
