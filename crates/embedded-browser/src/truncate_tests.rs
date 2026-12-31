//! Pages too big for the heap are cut short, not rejected (docs/m1/truncate.md).

use crate::test_support::{settle, settle_until, write_site};
use crate::*;

const W: usize = 1024;
const H: usize = 600;

/// Write `files` into a directory of its own and return the URL of the first.
fn site(name: &str, files: &[(&str, Vec<u8>)]) -> String {
    write_site(&format!("truncate-{name}"), files)
}

fn open(url: &str, config: Config) -> Browser<FileNet> {
    let mut b = Browser::new(config, FileNet::default());
    b.load(url);
    settle(&mut b);
    b
}

fn text(b: &mut Browser<FileNet>) -> String {
    b.engine
        .doc_mut()
        .tree()
        .iter()
        .filter_map(|(_, n)| n.text_data().map(|t| t.content.to_string()))
        .collect()
}

/// A red page of `rows` list items, each with an element left open at its end.
fn long_page(rows: usize) -> String {
    let mut html = String::from(
        "<!doctype html><style>body{margin:0;background:rgb(255,0,0)}</style>\
         <body><div><ul>",
    );
    for i in 0..rows {
        html += &format!("<li><b>row {i} of the list <i>with an open element");
    }
    html
}

fn small_heap() -> Config {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    config
}

#[test]
fn a_long_page_is_cut_short_with_a_valid_tree_and_a_note() {
    let html = long_page(4000);
    let url = site("long", &[("index.html", html.clone().into_bytes())]);
    let mut b = open(&url, small_heap());
    let doc = b.engine.doc_mut();

    // Every node hangs off the parent that lists it.
    for (id, node) in doc.tree().iter() {
        if let Some(parent) = node.parent {
            assert!(doc.get_node(parent).unwrap().children.contains(&id));
        }
    }
    let body = doc.query_selector("body").unwrap().unwrap();
    let note = *doc.get_node(body).unwrap().children.last().unwrap();
    let text = text(&mut b);
    let rows = text.matches("with an open element").count();
    assert!(rows > 50 && rows < 4000, "{rows} rows shown");

    // The note is the last child of body: the open `li`, `b` and `i` were closed first.
    let doc = b.engine.doc_mut();
    assert!(doc.get_node(note).unwrap().is_element());
    let note_text = doc
        .get_node(doc.get_node(note).unwrap().children[0])
        .unwrap()
        .text_data()
        .unwrap()
        .content
        .to_string();
    let total = html.len() >> 10;
    let shown: usize = note_text
        .strip_prefix("Page cut short \u{2014} showing the first ")
        .and_then(|t| t.split(" KB").next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("note: {note_text}"));
    assert_eq!(
        note_text.rsplit("of ").next(),
        Some(&*format!("{total} KB."))
    );
    assert!(shown > 0 && shown < total);
    // The cut is where the first row not shown starts, to within a chunk (1 KB).
    let handle = b.element_by_id(CUT_SHORT_ID).expect("the note's id");
    let bytes: usize = b.attr(handle, "data-shown").unwrap().parse().unwrap();
    assert_eq!(bytes >> 10, shown);
    let next_row = html.find(&format!("<li><b>row {rows} ")).unwrap();
    assert!(
        next_row.abs_diff(bytes) < 1 << 10,
        "cut at {bytes} B, row {rows} at {next_row}"
    );
}

#[test]
fn a_style_parsed_before_the_cut_applies() {
    let url = site("style", &[("index.html", long_page(4000).into_bytes())]);
    let mut b = open(&url, small_heap());
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    assert_eq!(fb[2 * W + 1020], 0xf800, "red body background");
}

#[test]
fn a_page_under_the_budget_is_not_cut() {
    let url = site("short", &[("index.html", long_page(20).into_bytes())]);
    let mut b = open(&url, small_heap());
    assert!(!text(&mut b).contains("Page cut short"));
}

#[test]
fn the_node_limit_stops_the_parse() {
    let url = site("nodes", &[("index.html", long_page(4000).into_bytes())]);
    let mut config = Config::default();
    config.limits.dom_nodes = 500;
    let mut b = open(&url, config);
    let text = text(&mut b);
    assert!(text.contains("Page cut short"));
    let nodes = b.engine.doc_mut().tree().len();
    // Up to a chunk of overshoot (one row is about 5 nodes in 70 bytes).
    assert!((500..1500).contains(&nodes), "{nodes} nodes");
}

fn grey_png(side: u32) -> Vec<u8> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            &vec![0x80; (side * side * 3) as usize],
            side,
            side,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

#[test]
fn an_image_over_the_ledger_gets_the_placeholder() {
    let page = b"<body><img id=big src=big.png><img id=small src=small.png>".to_vec();
    let url = site(
        "images",
        &[
            ("index.html", page),
            ("big.png", grey_png(4000)),
            ("small.png", grey_png(50)),
        ],
    );
    // The parse leaves 1 MB (its reserve for images) and a bit: 4000 x 4000 does not fit even
    // at 1/8 (500 x 500 x 8 B = 2 MB), 50 x 50 does.
    let mut config = Config::default();
    config.limits.page_heap = 1_500_000;
    let mut b = open(&url, config);
    let doc = b.engine.doc_mut();
    let size = |doc: &mut blitz_dom::BaseDocument, id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        doc.get_node(node)
            .unwrap()
            .element_data()
            .unwrap()
            .raster_image_data()
            .map(|i| (i.width, i.height))
    };
    assert_eq!(size(doc, "big"), Some((1, 1)));
    assert_eq!(size(doc, "small"), Some((50, 50)));
}

#[test]
fn a_stylesheet_over_the_ledger_is_dropped() {
    let rules: String = (0..6000).map(|i| format!(".c{i}{{color:red}}")).collect();
    let page = b"<link rel=stylesheet href=s.css><body style='margin:0'><p>x</p>".to_vec();
    let url = site(
        "css",
        &[
            ("index.html", page),
            (
                "s.css",
                format!("body{{background:#f00}}{rules}").into_bytes(),
            ),
        ],
    );
    let mut config = Config::default();
    // The sheet's 6001 rules are charged about 4.2 MB, more than the budget has left.
    config.limits.page_heap = 3 << 20;
    let mut b = open(&url, config);
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    assert_ne!(fb[300 * W + 500], 0xf800, "sheet dropped");
}

/// Answers the first request at once and holds the others until `release`.
#[derive(Default)]
struct HoldNet {
    next: u64,
    held: Vec<(ReqId, Response)>,
    done: std::collections::VecDeque<(ReqId, Result<Response, NetError>)>,
}

impl HoldNet {
    fn release(&mut self) {
        let held = std::mem::take(&mut self.held);
        self.done
            .extend(held.into_iter().map(|(id, r)| (id, Ok(r))));
    }
}

impl Net for HoldNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        let body = format!("<!doctype html><body><p>page {}</p><input id=q>", self.next);
        let response = Response::new(request.url, 200, body.into_bytes());
        if self.next == 1 {
            self.done.push_back((id, Ok(response)));
        } else {
            self.held.push((id, response));
        }
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        self.done.pop_front()
    }
}

