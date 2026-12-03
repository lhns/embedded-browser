//! Sets `fetched_corpus` when the gitignored third-party scripts (Tasmota, ESPHome; see
//! tools/js-spike/fetch_corpus.py) exist, so the bench can embed them; and `EB_JS_BUILD_ID`,
//! the engine build that stored bytecode belongs to (`code_cache.rs`).

fn main() {
    // With js-lazy-functions, rquickjs-sys (our fork) hashes what its bytecode depends on.
    // Stored bytecode is not validated by QuickJS, so a cache without that hash must not build.
    let qjs = match std::env::var("DEP_QUICKJS_SOURCE_HASH") {
        Ok(h) => h,
        Err(_) if std::env::var_os("CARGO_FEATURE_JS_LAZY_FUNCTIONS").is_some() => {
            panic!("rquickjs-sys gave no source_hash: is the lhns fork patched in?")
        }
        Err(_) => "none".into(),
    };
    println!(
        "cargo::rustc-env=EB_JS_BUILD_ID={}/{}/{}",
        env!("CARGO_PKG_VERSION"),
        std::env::var("TARGET").unwrap_or_default(),
        qjs
    );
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
