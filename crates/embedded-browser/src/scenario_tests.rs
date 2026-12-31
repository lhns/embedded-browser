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
//! [`config`] is the one place that decides where each part goes: the engine's own bytes are
//! the first two, and the C bytes reach only the alarm (ADR 0030). The tests assert only what a
//! page shows (rows, the cut note, paints, script room and refusals, resolves), so they do not
//! depend on that split.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::test_support::{page, settle, write_page};
use crate::*;

const MB: usize = 1 << 20;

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
        overhead: usize,
        internal: usize,
        internal_deficit: usize,
        largest_block: Option<usize>,
        tracking: bool,
        peak: usize,
        outside: usize,
        reads: usize,
        arm: Option<(usize, usize)>,
        phantom: usize,
        noise: usize,
        spike: usize,
        transient: usize,
        transient_fresh: bool,
        most: usize,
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
                .filter(|(_, n)| n.primary_styles().is_some() && n.final_layout().size.height > 0.0)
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

    pub(crate) fn set_factor(percent: usize) {
        with(|s| s.factor = percent);
    }

    pub(crate) fn set_rust(bytes: usize) {
        with(|s| s.rust = bytes);
    }

    pub(crate) fn rust() -> usize {
        with(|s| s.rust)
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
        let now = fixed
            + s.outside
            + s.est * s.factor / 100
            + s.data
            + s.extra
            + s.rust
            + s.transient
            + s.noise;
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
            // Another thread's bytes that came and went within a render: gone at its next read.
            if std::mem::take(&mut s.transient_fresh) {
                s.transient = 0;
            }
            if let Some((at, bytes)) = s.arm
                && s.reads >= at
            {
                s.rust += bytes;
                s.arm = None;
            }
            let t = total(s);
            if !s.tracking {
                s.most = s.most.max(t);
            }
            t
        })
    }

    /// The most the page's bytes reached at a reading outside a render since the last call (what
    /// a layout made before a check could cut it).
    pub(crate) fn take_most_page_bytes() -> usize {
        with(|s| {
            let fixed = PROCESS + s.outside + if s.doc { DOC_FIXED } else { 0 };
            std::mem::take(&mut s.most).saturating_sub(fixed)
        })
    }

    /// The hooks over the model.
    pub(crate) fn hooks() -> crate::alloc::HeapHooks {
        crate::alloc::HeapHooks {
            used: used_rust,
            overhead,
            internal,
            track_peak: track,
            peak,
        }
    }

    /// What ESP-IDF's per-capability sizes say. PSRAM's follow the C static: below its soft
    /// line when it holds more than `SOFT_C`, below the hard line by what it holds past
    /// `HARD_C`. Internal RAM's hard line is missed by `set_internal_deficit`.
    pub(crate) fn alarm() -> crate::alloc::HeapAlarm {
        use crate::alloc::{Capability, HeapAlarm};
        let (c, internal, largest) = with(|s| (s.c, s.internal_deficit, s.largest_block));
        if internal > 0 {
            HeapAlarm::Hard {
                capability: Capability::Internal,
                deficit: internal,
            }
        } else if c > HARD_C {
            HeapAlarm::Hard {
                capability: Capability::Psram,
                deficit: c - HARD_C,
            }
        } else if let Some(largest) = largest {
            HeapAlarm::Fragmented { largest }
        } else if c > SOFT_C {
            HeapAlarm::Soft
        } else {
            HeapAlarm::Ok
        }
    }

    /// What the C side can hold before the alarm's soft and hard lines.
    pub(crate) const SOFT_C: usize = 6 << 20;
    pub(crate) const HARD_C: usize = 10 << 20;

    /// PSRAM's largest free block is `largest` bytes, below its block line (`None`: above it).
    pub(crate) fn set_fragmented(largest: Option<usize>) {
        with(|s| s.largest_block = largest);
    }

    pub(crate) fn set_internal_deficit(bytes: usize) {
        with(|s| s.internal_deficit = bytes);
    }

    /// What the device allocator adds to the live blocks, and of the Rust bytes those below the
    /// always-internal size.
    pub(crate) fn set_overhead(overhead: usize, internal: usize) {
        with(|s| (s.overhead, s.internal) = (overhead, internal));
    }

    pub(crate) fn overhead() -> usize {
        with(|s| s.overhead)
    }

    pub(crate) fn internal() -> usize {
        with(|s| s.internal)
    }

    pub(crate) fn track(on: bool) {
        with(|s| {
            s.tracking = on;
            if on {
                s.peak = 0;
                s.transient = std::mem::take(&mut s.spike);
            } else {
                s.transient = 0;
            }
        });
        if on {
            used_rust();
            with(|s| s.transient_fresh = s.transient > 0);
        }
    }

    /// Bytes the allocator's other users (timers, bookkeeping) add to the reading right now.
    pub(crate) fn set_noise(bytes: usize) {
        with(|s| s.noise = bytes);
    }

    /// Bytes the holders report that the allocator counts elsewhere (a body that the net's
    /// tally and its queue both count, for a moment).
    pub(crate) fn set_phantom(bytes: usize) {
        with(|s| s.phantom = bytes);
    }

    pub(crate) fn phantom() -> usize {
        with(|s| s.phantom)
    }

    /// The next render has `bytes` of another thread's allocations in its peak, gone before the
    /// render ends: no holder reports them at its start or its end.
    pub(crate) fn spike(bytes: usize) {
        with(|s| s.spike = bytes);
    }

    pub(crate) fn peak() -> usize {
        with(|s| s.peak)
    }
}

/// The one place that decides what the engine reads: the engine's own bytes (the tree's and
/// the Rust static), and the C static only in the alarm (ADR 0030).
pub(crate) fn config() -> Config {
    model::reset();
    Config {
        heap: Some(model::hooks()),
        heap_alarm: Some(model::alarm),
        ..Config::default()
    }
}

/// Rows a page of `bytes` of the estimate holds, from the marginal row of a plain run (no
/// reading) and the page's fixed part.
fn rows_for(bytes: usize) -> usize {
    let (per, fixed) = row_cost();
    bytes.saturating_sub(fixed) / per
}

