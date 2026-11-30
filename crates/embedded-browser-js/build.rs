//! Sets `fetched_corpus` when the gitignored third-party scripts (Tasmota, ESPHome; see
//! tools/js-spike/fetch_corpus.py) exist, so the bench can embed them.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(fetched_corpus)");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testpages/fetched");
    let files = [root.join("tasmota/root.js"), root.join("esphome-v1/www.js")];
    for f in &files {
        println!("cargo::rerun-if-changed={}", f.display());
    }
    println!("cargo::rerun-if-changed={}", root.display());
    if files.iter().all(|f| f.exists()) {
        println!("cargo::rustc-cfg=fetched_corpus");
    }
}
