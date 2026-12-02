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

#[test]
fn a_tap_on_a_field_shows_the_keyboard_unless_it_is_off() {
    let shot = |steps: &[&str]| {
        let out = std::env::temp_dir().join(format!(
            "ebsim-kb-{}-{}.png",
            std::process::id(),
            steps.len()
        ));
        let status = Command::new(env!("CARGO_BIN_EXE_embedded-browser-sim"))
            .arg("--headless")
            .arg(page("form.html"))
            .arg("--out")
            .arg(&out)
            .args(steps)
            .status()
            .unwrap();
        assert!(status.success());
        let img = image::open(&out).unwrap().to_rgb8();
        let _ = std::fs::remove_file(&out);
        img
    };
    // The bottom-left corner: the keyboard's grey, else the page's near-white.
    let corner = |img: &image::RgbImage| img.get_pixel(1, 598).0;
    let with = shot(&["--tap", "250,122"]);
    let without = shot(&["--tap", "250,122", "--no-keyboard"]);
    assert!(corner(&with)[0] < 230, "{:?}", corner(&with));
    assert!(corner(&without)[0] > 240, "{:?}", corner(&without));
    // A key tap types: the field's pixels change.
    let typed = shot(&["--tap", "250,122", "--tap", "614,450"]);
    let field_differs =
        (50..70).any(|x| (110..135).any(|y| with.get_pixel(x, y) != typed.get_pixel(x, y)));
    assert!(field_differs, "typing changed nothing in the field");
}

/// A headless run through a simulated panel in a fresh folder: its stderr (the update log),
/// the per-refresh PNGs in order, and the final PNG.
fn panel_run(panel: &[&str], steps: &[&str]) -> (String, Vec<image::RgbImage>, image::RgbImage) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ebsim-panel-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let out = dir.join("page.png");
    let output = Command::new(env!("CARGO_BIN_EXE_embedded-browser-sim"))
        .arg("--headless")
        .arg(page("scroll.html"))
        .arg("--out")
        .arg(&out)
        .args(panel)
        .args(steps)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{log}");
    let frames = (1..)
        .map(|n| dir.join(format!("page-{n:02}.png")))
        .take_while(|p| p.exists())
        .map(|p| image::open(p).unwrap().to_rgb8())
        .collect();
    let last = image::open(&out).unwrap().to_rgb8();
    let _ = std::fs::remove_dir_all(&dir);
    (log, frames, last)
}

fn log_lines(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|l| l.starts_with("refresh") || l.starts_with("frame"))
        .collect()
}

#[test]
fn an_epaper_run_writes_a_png_and_a_log_line_per_refresh() {
    let (log, frames, last) =
        panel_run(&["--panel", "fastepd"], &["--page-down", "--swipe", "200"]);
    let lines = log_lines(&log);
    assert_eq!(frames.len(), 3, "{log}");
    assert_eq!(lines.len(), 3, "{log}");
    assert!(
        lines[0].starts_with("refresh 01: navigation, screen, flash, 1000 ms"),
        "{log}"
    );
    assert!(
        lines[1].starts_with("refresh 02: flip, screen, partial, 450 ms"),
        "{log}"
    );
    assert!(
        lines[2].starts_with("refresh 03: flip, screen, partial"),
        "{log}"
    );
    // The PaperS3's screen in gray.
    assert_eq!(last.dimensions(), (960, 540));
    assert!(last.pixels().all(|p| p[0] == p[1] && p[1] == p[2]));
    assert_eq!(&last, frames.last().unwrap());
    assert_ne!(frames[0], frames[1], "the flip shows another page");
}

#[test]
fn partials_leave_ghosts_until_the_budget_flashes_them_away() {
    // Four flips there and back: still under the budget of five screens, so the top of the
    // page shows the ghosts of the pages that were on the glass.
    let steps = ["--page-down", "--page-down", "--page-up", "--page-up"];
    let (log, frames, last) = panel_run(&["--panel", "fastepd"], &steps);
    assert_eq!(frames.len(), 5, "{log}");
    assert!(
        log_lines(&log)[1..].iter().all(|l| l.contains("partial")),
        "{log}"
    );
    assert_ne!(last, frames[0], "no ghosts after four partials");
    // Six flips: the sixth is due a flashing refresh, which leaves the clean page.
    let steps = [
        "--page-down",
        "--page-down",
        "--page-down",
        "--page-up",
        "--page-up",
        "--page-up",
    ];
    let (log, frames, last) = panel_run(&["--panel", "fastepd"], &steps);
    let lines = log_lines(&log);
    assert_eq!(frames.len(), 7, "{log}");
    assert!(
        lines[6].starts_with("refresh 07: flip, screen, flash"),
        "{log}"
    );
    assert_eq!(last, frames[0], "the flash cleared the ghosts");
}

#[test]
fn other_profiles_follow_their_caps() {
    // Spectra flashes every update, so nothing ghosts; its 20 s are skipped headless.
    let (log, frames, last) = panel_run(&["--panel", "spectra"], &["--page-down", "--page-up"]);
    let lines = log_lines(&log);
    assert_eq!(lines.len(), 3, "{log}");
    assert!(
        lines.iter().all(|l| l.contains("screen, flash, 20000 ms")),
        "{log}"
    );
    assert_eq!(last.dimensions(), (800, 480));
    assert_eq!(last, frames[0]);
    // An LCD shows every write: frames, no refreshes.
    let (log, frames, _) = panel_run(&["--panel", "lcd", "--size", "640x480"], &["--page-down"]);
    assert_eq!(frames.len(), 2, "{log}");
    assert!(
        log_lines(&log)[1].starts_with("frame 02: flip, lcd"),
        "{log}"
    );
    // epdiy at 1 bit: black and white only.
    let (_, _, last) = panel_run(&["--panel", "epdiy", "--format", "bw"], &[]);
    assert!(last.pixels().all(|p| p.0 == [0; 3] || p.0 == [255; 3]));
}

#[test]
fn unknown_or_unsupported_panels_are_rejected() {
    for args in [
        &["--panel", "oled"][..],
        &["--panel", "fastepd", "--format", "rgb565"],
        &["--format", "gray2"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_embedded-browser-sim"))
            .arg("--headless")
            .arg(page("nav.html"))
            .args(["--out", "x.png"])
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
    }
}
