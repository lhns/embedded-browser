//! Documents over `Limits::document_bytes` are cut, not refused (docs/m1/streaming-and-images.md,
//! slice A1): the request asks the adapter to truncate, the core decodes what arrived, and the
//! page ends with the note. Against `FixtureNet`, which truncates as an adapter does.

use std::cell::Cell;
use std::rc::Rc;

use miniz_oxide::deflate::compress_to_vec;

use crate::encoding::decode;
use crate::fixture::FixtureNet;
use crate::*;

const HTML: &[(&str, &str)] = &[("content-type", "text/html")];
const URL: &str = "http://t/";

fn paragraphs(n: usize) -> String {
    let mut html = String::from("<!doctype html><title>big</title><body>");
    for i in 0..n {
        html.push_str(&format!("<p>paragraph {i}</p>"));
    }
    html
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend(compress_to_vec(data, 6));
    out.extend([0; 8]); // CRC and size: not checked
    out
}

fn settle<H: ScriptHost>(b: &mut Browser<FixtureNet, NoStore, H>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

/// The cut note's text.
fn note<H: ScriptHost>(b: &mut Browser<FixtureNet, NoStore, H>) -> Option<String> {
    b.element_by_id(CUT_SHORT_ID)?;
    let doc = b.engine.doc_mut();
    let note = doc.get_element_by_id(CUT_SHORT_ID)?;
    let child = *doc.get_node(note)?.children.first()?;
    Some(doc.get_node(child)?.text_data()?.content.to_string())
}

fn shown<N: Net, H: ScriptHost>(b: &Browser<N, NoStore, H>) -> Option<usize> {
    let id = b.element_by_id(CUT_SHORT_ID)?;
    b.attr(id, "data-shown").and_then(|s| s.parse().ok())
}

fn open(config: Config, net: FixtureNet) -> Browser<FixtureNet> {
    let mut b = Browser::new(config, net);
    b.load(URL);
    settle(&mut b);
    b
}

#[test]
fn a_page_over_the_limit_is_cut_not_refused() {
    // 3 MB against the default 2 MB.
    let page = paragraphs(200_000);
    assert!(page.len() > 3 << 20);
    let mut net = FixtureNet::new();
    net.page(URL, 200, HTML, page.as_bytes());
    let b = open(Config::default(), net);
    let request = &b.net().requests[0];
    assert!(request.truncate);
    assert_eq!(request.max_bytes, 2 << 20);
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    let shown = shown(&b).expect("the page ends with the cut note");
    assert!(0 < shown && shown <= 2 << 20, "{shown}");
}

#[test]
fn the_note_has_no_total_when_the_download_was_cut() {
    let page = paragraphs(20_000);
    let mut config = Config::default();
    config.limits.document_bytes = 64 << 10;
    let mut net = FixtureNet::new();
    net.page(URL, 200, HTML, page.as_bytes());
    let mut b = open(config, net);
    let text = note(&mut b).unwrap();
    assert!(text.contains("showing the first"), "{text}");
    assert!(!text.contains(" of "), "{text}");
    // The page ends on a whole block: paragraph text up to the end, no half tag as text.
    assert!(shown(&b).unwrap() <= 64 << 10);
}

#[test]
fn a_page_that_fits_has_no_note() {
    let mut net = FixtureNet::new();
    net.page(URL, 200, HTML, paragraphs(50).as_bytes());
    let mut b = open(Config::default(), net);
    assert!(note(&mut b).is_none());
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
}

#[test]
fn a_redirect_to_a_big_page_is_cut_too() {
    let big = paragraphs(200_000);
    let mut net = FixtureNet::new();
    net.page(URL, 302, &[("location", "http://t/big")], b"")
        .page("http://t/big", 200, HTML, big.as_bytes());
    let b = open(Config::default(), net);
    assert!(b.net().requests.iter().all(|r| r.truncate));
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    assert!(shown(&b).is_some());
}

#[test]
fn a_cut_inside_a_character_drops_it() {
    // "é" is two bytes; the limit falls between them.
    let head = "<!doctype html><body><p>";
    let html = format!("{head}{}</p>", "é".repeat(1000));
    let mut config = Config::default();
    config.limits.document_bytes = head.len() + 501;
    let mut net = FixtureNet::new();
    net.page(URL, 200, HTML, html.as_bytes());
    let mut b = open(config, net);
    let text: String = b
        .engine
        .doc_mut()
        .tree()
        .iter()
        .filter_map(|(_, n)| n.text_data().map(|t| t.content.to_string()))
        .collect();
    assert!(!text.contains('\u{fffd}'), "no replacement character");
}

#[test]
fn an_adapter_that_ignores_the_flag_still_refuses() {
    let mut net = FixtureNet::new();
    net.fail(URL, NetError::TooLarge);
    let b = open(Config::default(), net);
    assert_eq!(
        *b.load_status(),
        LoadStatus::Failed("response too large".into())
    );
}

#[test]
fn a_gzip_body_cut_in_transit_shows_what_decodes() {
    // Varied rows so the compressed body is over the limit too.
    let mut html = String::from("<!doctype html><body>");
    for i in 0..3000u32 {
        html.push_str(&format!("<p>row {i} {}</p>", i.wrapping_mul(2_654_435_761)));
    }
    let packed = gzip(html.as_bytes());
    let mut config = Config::default();
    config.limits.document_bytes = 4 << 10;
    assert!(packed.len() > config.limits.document_bytes);
    let mut net = FixtureNet::new();
    net.page(URL, 200, &[("content-encoding", "gzip")], &packed);
    let mut b = open(config, net);
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    let text = note(&mut b).expect("cut note");
    assert!(!text.contains(" of "), "{text}");
    assert!(shown(&b).unwrap() > 0);
}

#[test]
fn a_gzip_bomb_is_cut_at_the_decoded_limit() {
    let bomb = gzip(&vec![b'a'; 8 << 20]);
    assert!(bomb.len() < 20 << 10);
    let mut config = Config::default();
    config.limits.document_bytes = 64 << 10;
    let mut net = FixtureNet::new();
    net.page(URL, 200, &[("content-encoding", "gzip")], &bomb);
    let mut b = open(config, net);
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
    assert!(note(&mut b).is_some());
}

#[test]
fn decoding_keeps_what_it_has() {
    let data: Vec<u8> = (0..20_000u32)
        .flat_map(|i| i.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    let packed = gzip(&data);
    // Input cut: the output so far, marked.
    let (out, cut) = decode("gzip", &packed[..packed.len() / 2], 1 << 20, true, true).unwrap();
    assert!(cut && !out.is_empty() && out.len() < data.len());
    assert_eq!(out, data[..out.len()]);
    // Not marked as input cut, the same bytes are an error, as today.
    assert!(decode("gzip", &packed[..packed.len() / 2], 1 << 20, true, false).is_err());
    // Output over the cap: the first `max` bytes, only if truncating.
    let (out, cut) = decode("gzip", &packed, 1000, true, false).unwrap();
    assert!(cut);
    assert_eq!(out, data[..1000]);
    assert_eq!(
        decode("gzip", &packed, 1000, false, false),
        Err(NetError::TooLarge)
    );
    // The trailer is not needed: a stream cut after its last block is complete.
    let (out, cut) = decode("gzip", &packed[..packed.len() - 8], 1 << 20, true, true).unwrap();
    assert!(!cut);
    assert_eq!(out, data);
    // Raw bodies and zlib.
    let (out, cut) = decode("", b"abcdef", 3, true, false).unwrap();
    assert_eq!((out.as_slice(), cut), (&b"abc"[..], true));
    assert_eq!(
        decode("", b"abcdef", 3, false, false),
        Err(NetError::TooLarge)
    );
    let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&data, 6);
    assert_eq!(
        decode("deflate", &zlib, 1 << 20, false, false).unwrap().0,
        data
    );
    let raw = compress_to_vec(&data, 6);
    assert_eq!(
        decode("deflate", &raw, 1 << 20, false, false).unwrap().0,
        data
    );
}

// ---- scripts ----

struct Counter(Rc<Cell<usize>>);

impl ScriptHost for Counter {
    fn start(&mut self, _cx: &mut HostCx, _scripts: &[PageScript]) {
        self.0.set(self.0.get() + 1);
    }
    fn dispatch(&mut self, _cx: &mut HostCx, _e: &DomEvent, _p: &[NodeHandle]) -> Outcome {
        Outcome::default()
    }
    fn on_response(&mut self, _cx: &mut HostCx, _id: ReqId, _r: Result<Response, NetError>) {}
    fn run_tasks(&mut self, _cx: &mut HostCx, _budget_ms: u32) {}
    fn next_wake(&self) -> Option<u64> {
        None
    }
    fn unload(&mut self) {}
}

fn script_runs(body: &str, document_bytes: usize) -> usize {
    let mut config = Config::default();
    config.limits.document_bytes = document_bytes;
    let mut net = FixtureNet::new();
    net.page(URL, 200, HTML, body.as_bytes());
    let runs = Rc::new(Cell::new(0));
    let mut b = Browser::new(config, net).with_scripts(Counter(runs.clone()));
    b.load(URL);
    settle(&mut b);
    runs.get()
}

#[test]
fn scripts_do_not_run_on_a_truncated_page() {
    // The script sits at the start, inside the bytes that arrive: the page fits, so it runs.
    let mut html = String::from("<!doctype html><body><script>1</script>");
    html.push_str(&paragraphs(10));
    assert_eq!(script_runs(&html, 1 << 20), 1);
    // The same page over a limit that cuts the download: a cut-off download counts as a
    // dropped script.
    html.push_str(&"<p>padding padding padding</p>".repeat(5000));
    assert!(html.len() > 64 << 10);
    assert_eq!(script_runs(&html, 64 << 10), 0);
}