/// The estimate's marginal row and a page's fixed part, from a plain run (no reading).
fn row_cost() -> (usize, usize) {
    static COST: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
    *COST.get_or_init(|| {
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
    })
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

fn paint<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) -> bool {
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
/// growth: the page loses what the stuck bytes cost once, and growing by 20 rows at a time ends
/// where a page that had them all from the start does (within the note's room, which a cut
/// re-makes): no erosion at each growth.
#[test]
fn s1_stuck_bytes_plus_small_growth() {
    let page = |hidden: bool| {
        let mut html = String::from("<!doctype html><body>");
        for k in 0..6 {
            let style = if hidden {
                " style=\"display:none\""
            } else {
                ""
            };
            html += &format!("<div id=s{k}{style}>");
            fill_rows(&mut html, 10_000 + 20 * k, 20);
            html += "</div>";
        }
        fill_rows(&mut html, 0, rows_for(6 * MB));
        html
    };
    // The reference: everything there from the start, the 3 MB stuck after the base.
    let url = write_page("s1-all", &page(false));
    let mut a = Browser::new(config(), FileNet::default());
    a.load(&url);
    model::set_rust(3 * MB);
    settle(&mut a);
    let all = shown_rows(&a);
    // The page that grows.
    let mut b = start("s1", &page(true), config());
    let visible = shown_rows(&b);
    assert_eq!(
        visible,
        rows_for(6 * MB),
        "the page fits before the stuck bytes"
    );
    model::set_rust(3 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    let first = shown_rows(&b);
    assert!(first < visible, "the stuck bytes cost content");
    for k in 0..6 {
        show(&mut b, &format!("s{k}"));
        settle(&mut b);
    }
    let grown = shown_rows(&b);
    let note_rows = 40;
    assert!(
        grown + note_rows >= all && grown <= all + note_rows,
        "grown by 20 rows six times: {grown} rows; with all from the start: {all}; \
         after the stuck bytes alone: {first}"
    );
    assert!(model::page_bytes() <= budget(), "at rest the page fits");
}

/// Live JS bytes the runtime holds before the page's scripts start are in `made` and in the
/// reading: they take the page's room as stuck bytes would, so the page is cut where 3 MB of
/// stuck bytes cut it, and fits with its paint at rest.
#[test]
fn live_js_bytes_before_the_scripts_start_take_the_pages_room() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let url = write_page("js-before-start", &html);
    // The reference: 3 MB the tree does not hold, after the base.
    let mut a = Browser::new(config(), FileNet::default());
    a.load(&url);
    model::set_rust(3 * MB);
    settle(&mut a);
    let stuck = shown_rows(&a);
    // The same 3 MB held by the runtime, which the meter counts; the page has no scripts, so
    // they never start.
    let host = Host::default();
    let meter = host.meter.clone();
    let mut b = Browser::new(config(), FileNet::default()).with_scripts(host);
    b.load(&url);
    model::set_rust(3 * MB);
    meter.set_used(3 * MB);
    settle(&mut b);
    assert!(!b.engine.scripts_running());
    assert!(stuck < rows_for(6 * MB), "the stuck bytes cost content");
    assert_eq!(shown_rows(&b), stuck);
    assert!(
        model::page_bytes() + engine::HEADROOM <= budget(),
        "the page and its paint fit at rest"
    );
}

/// S2: one early element whose layout is 3 MB where the estimate says almost nothing. The page
/// is cut once the layout shows it, to leave room beside it for its paint (as much again), and
/// the paint that follows takes no more content.
#[test]
fn s2_an_under_counted_element_above_the_cut_point() {
    let mut html = String::from("<!doctype html><body><p id=big data-bytes=3000000>a field</p>");
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let url = write_page("s2", &html);
    let mut b = Browser::new(config(), FileNet::default());
    b.load(&url);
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

/// S2, met in a delivery tick: an under-count that appears while something is delivered is not
/// settled yet. The paint waits, the page is cut at the next tick, and the paint follows.
#[test]
fn s2_an_under_count_met_in_a_delivery_tick_holds_the_paint() {
    let (mut b, rows) = held_image_page("s2-delivery");
    // The image arrives with 5 MB more than the estimate says the page holds, which stay.
    model::set_rust(5 * MB);
    b.net_mut().hold = false;
    b.tick();
    assert!(!paint(&mut b), "painted a page over its budget");
    assert!(!b.is_idle());
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            break;
        }
    }
    let shown = shown_rows(&b);
    assert!((1..rows).contains(&shown), "{shown} of {rows} rows");
    assert!(has_note(&b));
    assert!(paint(&mut b), "the paint goes ahead once the page fits");
}

/// S3: a hidden section shown after a measured cut is checked before its layout is made.
#[test]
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

type EventFn = Box<dyn FnMut(&mut HostCx, &DomEvent)>;

/// A script host that runs `on_event` for each event.
#[derive(Default)]
struct Host {
    meter: JsMeter,
    on_event: Option<EventFn>,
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
        // On the page's background: what a cut leaves is still there to be tapped.
        let p = embedded_graphics_core::prelude::Point::new(600, 400);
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
    for _ in 3..10 {
        tap(&mut b);
    }
    let writes = writes.borrow();
    assert!(writes[0], "the first write is taken");
    assert!(!writes[9], "a write after 9 MB were left: {writes:?}");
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

/// S5 on a board: the allocator's reading wobbles by 1 to 4 KB a tick (other tasks' small
/// blocks, the net's bookkeeping). No tick walks the tree for it, and the page keeps its frame
/// rule.
#[test]
fn allocator_noise_does_not_walk_an_animating_page() {
    let noise = |k: u64| 1024 + (k as usize * 1237) % 3072;
    let mut html = String::from(
        "<!doctype html><style>@keyframes spin{to{transform:rotate(360deg)}}\
         #sp{width:20px;height:20px;background:red;animation:spin 1s linear infinite}</style>\
         <body><div id=sp></div>",
    );
    fill_rows(&mut html, 0, rows_for(4 * MB));
    let url = write_page("s5-noise", &html);
    let mut b = Browser::new(config(), FileNet::default());
    b.engine.set_clock(0.0);
    b.load(&url);
    for k in 0..50 {
        model::set_noise(noise(k));
        b.tick();
    }
    model::set_rust(7 * MB);
    b.engine.mark_dirty();
    for k in 50..100 {
        model::set_noise(noise(k));
        b.tick();
    }
    assert!(!b.is_idle(), "the page animates");
    let mut fb = vec![0u16; 1024 * 600];
    b.render_raw(&mut fb, 1024);
    let start = b.engine.resolves();
    b.engine.count_cut_walks(true);
    for ms in 1..=64 {
        b.engine.set_clock(f64::from(ms));
        model::set_noise(noise(100 + ms as u64));
        b.tick();
        b.render_raw(&mut fb, 1024);
    }
    assert_eq!(b.engine.resolves() - start, 4, "one per frame");
    assert!(!b.engine.count_cut_walks(false), "a frame walked the tree");
}

/// S6: other tasks' bytes (Wi-Fi, TLS: the C static) grow 2 MB on a page that fits with less:
/// nothing is cut or refused while the alarm stays above its line.
#[test]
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
    /// The held responses are those of URLs ending so (`.png` if unset).
    only: Option<&'static str>,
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
        let at = self.held.iter().position(|(_, r)| {
            !self.hold
                || r.as_ref()
                    .is_ok_and(|r| !r.url.ends_with(self.only.unwrap_or(".png")))
        })?;
        self.held.remove(at)
    }

    fn cancel(&mut self, id: ReqId) {
        self.inner.cancel(id);
        self.held.retain(|(i, _)| *i != id);
    }
}

