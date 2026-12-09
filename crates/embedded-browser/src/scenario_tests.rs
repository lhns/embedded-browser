//! The scenarios of docs/js/measured-redesign.md ("Scenarios first", S1 to S7) and the base
//! test, on a modelled heap reading (ADR 0030).
//!
//! The model is what a board's allocator would report, in three parts the tests move:
//! - **tree bytes**: what the estimate says the page made (the engine refreshes it before each
//!   reading, `Engine::refresh_model`), as a percentage (`set_factor`), plus the `data-bytes`
//!   of the displayed elements (what the estimate under-counts; cuts free them, a shown
//!   section adds them) and `add_extra` (kept by nothing in the tree);
//! - **Rust bytes off the tree**: a static (a cache, a transient) the tests move;
//! - **C bytes**: a static (Wi-Fi, TLS) the tests move.
//!
//! [`config`] is the one place that decides where each part goes: ESP-IDF's total is all three
//! (the reading of ADR 0026); the engine's own bytes are the first two, and the C bytes reach
//! only the alarm (ADR 0030). The tests assert only what a page shows (rows, the cut note,
//! paints, script room and refusals, resolves), so they run against either.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::measured_tests::{page, settle, write_page};
use crate::*;

const MB: usize = 1 << 20;

#[allow(dead_code)]
pub(crate) mod model {
    use std::cell::RefCell;

    use blitz_dom::BaseDocument;

    use crate::engine::DOC_FIXED;

    /// What the process holds before any page.
    pub(crate) const PROCESS: usize = 1 << 20;

    #[derive(Default)]
    struct State {
        est: usize,
        data: usize,
        doc: bool,
        factor: usize,
        extra: usize,
        rust: usize,
        c: usize,
        tracking: bool,
        peak: usize,
        paints: usize,
        outside: usize,
        reads: usize,
        arm: Option<(usize, usize)>,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State { factor: 100, ..State::default() });
    }

    fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
        STATE.with(|s| f(&mut s.borrow_mut()))
    }

    pub(crate) fn reset() {
        with(|s| {
            *s = State {
                factor: 100,
                ..State::default()
            }
        });
    }

    /// Called by the engine before each reading: the document (none between pages) and what the
    /// estimate says the page made.
    pub(crate) fn refresh(doc: Option<&BaseDocument>, est: usize, outside: usize) {
        let data = doc.map_or(0, |doc| {
            doc.tree()
                .iter()
                .filter(|(_, n)| n.primary_styles().is_some())
                .filter_map(|(_, n)| {
                    n.element_data()?
                        .attr(blitz_dom::LocalName::from("data-bytes"))
                })
                .filter_map(|v| v.parse::<usize>().ok())
                .sum()
        });
        with(|s| {
            s.doc = doc.is_some();
            s.est = if doc.is_some() { est } else { 0 };
            s.data = data;
            s.outside = outside;
        });
    }

    /// The tree's bytes as the model has them now.
    pub(crate) fn tree() -> usize {
        with(|s| s.est * s.factor / 100 + s.data + s.extra)
    }

    pub(crate) fn set_factor(percent: usize) {
        with(|s| s.factor = percent);
    }

    pub(crate) fn set_rust(bytes: usize) {
        with(|s| s.rust = bytes);
    }

    pub(crate) fn set_c(bytes: usize) {
        with(|s| s.c = bytes);
    }

    /// Tree bytes the estimate never sees (a handler's leftovers).
    pub(crate) fn add_extra(bytes: usize) {
        with(|s| s.extra += bytes);
    }

    /// The page's own bytes by the model, in the engine's unit (without the process and the
    /// document's fixed part).
    pub(crate) fn page_bytes() -> usize {
        with(|s| {
            let fixed = PROCESS + s.outside + if s.doc { DOC_FIXED } else { 0 };
            total(s) - fixed
        })
    }

    /// The `n`th reading from now rises by `bytes` (the Rust static) and stays: bytes that
    /// show only once a step has run.
    pub(crate) fn arm(n: usize, bytes: usize) {
        with(|s| s.arm = Some((s.reads + n, bytes)));
    }

    fn total(s: &mut State) -> usize {
        let fixed = PROCESS + if s.doc { DOC_FIXED } else { 0 };
        let now = fixed + s.outside + s.est * s.factor / 100 + s.data + s.extra + s.rust;
        let used = if s.tracking { now + s.data } else { now };
        if s.tracking {
            s.peak = s.peak.max(used);
        }
        used
    }

    /// The engine's Rust bytes: while a render is tracked, they include its scratch (as much
    /// again as the displayed `data-bytes`: the layout's bytes are painted once more).
    pub(crate) fn used_rust() -> usize {
        with(|s| {
            s.reads += 1;
            if let Some((at, bytes)) = s.arm
                && s.reads >= at
            {
                s.rust += bytes;
                s.arm = None;
            }
            total(s)
        })
    }

    /// The total over every heap, as ESP-IDF counts it: the C bytes too.
    pub(crate) fn used_all() -> usize {
        used_rust() + with(|s| s.c)
    }

    pub(crate) fn blocks() -> usize {
        0
    }

    pub(crate) fn internal() -> usize {
        0
    }

    pub(crate) fn track(on: bool) {
        with(|s| {
            s.tracking = on;
            if on {
                s.paints += 1;
                s.peak = 0;
            }
        });
        if on {
            used_rust();
        }
    }

    pub(crate) fn peak() -> usize {
        with(|s| s.peak)
    }

    /// Renders tracked so far.
    pub(crate) fn paints() -> usize {
        with(|s| s.paints)
    }
}

