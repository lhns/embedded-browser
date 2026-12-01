//! The pages `heap-cap` generates beside the corpus: shapes at the edges of the ledger
//! (docs/m1/heap.md, "Stress run"), written under `target/`, not committed. Each starts with
//! the text field the keyboard run taps.

use std::path::PathBuf;

/// The field the keyboard run taps (`heap_cap::KB_FIELD`), at a fixed place.
const KB_INPUT: &str =
    "<input id=kbfield style='position:absolute;left:40px;top:20px;width:300px;height:40px'>";

/// A generated page of 50 k nodes in 0.5 MB, over `Limits::dom_nodes`: the ledger cuts it short
/// (roadmap `eng-defect-parse-before-node-limit`). Two nodes per block, so it is the lightest
/// per node and the heaviest per charged byte of the generated pages. Written under `target/`,
/// not committed.
pub(crate) fn oversized_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-oversized.html");
    let mut html = format!("<!doctype html><title>oversized</title>{KB_INPUT}");
    for i in 0..25_000 {
        html.push_str(&format!("<p>paragraph {i}</p>"));
    }
    std::fs::write(&path, html).expect("write the oversized page");
    path
}

/// A text page of about 36 k nodes and 1.8 MB, heavy per node (three sentences with bold,
/// italic and a link per paragraph): without the page cut it ran out of the heap (roadmap
/// `eng-defect-nodes-over-heap-abort`). Close to `Limits::document_bytes`, so the navigation
/// row also shows the new document's bytes arriving while the old page was still alive
/// (roadmap `eng-nav-heap-overhead`).
pub(crate) fn truncated_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-truncated.html");
    let mut html = String::from("<!doctype html><title>truncated</title><body>");
    html.push_str(KB_INPUT);
    for i in 0..4000 {
        html.push_str(&format!(
            "<p>Paragraph {i} of a long article. The quick brown fox jumps over the lazy dog,              and then it <b>runs back</b> across the field while the farmer waves.              Another sentence follows, with some <i>emphasis</i> and a <a href=\"#p{i}\">link</a>.              A last sentence ends the paragraph, long enough to wrap onto several lines of text              at this width, as the paragraphs of an encyclopedia article do.</p>"
        ));
    }
    std::fs::write(&path, html).expect("write the truncated page");
    path
}

/// 1.5 MB of log lines in one `<pre>`: a single text node, whose layout costs far more per
/// byte than many small ones.
pub(crate) fn long_pre_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-pre.html");
    let mut html = format!("<!doctype html><title>pre</title>{KB_INPUT}<pre>");
    for i in 0..30_000 {
        html.push_str(&format!(
            "{i:06} INFO worker-{} request handled in {} ms
",
            i % 16,
            i % 97
        ));
    }
    html.push_str("</pre>");
    std::fs::write(&path, html).expect("write the pre page");
    path
}

/// 400 paragraphs of 4 KB of plain prose: text in mid-sized blocks costs about 40 B per byte,
/// twice what the fit without such pages charged (docs/m1/truncate.md, "Refit").
pub(crate) fn prose_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-prose.html");
    let line =
        "The quick brown fox jumps over the lazy dog while the farmer waves from the field. ";
    let para: String = line.chars().cycle().take(4096).collect();
    let mut html = format!("<!doctype html><title>prose</title><body>{KB_INPUT}");
    for _ in 0..400 {
        html.push_str(&format!("<p>{para}</p>"));
    }
    std::fs::write(&path, html).expect("write the prose page");
    path
}

/// 30 000 links laid out as grid items: inline elements given boxes by CSS, the tightest
/// shape of the fit per node.
pub(crate) fn grid_page() -> PathBuf {
    let path = PathBuf::from("target/heap-cap-grid.html");
    let mut html = format!(
        "<!doctype html><title>grid</title>\
         <style>body{{display:grid;grid-template-columns:repeat(8,1fr)}}</style><body>{KB_INPUT}"
    );
    for i in 0..30_000 {
        html.push_str(&format!("<a href='#{i}'>link {i}</a>"));
    }
    std::fs::write(&path, html).expect("write the grid page");
    path
}

/// Shapes that set the weights of the styled bound (docs/m1/truncate.md, "Style, then cut"),
/// each large enough to be cut: `::before`/`::after` boxes, inline custom elements in one text
/// layout, a dense table, and visible rows after hidden ones.
pub(crate) fn styled_pages() -> Vec<PathBuf> {
    let line =
        "The quick brown fox jumps over the lazy dog while the farmer waves from the field. ";
    let pages = [
        (
            "heap-cap-pseudo",
            "<style>p::before{content:'> '}p::after{content:' <'}</style>".to_owned()
                + &(0..6000)
                    .map(|i| format!("<p>row {i}</p>"))
                    .collect::<String>(),
        ),
        (
            "heap-cap-inline",
            (0..12_000)
                .map(|i| format!("<x-row>row {i}</x-row>"))
                .collect(),
        ),
        (
            "heap-cap-cells",
            "<table>".to_owned()
                + &"<tr><td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x<td>x".repeat(1500),
        ),
        (
            "heap-cap-hidden",
            "<style>.h{display:none}</style>".to_owned()
                + &(0..3000)
                    .map(|i| format!("<div class=h><p title='hidden {i}'>{line}<b>x</b></p></div>"))
                    .collect::<String>()
                + &(0..3000)
                    .map(|i| format!("<p>Visible {i}: {line}</p>"))
                    .collect::<String>(),
        ),
    ];
    pages
        .into_iter()
        .map(|(name, body)| {
            let path = PathBuf::from(format!("target/{name}.html"));
            let html = format!("<!doctype html><title>{name}</title>{KB_INPUT}{body}");
            std::fs::write(&path, html).expect("write a styled page");
            path
        })
        .collect()
}