/// A page of `rows_for(5 MB)` rows with an image whose response is held, past the first cut.
fn held_image_page(name: &str) -> (Browser<HoldNet>, usize) {
    held_image_page_with(name, 0)
}

/// `held_image_page` with `connection_bytes` per connection in flight.
fn held_image_page_with(name: &str, connection_bytes: usize) -> (Browser<HoldNet>, usize) {
    use image::ImageEncoder;
    let dir = std::env::temp_dir().join(format!("eb-scenario-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&[0u8; 8 * 8 * 3], 8, 8, image::ExtendedColorType::Rgb8)
        .unwrap();
    std::fs::write(dir.join("a.png"), png).unwrap();
    let rows = rows_for(5 * MB);
    let mut html = String::from("<!doctype html><body><img src=a.png>");
    fill_rows(&mut html, 0, rows);
    std::fs::write(dir.join("index.html"), &html).unwrap();
    let url = url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string();
    let mut config = config();
    config.limits.connection_bytes = connection_bytes;
    let mut b = Browser::new(
        config,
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
    if connection_bytes == 0 {
        assert_eq!(shown_rows(&b), rows, "the page is up");
    }
    (b, rows)
}

/// S7: the Rust static rises 12 MB for one tick, as a subresource's body, a decode or a store
/// compaction does, and falls: nothing is cut. The tick is the one in which an image arrives
/// after the page's first cut.
#[test]
fn s7_a_transient() {
    let (mut b, rows) = held_image_page("s7");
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
    assert_eq!(shown_rows(&b), rows, "rows were cut for a transient");
    assert!(!has_note(&b));
}

/// Another thread's bytes (a socket's buffers, a decoder) that come and go within one render
/// land in its peak. One render's sample is not taken on its own: it cuts nothing, holds no
/// paint for good, and the page idles and paints after it.
#[test]
fn another_threads_transient_in_one_render_cuts_nothing() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let mut b = start("spike", &html, config());
    let rows = shown_rows(&b);
    assert!(paint(&mut b), "the first render");
    for k in 0..3 {
        b.engine.invalidate();
        if k == 1 {
            model::spike(6 * MB);
        }
        paint(&mut b);
        settle(&mut b);
    }
    assert_eq!(shown_rows(&b), rows, "rows were cut for a transient");
    assert!(!has_note(&b));
    b.engine.invalidate();
    assert!(paint(&mut b), "the paint is held for good");
    assert!(b.is_idle());
}

/// Small repaints alternating with large full repaints (the model's spike: 4 MB in the peak of
/// every second render, which no holder reports) never agree with the render just before, but
/// the large ones agree with each other. Once two have been seen, the page is cut to leave room
/// for them and every later large repaint draws with the page and its peak within the budget.
#[test]
fn alternating_small_and_large_repaints_get_room_for_the_large_ones() {
    let large = 4 * MB;
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let mut b = start("alternating", &html, config());
    let rows = shown_rows(&b);
    assert!(
        model::page_bytes() + large > budget(),
        "the page and a large repaint must not fit together"
    );
    let mut fits = Vec::new();
    for k in 0..10 {
        let big = k % 2 == 1;
        let peak = if big { large } else { 64 << 10 };
        model::spike(peak);
        let mut drew = false;
        for _ in 0..20 {
            b.engine.invalidate();
            drew = paint(&mut b);
            settle(&mut b);
            if drew {
                break;
            }
        }
        assert!(drew, "repaint {k} was held for good");
        if big {
            fits.push(model::page_bytes() + large <= budget());
        }
    }
    assert!(shown_rows(&b) < rows && has_note(&b), "no room was made");
    assert_eq!(
        fits[2..],
        [true; 3],
        "a large repaint drew over the budget: {fits:?}"
    );
}

/// One render's peak that nobody confirms (another thread's 6 MB) holds the next paint, since
/// holding is reversible. A check that then cuts nothing (no two renders agree, so the cut has
/// no figure) reopens the gate: the paint goes through, and nothing is cut, then or later.
#[test]
fn a_one_off_spike_holds_one_paint_and_the_gate_reopens_without_a_cut() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let mut b = start("spike-gate", &html, config());
    let rows = shown_rows(&b);
    assert!(paint(&mut b), "the first render");
    model::spike(6 * MB);
    b.engine.invalidate();
    paint(&mut b);
    b.engine.invalidate();
    // The spike is in the ring now: the gate holds this paint for a check.
    assert!(!paint(&mut b), "the paint is not held for the spike");
    settle(&mut b);
    b.engine.invalidate();
    assert!(paint(&mut b), "the gate did not reopen");
    for _ in 0..3 {
        b.engine.invalidate();
        paint(&mut b);
        settle(&mut b);
    }
    assert_eq!(b.engine.cuts_for_test(), 0, "cut for an unconfirmed peak");
    assert_eq!(shown_rows(&b), rows);
}

/// A peak that two renders in a row show is the page's own: it takes room from the page.
#[test]
fn a_peak_that_two_renders_agree_on_is_the_pages_own() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let mut b = start("spike-twice", &html, config());
    let rows = shown_rows(&b);
    assert!(paint(&mut b));
    for _ in 0..3 {
        b.engine.invalidate();
        model::spike(6 * MB);
        paint(&mut b);
        settle(&mut b);
    }
    assert!(shown_rows(&b) < rows, "the page keeps room for its paint");
    assert!(has_note(&b));
}

