//! The scripted headless mode (`--tap`, `--scroll`, `--type`, `--key`, `--back`) that CI uses to test input.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn page(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testpages")
        .join(name)
}

fn run(page: &Path, steps: &[&str]) -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let out = std::env::temp_dir().join(format!(
        "ebsim-{}-{}.png",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let output = Command::new(env!("CARGO_BIN_EXE_embedded-browser-sim"))
        .arg("--headless")
        .arg(page)
        .arg("--out")
        .arg(&out)
        .args(steps)
        .arg("--print-url")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(out.exists());
    let _ = std::fs::remove_file(&out);
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_scripted_tap_follows_a_link() {
    // The first link of nav.html spans the top of the page.
    let url = run(&page("nav.html"), &["--tap", "50,30"]);
    assert!(url.ends_with("/page2.html"), "{url}");
}

#[test]
fn a_tap_on_empty_space_stays_and_back_returns() {
    let url = run(&page("nav.html"), &["--tap", "500,500"]);
    assert!(url.ends_with("/nav.html"), "{url}");
    let url = run(&page("nav.html"), &["--tap", "50,30", "--back"]);
    assert!(url.ends_with("/nav.html"), "{url}");
}

#[test]
fn bad_steps_are_rejected() {
    let output = Command::new(env!("CARGO_BIN_EXE_embedded-browser-sim"))
        .args(["--headless"])
        .arg(page("nav.html"))
        .args(["--out", "x.png", "--tap", "nope"])
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[test]
fn a_scripted_scroll_then_tap_hits_the_scrolled_page() {
    // nav.html fits one screen, so a scroll is clamped and the tap still lands on the link.
    let url = run(&page("nav.html"), &["--scroll", "500", "--tap", "50,30"]);
    assert!(url.ends_with("/page2.html"), "{url}");
}

#[test]
fn scrolling_changes_the_rendered_page() {
    let png = |steps: &[&str]| {
        let out = std::env::temp_dir().join(format!(
            "ebsim-scroll-{}-{}.png",
            std::process::id(),
            steps.len()
        ));
        let status = Command::new(env!("CARGO_BIN_EXE_embedded-browser-sim"))
            .arg("--headless")
            .arg(page("scroll.html"))
            .arg("--out")
            .arg(&out)
            .args(steps)
            .status()
            .unwrap();
        assert!(status.success());
        let bytes = std::fs::read(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        bytes
    };
    assert_ne!(png(&[]), png(&["--scroll", "700"]));
}
