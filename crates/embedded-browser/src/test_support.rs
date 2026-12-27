//! Helpers the test modules share: pages written to a temp dir, and settling and counting them.

use crate::*;

pub(crate) fn page(name: &str, rows: usize) -> String {
    let mut html = String::from("<!doctype html><body>");
    for i in 0..rows {
        html += &format!(
            "<p>Row {i}: the quick brown fox jumps over the lazy dog, end of row {i}.</p>"
        );
    }
    write_page(name, &html)
}

pub(crate) fn write_page(name: &str, html: &str) -> String {
    let dir = std::env::temp_dir().join(format!("eb-measured-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), html).unwrap();
    url::Url::from_file_path(dir.join("index.html"))
        .unwrap()
        .to_string()
}

pub(crate) fn settle<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

pub(crate) fn rows<N: Net, S: BlobStore, H: ScriptHost>(b: &mut Browser<N, S, H>) -> usize {
    (b.engine.doc_mut().tree().iter())
        .filter_map(|(_, n)| n.text_data())
        .filter(|t| t.content.contains("end of row"))
        .count()
}