/// The one place that decides what the engine reads: ADR 0026's reading, the total over all
/// heaps.
pub(crate) fn config() -> Config {
    model::reset();
    Config {
        heap_used: Some(model::used_all),
        ..Config::default()
    }
}

/// Rows a page of `bytes` of the estimate holds, from the marginal row of a plain run (no
/// reading) and the page's fixed part.
fn rows_for(bytes: usize) -> usize {
    static COST: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
    let (per, fixed) = *COST.get_or_init(|| {
        let ledger = |n| {
            let url = page("per-row", n);
            let mut b = Browser::new(Config::default(), FileNet::default());
            b.load(&url);
            settle(&mut b);
            b.engine.ledger()
        };
        let (a, b) = (ledger(400), ledger(800));
        let per = (b - a) / 400;
        (per, a - 400 * per)
    });
    bytes.saturating_sub(fixed) / per
}

/// Rows the page shows: text nodes of rows whose element is displayed.
fn shown_rows<N: Net, S: BlobStore, H: ScriptHost>(b: &Browser<N, S, H>) -> usize {
    let doc = b.engine.doc().expect("a document");
    doc.tree()
        .iter()
        .filter(|(_, n)| {
            n.text_data()
                .is_some_and(|t| t.content.contains("end of row"))
        })
        .filter(|(_, n)| {
            n.parent
                .and_then(|p| doc.get_node(p))
                .is_some_and(|p| p.primary_styles().is_some())
        })
        .count()
}

fn start(name: &str, html: &str, config: Config) -> Browser<FileNet> {
    let url = write_page(name, html);
    let mut b = Browser::new(config, FileNet::default());
    b.load(&url);
    settle(&mut b);
    b
}