/// Renders that drew little say nothing of a later layout: a section shown after them whose
/// layout made 2.5 MB more than its estimate keeps room for its paint (as much again) all the
/// same, instead of painting over the budget (a script setting a 64 KB field's value does the
/// same with its text).
#[test]
fn a_layout_surprise_after_quiet_renders_keeps_room_for_its_paint() {
    let mut html = String::from(
        "<!doctype html><body><div id=h style=\"display:none\"><p data-bytes=2500000>big</p></div>",
    );
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let mut b = start("surprise", &html, config());
    let rows = shown_rows(&b);
    for _ in 0..2 {
        b.engine.invalidate();
        assert!(paint(&mut b));
    }
    show(&mut b, "h");
    settle(&mut b);
    assert!(has_note(&b), "the page and its paint do not fit together");
    assert!(shown_rows(&b) < rows);
    assert!(
        model::page_bytes() + 2 * MB <= budget(),
        "no room for the paint"
    );
}

/// The base: navigating from a large page to an empty one, the old page's late drops (a
/// deferred release, a thread's buffer freed after the new document started) lower what the
/// new page counts from, and the new page is not credited with bytes it never had.
#[test]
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

/// A page of `shown` bytes of rows by the estimate that hold `factor` percent of it
/// (`set_factor`), with a hidden section of `rows` rows, each holding `extra` bytes the estimate
/// does not see (`data-bytes`).
fn over_charged_with_section(
    name: &str,
    shown: usize,
    factor: usize,
    rows: usize,
    extra: usize,
) -> (Browser<FileNet>, Rc<RefCell<Vec<String>>>) {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(shown));
    html += "<div id=h style=\"display:none\">";
    for i in 0..rows {
        html += &format!(
            "<p data-bytes={extra}>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
    html += "</div>";
    let url = write_page(name, &html);
    let mut b = Browser::new(config(), FileNet::default());
    let lines = Rc::new(RefCell::new(Vec::new()));
    let sink = lines.clone();
    b.set_logger(move |l| sink.borrow_mut().push(l.message));
    model::set_factor(factor);
    b.load(&url);
    settle(&mut b);
    paint(&mut b);
    settle(&mut b);
    (b, lines)
}

/// Guard for the parked `eng-real-bytes-at-cut` (docs/js/budget-gap.md, ADR 0030 amendment
/// 2026-12-21): the cut must not lend the estimate's surplus on what is laid out to what is
/// not. Here the rows laid out hold 30 % of their estimate and a hidden section, shown later,
/// its whole estimate (the rest as `data-bytes`). Charged at its full estimate, the section
/// leaves the page and its paint's room within the budget at every reading, the one right
/// after the layout that shows it included. Scaling it by the laid-out ratio peaked past
/// 14 MB on a 9 MB budget; lending the surplus of the laid-out page (hidden content's charge
/// included) at 9.73 MB.
#[test]
fn a_section_heavier_than_the_laid_out_page_is_not_admitted_at_its_ratio() {
    let (per, _) = row_cost();
    let (mut b, lines) =
        over_charged_with_section("heavier", 3 * MB, 30, rows_for(9 * MB), per * 7 / 10);
    model::take_most_page_bytes();
    show(&mut b, "h");
    settle(&mut b);
    let most = model::take_most_page_bytes();
    let measured = (lines.borrow().iter())
        .filter(|m| m.contains("by measurement"))
        .count();
    assert_eq!(measured, 0, "{:?}", lines.borrow());
    assert!(
        most + engine::HEADROOM <= budget(),
        "{most} past the budget less the paint's room after the layout that showed it"
    );
}

/// Below a soft line growth is refused at once (the scripts' room, a subresource's start) and
/// it comes back with the line; below a hard line the page is cut at the next settled reading,
/// by the deficit on a PSRAM line, and on an internal line only if the page's internal bytes
/// can reach it.
#[test]
fn the_alarm_refuses_growth_below_a_soft_line_and_cuts_below_a_hard_one() {
    let mut html = String::from("<!doctype html><body><button id=b>go</button><script>s</script>");
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let mut b = scripted("alarm", &html, config(), Host::default());
    let rows = shown_rows(&b);
    let room = b.engine.script_room_for_test();
    assert!(room > 0);
    model::set_c(7 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(
        b.engine.script_room_for_test(),
        0,
        "a script write is taken"
    );
    assert_eq!(shown_rows(&b), rows, "a soft line cuts nothing");
    model::set_c(0);
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(
        b.engine.script_room_for_test(),
        room,
        "growth is refused for good"
    );
    // 2 MB under the hard line: the page gives up about as much.
    model::set_c(model::HARD_C + 2 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    let cut = shown_rows(&b);
    assert!(cut < rows && has_note(&b), "{cut} of {rows} rows");
    assert!(
        rows - cut >= rows_for(2 * MB) * 8 / 10,
        "{} rows for 2 MB",
        rows - cut
    );
    // An internal line that the page's internal bytes cannot reach: not cut at all.
    model::set_c(0);
    b.engine.mark_dirty();
    settle(&mut b);
    model::set_overhead(8000, 50 << 10);
    model::set_internal_deficit(200 << 10);
    b.engine.mark_dirty();
    settle(&mut b);
    assert_eq!(shown_rows(&b), cut, "cut for bytes it does not hold");
    assert_eq!(b.engine.script_room_for_test(), 0, "growth stays refused");
    // One it can: cut by the deficit.
    model::set_overhead(8000, 400 << 10);
    b.engine.mark_dirty();
    settle(&mut b);
    assert!(shown_rows(&b) < cut);
}

/// PSRAM's largest free block below its line (here under one strip of the cache, 64 KB): the
/// paint is held, since the renderer's next strip may fail. At a settled reading while it is
/// held, the page gives up an eighth, once. If the block is still small after that, the paint
/// goes ahead (a cut frees bytes, not the largest block) and nothing more is cut; when the
/// block recovers, paints are normal again, and a later episode may cut once more.
#[test]
fn a_fragmented_psram_holds_the_paint_cuts_an_eighth_once_and_then_lets_it_go() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let mut b = start("fragmented", &html, config());
    let rows = shown_rows(&b);
    assert!(paint(&mut b), "the page fits and the block is large");
    // The page is mostly its rows, so an eighth of its bytes is about an eighth of them; the
    // note's room and the cut's rounding make it somewhat more.
    let eighth = rows / 8;
    model::set_fragmented(Some(32 << 10));
    b.engine.invalidate();
    assert!(!paint(&mut b), "the paint is held below the block line");
    assert_eq!(
        b.engine.cuts_for_test(),
        0,
        "no cut before a settled reading"
    );
    settle(&mut b);
    assert_eq!(b.engine.cuts_for_test(), 1);
    let cut = rows - shown_rows(&b);
    assert!(
        (eighth * 7 / 10..eighth * 2).contains(&cut),
        "{cut} of {rows} rows cut, an eighth is {eighth}"
    );
    // Still fragmented at the next settled reading: the paint goes ahead, with no second cut.
    for _ in 0..4 {
        b.engine.invalidate();
        assert!(paint(&mut b), "the paint stays held");
        settle(&mut b);
    }
    assert_eq!(
        b.engine.cuts_for_test(),
        1,
        "cut again for the same episode"
    );
    // The block recovers: paints are normal.
    model::set_fragmented(None);
    b.engine.invalidate();
    assert!(paint(&mut b));
    settle(&mut b);
    // A later episode on the same page cuts no more: once per page.
    model::set_fragmented(Some(32 << 10));
    b.engine.invalidate();
    assert!(paint(&mut b));
    settle(&mut b);
    assert_eq!(b.engine.cuts_for_test(), 1);
}

/// A block line that flaps (missed, cleared, missed again) cuts the page at most once: each
/// episode would otherwise take another eighth and erode it.
#[test]
fn a_flapping_block_line_cuts_at_most_once_per_page() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let mut b = start("fragmented-flap", &html, config());
    assert!(paint(&mut b));
    for _ in 0..6 {
        model::set_fragmented(Some(32 << 10));
        b.engine.invalidate();
        paint(&mut b);
        settle(&mut b);
        b.engine.invalidate();
        paint(&mut b);
        settle(&mut b);
        model::set_fragmented(None);
        b.engine.invalidate();
        assert!(paint(&mut b));
        settle(&mut b);
    }
    assert_eq!(b.engine.cuts_for_test(), 1, "cuts on one page");
}

/// Below the block line the strip cache goes first: it is the engine's own large blocks and
/// refills itself. If that clears the line, nothing is cut.
#[test]
fn a_fragmented_psram_evicts_the_strip_cache_before_any_cut() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let mut b = start("fragmented-evict", &html, config());
    assert!(paint(&mut b));
    assert!(b.raster.cached_bands() > 0, "the paint filled the cache");
    model::set_fragmented(Some(32 << 10));
    b.engine.invalidate();
    paint(&mut b);
    assert_eq!(b.raster.cached_bands(), 0, "the cache was evicted");
    assert_eq!(b.engine.cuts_for_test(), 0);
    // The eviction freed a large enough block.
    model::set_fragmented(None);
    settle(&mut b);
    b.engine.invalidate();
    assert!(paint(&mut b));
    assert_eq!(
        b.engine.cuts_for_test(),
        0,
        "nothing cut once the cache cleared the line"
    );
}