#[test]
fn the_old_page_is_freed_while_the_next_one_loads() {
    let mut b = Browser::new(Config::default(), HoldNet::default());
    b.load("http://t/1");
    for _ in 0..100 {
        b.tick();
    }
    let mut fb = vec![0u16; W * H];
    assert!(!b.render_raw(&mut fb, W).is_empty());
    // The old page goes when the navigation starts, not when the new document arrives:
    // kept, it overlapped the new document's bytes (docs/m1/truncate.md).
    b.load("http://t/2");
    assert!(!b.engine.has_document());
    // Meanwhile input does nothing and nothing is drawn: the panel keeps its last frame.
    let p = Point::new(10, 10);
    b.touch(TouchEvent::Down(p));
    b.touch(TouchEvent::Move(Point::new(10, 200)));
    b.touch(TouchEvent::Up(Point::new(10, 200)));
    b.scroll_by(300);
    b.text_input("x");
    b.key(Key::Enter);
    b.tick();
    b.invalidate();
    assert!(b.render_raw(&mut fb, W).is_empty());
    b.net_mut().release();
    for _ in 0..100 {
        b.tick();
    }
    assert!(b.engine.has_document());
    assert!(!b.render_raw(&mut fb, W).is_empty());
}

/// `rows` paragraphs, each one sentence that ends with "end of row N."
fn paragraphs(head: &str, hidden: usize, rows: usize) -> String {
    let mut html = format!("<!doctype html><style>.h{{display:none}}</style>{head}<body>");
    for i in 0..hidden {
        html += &format!("<div class=h><p title='hidden {i}'>h<b>x</b></p></div>");
    }
    for i in 0..rows {
        html += &format!(
            "<p>Row {i}: the quick <b>brown fox</b> jumps over the lazy dog, \
             end of row {i}.</p>"
        );
    }
    html
}

fn shown_rows(b: &mut Browser<FileNet>) -> usize {
    text(b).matches("end of row").count()
}

#[test]
fn the_cut_ends_on_a_block_boundary() {
    let url = site(
        "blocks",
        &[("index.html", paragraphs("", 0, 4000).into_bytes())],
    );
    let mut b = open(&url, small_heap());
    let text = text(&mut b);
    let rows = text.matches("end of row").count();
    assert!(rows > 50 && rows < 4000, "{rows} rows shown");
    // Every row shown is whole: the last one ends its sentence.
    assert_eq!(text.matches("Row ").count(), rows);
    assert!(text.contains(&format!("end of row {}.", rows - 1)));
    assert!(text.contains("Page cut short"));
}

#[test]
fn hidden_content_is_not_charged_as_laid_out() {
    // Visible rows after 1000 hidden ones (5000 nodes). Charged as laid out, as the ledger did
    // before it counted styles (1140 B per node, 780 per box: 7.3 MB of the 9), they would leave
    // room for about a seventh of the rows; hidden, they cost their DOM data (1.9 MB), and the
    // parse's read-ahead sets the limit.
    let plain = site(
        "plain",
        &[("index.html", paragraphs("", 0, 3000).into_bytes())],
    );
    let hidden = site(
        "hidden",
        &[("index.html", paragraphs("", 1000, 3000).into_bytes())],
    );
    let plain_rows = shown_rows(&mut open(&plain, Config::default()));
    let hidden_rows = shown_rows(&mut open(&hidden, Config::default()));
    assert!(plain_rows < 3000, "{plain_rows}");
    assert!(
        hidden_rows > plain_rows / 3 && hidden_rows < plain_rows,
        "{hidden_rows} rows after hidden content, {plain_rows} without"
    );
}

#[test]
fn content_shown_after_the_cut_is_charged() {
    let url = site(
        "reveal",
        &[("index.html", paragraphs("", 1100, 200).into_bytes())],
    );
    let mut b = open(&url, Config::default());
    assert_eq!(shown_rows(&mut b), 200);
    assert!(!text(&mut b).contains("Page cut short"));
    // Painted and scrolled first, so the cut drops nodes the strips and bounds have seen.
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    b.scroll_by(2000);
    b.tick();
    b.render_raw(&mut fb, W);
    // A style change shows the hidden rows: the next resolve cuts the page again.
    let doc = b.engine.doc_mut();
    let hidden: Vec<_> = doc
        .tree()
        .iter()
        .filter(|(_, n)| n.attr(blitz_dom::local_name!("class")) == Some("h"))
        .map(|(id, _)| id)
        .collect();
    let class = blitz_dom::QualName::new(None, blitz_dom::ns!(), blitz_dom::local_name!("class"));
    let mut m = doc.mutate();
    for id in hidden {
        m.set_attribute(id, class.clone(), "shown");
    }
    drop(m);
    b.engine.mark_dirty();
    b.tick();
    b.tick();
    let text = text(&mut b);
    assert!(text.contains("Page cut short"), "not cut again");
    let budget = b.engine.config().limits.page_heap;
    assert!(
        b.engine.ledger() <= budget,
        "{} over {budget}",
        b.engine.ledger()
    );
    // The cut page still paints and scrolls.
    assert!(!b.render_raw(&mut fb, W).is_empty());
    while b.scroll_by(5000) {
        b.tick();
        b.render_raw(&mut fb, W);
    }
    b.scroll_by(-100_000);
    b.tick();
    assert!(!b.render_raw(&mut fb, W).is_empty());
}

#[test]
fn a_budget_smaller_than_the_head_keeps_the_head() {
    let mut config = Config::default();
    config.limits.page_heap = 2 << 10;
    let url = site("tiny", &[("index.html", long_page(200).into_bytes())]);
    let mut b = open(&url, config);
    assert!(text(&mut b).contains("Page cut short"));
    assert_eq!(text(&mut b).matches("with an open element").count(), 0);
    // The head's style still applies.
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    assert_eq!(fb[2 * W + 1020], 0xf800, "red body background");
}

/// A `FileNet` whose responses for URLs ending in a listed suffix come that many ticks late
/// (a tick ends when `poll` runs dry).
#[derive(Default)]
struct SlowNet {
    late: Vec<(&'static str, u32)>,
    round: u32,
    next: u64,
    queue: Vec<(u32, ReqId, Result<Response, NetError>)>,
}

impl Net for SlowNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        self.next += 1;
        let id = ReqId(self.next);
        let delay = (self.late.iter())
            .find(|(s, _)| request.url.ends_with(s))
            .map_or(0, |&(_, d)| d);
        let result = FileNet::read(&request.url, request.max_bytes);
        self.queue
            .push((self.round.saturating_add(delay), id, result));
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        match self.queue.iter().position(|(at, _, _)| *at <= self.round) {
            Some(i) => {
                let (_, id, r) = self.queue.remove(i);
                Some((id, r))
            }
            None => {
                self.round += 1;
                None
            }
        }
    }

    fn cancel(&mut self, id: ReqId) {
        self.queue.retain(|(_, i, _)| *i != id);
    }
}

fn shown_bytes<N: Net>(b: &Browser<N>) -> Option<usize> {
    let note = b.element_by_id(CUT_SHORT_ID)?;
    b.attr(note, "data-shown")?.parse().ok()
}