fn fill_rows(html: &mut String, from: usize, n: usize) {
    for i in from..from + n {
        *html += &format!(
            "<p>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
}

fn has_note<N: Net, S: BlobStore, H: ScriptHost>(b: &Browser<N, S, H>) -> bool {
    b.element_by_id(engine::CUT_SHORT_ID).is_some()
}

fn paint(b: &mut Browser<FileNet>) -> bool {
    let mut fb = vec![0u16; 1024 * 600];
    !b.render_raw(&mut fb, 1024).is_empty()
}

fn set_attr(b: &mut Browser<FileNet>, id: &str, name: &str, value: &str) {
    let doc = b.engine.doc_mut();
    let node = doc.get_element_by_id(id).unwrap();
    doc.mutate().set_attribute(
        node,
        blitz_dom::QualName::new(None, blitz_dom::ns!(), name.into()),
        value,
    );
}

fn show(b: &mut Browser<FileNet>, id: &str) {
    let doc = b.engine.doc_mut();
    let node = doc.get_element_by_id(id).unwrap();
    doc.mutate().clear_attribute(
        node,
        blitz_dom::QualName::new(None, blitz_dom::ns!(), "style".into()),
    );
}

fn budget() -> usize {
    Config::default().limits.page_heap
}

/// S1: bytes the page's tree does not hold (3 MB, here a cache the engine keeps) and then small
/// growth: the page loses what the stuck bytes cost once, and each growth costs at most what
/// it adds; nothing already shown is eroded.
#[test]
#[ignore = "fails on main: growth 3 erodes the page, 951 -> 938 rows"]
fn s1_stuck_bytes_plus_small_growth() {
    let mut html = String::from("<!doctype html><body>");
    for k in 0..6 {
        html += &format!("<div id=s{k} style=\"display:none\">");
        fill_rows(&mut html, 10_000 + 20 * k, 20);
        html += "</div>";
    }
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let mut b = start("s1", &html, config());
    let visible = shown_rows(&b);
    assert_eq!(
        visible,
        rows_for(6 * MB),
        "the page fits before the stuck bytes"
    );
    model::set_rust(3 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    let mut shown = shown_rows(&b);
    assert!(shown <= visible);
    let first = shown;
    for k in 0..6 {
        show(&mut b, &format!("s{k}"));
        settle(&mut b);
        let now = shown_rows(&b);
        assert!(
            now >= shown,
            "growth {k} eroded the page: {shown} -> {now} rows"
        );
        assert!(now <= shown + 20, "growth {k} added {} rows", now - shown);
        shown = now;
    }
    // The 3 MB were charged once (the first cut), not again at each growth.
    assert!(shown <= first + 120);
    assert!(
        first >= visible * 4 / 10,
        "the stuck bytes cost {} of {visible} rows",
        visible - first
    );
    assert!(model::page_bytes() <= budget(), "at rest the page fits");
}

/// S2: one early element whose layout is 3 MB where the estimate says almost nothing. The paint
/// is held, the page is cut at the next settled reading, and the paint that follows fits beside
/// its own growth (as much again): no more cuts after it.
#[test]
#[ignore = "fails on main: the paint is not held over the budget"]
fn s2_an_under_counted_element_above_the_cut_point() {
    let mut html = String::from("<!doctype html><body><p id=big data-bytes=3000000>a field</p>");
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let url = write_page("s2", &html);
    let mut b = Browser::new(config(), FileNet::default());
    b.load(&url);
    b.tick();
    // The layout made what the estimate did not see: the paint waits for the cut.
    assert!(!paint(&mut b), "painted a page over its budget");
    assert!(!b.is_idle());
    settle(&mut b);
    let shown = shown_rows(&b);
    assert!((1..rows_for(6 * MB)).contains(&shown), "{shown} rows");
    assert!(has_note(&b));
    assert!(paint(&mut b), "the paint goes ahead once the page fits");
    settle(&mut b);
    assert_eq!(shown_rows(&b), shown, "the paint cost more content");
    assert!(
        model::page_bytes() + 3 * MB <= budget(),
        "the page does not fit beside its paint"
    );
}

/// S3: a hidden section shown after a measured cut is checked before its layout is made.
#[test]
#[ignore = "fails on main: the page passes the budget after the reveal"]
fn s3_a_reveal_after_a_cut() {
    let mut html = String::from("<!doctype html><body><p data-bytes=3000000>big</p>");
    html += "<div id=h style=\"display:none\">";
    fill_rows(&mut html, 10_000, 300);
    html += "</div>";
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let mut b = start("s3", &html, config());
    assert!(has_note(&b), "the first cut");
    let before = shown_rows(&b);
    show(&mut b, "h");
    settle(&mut b);
    let after = shown_rows(&b);
    assert!(after < before + 300, "all 300 revealed rows shown");
    assert!(
        model::page_bytes() <= budget(),
        "past the budget after the reveal"
    );
}

/// A script host that runs `on_event` for each event.
#[derive(Default)]
struct Host {
    meter: JsMeter,
    on_event: Option<Box<dyn FnMut(&mut HostCx, &DomEvent)>>,
}

impl ScriptHost for Host {
    fn start(&mut self, _: &mut HostCx, _: &[PageScript]) {}

    fn dispatch(&mut self, cx: &mut HostCx, ev: &DomEvent, _: &[NodeHandle]) -> Outcome {
        if let Some(f) = self.on_event.as_mut() {
            f(cx, ev);
        }
        Outcome::default()
    }

    fn on_response(&mut self, _: &mut HostCx, _: ReqId, _: Result<Response, NetError>) {}

    fn run_tasks(&mut self, _: &mut HostCx, _: u32) {}

    fn next_wake(&self) -> Option<u64> {
        None
    }

    fn unload(&mut self) {}

    fn meter(&self) -> Option<JsMeter> {
        Some(self.meter.clone())
    }
}

type Scripted = Browser<FileNet, NoStore, Host>;

fn scripted(name: &str, html: &str, config: Config, host: Host) -> Scripted {
    let url = write_page(name, html);
    let mut b = Browser::new(config, FileNet::default()).with_scripts(host);
    b.load(&url);
    settle(&mut b);
    b
}

/// S4: each click handler leaves 1 MB of tree bytes the estimate does not see. The scripts'
/// room shrinks with each, and writes stop once it is gone.
#[test]
#[ignore = "fails on main: the scripts' room does not shrink with a click's uncounted bytes"]
fn s4_a_click_handler_leaving_uncounted_bytes() {
    let writes = Rc::new(RefCell::new(Vec::<bool>::new()));
    let w = writes.clone();
    let host = Host {
        on_event: Some(Box::new(move |cx, ev| {
            if ev.kind == EventKind::Click {
                model::add_extra(MB);
                w.borrow_mut().push(cx.dom.create_element("i").is_ok());
            }
        })),
        ..Host::default()
    };
    let mut html = String::from("<!doctype html><body><button id=b>go</button><script>s</script>");
    fill_rows(&mut html, 0, 40);
    let mut b = scripted("s4", &html, config(), host);
    let tap = |b: &mut Scripted| {
        let p = b.engine.center(b.element_by_id("b").unwrap());
        b.touch(TouchEvent::Down(p));
        b.touch(TouchEvent::Up(p));
        settle(b);
    };
    let mut room = b.engine.script_room_for_test();
    for k in 0..3 {
        tap(&mut b);
        let now = b.engine.script_room_for_test();
        assert!(
            now + MB * 9 / 10 <= room,
            "click {k}: the room went {room} -> {now}"
        );
        room = now;
    }
    for _ in 3..14 {
        tap(&mut b);
    }
    let writes = writes.borrow();
    assert!(writes[0], "the first write is taken");
    assert!(!writes[13], "a write after 14 MB: {writes:?}");
}

/// S5: a page over the budget by stuck bytes with a CSS spinner running: at most one resolve
/// per 16 ms frame, and no walk and no full repaint per frame.
#[test]
fn s5_an_idle_animating_page() {
    let mut html = String::from(
        "<!doctype html><style>@keyframes spin{to{transform:rotate(360deg)}}\
         #sp{width:20px;height:20px;background:red;animation:spin 1s linear infinite}</style>\
         <body><div id=sp></div>",
    );
    fill_rows(&mut html, 0, rows_for(4 * MB));
    let url = write_page("s5", &html);
    let mut b = Browser::new(config(), FileNet::default());
    b.engine.set_clock(0.0);
    b.load(&url);
    for _ in 0..50 {
        b.tick();
    }
    model::set_rust(7 * MB);
    b.engine.mark_dirty();
    for _ in 0..50 {
        b.tick();
    }
    assert!(!b.is_idle(), "the page animates");
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    let start = b.engine.resolves();
    b.engine.count_cut_walks(true);
    for ms in 1..=64 {
        b.engine.set_clock(f64::from(ms));
        b.tick();
        b.render_raw(&mut fb, 1024);
    }
    assert_eq!(b.engine.resolves() - start, 4, "one per frame");
    assert!(!b.engine.count_cut_walks(false), "a frame walked the tree");
}

/// S6: other tasks' bytes (Wi-Fi, TLS: the C static) grow 2 MB on a page that fits with less:
/// nothing is cut or refused while the alarm stays above its line.
#[test]
#[ignore = "fails on main: C bytes in the reading cut 71 rows"]
fn s6_other_tasks_bytes() {
    let mut html = String::from("<!doctype html><body><button id=b>go</button><script>s</script>");
    fill_rows(&mut html, 0, rows_for(7 * MB));
    let mut b = scripted("s6", &html, config(), Host::default());
    let before = shown_rows(&b);
    let room = b.engine.script_room_for_test();
    assert!(!has_note(&b), "the page fits");
    model::set_c(2 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(
        shown_rows(&b),
        before,
        "rows were cut for other tasks' bytes"
    );
    assert!(!has_note(&b));
    assert_eq!(b.engine.script_room_for_test(), room, "the scripts' room");
}

/// A net that holds the images' responses until released: a delivery in a tick of the
/// test's choosing.
#[derive(Default)]
struct HoldNet {
    inner: FileNet,
    hold: bool,
    held: VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl Net for HoldNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.inner.fetch(request)
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        while let Some(done) = self.inner.poll() {
            self.held.push_back(done);
        }
        // Only images wait: the document and the sheets come at once.
        let at = self
            .held
            .iter()
            .position(|(_, r)| !self.hold || r.as_ref().is_ok_and(|r| !r.url.ends_with(".png")))?;
        self.held.remove(at)
    }

    fn cancel(&mut self, id: ReqId) {
        self.inner.cancel(id);
        self.held.retain(|(i, _)| *i != id);
    }
}

/// S7: the Rust static rises 12 MB for one tick, as a subresource's body, a decode or a store
/// compaction does, and falls: nothing is cut. The tick is the one in which an image arrives
/// after the page's first cut.
#[test]
#[ignore = "fails on main: a one-tick transient cuts 477 rows"]
fn s7_a_transient() {
    use image::ImageEncoder;
    let dir = std::env::temp_dir().join("eb-scenario-s7");
    std::fs::create_dir_all(&dir).unwrap();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&[0u8; 8 * 8 * 3], 8, 8, image::ExtendedColorType::Rgb8)
        .unwrap();
    std::fs::write(dir.join("a.png"), png).unwrap();
    let mut html = String::from("<!doctype html><body><img src=a.png>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    std::fs::write(dir.join("index.html"), &html).unwrap();
    let url = url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string();
    let mut b = Browser::new(
        config(),
        HoldNet {
            hold: true,
            ..HoldNet::default()
        },
    );
    b.engine.set_clock(0.0);
    b.load(&url);
    for _ in 0..5 {
        b.tick();
    }
    // The first cut waits for the image, up to its limit, and goes ahead without it.
    b.engine.set_clock(2500.0);
    for _ in 0..20 {
        b.tick();
    }
    assert_eq!(shown_rows(&b), rows_for(5 * MB), "the page is up");
    // The image arrives in a tick in which the static is 12 MB up.
    model::set_rust(12 * MB);
    b.net_mut().hold = false;
    b.tick();
    model::set_rust(0);
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    assert_eq!(
        shown_rows(&b),
        rows_for(5 * MB),
        "rows were cut for a transient"
    );
    assert!(!has_note(&b));
}

/// The base: navigating from a large page to an empty one, the old page's late drops (a
/// deferred release, a thread's buffer freed after the new document started) lower what the
/// new page counts from, and the new page is not credited with bytes it never had.
#[test]
#[ignore = "fails on main: the late drops are credited to the page"]
fn the_base_follows_the_old_pages_late_drops() {
    let big = {
        let mut html = String::from("<!doctype html><body>");
        fill_rows(&mut html, 0, rows_for(4 * MB));
        write_page("base-big", &html)
    };
    let mut small = String::from("<!doctype html><body><p id=first>first</p>");
    fill_rows(&mut small, 0, 50);
    let small = write_page("base-small", &small);
    let mut b = Browser::new(config(), FileNet::default());
    b.load(&big);
    settle(&mut b);
    // 4 MB of the old page are still held when the new document starts, and go after it.
    model::set_rust(4 * MB);
    b.load(&small);
    model::set_rust(0);
    settle(&mut b);
    assert_eq!(shown_rows(&b), 50);
    // The page now grows by 9.5 MB the estimate does not see: that is over the budget, even
    // though 4 MB of the reading's own earlier level went.
    set_attr(&mut b, "first", "data-bytes", "9500000");
    settle(&mut b);
    assert!(
        shown_rows(&b) < 50,
        "the late drops were credited to the page"
    );
    assert!(has_note(&b));
}

/// An estimate that over-charges (here the reading holds 60 % of it) holds the paint with its
/// surplus: the page is cut where the estimate alone cuts it, no earlier.
#[test]
fn an_estimate_that_over_charges_cuts_no_earlier_than_the_estimate() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(10 * MB));
    let url = write_page("over-charge", &html);
    let mut plain = Browser::new(Config::default(), FileNet::default());
    plain.load(&url);
    settle(&mut plain);
    let mut b = Browser::new(config(), FileNet::default());
    model::set_factor(60);
    b.load(&url);
    settle(&mut b);
    assert!(has_note(&plain), "the estimate alone cuts this page");
    assert_eq!(shown_rows(&b), shown_rows(&plain));
}
