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