fn slow(late: Vec<(&'static str, u32)>) -> Browser<SlowNet> {
    slow_with(Config::default(), late)
}

fn slow_with(config: Config, late: Vec<(&'static str, u32)>) -> Browser<SlowNet> {
    let net = SlowNet {
        late,
        ..Default::default()
    };
    let mut b = Browser::new(config, net);
    b.engine.set_clock(0.0);
    b
}

fn settle_slow(b: &mut Browser<SlowNet>) {
    settle_until(b, |b| b.net_mut().queue.is_empty());
}

/// A page cut short at the default budget, with an image and a stylesheet in its body, and
/// another stylesheet in its head if `head`.
fn late_site(name: &str, head: bool) -> String {
    let link = if head {
        "<link rel=stylesheet href=s.css>"
    } else {
        ""
    };
    let html = paragraphs(link, 0, 3000).replacen(
        "<body>",
        "<body><img src=a.png><link rel=stylesheet href=b.css>",
        1,
    );
    let css = b"p{color:#333}b{font-weight:bold}".to_vec();
    site(
        name,
        &[
            ("index.html", html.into_bytes()),
            ("s.css", css.clone()),
            ("b.css", css),
            ("a.png", grey_png(300)),
        ],
    )
}

#[test]
fn late_subresources_do_not_shrink_the_cut() {
    // Cut while they were still in flight, the page held 2.2 MB back for them: 75 KB shown
    // instead of 102.
    for head in [true, false] {
        let url = late_site(&format!("late-{head}"), head);
        let mut shown = Vec::new();
        for late in [
            vec![],
            vec![("s.css", 5)],
            vec![("b.css", 5)],
            vec![("a.png", 5)],
            vec![("s.css", 5), ("b.css", 8), ("a.png", 12)],
        ] {
            let mut b = slow(late);
            b.load(&url);
            settle_slow(&mut b);
            shown.push(shown_bytes(&b).expect("cut"));
        }
        assert!(shown.iter().all(|&s| s == shown[0]), "{head}: {shown:?}");
    }
}

#[test]
fn the_cut_waits_for_subresources_up_to_a_timeout() {
    let url = late_site("late-timeout", true);
    let mut instant = slow(vec![]);
    instant.load(&url);
    settle_slow(&mut instant);
    let all = shown_bytes(&instant).unwrap();

    let mut b = slow(vec![("a.png", u32::MAX)]);
    b.load(&url);
    let mut fb = vec![0u16; W * H];
    for _ in 0..100 {
        b.tick();
    }
    // Held: nothing laid out, cut or drawn.
    assert_eq!(shown_bytes(&b), None);
    assert!(b.render_raw(&mut fb, W).is_empty());
    b.engine.set_clock(2500.0);
    b.tick();
    let shown = shown_bytes(&b).expect("cut after the timeout");
    assert!(
        shown < all,
        "{shown} with the image in flight, {all} without"
    );
    let budget = b.engine.config().limits.page_heap;
    assert!(b.engine.ledger() <= budget);
    assert!(!b.render_raw(&mut fb, W).is_empty());

    // The wait starts once the head's stylesheet is in, not when the document arrived.
    let mut b = slow(vec![("s.css", 30), ("a.png", u32::MAX)]);
    b.load(&url);
    b.tick();
    b.engine.set_clock(5000.0);
    for _ in 0..40 {
        b.tick();
    }
    assert_eq!(shown_bytes(&b), None, "held after a slow head sheet");
    assert!(!b.is_idle());
    b.engine.set_clock(7500.0);
    b.tick();
    assert!(shown_bytes(&b).is_some());
}

/// The measured check (ADR 0030) with an image that never arrives and bytes the estimate does
/// not count held all along: the checks that wait for subresources cut nothing and log nothing;
/// the cut after the timeout takes what they cost once, and the page keeps the rest.
#[test]
fn a_reading_over_the_budget_while_the_cut_waits_cuts_once() {
    let url = late_site("late-measured", true);
    let config = crate::scenario_tests::config();
    let mut b = slow_with(config, vec![("a.png", u32::MAX)]);
    let lines = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sink = lines.clone();
    b.set_logger(move |l| sink.borrow_mut().push(l.message));
    let measured = |l: &std::rc::Rc<std::cell::RefCell<Vec<String>>>| {
        l.borrow()
            .iter()
            .filter(|m| m.contains("by measurement"))
            .count()
    };
    b.load(&url);
    crate::scenario_tests::model::set_rust(3 << 20);
    for _ in 0..100 {
        b.tick();
    }
    assert_eq!(shown_bytes(&b), None, "held for the image");
    assert_eq!(measured(&lines), 0, "{:?}", lines.borrow());
    b.engine.set_clock(2500.0);
    for _ in 0..50 {
        b.tick();
    }
    let rows = text_of(&mut b).matches("end of row").count();
    assert!(rows > 0, "the page was emptied");
    assert_eq!(measured(&lines), 1, "{:?}", lines.borrow());
}

fn text_of<N: Net>(b: &mut Browser<N>) -> String {
    b.engine
        .doc_mut()
        .tree()
        .iter()
        .filter_map(|(_, n)| n.text_data().map(|t| t.content.to_string()))
        .collect()
}

#[test]
fn later_resolves_keep_the_cut_and_its_note() {
    // At this budget the styled note passed it: every resolve cut the note, appended a new one
    // and redrew the screen.
    let url = site(
        "keep",
        &[("index.html", paragraphs("", 0, 4000).into_bytes())],
    );
    let mut b = open(&url, small_heap());
    let (rows, shown) = (shown_rows(&mut b), shown_bytes(&b));
    assert!(shown.is_some(), "cut");
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    // A relayout that shows nothing new is checked against the budget, and must not cut.
    let style = blitz_dom::QualName::new(None, blitz_dom::ns!(), blitz_dom::local_name!("style"));
    for i in 1..4 {
        let doc = b.engine.doc_mut();
        let p = doc.query_selector("p").unwrap().unwrap();
        doc.mutate()
            .set_attribute(p, style.clone(), &format!("padding-left:{i}px"));
        b.engine.mark_dirty();
        b.tick();
        let area = b.render_raw(&mut fb, W).area();
        assert!(area > 0 && area < (W * H / 2) as u32, "redrew {area} px");
    }
    assert_eq!(text(&mut b).matches("Page cut short").count(), 1);
    assert_eq!(shown_rows(&mut b), rows);
    assert_eq!(shown_bytes(&b), shown);
    let budget = b.engine.config().limits.page_heap;
    assert!(b.engine.ledger() <= budget);
}

#[test]
fn a_comment_after_the_body_does_not_empty_it() {
    // Over by the comment after `</body>` alone, the cut emptied the body.
    let html = "<!doctype html><body><p>one</p><p>two</p></body><!-- trailer --></html>";
    let url = site("trailer", &[("index.html", html.into())]);
    let mut b = open(&url, Config::default());
    let doc = b.engine.doc_mut();
    let budget = crate::cost::layout_cost(doc) - 1;
    let cut = crate::cost::find_cut(doc, budget, 0).expect("over");
    let node = doc.get_node(cut.node).unwrap();
    assert!(
        matches!(node.data, blitz_dom::node::NodeData::Comment { .. }),
        "cut at {node:?}"
    );
}

#[test]
fn a_long_text_with_an_early_line_break_is_cut_at_a_word() {
    // The line break is in the first half, so it is no place to cut; the word breaks after it
    // were not tried, and the text was cut mid-word.
    let html = format!(
        "<!doctype html><body><pre>a\n{}</pre>",
        "word ".repeat(2000)
    );
    let url = site("early-break", &[("index.html", html.into_bytes())]);
    let mut b = open(&url, Config::default());
    let doc = b.engine.doc_mut();
    let budget = crate::cost::layout_cost(doc) * 3 / 4;
    let cut = crate::cost::find_cut(doc, budget, 0).expect("over");
    let text = &doc.get_node(cut.node).unwrap().text_data().unwrap().content;
    let keep = cut.keep_text.expect("cut in the text");
    assert!(
        keep > 0 && text[..keep].ends_with(' '),
        "kept {:?}",
        &text[keep.saturating_sub(8)..keep]
    );
}

#[test]
fn the_reserves_scale_down_with_the_page_heap() {
    // The S3 board's `page_heap` is 2 MB: the 1.25 MB stylesheet and 1 MB image reserves of the
    // P4 held the whole budget back while a request was in flight, and the page was cut to
    // almost nothing once the wait timed out.
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let url = late_site("late-s3", false);
    let mut idle = slow_with(config.clone(), vec![]);
    idle.load(&url);
    settle_slow(&mut idle);
    let all = shown_bytes(&idle).expect("cut");
    let mut b = slow_with(config, vec![("a.png", u32::MAX), ("b.css", u32::MAX)]);
    b.load(&url);
    for _ in 0..100 {
        b.tick();
    }
    b.engine.set_clock(2500.0);
    b.tick();
    let shown = shown_bytes(&b).expect("cut after the timeout");
    println!("S3-sized heap: {shown} bytes shown with both in flight, {all} idle");
    assert!(shown * 2 >= all, "{shown} with both in flight, {all} idle");
}

/// A page whose host elements (`<div id=...>`, in the body) get shadow trees made of the given
/// markup. Hosts are filled in order, so a later one may sit inside an earlier tree.
#[cfg(feature = "shadow-dom")]
struct ShadowPage {
    b: Browser<FileNet>,
}

#[cfg(feature = "shadow-dom")]
impl ShadowPage {
    fn new(name: &str, body: &str, trees: &[(&str, String)]) -> Self {
        use blitz_dom::shadow::ShadowRootMode;
        let html = format!("<!doctype html><body>{body}");
        let url = site(name, &[("index.html", html.into_bytes())]);
        let mut b = open(&url, Config::default());
        let doc = b.engine.doc_mut();
        for (host, inner) in trees {
            let host = Self::find(doc, host);
            let mut m = doc.mutate();
            let root = m.attach_shadow(host, ShadowRootMode::Open).unwrap();
            blitz_html::DocumentHtmlParser::parse_inner_html_into_mutator(&mut m, root, inner);
        }
        doc.resolve_stylist(0.0);
        Self { b }
    }

    fn find(doc: &blitz_dom::BaseDocument, id: &str) -> blitz_dom::NodeId {
        let want = Some(id);
        let attr = blitz_dom::local_name!("id");
        let found = doc
            .tree()
            .iter()
            .find(|(_, n)| n.attr(attr.clone()) == want);
        found.unwrap_or_else(|| panic!("no #{id}")).0
    }

    fn doc(&mut self) -> &mut blitz_dom::BaseDocument {
        self.b.engine.doc_mut()
    }

    /// Text nodes (of the whole slab, shadow trees included) that start with `prefix`.
    fn count(&mut self, prefix: &str) -> usize {
        let doc = self.doc();
        let texts = doc.tree().iter().filter_map(|(_, n)| n.text_data());
        texts.filter(|t| t.content.starts_with(prefix)).count()
    }

    /// The budget at `part` of `of` between the page's slots (which a cut charges as emptied,
    /// so no budget below them keeps anything) and its whole cost.
    fn budget(&mut self, part: usize, of: usize) -> usize {
        let doc = self.doc();
        let low = doc.tree().len() * crate::cost::SLOT;
        let total = crate::cost::layout_cost(doc);
        low + total.saturating_sub(low) * part / of
    }

    /// Cut at `budget` and trim; returns the node the cut landed on and the shadow root it was
    /// in (both read before the trim, which drops the node).
    fn trim_at(&mut self, budget: usize) -> Option<(blitz_dom::NodeId, Option<blitz_dom::NodeId>)> {
        let doc = self.doc();
        let slots = doc.tree().len();
        let cut = crate::cost::find_cut(doc, budget, slots)?;
        assert!(!doc.is_shadow_root(cut.node), "budget {budget}: a root");
        let root = doc.containing_shadow_root(cut.node);
        crate::cost::trim(doc, &cut);
        doc.resolve_stylist(0.0);
        Some((cut.node, root))
    }
}

#[cfg(feature = "shadow-dom")]
fn rows(prefix: &str, n: usize) -> String {
    (0..n).map(|i| format!("<p>{prefix}{i}</p>")).collect()
}

/// One host holding the whole app (a web-component page): a cut that ends inside its tree
/// keeps the host and the head of the tree and drops the tail, not the host whole.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_cut_trims_the_tail_of_the_only_host() {
    let trees = [("app", format!("<h1>title</h1>{}", rows("row", 300)))];
    let page = || ShadowPage::new("shadow-app-cut", "<div id=app></div>", &trees);
    let mut p = page();
    let mut last = 0;
    // The budgets from the top of the tree to the whole page: the host stays, the rows kept
    // never shrink with the budget, and the last row goes unless the page fits.
    for step in 1..20 {
        let budget = p.budget(step, 20);
        let mut p = page();
        let app = ShadowPage::find(p.doc(), "app");
        let cut = p.trim_at(budget);
        assert!(
            p.doc().get_node(app).is_some(),
            "budget {budget}: host gone"
        );
        let kept = p.count("row");
        assert!(kept >= last, "budget {budget}: {kept} rows after {last}");
        last = kept;
        // From step 3: at step 2 the renderer's glyph base (`cost::RASTER`, `cost::GLYPH`)
        // takes what the head leaves, so the tail keeps no row yet.
        if cut.is_some() && step >= 3 {
            assert!(kept > 0, "budget {budget}: tail kept nothing");
            assert_eq!(p.count("title"), 1, "budget {budget}: the head");
            assert!(kept < 300 && p.count("row299") == 0);
        }
    }
    assert!(last > 100, "{last} rows kept at the largest budget");
}

/// Hosts in hosts: the cut trims inside the deepest tree it ends in, and whatever follows it
/// in the ledger's order (the rest of the outer tree) goes.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_cut_descends_into_nested_shadow_trees() {
    let outer = format!(
        "<h1>outer title</h1><div id=inner></div>{}",
        rows("outer-tail", 100)
    );
    let trees = [
        ("outer", outer),
        (
            "inner",
            format!("<h2>inner title</h2>{}", rows("inner", 200)),
        ),
    ];
    let page = || ShadowPage::new("shadow-nested-cut", "<div id=outer></div>", &trees);
    let mut p = page();
    let (outer, inner) = (
        ShadowPage::find(p.doc(), "outer"),
        ShadowPage::find(p.doc(), "inner"),
    );
    let mut inside_inner = 0;
    for step in 1..40 {
        let budget = p.budget(step, 40);
        let mut p = page();
        let landed = p.trim_at(budget);
        let inner_root = p.doc().shadow_root_of(inner);
        let doc = p.doc();
        let Some((_, in_root)) = landed else { continue };
        // A budget below the head of the page drops the body's content, hosts included.
        if in_root.is_none() {
            continue;
        }
        assert!(doc.get_node(outer).is_some(), "budget {budget}: outer gone");
        let in_inner = in_root == inner_root;
        if in_inner && doc.get_node(inner).is_some() {
            inside_inner += 1;
            // The cut ended inside the inner tree: nothing of the outer tail is left.
            assert_eq!(p.count("outer-tail"), 0, "budget {budget}");
            if p.count("inner") > 0 {
                assert!(p.count("inner199") == 0);
            }
        }
    }
    assert!(
        inside_inner > 5,
        "{inside_inner} budgets ended in the inner tree"
    );
    // Half the page: the inner host is kept with a head of its rows.
    let mut p = page();
    let budget = p.budget(1, 2);
    p.trim_at(budget);
    assert!(p.doc().get_node(inner).is_some());
    assert!(p.count("inner") > 10 && p.count("inner199") == 0);
}

