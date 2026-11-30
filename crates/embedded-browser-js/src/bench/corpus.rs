//! The J2 corpus embedded in flash: the committed pages and scripts, plus the third-party
//! scripts when `testpages/fetched/` was populated at build time (build.rs sets
//! `fetched_corpus`; Tasmota is GPL and neither is committed).

use crate::harness::MemFiles;

/// (name, page path, fixtures path), paths relative to the repo root.
pub const ITEMS: &[(&str, &str, &str)] = &[
    (
        "dashboard",
        "testpages/js/dashboard/index.html",
        "testpages/js/dashboard/fixtures.json",
    ),
    (
        "tasmota",
        "testpages/js/tasmota/index.html",
        "testpages/js/tasmota/fixtures.json",
    ),
    (
        "esphome-v1",
        "testpages/js/esphome-v1/index.html",
        "testpages/js/esphome-v1/fixtures.json",
    ),
    (
        "htmx",
        "testpages/js/htmx/index.html",
        "testpages/js/htmx/fixtures.json",
    ),
];

pub const HTMX_JS: &str = "testpages/js/htmx/htmx.min.js";

macro_rules! embed {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../../../../", $path)))),*]
    };
}

const COMMITTED: &[(&str, &str)] = embed![
    "testpages/js/dashboard/index.html",
    "testpages/js/dashboard/dashboard.js",
    "testpages/js/dashboard/fixtures.json",
    "testpages/js/tasmota/index.html",
    "testpages/js/tasmota/fixtures.json",
    "testpages/js/esphome-v1/index.html",
    "testpages/js/esphome-v1/fixtures.json",
    "testpages/js/htmx/index.html",
    "testpages/js/htmx/htmx.min.js",
    "testpages/js/htmx/fixtures.json",
];

#[cfg(fetched_corpus)]
const FETCHED: &[(&str, &str)] = embed![
    "testpages/fetched/tasmota/root.js",
    "testpages/fetched/esphome-v1/www.js",
];
#[cfg(not(fetched_corpus))]
const FETCHED: &[(&str, &str)] = &[];

/// Whether the third-party script of `name` is embedded.
pub fn available(name: &str) -> bool {
    cfg!(fetched_corpus) || !matches!(name, "tasmota" | "esphome-v1")
}

pub fn files() -> MemFiles {
    MemFiles(
        COMMITTED
            .iter()
            .chain(FETCHED)
            .map(|(p, s)| (p.to_string(), s.to_string()))
            .collect(),
    )
}
