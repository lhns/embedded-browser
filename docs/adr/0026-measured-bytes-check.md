# 0026. A measured-bytes check beside the page budget's estimate

Status: Accepted: the owner decided to add a measured-bytes net (2026-12-08); the design is the implementer's.
Date: 2026-12-08

## Context
The page budget (`Limits::page_heap`) rests on an estimate (`cost.rs`, the facade's charges) that re-derives what Blitz will build. The cut design of 2026-11-30 (roadmap `eng-cut-after-style`) kept allocator reads out of the core on purpose: a count-based cut is deterministic, and `eng-real-bytes-at-cut` was parked. Since then three passes each claimed "never below the bytes" and were refuted by new shapes; the 300-page sweep still has 10 pages under 1.00 (worst 0.61), and some shapes are not charged at all (a text field's value: 64 KB of it holds 10.3 MB on wasm32, charged 0.12 MB). On the device an allocation failure aborts and resets it (`panic = abort`), so every under-count is a crash.

## Decision
- **A second net, on measured bytes.** The board passes `Config::heap_used: Option<fn() -> usize>`, the bytes its heap holds now (ESP-IDF: `heap_caps_get_total_size - heap_caps_get_free_size` over `MALLOC_CAP_8BIT`, constant time; on host and in `tools/measure`, the counting allocator). The core stays ESP-free (ADR 0001); `None` keeps the estimate alone.
- **What is the page's:** the reading when the document starts (old page, renderer and scripts freed) is the base; the page's bytes are the reading since, less the strip cache, the keyboard and the document's fixed part (512 KB). A fresh renderer is made before the reading, so its own buffers count as the engine's, not the page's.
- **Where it checks:** before each layout (the cut check: the page's bytes plus what the estimate says the layout adds, plus headroom, within `page_heap`), right after each layout before anything is painted, and before each script call (the scripts' room). The estimate stays the predictor of the next step; the reading catches what it missed.
- **How it gives way:** as the estimate's cut does: over the line, the page is cut on a block boundary with the note (live JS collected first); the cut gives back the layout's share of the overshoot (it drops that fraction of the page's estimated layout, as if layout held its share of the bytes). After a measured cut, a later one takes only what the page's bytes grew past their level after that cut: bytes a cut cannot give back (other tasks, scripts, caches) never empty the page, and a cut that freed nothing is not repeated, nor the tree walked for it again. Script writes are refused once the page's bytes pass `page_heap` less 256 KB: that overshoot comes off the scripts' room (logged once). Nothing aborts.
- **Headroom:** 256 KB, or what the latest layout added beyond its estimate (or half the one before), whichever is more. Images decoded meanwhile do not count.

## Consequences
- An under-count that builds up over steps (a page that keeps adding a shape the estimate misses) is stopped at the budget; a test under a hard cap shows it (`crates/embedded-browser-js/tests/measured_cap.rs`).
- **Not closed:** one step can still overshoot by what it under-counts beyond the headroom, since the bytes are seen once made. A 64 KB field value is 5.3 MB in one layout and 5.0 MB more in its first paint; the check cuts it after the layout, before the paint, but the layout itself must fit the 1 MB margin outside `page_heap` or it still aborts. The estimate's known gaps stay worth closing.
- The cut is no longer reproducible bit for bit across devices once the reading trips: other tasks' allocations (Wi-Fi, TLS) count as the page's. It does not move HA's floors (24.0 / 24.5 MB); in heap-cap it trims a few KB off the pages that hold about their whole budget in real bytes (`bigpage` 634 of 640 KB on the P4, `heap-cap-prose` 20 of 24 KB on the S3; docs/js/budget-gap.md).
- A CI gate holds the estimate where it is: `tools/measure/page-gap-gate.py` fails when a page's ratio of charged to measured bytes drops below the lower of 1.00 and its recorded ratio; the known under-counts are listed as expected.
- Supersedes the "no allocator reads in the core" rule of `eng-cut-after-style` (docs/m1/truncate.md); its count-based cut stays the first net.

## Amendment, 2026-12-09: the level a check leaves
A review of the first two passes found the "after a measured cut" rule leaking with a reading that moves. The decision stands; how it gives way is made exact:
- **The level:** a check that finds the page over (cut or not) notes the page's bytes plus what the estimate says its layout still adds. A later check takes only what that level grew past it, so a section a style change shows is checked for its layout before its bytes are made, and a page that has nothing to cut is not walked and redrawn whole at every resolve.
- **A cut after a layout that frees less than it was asked** has given back what the layout held of the overshoot: the rest is taken as bytes no cut frees, and the page stays at the level it reached (no further round). Before, any cut that freed its own nodes let the next round take the whole overshoot again, and a page beside bytes it does not hold was emptied over a few growths.
- **The scripts' room** loses only what the page's bytes grew past that level, and a refusal by measurement asks for a check, so bytes no cut frees (another task's) no longer refuse scripts and typing until the next page.
