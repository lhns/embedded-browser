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
    write_page(name, &html)
}

fn write_page(name: &str, html: &str) -> String {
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

fn measured(lines: &Rc<RefCell<Vec<String>>>) -> usize {
    lines
        .borrow()
        .iter()
        .filter(|l| l.contains("heap budget by measurement"))
        .count()
}

/// A page the estimate finds small but whose bytes pass the budget (a shape it under-counts)
/// is cut by the layout's share of the overshoot, once. A reading that stays over (bytes a cut
/// cannot give back) does not empty the page, nor make later checks walk and cut again.
#[test]
fn a_reading_that_stays_over_cuts_once_and_keeps_what_fits() {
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
    // The page now holds 10 MB against its 9 MB budget, whatever the estimate charges, and the
    // reading does not fall when the page is cut.
    USED.store(MB + engine::DOC_FIXED + 10 * MB, Relaxed);
    b.engine.mark_dirty();
    settle(&mut b);
    let shown = rows(&mut b);
    // About 1.25 MB of 10 MB over: the layout gives back its share, about an eighth.
    assert!((250..400).contains(&shown), "{shown} rows shown");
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
    // The page grows past its bytes at the cut (the strip cache, filled since, is not the
    // page's): only that growth is given back.
    let strips = b.strip_cache_bytes();
    USED.store(MB + engine::DOC_FIXED + 11 * MB + strips, Relaxed);
    b.engine.mark_dirty();
    b.engine.invalidate();
    settle(&mut b);
    let again = rows(&mut b);
    assert!(
        again < shown && again > shown / 2,
        "{again} of {shown} rows"
    );
    assert_eq!(measured(&lines), 2);
}

/// The reading before the first layout: a page whose parse alone already holds most of the
/// budget is cut at its first check, before it is laid out, and keeps what fits.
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
    // As if the parse had taken 8.5 MB: the layout to come would pass 9 MB.
    USED.store(MB + engine::DOC_FIXED + 8_500_000, Relaxed);
    settle(&mut b);
    let shown = rows(&mut b);
    assert!((1..400).contains(&shown), "{shown} rows shown");
    assert!(b.element_by_id(engine::CUT_SHORT_ID).is_some());
}

/// A cut after a layout (the reading over only once the layout is made) that drops as many
/// nodes as its note adds is still laid out before the next paint: paint walks the layout's
/// children, and a stale list panicked in Blitz.
#[test]
fn a_cut_after_a_layout_is_laid_out_before_it_is_painted() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static OVER_FROM: AtomicUsize = AtomicUsize::new(usize::MAX);
    fn reading() -> usize {
        let n = CALLS.fetch_add(1, Relaxed);
        MB + if n >= OVER_FROM.load(Relaxed) {
            engine::DOC_FIXED + 10 * MB
        } else {
            0
        }
    }
    let url = page("few", 3);
    let config = Config {
        heap_used: Some(reading),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.load(&url);
    settle(&mut b);
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    // The check before the layout reads under, the one after it over.
    OVER_FROM.store(CALLS.load(Relaxed) + 1, Relaxed);
    b.engine.mark_dirty();
    b.engine.invalidate();
    b.tick();
    b.render_raw(&mut fb, 1024);
    assert!(rows(&mut b) < 3);
    assert!(b.element_by_id(engine::CUT_SHORT_ID).is_some());
}

/// After a measured cut, the page stays over by bytes no cut gives back. A section shown later
/// (a late stylesheet, `:hover`, `<details>`) is checked for what its layout adds: the cut takes
/// it, instead of letting megabytes past the budget because the bytes did not grow yet.
#[test]
fn a_section_shown_after_a_measured_cut_is_checked_before_its_layout() {
    static USED: AtomicUsize = AtomicUsize::new(MB);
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
    let config = Config {
        heap_used: Some(|| USED.load(Relaxed)),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    let lines = logs(&mut b);
    b.load(&url);
    settle(&mut b);
    USED.store(MB + engine::DOC_FIXED + 10 * MB, Relaxed);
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

/// The reading passes the budget only once a layout is made, by bytes a cut cannot give back:
/// each cut frees its own nodes' bytes, a little, never the overshoot. The first cut takes the
/// layout's share; the cuts after it would take the whole overshoot again and again. A page
/// that passes the budget a few times this way is cut once each time.
#[test]
fn a_cut_that_frees_less_than_asked_is_not_repeated() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static OVER_FROM: AtomicUsize = AtomicUsize::new(usize::MAX);
    // The page's bytes before and after the layout, and the strip cache (not the page's).
    static UNDER: AtomicUsize = AtomicUsize::new(0);
    static OVER: AtomicUsize = AtomicUsize::new(0);
    static STRIPS: AtomicUsize = AtomicUsize::new(0);
    fn reading() -> usize {
        let n = CALLS.fetch_add(1, Relaxed);
        let from = OVER_FROM.load(Relaxed);
        let page = if n < from {
            UNDER.load(Relaxed)
        } else {
            // Each reading after the layout a KB lower: what the cuts free.
            OVER.load(Relaxed) - (n - from) * 1024
        };
        if page == 0 {
            return MB;
        }
        MB + engine::DOC_FIXED + STRIPS.load(Relaxed) + page
    }
    let url = page("rounds", 400);
    let config = Config {
        heap_used: Some(reading),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    let lines = logs(&mut b);
    b.load(&url);
    settle(&mut b);
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    assert_eq!(rows(&mut b), 400);
    STRIPS.store(b.strip_cache_bytes(), Relaxed);
    UNDER.store(8 * MB, Relaxed);
    for i in 0..3 {
        // The check before the layout reads 8 MB, the ones after it 9.3 MB and 20 KB more each
        // time: the layout made 1.3 MB beyond its estimate, of bytes no cut frees.
        OVER.store(9 * MB + (300 << 10) + i * (20 << 10), Relaxed);
        OVER_FROM.store(CALLS.load(Relaxed) + 1, Relaxed);
        b.engine.mark_dirty();
        b.engine.invalidate();
        b.tick();
        b.render_raw(&mut fb, 1024);
        OVER_FROM.store(usize::MAX, Relaxed);
        settle(&mut b);
    }
    // One cut per overshoot (about 150 rows left); repeated rounds emptied the page.
    let cuts = (lines.borrow().iter())
        .filter(|l| l.starts_with("page cut to fit the heap"))
        .count();
    assert_eq!(cuts, 3, "{:?}", lines.borrow());
    let left = rows(&mut b);
    assert!(
        left >= 100,
        "{left} of 400 rows left after three overshoots"
    );
}

/// A reading over the budget on a page with nothing to cut: the check notes the level once.
/// Later checks neither walk the tree again nor redraw the whole page.
#[test]
fn an_overshoot_no_cut_can_take_is_checked_once() {
    static USED: AtomicUsize = AtomicUsize::new(MB);
    let url = write_page("nocut", "<!doctype html><body></body>");
    let config = Config {
        heap_used: Some(|| USED.load(Relaxed)),
        ..Config::default()
    };
    let mut b = Browser::new(config, FileNet::default());
    b.load(&url);
    settle(&mut b);
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    USED.store(MB + engine::DOC_FIXED + 10 * MB, Relaxed);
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