/// A host's light children are slotted into its tree but come after the whole tree in the
/// ledger's order: a cut in the tree drops them; a cut among them keeps the tree.
#[cfg(feature = "shadow-dom")]
#[test]
fn a_cut_among_slotted_children_keeps_the_tree() {
    let body = format!("<div id=app>{}</div>", rows("light", 200));
    let trees = [(
        "app",
        format!("<h1>head</h1><slot></slot>{}", rows("tree", 40)),
    )];
    let page = || ShadowPage::new("shadow-slotted-cut", &body, &trees);
    let mut p = page();
    let app = ShadowPage::find(p.doc(), "app");
    // Late in the page: the tree is whole, the light children lose their tail.
    let mut p = page();
    let budget = p.budget(3, 4);
    p.trim_at(budget).expect("a cut");
    assert!(p.doc().get_node(app).is_some());
    assert_eq!(p.count("tree"), 40);
    let light = p.count("light");
    assert!(light > 0 && light < 200, "{light} light children");
    // Early in the page: inside the tree, and no light child follows it.
    let mut p = page();
    let budget = p.budget(1, 10);
    p.trim_at(budget).expect("a cut");
    assert!(p.doc().get_node(app).is_some());
    assert!(p.count("tree") < 40);
    assert_eq!(p.count("light"), 0);
}