/// A hard line that stays missed (the C side holds on to its bytes) takes its deficit from the
/// page once. Later layout changes do not take it again: they only add what they add.
#[test]
fn a_persistent_hard_deficit_cuts_once() {
    let mut html = String::from("<!doctype html><body><div id=h style=\"display:none\">");
    fill_rows(&mut html, 10_000, 20);
    html += "</div>";
    fill_rows(&mut html, 0, rows_for(6 * MB));
    let mut b = start("alarm-once", &html, config());
    let rows = shown_rows(&b);
    model::set_c(model::HARD_C + 2 * MB);
    b.engine.mark_dirty();
    settle(&mut b);
    let (cut, cuts) = (shown_rows(&b), b.engine.cuts_for_test());
    assert!(cut < rows && cuts > 0, "{cut} of {rows} rows, {cuts} cuts");
    show(&mut b, "h");
    settle(&mut b);
    assert_eq!(b.engine.cuts_for_test(), cuts, "the deficit was cut again");
    assert_eq!(shown_rows(&b), cut + 20, "the section's rows");
    for _ in 0..3 {
        b.engine.mark_dirty();
        settle(&mut b);
    }
    assert_eq!(b.engine.cuts_for_test(), cuts);
}

/// The device allocator's per-block cost counts in the page's bytes: 40 000 blocks at 64 bytes
/// (2.5 MB of overhead) beside a page that would fit without them.
#[test]
fn the_cost_of_each_block_counts() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(7 * MB));
    let url = write_page("blocks", &html);
    let load = |overhead: usize| {
        let config = config();
        let mut b = Browser::new(config, FileNet::default());
        b.load(&url);
        model::set_overhead(overhead, 0);
        settle(&mut b);
        shown_rows(&b)
    };
    let without = load(0);
    let with = load(40_000 * 64);
    assert_eq!(without, rows_for(7 * MB), "fits without the blocks");
    assert!(with < without, "{with} rows with the blocks' cost");
}

/// A request in flight takes `connection_bytes` of the budget (C's buffers, which the count
/// cannot see), off the room of the page.
#[test]
fn a_connection_in_flight_takes_its_bytes_off_the_budget() {
    let load = |bytes: usize| {
        let (mut b, rows) = held_image_page_with("connection", bytes);
        for _ in 0..20 {
            b.tick();
        }
        (shown_rows(&b), rows)
    };
    let (free, rows) = load(0);
    assert_eq!(free, rows);
    let (charged, _) = load(3 * MB);
    assert!(charged < free, "{charged} rows with 3 MB per connection");
}

