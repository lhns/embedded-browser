//! Pages too big for the heap are cut short, not rejected (docs/m1/truncate.md).

use std::path::PathBuf;

use crate::*;

const W: usize = 1024;
const H: usize = 600;

/// Write `files` into a directory of its own and return the URL of the first.
fn site(name: &str, files: &[(&str, Vec<u8>)]) -> String {
    let dir: PathBuf = std::env::temp_dir().join(format!("eb-truncate-{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, bytes) in files {
        std::fs::write(dir.join(file), bytes).unwrap();
    }
    url::Url::from_file_path(dir.join(files[0].0))
        .unwrap()
        .to_string()
}

fn open(url: &str, config: Config) -> Browser<FileNet> {
    let mut b = Browser::new(config, FileNet::default());
    b.load(url);
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return b;
        }
    }
    panic!("page did not settle");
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
            ("big.png", grey_png(700)),
            ("small.png", grey_png(50)),
        ],
    );
    // The parse leaves 1 MB (its reserve for images) and a bit: 700 x 700 x 4 B = 1.9 MB
    // does not fit, 50 x 50 does.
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
    let rules: String = (0..4000).map(|i| format!(".c{i}{{color:red}}")).collect();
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
    // The sheet's 4001 rules cost 5.2 MB, more than the budget has left.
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

fn settle(b: &mut Browser<SlowNet>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() && b.net_mut().queue.is_empty() {
            return;
        }
    }
    panic!("page did not settle");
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
            settle(&mut b);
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
    settle(&mut instant);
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
    settle(&mut idle);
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

#[cfg(feature = "shadow-dom")]
#[test]
fn a_cut_never_falls_inside_a_shadow_tree() {
    use blitz_dom::NodeId;
    use blitz_dom::shadow::ShadowRootMode;
    let mut html = String::from("<!doctype html><body>");
    for i in 0..40 {
        html += &format!("<p>before {i}</p>");
    }
    html += "<div id=h></div>";
    for i in 0..40 {
        html += &format!("<p>after {i}</p>");
    }
    let url = site("shadow-cut", &[("index.html", html.into_bytes())]);
    let mut b = open(&url, Config::default());
    let doc = b.engine.doc_mut();
    let host = doc.get_element_by_id("h").unwrap();
    let in_shadow = |doc: &blitz_dom::BaseDocument, id: NodeId| doc.containing_shadow_root(id);
    {
        let mut m = doc.mutate();
        let root = m.attach_shadow(host, ShadowRootMode::Open).unwrap();
        let inner = "<section><p>inside</p><p>a <b>bold</b> one</p></section>".repeat(30);
        blitz_html::DocumentHtmlParser::parse_inner_html_into_mutator(&mut m, root, &inner);
    }
    doc.resolve_stylist(0.0);
    let total = crate::cost::layout_cost(doc);
    let slots = doc.tree().len();
    let (mut at_host, mut seen) = (None, 0);
    for budget in (500..total).step_by(300) {
        let Some(cut) = crate::cost::find_cut(doc, budget, slots) else {
            continue;
        };
        seen += 1;
        assert_eq!(in_shadow(doc, cut.node), None, "budget {budget}");
        if cut.node == host {
            at_host = Some(budget);
        }
    }
    assert!(seen > 10, "{seen} cuts");
    // Budgets that run out inside the shadow tree drop the host whole, and trimming there
    // climbs from the host (a root is not among its host's children).
    let budget = at_host.expect("a budget that ended inside the shadow tree");
    let cut = crate::cost::find_cut(doc, budget, slots).unwrap();
    crate::cost::trim(doc, &cut);
    assert!(doc.get_node(host).is_none());
    assert!(doc.query_selector_all("p").unwrap().len() <= 40);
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
}