/// A root with nothing in it stands for the host's first light child (or the host).
#[cfg(feature = "shadow-dom")]
#[test]
fn a_cut_never_lands_on_a_shadow_root() {
    let body = format!("<div id=app>{}</div><div id=bare></div>", rows("light", 50));
    let trees = [("app", String::new()), ("bare", String::new())];
    let mut p = ShadowPage::new("shadow-empty-root", &body, &trees);
    let total = crate::cost::layout_cost(p.doc());
    for budget in (50..total).step_by(40) {
        let doc = p.doc();
        let slots = doc.tree().len();
        if let Some(cut) = crate::cost::find_cut(doc, budget, slots) {
            assert!(!doc.is_shadow_root(cut.node), "budget {budget}");
        }
    }
}

/// Through the engine: a page that goes over its budget in a shadow tree is cut there, and
/// the log says so (it was silent, with the host dropped whole).
#[cfg(feature = "shadow-dom")]
#[test]
fn a_cut_in_a_shadow_tree_is_logged_and_keeps_the_host() {
    use blitz_dom::shadow::ShadowRootMode;
    use std::{cell::RefCell, rc::Rc};
    let url = site(
        "shadow-log",
        &[(
            "index.html",
            b"<!doctype html><body><div id=app></div>".to_vec(),
        )],
    );
    let mut config = Config::default();
    config.limits.page_heap = 2 << 20;
    let mut b = open(&url, config);
    let lines = Rc::new(RefCell::new(Vec::new()));
    let sink = lines.clone();
    b.set_logger(move |l| sink.borrow_mut().push(l));
    let doc = b.engine.doc_mut();
    let app = ShadowPage::find(doc, "app");
    {
        let mut m = doc.mutate();
        let root = m.attach_shadow(app, ShadowRootMode::Open).unwrap();
        let inner = format!("<h1>title</h1>{}", rows("row", 20_000));
        blitz_html::DocumentHtmlParser::parse_inner_html_into_mutator(&mut m, root, &inner);
    }
    b.engine.mark_dirty();
    for _ in 0..5 {
        b.tick();
    }
    let doc = b.engine.doc_mut();
    assert!(doc.get_node(app).is_some(), "the host went whole");
    let kept = doc.tree().len();
    assert!(kept > 500 && kept < 40_000, "{kept} nodes kept");
    let lines = lines.borrow();
    let cut: Vec<_> = lines
        .iter()
        .filter(|l| l.message.contains("page cut"))
        .collect();
    assert!(!cut.is_empty(), "no log line: {lines:?}");
    assert!(cut[0].message.contains("nodes kept"), "{}", cut[0].message);
}

