//! `parse-stats <page>`: what the ledger counts for a whole page, for fitting its weights
//! (docs/m1/truncate.md, "Refit"): the fork's `ParseProgress` at the end of the parse, the
//! rules of the linked stylesheets, what the ledger charges all sheets (`sheet_cost`, inline
//! and linked) and the decoded pixels of the images. Pair it with
//! `heap-cap-page <page> --page-heap-mb 1000` (no stop) for the measured engine heap.

use std::path::Path;

use blitz_dom::DocumentConfig;
use blitz_html::HtmlDocument;

pub fn run(args: &[String]) {
    let page = Path::new(args.first().expect("page"));
    let html = std::fs::read_to_string(page).expect("read page");
    let mut last = blitz_html::ParseProgress::default();
    let (doc, _) = HtmlDocument::from_html_until(&html, DocumentConfig::default(), |p| {
        last = *p;
        false
    });
    let doc = doc.into_inner();
    let dir = page.parent().unwrap_or(Path::new("."));
    let (mut css_rules, mut img_px, mut img_bytes) = (0, 0u64, 0);
    let mut sheet_cost = embedded_browser::instrument::inline_sheets_cost(&doc);
    for (_, node) in doc.tree().iter() {
        let Some(el) = node.element_data() else {
            continue;
        };
        let attr = |n: &str| {
            el.attrs()
                .iter()
                .find(|a| &*a.name.local == n)
                .map(|a| a.value.clone())
        };
        match &*el.name.local {
            "link" if attr("rel").is_some_and(|r| r.contains("stylesheet")) => {
                if let Some(css) = attr("href").and_then(|h| std::fs::read(dir.join(h)).ok()) {
                    css_rules += css.iter().filter(|&&b| b == b'{').count();
                    sheet_cost += embedded_browser::instrument::page_sheet_cost(&css, false);
                }
            }
            "img" => {
                let Some(src) = attr("src") else { continue };
                let bytes = match data_url::DataUrl::process(&src) {
                    Ok(d) => d.decode_to_vec().ok().map(|(b, _)| b),
                    Err(_) => std::fs::read(dir.join(&src)).ok(),
                };
                img_bytes += bytes.as_ref().map_or(0, Vec::len);
                if let Some(b) = bytes
                    && let Ok(r) =
                        image::ImageReader::new(std::io::Cursor::new(b)).with_guessed_format()
                    && let Ok((w, h)) = r.into_dimensions()
                {
                    img_px += u64::from(w) * u64::from(h);
                }
            }
            _ => {}
        }
    }
    let p = last;
    println!(
        "page={} input_bytes={} nodes={} boxes={} text_bytes={} long_text_bytes={} \
         style_rules={} stylesheet_links={} css_rules={css_rules} sheet_cost={sheet_cost} img_px={img_px} img_bytes={img_bytes} node_size={}",
        crate::page_name(page),
        p.input_bytes,
        p.nodes,
        p.boxes,
        p.text_bytes,
        p.long_text_bytes,
        p.style_rules,
        p.stylesheet_links,
        size_of::<blitz_dom::Node>(),
    );
}