/// A `Net` that says what it holds (the bytes it queued): the reading leaves them out, so that
/// 12 MB of bodies in flight cut nothing, even at a settled reading.
struct HoldingNet(FileNet);

impl Net for HoldingNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.0.fetch(request)
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.0.poll()
    }

    fn held_bytes(&self) -> usize {
        model::rust() + model::phantom()
    }
}

#[test]
fn bytes_a_net_reports_are_not_the_pages() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let url = write_page("net-held", &html);
    let mut b = Browser::new(config(), HoldingNet(FileNet::default()));
    b.load(&url);
    settle(&mut b);
    model::set_rust(12 * MB);
    b.engine.mark_dirty();
    for _ in 0..20 {
        b.tick();
    }
    assert_eq!(shown_rows(&b), rows_for(5 * MB));
    assert!(!has_note(&b));
}

/// A reading taken while the holders count some bytes twice (a response in the net's tally and
/// in its queue, between the worker's `finish` and the tally's drop) is not settled: it must not
/// lower what the page is counted from for good.
#[test]
fn a_double_count_window_does_not_lower_the_base() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let url = write_page("double-count", &html);
    let mut b = Browser::new(config(), HoldingNet(FileNet::default()));
    b.load(&url);
    settle(&mut b);
    let before = b.engine.real_for_test();
    model::set_phantom(8 * MB);
    b.engine.mark_dirty();
    for _ in 0..5 {
        b.tick();
    }
    model::set_phantom(0);
    settle(&mut b);
    assert_eq!(b.engine.real_for_test(), before, "the page's bytes moved");
    assert!(!has_note(&b));
}

/// A host that makes the page's tree 12 MB bigger in the entry that fires `load`, with a net
/// that reports them (a response its worker holds): the bytes are the net's, and the resolve
/// that follows in the same tick must read the net as it is then, not as the tick began.
#[test]
fn the_holders_are_read_where_the_reading_is_taken() {
    let host = Host {
        on_event: Some(Box::new(|cx, ev| {
            if ev.kind == EventKind::Load {
                model::set_rust(12 * MB);
                let _ = cx.dom.create_element("i");
            }
        })),
        ..Host::default()
    };
    let mut html = String::from("<!doctype html><body><button id=b>go</button><script>s</script>");
    fill_rows(&mut html, 0, rows_for(4 * MB));
    let url = write_page("live-holders", &html);
    let mut b = Browser::new(config(), HoldingNet(FileNet::default())).with_scripts(host);
    b.load(&url);
    settle(&mut b);
    assert_eq!(model::rust(), 12 * MB, "the host's entry ran");
    assert_eq!(
        shown_rows(&b),
        rows_for(4 * MB),
        "rows were cut for the net's bytes"
    );
    assert!(!has_note(&b));
}

/// A download that stays in the net (a long body queued, its figure constant for many ticks) does
/// not keep the page unsettled for good: the figure unchanged since the previous tick's sample
/// is settled, and the rise of the page's own bytes beside it is taken. A figure that keeps
/// changing keeps the reading unsettled.
#[test]
fn a_download_at_a_constant_figure_does_not_keep_the_page_unsettled() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let url = write_page("long-download", &html);
    let mut b = Browser::new(config(), HoldingNet(FileNet::default()));
    b.load(&url);
    settle(&mut b);
    let rows = shown_rows(&b);
    // The body grows every tick, and the page's own bytes rise 6 MB beside it: not settled.
    model::add_extra(6 * MB);
    b.engine.mark_dirty();
    for k in 0..30 {
        model::set_rust(MB + k * (64 << 10));
        b.tick();
    }
    assert_eq!(shown_rows(&b), rows, "cut while the download kept growing");
    // It stops growing: the figure is the same at the next tick, and the rise is taken.
    for _ in 0..6 {
        b.tick();
    }
    assert!(
        shown_rows(&b) < rows && has_note(&b),
        "the rise was not taken"
    );
}

/// The same for the store: a put in flight at a constant figure for many ticks.
#[test]
fn a_put_in_flight_at_a_constant_figure_does_not_keep_the_page_unsettled() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let url = write_page("long-put", &html);
    let mut b = Browser::with_store(config(), FileNet::default(), BusyStore);
    b.load(&url);
    settle(&mut b);
    let rows = shown_rows(&b);
    model::set_phantom(1);
    model::add_extra(6 * MB);
    b.engine.mark_dirty();
    for _ in 0..6 {
        b.tick();
    }
    assert!(
        shown_rows(&b) < rows && has_note(&b),
        "the rise was not taken"
    );
}

/// A store with a put in flight (its copy not in `held_bytes` yet) keeps the reading
/// unsettled while the figure changes: bytes that show then cut nothing.
struct BusyStore;

impl BlobStore for BusyStore {
    fn get(&mut self, _: &str) -> Option<Vec<u8>> {
        None
    }

    fn put(&mut self, _: &str, _: &[u8], _: Class) -> Put {
        Put::Failed
    }

    fn remove(&mut self, _: &str) {}

    fn in_flight_bytes(&self) -> usize {
        model::phantom()
    }
}

#[test]
fn a_store_with_work_in_flight_keeps_the_reading_unsettled() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let url = write_page("store-busy", &html);
    let mut b = Browser::with_store(config(), FileNet::default(), BusyStore);
    b.load(&url);
    settle(&mut b);
    model::set_rust(12 * MB);
    b.engine.mark_dirty();
    // The work in flight changes every tick (puts coming and going).
    for k in 0..20 {
        model::set_phantom(1 + k);
        b.tick();
    }
    assert_eq!(shown_rows(&b), rows_for(5 * MB), "cut for a put's copy");
    model::set_rust(0);
    model::set_phantom(0);
    settle(&mut b);
    assert_eq!(shown_rows(&b), rows_for(5 * MB));
    assert!(!has_note(&b));
}

/// A store that says what it holds (its index, a write in flight).
struct HoldingStore;