/// `<body>` as a host: a budget that runs out in its shadow tree cuts inside it (the body
/// cannot go), and everything after the cut in the ledger's order goes, the body's light
/// children included. The cut is never the root itself (it goes only with its host).
#[cfg(feature = "shadow-dom")]
#[test]
fn a_cut_trims_inside_the_shadow_tree_of_the_body() {
    use blitz_dom::shadow::ShadowRootMode;
    let mut html = String::from("<!doctype html><body>");
    for i in 0..20 {
        html += &format!("<p>light {i}</p>");
    }
    let url = site("shadow-body-cut", &[("index.html", html.into_bytes())]);
    let page = || {
        let mut b = open(&url, Config::default());
        let doc = b.engine.doc_mut();
        let body = doc.query_selector("body").unwrap().unwrap();
        let root = {
            let mut m = doc.mutate();
            let root = m.attach_shadow(body, ShadowRootMode::Open).unwrap();
            let inner = format!(
                "<slot></slot>{}",
                "<section><p>inside</p><p>a <b>bold</b> one</p></section>".repeat(40)
            );
            blitz_html::DocumentHtmlParser::parse_inner_html_into_mutator(&mut m, root, &inner);
            root
        };
        doc.resolve_stylist(0.0);
        (b, body, root)
    };
    let (mut b, body, root) = page();
    let doc = b.engine.doc_mut();
    let total = crate::cost::layout_cost(doc);
    let slots = doc.tree().len();
    // Every budget: never the root, and inside its tree once the budget ends there.
    let mut first_inside = None;
    for budget in (100..total).step_by(97) {
        let Some(cut) = crate::cost::find_cut(doc, budget, slots) else {
            continue;
        };
        assert!(!doc.is_shadow_root(cut.node), "budget {budget}");
        if first_inside.is_none() && doc.containing_shadow_root(cut.node) == Some(root) {
            first_inside = Some(budget);
        }
    }
    let budget = total / 2;
    let cut = crate::cost::find_cut(doc, budget, slots).expect("a cut");
    assert_eq!(doc.containing_shadow_root(cut.node), Some(root));
    let sections = doc.get_node(root).unwrap().children.len();
    crate::cost::trim(doc, &cut);
    doc.resolve_stylist(0.0);
    assert!(doc.get_node(body).is_some());
    assert!(doc.get_node(root).is_some());
    let kept = doc.get_node(root).unwrap().children.len();
    assert!(kept > 1 && kept < sections, "{kept} of {sections} kept");
    let after = crate::cost::layout_cost(doc);
    assert!(
        after <= budget,
        "{after} over the budget {budget} (was {total})"
    );
    // The smallest budgets that end in the root's tree trim and restyle too.
    let first = first_inside.expect("a budget ending in the root's tree");
    for budget in [100, first] {
        let (mut b, body, root) = page();
        let doc = b.engine.doc_mut();
        if let Some(cut) = crate::cost::find_cut(doc, budget, slots) {
            crate::cost::trim(doc, &cut);
        }
        doc.resolve_stylist(0.0);
        assert!(doc.get_node(body).is_some() && doc.get_node(root).is_some());
        assert_eq!(doc.shadow_root_of(body), Some(root));
    }
}

/// Constructed sheets are charged per comma-separated selector, not per rule.
#[cfg(feature = "shadow-dom")]
#[test]
fn selectors_are_counted_per_comma_separated_selector() {
    use crate::cost::count_selectors;
    let css = "a, b > c, d { x: rgb(1, 2, 3) } @media all { e:is(f, g) { y: z } } \
               /* h, i { } */ j[k=','] { content: 'a, {' }";
    assert_eq!(count_selectors(css.as_bytes()), 6);
    let long = format!("{} {{ color: red }}", vec!["p"; 500].join(","));
    assert_eq!(count_selectors(long.as_bytes()), 500);
    assert_eq!(crate::cost::count_rules(long.as_bytes()), 1);
    let c = crate::cost::css_counts(
        b"a:hover, b { c: url(d:e); f: g } /* h: i */ @media (j: k) { l { m: 'n: o' } }",
    );
    assert_eq!((c.rules, c.selectors, c.decls, c.attrs), (3, 4, 3, 0));
    let c = crate::cost::css_counts(
        b"a[x], b, c:is([y]) { d: e } f { grid-template-columns: [g] 1fr }",
    );
    assert_eq!((c.selectors, c.attrs), (4, 2));
    let c = crate::cost::css_counts(b":root { --a: 1px; color: var(--a); --b-c:x } p { --d: e }");
    assert_eq!((c.decls, c.customs), (4, 3));
}

/// An inline sheet is charged per selector and declaration once its text is in, not per `{`:
/// a rule of 500 selectors costs cascade data for each, and a rule's declarations each hold
/// their longhands (main charged either as one rule).
#[test]
fn inline_sheets_are_charged_per_selector_and_var() {
    let charge = |css: &str| {
        let html = format!("<!doctype html><style>{css}</style><p>x</p>");
        let url = site(
            &format!("sheet-{}", css.len()),
            &[("p.html", html.into_bytes())],
        );
        open(&url, Config::default()).engine.ledger()
    };
    let one = charge("p { color: red }");
    let list = format!("{} {{ color: red }}", vec!["p.a"; 500].join(","));
    assert!(charge(&list) >= one + 499 * 180, "{} {one}", charge(&list));
    let decls = format!("p {{ {} }}", vec!["border: 0"; 100].join("; "));
    let one = format!("p {{ border: {} }}", vec!["0"; 100].join("        "));
    assert!(charge(&decls) >= charge(&one) + 99 * 150);
}

/// Shadow state without any root (a custom state from `ElementInternals`) is still charged:
/// the ledger walks skip the per-node shadow checks only while no node ever had such state.
#[cfg(feature = "shadow-dom")]
#[test]
fn custom_states_without_a_root_are_charged() {
    let html = "<!doctype html><body><p id=a>one</p><p>two</p>";
    let url = site(
        "shadow-state-charge",
        &[("index.html", html.as_bytes().to_vec())],
    );
    let mut b = open(&url, Config::default());
    let doc = b.engine.doc_mut();
    assert!(!doc.has_shadow_state());
    let before = crate::cost::layout_cost(doc);
    let a = doc.get_element_by_id("a").unwrap();
    doc.mutate().set_custom_state(a, "on", true);
    assert!(doc.has_shadow_state() && !doc.has_shadow_roots());
    let after = crate::cost::layout_cost(doc);
    assert_eq!(
        after - before,
        crate::cost::BOX_WEIGHT,
        "the state's box is charged"
    );
}

/// A page that animates for good (as a spinner left on a page cut short does) is restyled and
/// laid out once per frame (16 ms of clock), not at every tick: Home Assistant's yardstick,
/// starved, resolved and walked the tree 16 times per 16 ms frame and ran 7 to 30 minutes
/// instead of seconds (docs/js/budget-gap.md). A clock that goes back starts a new frame.
#[test]
fn an_animating_page_is_resolved_once_per_frame() {
    let html = "<!doctype html><style>@keyframes spin{to{transform:rotate(360deg)}}                div{width:20px;height:20px;background:red;animation:spin 1s linear infinite}                </style><body><div></div><p>text</p>";
    let url = site("animating", &[("index.html", html.as_bytes().to_vec())]);
    let mut b = Browser::new(Config::default(), FileNet::default());
    b.engine.set_clock(0.0);
    b.load(&url);
    for _ in 0..50 {
        b.tick();
    }
    assert!(!b.is_idle(), "the page animates");
    let resolves = |b: &Browser<FileNet>| b.engine.resolves();
    let start = resolves(&b);
    for _ in 0..8 {
        b.tick();
    }
    assert_eq!(resolves(&b), start, "ticks at one time");
    // A device's clock moves at every tick: a frame every 16 ms of it.
    for ms in 1..=64 {
        b.engine.set_clock(f64::from(ms));
        b.tick();
    }
    assert_eq!(resolves(&b) - start, 4, "one per frame");
    b.engine.set_clock(10.0);
    b.tick();
    assert_eq!(resolves(&b) - start, 5, "a clock that went back");
    assert!(!b.is_idle(), "still animating");
}

