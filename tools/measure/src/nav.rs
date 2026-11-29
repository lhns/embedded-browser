//! `heap-nav <first> <second>`: where a navigation's extra heap comes from
//! (roadmap `eng-nav-heap-overhead`). The first page runs in the `Style` phase and the second
//! in the `Layout` phase, so at the second page's peak the bytes still tagged `Style` are the
//! first page's leftovers, and the `Layout` bytes are what the second page itself holds. The
//! second page's engine peak starts from the live heap when the navigation begins.

use std::path::PathBuf;

use embedded_browser::{Browser, Config, FileNet};

use crate::alloc::{self, Cat};
use crate::heap_cap::{fill_strips, settle, url_of};
use crate::mb;

pub fn run(args: &[String]) {
    let first = PathBuf::from(args.first().expect("first page"));
    let second = PathBuf::from(args.get(1).expect("second page"));
    let config = Config::default();
    let (w, h) = (usize::from(config.width), usize::from(config.height));
    let strip_max = config.strip_cache_bytes();
    let mut fb = vec![0u16; w * h];
    let base = alloc::snapshot();
    let mut browser = alloc::in_phase(Cat::Style, || {
        let mut browser = Browser::new(config, FileNet::default());
        browser.load(&url_of(&first.to_string_lossy()));
        settle(&mut browser);
        browser.render_raw(&mut fb, w);
        fill_strips(&mut browser, &mut fb, w, strip_max);
        browser
    });
    let a = alloc::snapshot();
    alloc::reset_peak();
    alloc::in_phase(Cat::Layout, || {
        browser.load(&url_of(&second.to_string_lossy()));
        settle(&mut browser);
        browser.render_raw(&mut fb, w);
        fill_strips(&mut browser, &mut fb, w, strip_max);
    });
    let b = alloc::snapshot();
    let cat = |s: &alloc::Snapshot, c: Cat| s.live[c as usize] - base.live[c as usize];
    let peak = |s: &alloc::Snapshot, c: Cat| s.at_peak[c as usize] - base.live[c as usize];
    println!(
        "first: engine peak {} MB, live {} MB (strips {} MB)",
        mb(a.engine_peak - base.total),
        mb(a.total - base.total),
        mb(cat(&a, Cat::Strip))
    );
    println!(
        "second: engine peak {} MB; at the total peak: first-page bytes {} MB, second-page bytes {} MB, strips {} MB, other {} MB",
        mb(b.engine_peak - base.total),
        mb(peak(&b, Cat::Style)),
        mb(peak(&b, Cat::Layout)),
        mb(peak(&b, Cat::Strip)),
        mb(peak(&b, Cat::Other) + peak(&b, Cat::Dom)),
    );
    println!(
        "after: first-page bytes still live {} MB ({} B), second-page live {} MB",
        mb(cat(&b, Cat::Style)),
        cat(&b, Cat::Style),
        mb(cat(&b, Cat::Layout))
    );
    drop(browser);
    let end = alloc::snapshot();
    println!(
        "after drop: first-page bytes {} B, second-page bytes {} B",
        cat(&end, Cat::Style),
        cat(&end, Cat::Layout)
    );
}