impl BlobStore for HoldingStore {
    fn get(&mut self, _: &str) -> Option<Vec<u8>> {
        None
    }

    fn put(&mut self, _: &str, _: &[u8], _: Class) -> Put {
        Put::Failed
    }

    fn remove(&mut self, _: &str) {}

    fn held_bytes(&self) -> usize {
        model::rust()
    }
}

#[test]
fn bytes_a_store_reports_are_not_the_pages() {
    let mut html = String::from("<!doctype html><body>");
    fill_rows(&mut html, 0, rows_for(5 * MB));
    let url = write_page("store-held", &html);
    let mut b = Browser::with_store(config(), FileNet::default(), HoldingStore);
    b.load(&url);
    settle(&mut b);
    model::set_rust(12 * MB);
    b.engine.mark_dirty();
    for _ in 0..20 {
        b.tick();
    }
    assert_eq!(shown_rows(&b), rows_for(5 * MB));
    assert!(!has_note(&b));
}

/// The images held until the first cut are the engine's bytes, not the page's, for exactly as
/// long as they are held.
#[test]
fn images_held_until_the_first_cut_report_their_bytes_and_release_them() {
    use image::ImageEncoder;
    let dir = std::env::temp_dir().join(format!("eb-scenario-held-images-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&[0u8; 64 * 64 * 3], 64, 64, image::ExtendedColorType::Rgb8)
        .unwrap();
    std::fs::write(dir.join("a.png"), &png).unwrap();
    // A page that fills the budget waits for its images before the first cut.
    let mut html = String::from("<!doctype html><body><img src=a.png><img src=b.png>");
    fill_rows(&mut html, 0, rows_for(8 * MB));
    std::fs::write(dir.join("index.html"), &html).unwrap();
    let url = url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string();
    let mut b = Browser::new(
        config(),
        HoldNet {
            hold: true,
            only: Some("b.png"),
            ..HoldNet::default()
        },
    );
    b.engine.set_clock(0.0);
    b.load(&url);
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(
        b.engine.held_by_the_engine(),
        png.len(),
        "the image is held"
    );
    b.engine.set_clock(2500.0);
    for _ in 0..20 {
        b.tick();
    }
    assert_eq!(
        b.engine.held_by_the_engine(),
        0,
        "released with the first cut"
    );
}

// Fallible band allocation (ADR 0030, "Open items"): the allocator fails the band-sized blocks
// (`testalloc::fail_sizes`); a band that cannot be allocated is skipped and drawn on a later
// frame, after the strip cache went first.

/// Band 0 is the `b` block exactly (one band-sized damage rect when it changes).
const FALLIBLE_PAGE: &str = "<!doctype html><body style=\"margin:0\">\
    <div id=b style=\"height:32px;background:#00f\"></div><p id=a>Row A: the quick brown fox.</p>\
    <div style=\"height:1500px\"></div>";
const RECOLORED: &str = "height:32px;background:#f00";

/// The two block sizes of a band (converted pixels, RGBA canvas) in the default config.
fn band_blocks() -> (usize, usize) {
    let c = Config::default();
    let px = usize::from(c.width) * usize::from(c.band_height) * 2;
    (px, px * 2)
}

fn fail_bands(n: usize) {
    let (px, rgba) = band_blocks();
    crate::testalloc::fail_sizes(px, rgba, n);
}

fn frame_into(b: &mut Browser<FileNet>, fb: &mut [u16]) -> DamageRects {
    b.render_raw(fb, 1024)
}

/// A browser whose log lines are collected.
fn logged(name: &str, html: &str) -> (Browser<FileNet>, Rc<RefCell<Vec<String>>>) {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let url = write_page(name, html);
    let mut b = Browser::new(Config::default(), FileNet::default());
    let sink = lines.clone();
    b.set_logger(move |l| sink.borrow_mut().push(l.message));
    b.load(&url);
    (b, lines)
}

fn skipped_lines(lines: &Rc<RefCell<Vec<String>>>) -> usize {
    lines
        .borrow()
        .iter()
        .filter(|l| l.contains("paint allocation failed"))
        .count()
}

/// The page after `b`'s color changed, as a browser with plenty of memory draws it.
fn recolored_reference() -> Vec<u16> {
    let mut b = start("fallible-ref", FALLIBLE_PAGE, Config::default());
    set_attr(&mut b, "b", "style", RECOLORED);
    b.engine.mark_dirty();
    settle(&mut b);
    let mut fb = vec![0u16; 1024 * 600];
    frame_into(&mut b, &mut fb);
    fb
}

/// Ticks until one reports something to draw (the wait after a failure ends), at most `n`.
fn ticks_until_due(b: &mut Browser<FileNet>, n: usize) -> bool {
    (0..n).any(|_| b.tick())
}

/// With no block for any band the paint skips them (no abort), logs once, leaves the bands
/// pending, goes quiet instead of asking the heap at every tick, and draws the page on a
/// later frame once memory is there.
#[test]
fn a_band_that_cannot_be_allocated_is_skipped_and_drawn_later() {
    let mut reference = start("fallible-first-ref", FALLIBLE_PAGE, Config::default());
    let mut want = vec![0u16; 1024 * 600];
    frame_into(&mut reference, &mut want);

    fail_bands(usize::MAX);
    let (mut b, lines) = logged("fallible-skip", FALLIBLE_PAGE);
    // Not `settle`: a page that keeps failing is never idle for long.
    let mut fb = vec![0u16; 1024 * 600];
    // A board loop: render when a tick says so.
    let mut renders = 0;
    for _ in 0..100 {
        if b.tick() {
            renders += 1;
            assert!(frame_into(&mut b, &mut fb).is_empty());
        }
    }
    assert!(
        renders <= 10,
        "the retries back off ({renders} renders in 100 ticks)"
    );
    assert!(frame_into(&mut b, &mut fb).is_empty(), "nothing was drawn");
    assert!(frame_into(&mut b, &mut fb).is_empty());
    assert!(fb.iter().all(|&p| p == 0));
    assert_eq!(b.raster.cached_bands(), 0);
    assert_eq!(skipped_lines(&lines), 1, "one line per page");

    fail_bands(0);
    assert!(ticks_until_due(&mut b, 200), "the bands are due again");
    let d = frame_into(&mut b, &mut fb);
    assert!(!d.is_empty(), "the bands are drawn");
    assert_eq!(
        d.1,
        FrameKind::Navigation,
        "the content arrives as the navigation"
    );
    assert_eq!(fb, want);
    assert_eq!(skipped_lines(&lines), 1);
    // Memory is back: the cache fills again and the page goes idle.
    for _ in 0..200 {
        b.tick();
    }
    assert!(b.raster.cached_bands() > 0);
    assert!(b.is_idle());
}

/// A damaged band that cannot be allocated keeps its damage: the screen keeps the old pixels
/// until a frame with memory draws the new ones, with no full redraw asked.
#[test]
fn a_damaged_band_that_cannot_be_allocated_stays_pending() {
    let want = recolored_reference();
    let mut b = start("fallible-damage", FALLIBLE_PAGE, Config::default());
    let mut fb = vec![0u16; 1024 * 600];
    assert!(!frame_into(&mut b, &mut fb).is_empty());
    let old = fb.clone();
    assert_ne!(old, want);

    set_attr(&mut b, "b", "style", RECOLORED);
    b.engine.mark_dirty();
    settle(&mut b);
    b.raster.drop_buffers();
    b.engine.drop_canvas();
    fail_bands(usize::MAX);
    assert!(
        frame_into(&mut b, &mut fb).is_empty(),
        "the band was skipped"
    );
    assert_eq!(fb, old, "the screen keeps what it showed");
    fail_bands(0);
    assert!(ticks_until_due(&mut b, 200), "the band is damaged again");
    assert!(!frame_into(&mut b, &mut fb).is_empty());
    assert_eq!(fb, want);
}

/// The first failure evicts the strip cache and tries once more: the band is drawn, none is
/// skipped, and the cache holds only what the retry refilled.
#[test]
fn a_failed_band_allocation_evicts_the_strip_cache_first() {
    let want = recolored_reference();
    let (mut b, lines) = logged("fallible-evict", FALLIBLE_PAGE);
    settle(&mut b);
    let mut fb = vec![0u16; 1024 * 600];
    assert!(!frame_into(&mut b, &mut fb).is_empty());
    for _ in 0..8 {
        b.tick();
    }
    let before = b.raster.cached_bands();
    assert!(before > 1, "the cache holds bands beyond the screen");

    set_attr(&mut b, "b", "style", RECOLORED);
    b.engine.mark_dirty();
    settle(&mut b);
    b.raster.drop_buffers();
    b.engine.drop_canvas();
    fail_bands(1);
    assert!(
        !frame_into(&mut b, &mut fb).is_empty(),
        "drawn after the retry"
    );
    let after = b.raster.cached_bands();
    assert!(after < before, "the cache was evicted");
    assert!(
        after >= 19,
        "the visible bands stayed (19 of them), got {after}"
    );
    assert_eq!(skipped_lines(&lines), 0, "nothing was skipped");
    assert_eq!(fb, want);
}

/// A frame that goes through ends the wait: the band that failed before is drawn at the next
/// tick, not after the rest of its backoff.
#[test]
fn a_raster_that_goes_through_ends_the_wait() {
    let mut want = start("fallible-wait-ref", FALLIBLE_PAGE, Config::default());
    set_attr(&mut want, "b", "style", RECOLORED);
    set_attr(&mut want, "a", "style", "color:#f00");
    want.engine.mark_dirty();
    settle(&mut want);
    let mut want_fb = vec![0u16; 1024 * 600];
    frame_into(&mut want, &mut want_fb);

    let mut b = start("fallible-wait", FALLIBLE_PAGE, Config::default());
    let mut fb = vec![0u16; 1024 * 600];
    frame_into(&mut b, &mut fb);
    set_attr(&mut b, "b", "style", RECOLORED);
    b.engine.mark_dirty();
    settle(&mut b);
    b.raster.drop_buffers();
    b.engine.drop_canvas();
    fail_bands(usize::MAX);
    for _ in 0..40 {
        if b.tick() {
            frame_into(&mut b, &mut fb);
        }
    }
    // Memory is back, and the wait (64 ticks by now) has not run out: another change paints.
    fail_bands(0);
    set_attr(&mut b, "a", "style", "color:#f00");
    b.engine.mark_dirty();
    assert!(b.tick());
    assert!(!frame_into(&mut b, &mut fb).is_empty());
    assert!(b.tick(), "the band that failed is due at once");
    frame_into(&mut b, &mut fb);
    assert_eq!(fb, want_fb);
}

/// A finger held down ends the wait once, at touch-down: under a heap that stays short the
/// paint does not ask for a frame at every tick.
#[test]
fn a_held_finger_does_not_spin_the_paint() {
    fail_bands(usize::MAX);
    let (mut b, _) = logged("fallible-finger", FALLIBLE_PAGE);
    let mut fb = vec![0u16; 1024 * 600];
    for _ in 0..20 {
        if b.tick() {
            frame_into(&mut b, &mut fb);
        }
    }
    b.touch(TouchEvent::Down(Point::new(500, 300)));
    let mut renders = 0;
    for _ in 0..100 {
        if b.tick() {
            renders += 1;
            frame_into(&mut b, &mut fb);
        }
    }
    assert!(
        renders <= 12,
        "{renders} renders in 100 ticks with a finger down"
    );
}

/// A fixed box's old rect left over an unfilled strip is redone when the scroll is over, even
/// if prefetch never runs.
#[test]
fn a_fixed_rect_left_by_a_scroll_is_redone_at_rest() {
    let html = "<!doctype html><body style=\"margin:0\"><div id=f style=\"position:fixed;top:0;left:0;width:100px;height:40px;background:#0a0\"></div><div style=\"height:1500px\"></div>";
    let mut b = start("fallible-fixed", html, Config::default());
    let mut fb = vec![0u16; 1024 * 600];
    frame_into(&mut b, &mut fb);
    settle(&mut b);
    assert!(!b.tick(), "nothing to draw");
    b.engine.leave_fixed_rect();
    assert!(b.tick(), "the rect is due once the scroll is over");
    assert!(!frame_into(&mut b, &mut fb).is_empty());
    assert!(!b.tick(), "once");
}