/// A page of two images (the same grey noise under two names) held until a late stylesheet
/// lets the first cut deliver them: its `ledger` less its images, and the picture sizes.
fn held_pair(heap: usize) -> (usize, Vec<(u32, u32)>) {
    let png = crate::image_tests::grey_noise_png(800, 600);
    let url = site(
        &format!("held-pair-{heap}"),
        &[
            (
                "index.html",
                b"<body style='margin:0'><img style='display:block' src=a.png>\
                  <img style='display:block' src=b.png><link rel=stylesheet href=b.css>"
                    .iter()
                    .copied()
                    .chain("<p>x</p>".repeat(200).bytes())
                    .collect(),
            ),
            ("b.css", b"p{color:#333}".to_vec()),
            ("a.png", png.clone()),
            ("b.png", png),
        ],
    );
    let mut config = Config::default();
    config.limits.page_heap = heap;
    // A parse that stops early (past the nodes) waits for its subresources before the cut.
    config.limits.dom_nodes = 30;
    let mut b = slow_with(config, vec![("a.png", 2), ("b.png", 2), ("b.css", 5)]);
    b.load(&url);
    settle_slow(&mut b);
    let doc = b.engine.doc_mut();
    let sizes = (doc.tree().iter())
        .filter(|(_, n)| {
            n.data
                .is_element_with_tag_name(&blitz_dom::LocalName::from("img"))
        })
        .map(|(_, n)| {
            let image = n.element_data().unwrap().raster_image_data().unwrap();
            (image.width, image.height)
        })
        .collect();
    (b.engine.ledger() - b.engine.image_bytes(), sizes)
}

#[test]
fn held_images_still_to_decode_are_alive_while_one_decodes() {
    use crate::engine::images::image_figures;
    let png = crate::image_tests::grey_noise_png(800, 600);
    let (peak, _) = image_figures(&png, &Limits::default(), 2).unwrap();
    let (base, sizes) = held_pair(64 << 20);
    assert_eq!(sizes, [(800, 600), (800, 600)]);
    // Room for A's peak at 1/2, but only half of B's encoded bytes beside it (alive until B is
    // delivered): A shrinks to 1/4. (The base is not exact: margins, not figures.)
    let (_, sizes) = held_pair(base + peak + png.len() / 2);
    assert_eq!(sizes[0], (200, 150));
    // With room for A's peak beside B's bytes, and for B's peak beside A's raster, both are
    // shown at 1/2 (the batch plans them together, `plan_batch`).
    let (_, held) = image_figures(&png, &Limits::default(), 2).unwrap();
    let (_, sizes) = held_pair(base + (peak + png.len()).max(held + peak) + 100_000);
    assert_eq!(sizes, [(400, 300), (400, 300)]);
}

/// A page that fits, with text and (if `images`) two images whose answers come after
/// `late` polls of the net, on a clock that stands at 0 (the batch's wait does not run out).
fn slow_page(name: &str, images: bool, late: Vec<(&'static str, u32)>) -> Browser<SlowNet> {
    let png = crate::image_tests::grey_noise_png(64, 48);
    let html: &[u8] = if images {
        b"<body><p>Some text</p><img src=a.png><img src=b.png>"
    } else {
        b"<body><p>Some text</p>"
    };
    let url = site(
        name,
        &[
            ("index.html", html.to_vec()),
            ("a.png", png.clone()),
            ("b.png", png),
        ],
    );
    let mut b = slow_with(Config::default(), late);
    b.load(&url);
    b
}

fn slow_images(name: &str, late: Vec<(&'static str, u32)>) -> Browser<SlowNet> {
    slow_page(name, true, late)
}

/// Ticks until the first frame is drawn.
fn ticks_to_first_paint(b: &mut Browser<SlowNet>) -> usize {
    let mut fb = vec![0u16; W * H];
    for t in 0..100 {
        b.tick();
        if !b.render_raw(&mut fb, W).is_empty() {
            return t;
        }
    }
    panic!("nothing was drawn");
}

#[test]
fn images_held_for_their_batch_do_not_hold_the_first_paint() {
    // a.png answers at once and is held while b.png is out; the text paints meanwhile, on the
    // same tick as on the page without images.
    let mut b = slow_images("batch-paint", vec![("b.png", 40)]);
    let with = ticks_to_first_paint(&mut b);
    let without = ticks_to_first_paint(&mut slow_page("batch-paint-text", false, vec![]));
    assert_eq!(with, without);
    for _ in 0..5 {
        b.tick();
    }
    assert!(b.engine.held_by_the_engine() > 0, "a.png is in and held");
    assert_eq!(b.engine.image_counts(), (0, 0));
    // Painting goes on while it is held.
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    assert!(!b.render_raw(&mut fb, W).is_empty());
    settle_slow(&mut b);
    assert_eq!(b.engine.image_counts(), (2, 0));
    assert_eq!(b.engine.held_by_the_engine(), 0);
}

#[test]
fn a_hung_image_closes_the_batch_after_the_wait() {
    let mut b = slow_images("batch-hung", vec![("b.png", u32::MAX)]);
    for _ in 0..20 {
        b.tick();
    }
    // a.png is in and held: the batch waits for b.png.
    assert_eq!(b.engine.image_counts(), (0, 0));
    assert!(b.engine.held_by_the_engine() > 0);
    b.engine.set_clock(2_000.0);
    b.tick();
    assert_eq!(b.engine.image_counts(), (1, 0));
    assert_eq!(b.engine.held_by_the_engine(), 0);
}

#[test]
fn an_image_after_the_batch_closed_is_delivered_at_once() {
    let mut b = slow_images("batch-late", vec![("b.png", 200)]);
    for _ in 0..20 {
        b.tick();
    }
    b.engine.set_clock(2_000.0);
    b.tick();
    assert_eq!(b.engine.image_counts(), (1, 0));
    // b.png comes later: not held (nothing waits for it), shown when it arrives.
    settle_slow(&mut b);
    assert_eq!(b.engine.image_counts(), (2, 0));
    assert_eq!(b.engine.held_by_the_engine(), 0);
}

#[test]
fn navigating_away_drops_the_held_images() {
    let mut b = slow_images("batch-nav", vec![("b.png", u32::MAX)]);
    for _ in 0..20 {
        b.tick();
    }
    assert!(b.engine.held_by_the_engine() > 0);
    let next = site(
        "batch-nav-next",
        &[
            ("index.html", b"<body><p>Next</p><img src=c.png>".to_vec()),
            ("c.png", crate::image_tests::grey_noise_png(32, 32)),
        ],
    );
    b.load(&next);
    assert_eq!(b.engine.held_by_the_engine(), 0);
    settle_slow(&mut b);
    assert_eq!(b.engine.image_counts(), (1, 0));
    assert_eq!(b.engine.held_by_the_engine(), 0);
}

#[test]
fn a_cut_while_images_are_held_keeps_them_held_and_then_shows_them() {
    // The page fits until a late stylesheet shows its hidden part: the cut comes while a.png is
    // held for the batch (b.png is out).
    let mut html = String::from(
        "<!doctype html><style>.h{display:none}</style><body><p>Top</p>\
         <img src=a.png><img src=b.png><link rel=stylesheet href=s.css><div class=h>",
    );
    for i in 0..2000 {
        html += &format!("<p>Row {i}: some words to lay out, enough of them to cut.</p>");
    }
    html += "</div>";
    let png = crate::image_tests::grey_noise_png(64, 48);
    let url = site(
        "batch-cut",
        &[
            ("index.html", html.into_bytes()),
            ("s.css", b".h{display:block}".to_vec()),
            ("a.png", png.clone()),
            ("b.png", png),
        ],
    );
    // Hidden, the rows fit the parse and the first cut at once; shown, they do not.
    let mut b = slow_with(Config::default(), vec![("s.css", 10), ("b.png", 60)]);
    b.load(&url);
    for _ in 0..40 {
        b.tick();
    }
    assert!(shown_bytes(&b).is_some(), "cut short");
    assert!(
        b.engine.held_by_the_engine() > 0,
        "a.png held through the cut"
    );
    settle_slow(&mut b);
    assert_eq!(b.engine.image_counts().0 + b.engine.image_counts().1, 2);
    assert_eq!(b.engine.held_by_the_engine(), 0);
}

#[test]
fn data_images_join_the_batch() {
    let png = crate::image_tests::grey_noise_png(40, 30);
    let escaped: String = png.iter().map(|b| format!("%{b:02X}")).collect();
    let data = format!("data:image/png,{escaped}");
    let html = format!("<body><p>Data</p><img src='{data}'><img src='{data}#2'><img src=a.png>");
    let url = site(
        "batch-data",
        &[("index.html", html.into_bytes()), ("a.png", png.clone())],
    );
    let mut b = slow_with(Config::default(), vec![("a.png", 5)]);
    b.load(&url);
    for _ in 0..3 {
        b.tick();
    }
    // The data: images are in at once, and held until a.png answers.
    assert_eq!(b.engine.image_counts(), (0, 0));
    assert!(b.engine.held_by_the_engine() > 0);
    settle_slow(&mut b);
    assert_eq!(b.engine.image_counts(), (3, 0));
}

#[test]
fn ten_thousand_data_images_plan_with_bounded_work() {
    // A 1 x 1 GIF, each with its own fragment so that none is shared.
    let gif = "data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACwAAAAAAQABAAACAkQBADs=";
    let mut html = String::from("<body>");
    for i in 0..10_000 {
        html += &format!("<img src='{gif}#{i}'>");
    }
    let url = site("batch-10k", &[("index.html", html.into_bytes())]);
    use crate::engine::images::{FITS, PLANNED};
    PLANNED.with(|p| p.set(0));
    FITS.with(|f| f.set(0));
    let mut b = slow_with(Config::default(), vec![]);
    b.load(&url);
    settle_slow(&mut b);
    // As many as the parse kept (it stops at the budget), each shown or grey.
    let doc = b.engine.doc_mut();
    let imgs = (doc.tree().iter())
        .filter(|(_, n)| {
            n.data
                .is_element_with_tag_name(&blitz_dom::LocalName::from("img"))
        })
        .count();
    let (shown, grey) = b.engine.image_counts();
    // Every image requested is answered: shown or grey (some were requested before the cut
    // dropped their nodes).
    assert!(imgs > 1000, "{imgs}");
    assert!(shown + grey >= imgs, "{shown} + {grey} of {imgs}");
    // The first 64 are planned together, the rest greedily: the plan's work is bounded by the
    // batch, not by the page (`plan_batch`: at most 4n(3n + 2) fit checks).
    let (planned, fits) = (PLANNED.with(|p| p.get()), FITS.with(|f| f.get()));
    assert!(planned <= 64, "{planned} planned together");
    assert!(fits <= 4 * 64 * (3 * 64 + 2), "{fits} fit checks");
}

#[test]
fn held_bodies_count_in_the_cut_within_the_image_reserve() {
    // The same page cut short, its three held pictures of the same size with large (noise) or
    // small (flat) bodies: the bodies wait beside the layout until the batch closes, so the
    // large ones leave less for text; within the image reserve, never more than it.
    let page = |name: &str, png: Vec<u8>| {
        let html = paragraphs("", 0, 4000).replacen(
            "<body>",
            "<body><img src=a.png><img src=b.png><img src=c.png>",
            1,
        );
        let url = site(
            name,
            &[
                ("index.html", html.into_bytes()),
                ("a.png", png.clone()),
                ("b.png", png.clone()),
                ("c.png", png),
            ],
        );
        let b = open(&url, Config::default());
        shown_bytes(&b).expect("cut short")
    };
    let noise = crate::image_tests::grey_noise_png(200, 150);
    let flat = {
        use image::ImageEncoder;
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&[0x80; 200 * 150], 200, 150, image::ExtendedColorType::L8)
            .unwrap();
        out
    };
    assert!(
        noise.len() > 20 * flat.len(),
        "{} {}",
        noise.len(),
        flat.len()
    );
    let (large, small) = (page("bodies-large", noise), page("bodies-small", flat));
    assert!(large < small, "{large} vs {small}");
    // Not more than the image reserve's worth of text.
    assert!(small - large < (1 << 20) / 41, "{large} vs {small}");
}

#[test]
fn held_images_over_the_room_the_first_cut_left_are_dropped_at_once() {
    // A page that fits, with little room left beside its text, and four pictures whose bodies
    // (about 0.5 MB each) do not all fit it, held before the first cut (it waits for the head's
    // stylesheet); the fifth is out, so the batch stays open after the cut.
    let png = crate::image_tests::grey_noise_png(800, 600);
    let text = paragraphs("<link rel=stylesheet href=h.css>", 0, 1500).replacen(
        "<body>",
        "<body><img src=a.png><img src=b.png><img src=c.png><img src=d.png><img src=e.png>",
        1,
    );
    let files = |name: &str| {
        site(
            name,
            &[
                ("index.html", text.clone().into_bytes()),
                ("h.css", b"p{color:#333}".to_vec()),
                ("a.png", png.clone()),
                ("b.png", png.clone()),
                ("c.png", png.clone()),
                ("d.png", png.clone()),
                ("e.png", png.clone()),
            ],
        )
    };
    // The ledger after the first cut, measured on the same page under a large budget.
    let run = |name: &str, heap: usize| {
        let mut config = Config::default();
        config.limits.page_heap = heap;
        let mut b = slow_with(config, vec![("e.png", u32::MAX), ("h.css", 5)]);
        b.load(&files(name));
        for _ in 0..20 {
            b.tick();
        }
        b
    };
    let probe = run("held-drop-probe", 64 << 20);
    assert_eq!(probe.engine.held_by_the_engine(), 4 * png.len());
    let ledger = probe.engine.ledger();
    // The first cut keeps the image reserve (1 MB) back while a picture is out, so the page
    // still fits at once beside the stylesheet reserve (2 MB); the room left for pictures is
    // then about 2.5 MB.
    let mut b = run("held-drop", ledger + (13 << 20) / 4);
    // Some went grey at the cut, their bodies freed; the rest wait for the batch.
    let (shown, grey) = b.engine.image_counts();
    assert_eq!(shown, 0);
    assert!(grey >= 1, "none dropped");
    assert!(grey < 4, "all dropped");
    assert_eq!(b.engine.held_by_the_engine(), (4 - grey) * png.len());
    b.engine.set_clock(2_000.0);
    b.tick();
    let (shown, grey2) = b.engine.image_counts();
    assert_eq!(shown + grey2, 4);
    assert_eq!(b.engine.held_by_the_engine(), 0);
}
