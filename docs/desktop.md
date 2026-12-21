# Desktop browser (Windows, Linux)

The engine as a PC browser, `eb-desktop`: a native window with the OS's title bar and frame,
back, forward, reload/stop, an address bar and the page title in the window title. The pitch
is RAM: the core that fits a page into 12 MB on the ESP32-P4, on a PC. Embedded stays the
primary target; the desktop adds to the core only what is additive and leaves every board
build unchanged. ADR 0027 (accepted) holds the decisions; this file the design and the figures.

## Shape

- Crate `crates/embedded-browser-desktop`, binary `eb-desktop`. Its feature `js` turns on page
  scripts with the P4's set; the packages are built with it. (It is off by default only so
  that `cargo test --workspace` does not unify those features into the core's own tests.)
- **Window:** winit 0.30: native title bar and frame on Windows and X11; on Wayland the
  compositor's decorations, or winit's client-side ones (Adwaita style) where it has none.
- **Pixels:** softbuffer 0.4, CPU only. Each frame both browsers render their damage straight
  into softbuffer's buffer (stride = the window's width) and only the damaged rects are
  presented: no framebuffer of our own. softbuffer keeps the last frame only when the
  buffer's age is 1 (Windows, X11); otherwise (Wayland's two buffers, a resize) the frame is
  rewritten from the strip caches (`Browser::redraw`), not rasterized again.
- **Two `Browser`s, one window:** the page, and the toolbar: a built-in HTML/CSS page
  (`chrome.rs`) rendered by a second `Browser` into the top 40 rows. No UI toolkit.
- **Net:** the simulator's `SimNet` (ureq + rustls, WebSocket and EventSource threads), now a
  library module of `embedded-browser-sim`, with a waker: the event loop sleeps
  (`ControlFlow::Wait`) until input, a network completion or the page's next timer. It
  ticks every 8 ms only while the engine has work of its own (the last tick changed
  something, input in the last half second, a fling), at 30 Hz while the progress bar runs,
  and every 250 ms as a backstop while requests are in flight. `file:` reads run on a thread
  of their own, as HTTP does.
- **Local files:** a typed or command-line path opens; a link, form, script (`location`,
  `history.back()`) or redirect on a web page cannot open a `file:` URL (the core refuses it,
  the page stays; Blitz has no meta refresh); a `file:` URL with a
  remote host, and a typed UNC or device path (two separators first, `\??\`), are never
  opened or even looked up (no SMB request); a `file:` document is an opaque origin, so its
  scripts read nothing (`fetch`, XHR, EventSource, WebSocket), though its own subresources
  and module imports may load other local files. A documented limit: a path the user opens
  on a mapped network drive, or through a symlink or junction to a UNC path, is read through
  the OS like any local file, so it reaches the share.
- **Event loop** on a thread with a 64 MB stack (as the simulator's engine thread; Windows'
  main thread has 1 MB), through winit's `with_any_thread`.
- **Scripts:** `QuickJsHost` with modules, web components, Shadow DOM, Intl, lazy function
  bodies and atoms in the record; the large-sites stack (512 KB) with shorter budgets than the
  panel preset so a runaway page cannot freeze the window for long (10 s a script, 1 s a
  callback, 60 s a load).

## Core additions (all additive)

None changes an existing call's behaviour and no board calls them (docs/api.md has the
details).

| Addition | For |
|---|---|
| `PanelPixel for Rgb888` (`Px = u32`, `0x00RRGGBB`) | softbuffer's pixel: no conversion, no dithering |
| `Browser::resize(width, height)` | window resize: new viewport, relayout, strip cache at the new width |
| `Browser::navigate(url)` | a typed URL keeps the history (`load` clears it) |
| `Browser::forward()`, `can_go_forward()` | the forward button; `back()` now remembers the page it left |
| `Browser::reload()`, `stop()` | the reload/stop button |
| `Browser::title()` | the window title |
| `Browser::has_text_focus()` | keys edit a field, or scroll the page |
| `Browser::key_with(Key, Modifiers)`, `Key::Char` | Ctrl+A, Shift+arrows, Ctrl+arrows: Blitz's own editing |
| `Browser::cursor_at(Point) -> Cursor` | the mouse cursor: the CSS `cursor` under the mouse, a hit test that sets no hover |
| `Browser::redraw()` | rewrite the screen from the strip cache, for a buffer handed back empty |

## Toolbar

`chrome.html` (generated in `chrome.rs`) is a `data:` page: three 32 px buttons (`←`, `→`,
and a ring for reload or `×` for stop; glyphs of the built-in Noto Sans and CSS) and the
address field, an `<input>` in a form, all at fixed pixel positions.
- **Clicks and Enter** come back through `Browser::on_event`: a `Click` whose path holds a
  button queues a command; an Enter in the field is prevented (no form submit) and its value
  is read with `Browser::value`.
- **State** (address, which buttons work, reload or stop) is written by loading the page
  again with new values, one parse of a few nodes, only when the state changed, and never
  while the address field has the keyboard (the edit would be lost) or a press on the
  toolbar is under way (the button under the mouse must not change).
- **Focus:** the window's keyboard goes to the page or to the toolbar. A click on the field,
  Ctrl+L, Alt+D or F6 focuses it with all its text selected (a tap at its known place, then
  `key_with(Key::Char('a'), CTRL)`); Enter navigates, Escape restores the page's address, a
  click on the page gives the keyboard back.
- **Progress** is a 2-row bar the desktop crate paints under the toolbar while the page loads:
  a moving segment, since the core knows "loading" and "idle", not a fraction. Loading ends
  when the page is idle, or 10 s after its document arrived, so a request that never ends (a
  long poll, a stream) does not keep the bar and the stop button.
- **Cursor:** the toolbar's CSS gives a hand over buttons that work and an I-beam in the
  address field, through the same `cursor_at` as the page.

## Input

- Mouse: the left button is the finger (tap, and drag to scroll with fling, as on a panel);
  the wheel scrolls 100 px a notch (a touchpad's pixel delta as it is); the side buttons go
  back and forward. The cursor follows the CSS `cursor` under it (`auto`: an I-beam over
  selectable text and text fields, a hand over links), set only when it changes.
- Keys: text goes to `text_input`; editing keys with their modifiers to `key_with`. With no
  field focused, arrows, Page Up/Down, Space and Home/End scroll.
- Shortcuts: Ctrl+L / Alt+D / F6 address bar; Alt+Left / Alt+Right back and forward; F5 /
  Ctrl+R reload; Escape stop (or leave the address bar); Ctrl+W / Ctrl+Q quit; Ctrl+V paste.
- Paste: Windows through the Win32 clipboard (windows-sys, already in winit's tree); Linux
  through `wl-paste`, `xclip` or `xsel` when installed, so no clipboard library is linked.
  Copying from pages is not there (Blitz's clipboard hook is not wired).
- Resize: coalesced to one per frame; both browsers `resize`, the page lays out again.
- HiDPI: the core has one device pixel per CSS px. At a scale factor of 2 or more the window
  shows each logical pixel N x N (`--scale N` overrides), so pages have their size but not
  sharp text; at 1.25 or 1.5 they show at 100 %. Sharp scaling needs a scale in the core
  (viewport, hit tests, damage and band rows in device pixels): an owner decision.
- Not there: hover (`:hover` would restyle and damage on every mouse move; the touch model
  has none), text selection, tabs, find, downloads, a context menu.

## Config

| Item | Desktop | P4 | Flag |
|---|---|---|---|
| Window | 1280 x 800 logical | | `--size WxH` |
| `page_heap` | 96 MB | 26 MB | `--page-heap MB` |
| `js_heap` | 32 MB | 1.5 MB | `--js-heap MB` |
| `document_bytes` | 16 MB | 2 MB | |
| `subresource_bytes` | 4 MB | 512 KB | |
| `image_bytes` | 8 MB | 1 MB | |
| `image_pixels` | 16 MP | 1 MP | |
| `subresources` | 512 | 128 | |
| `dom_nodes` | 200 000 | 20 000 | |
| `script_bytes` | 4 MB | 512 KB | |
| `heap` (ADR 0030) | the counted Rust heap (`counting_allocator!`; QuickJS allocates through it) | the same, over ESP-IDF's heap, with its `heap_alarm` | |
| `strip_margin` | half the window's height | one screen | `--strip-margin PX` |
| Pixel format | RGB888 | RGB565 | `--rgb565` |
| Store | user cache folder, 512 MB, 4096 files | SD, then flash | `--cache-dir`, `--cache-size MB`, `--no-cache` |
| Scripts | on | on | `--no-js` |
| User agent | `DEFAULT_USER_AGENT` | the same | `--user-agent` |
| Search | DuckDuckGo Lite | | `--search URL` |
| `device_pixel_ratio` (responsive images) | 1 | 1 | |
| The P4's limits, for measuring | | `boards/shared-real/p4_budget.rs` and the core's defaults | `--p4` (with `--size 1024x640`: a 1024 x 600 page) |

`device_pixel_ratio` stays 1 while paint renders at scale 1 and the zoom draws each CSS pixel
N x N. Passing the zoom would fetch and decode `2x` candidates that are then drawn at 1x: on
2026-12-09 that was 2-3 times the image bytes on BBC and Wikipedia at `--scale 2`, nothing
sharper, and 5 Wikipedia images grey for lack of room (docs/m1/streaming-and-images.md,
"Responsive images"). Decided 2026-12-09: ratio 1 while paint runs at scale 1. Passing the zoom comes with rendering at it (roadmap `plat-sharp-text-hidpi`). With `--image-report` the report adds the image responses' bytes and the
heap's peak.

With `heap` the page budget is also checked against measured bytes (ADR 0030): the
page's bytes since its document started, read from the process's own allocator count. The
whole process counts, so the toolbar's browser is in the reading (small and steady next to a
page); the network threads' queued bodies are reported by `Net::held_bytes` and left out. The toolbar's browser itself has no
reading. The page budget is the engine's estimate of a page's heap (a ledger fitted on 32-bit, so a
64-bit PC holds somewhat more for the same ledger). It is a cap, not what a page uses: a page
takes what it needs up to it (RAM, below).
- **96 MB since 2026-12-09** (was 64): a page that runs scripts is laid out with the 32 MB
  `js_heap` held back, so at 64 MB only about 32 MB were left for the page and its images.
  - With responsive images, BBC News at 1280 px chooses 640 px pictures, about 1.8 MB each in
    the budget. At 64 MB 2-3 of its 23 turned grey. At 96, re-measured on 2026-12-09, all 23 show: 463 KB of images, the process heap peaking at 54 MB. The P4 config is unchanged at 23 + 0.
  - Wikipedia's Germany article was cut at 64 MB, before its scripts; it is whole at 96. The strip cache is at most
`(height + 2 margin) / 32 + 1` bands of `width x 32 x 4` bytes: 8.0 MB at 1280 x 760 in
RGB888, 4.0 MB in RGB565; it fills as the page is scrolled.

## Store

ADR 0024's store with one tier: the device's SD card is a folder on disk. Compiled code
(lazy function bodies), the HTTP cache, cookies, `localStorage` and IndexedDB go there, out
of RAM, as on the P4.
- Data folder (`--cache-dir` overrides): Windows `%LOCALAPPDATA%\embedded-browser`; Linux
  `$XDG_CACHE_HOME/embedded-browser` or `~/.cache/embedded-browser`, created 0700. In it:
  `store/` (the entries), `secret` and `lock`. The files inside are out of other users'
  reach through the folder's mode (the store's own files have the default mode).
- One process at a time: the first locks `lock` (`File::try_lock`); a second window started
  meanwhile runs without a store (its cache and storage in RAM), with a warning, since two
  `FolderStore`s over one folder would evict by indexes that do not see each other.
- `FolderStore`, one file per entry, 512 MB, at most 4096 files: bounded for the start-up
  index scan below, not for RAM (16 bytes a file, 64 KB).
- The store secret (`Config::store_secret`, which authenticates stored compiled code) is 32
  random bytes made on the first run, in `secret` (created with `create_new`, mode 0600 on
  Linux).

**One file per entry or a pack file** (owner question, 2026-12-08). `store_bench.rs` measures
the `FolderStore` against one pack file written and read the same way, on this PC's NVMe disk
in `%LOCALAPPDATA%` with Windows Defender's real-time protection on:

| Entries (MB) | Folder: put each | Folder: open (index scan) | Folder: get each | Pack: put each | Pack: get each |
|---|---|---|---|---|---|
| 1000 (28 MB) | 26.7 ms | 0.43 s | 0.96 ms | 0.37 ms | 0.17 ms |
| 5000 (142 MB) | 30.5 ms | 1.5 s | 1.06 ms | 0.85 ms | 0.08 ms |
| 20 000 (566 MB) | 33.5 ms | 100 s | 1.64 ms | 0.21 ms | 0.08 ms |

Entry sizes as a browsing cache: 60 % 3 KB, 30 % 24 KB, 10 % 200 KB. A folder put is a new
file, written, closed and renamed over the old one; the pack is one file appended to. Neither
syncs. A control at 1000 entries, run twice (the machine's load moved every figure by up to
2x): plain `fs::write` of each file 3.5 to 7.6 ms, write then rename 8 to 17 ms, the store's
own pattern (class byte and value in two writes, then rename) 28 ms, against the store's put
of 22 to 34 ms and the pack's 0.2 to 0.6 ms.

**Many small files are a problem on Windows.** A put costs about 30 ms, 30 to 150 times the
pack's, and the control puts it in per-file operations, not in `FolderStore`'s own work: each
create, write and rename of a file costs milliseconds here. Windows Defender's on-access scan
is the likely cause, not isolated (it cannot be turned off on this machine). The store is called on the DOM thread, synchronously: a page whose 60 responses
go into the HTTP cache spends about 2 s of its load writing them. Opening the store reads
every file, so start-up grows with the count (100 s at 20 000 files, with the disk cache cold
for most of them). Gets are about 1 ms against 0.1 ms. On Linux (ext4, no on-access scanner)
the per-file cost is expected to be far lower; not measured here.

**Correction (2026-12-09, docs/plat/pack-store.md, PR #160).** The figures above come from `store_bench.rs`, which calls `FolderStore` directly with the Cache class byte (`0x00`) and a value starting with `0x00` in two writes; Defender then adds about 17 ms. The app writes through `TieredStore`: a put costs **7.5 to 12 ms** there. The start-up figure is wrong the other way: a file written in this session costs 8 to 33 ms on its first open, so start-up after a session that wrote 1000 files took **8 to 20 s**, and 163 s at 5000 (the bench's own rerun gave 8 to 15 s at 1000, not 0.43 s). The 4096-file cap therefore does not keep start-up near a second; the pack store (ADR 0028) and moving writes and the start-up scan off the page thread are the remedies.

So the folder store ships as decided, bounded at 4096 files (chosen on the bench's open figure, corrected above),
and **a single-file store is worth building for the desktop**: a pack file (append, an index
in RAM or in a small side file, compaction when holes pass a share), as a `BlobStore` tier
like `FolderStore`. Writing the HTTP cache off the DOM thread (a put that does not wait for
its answer) would hide most of the cost on any tier and is the cheaper first step. Neither
is in this PR.

## Images

What becomes of the test sites' images (`--image-report`, a census of the image responses
below the HTTP cache; `--no-cache`, the `report` feature for the core's own count):

| Page | Shown | WebP | SVG | AVIF | Over `image_bytes` | PNG/GIF over `image_pixels` | Budget placeholder | Network |
|---|---|---|---|---|---|---|---|---|
| Wikipedia, Rust (programming language) | 22 | 0 | 12 | 0 | 0 | 0 | 0 | 0 |
| Wikipedia, Germany (cut at 64 MB, see Config) | 77 | 0 | 13 | 0 | 0 | 0 | 0 | 0 |
| BBC News front page | 1 | 22 | 0 | 0 | 0 | 0 | 0 | 0 |
| react.dev | 31 | 9 | 3 | 0 | 0 | 0 | 0 | 0 |

- (2026-12-21: the core decodes WebP and the desktop draws SVG files now, so `--image-report`
  counts both as decodable; only AVIF is still counted apart. The two items below describe the
  state when this was measured.)
- **WebP is the cause that shows** (BBC's photos, react.dev's): the core decodes PNG, GIF and
  JPEG; a WebP gets the grey placeholder (`RIFF` passes the image check, no decoder takes
  it). A WebP decoder is the step that fixes most of the missing images; not in this PR.
- **SVG images** (`<img src=*.svg>`, Wikipedia's icons and logos) are not drawn: the boards
  build `svg-path`, which draws inline `<svg>` paths only, not SVG files. Blitz's `svg`
  feature would (about 870 KB of code).
- None hit the desktop caps or the page budget at 64 MB, and none failed on the network. The
  image reserve of the first cut (`cost::image_reserve`, 1 MB) is a core constant; it did not
  bind on any of these pages, so it is unchanged.

## RAM

Windows 11, 1280 x 800 window, a fresh profile each run, 25 s after the start (the page in and
its scripts run), the whole process tree; private bytes (what the processes committed),
median of three runs and the range. No build ran meanwhile; every process was closed after
its run. Chrome 158, Edge 158 and Firefox (installed) with their defaults. Servo was not
measured: no servoshell is installed and running a downloaded nightly was not allowed in this
environment.

| Page | eb-desktop | eb-desktop before the web APIs | eb-desktop `--rgb565` (before, 1 run) | Chrome | Edge | Firefox |
|---|---|---|---|---|---|---|
| about:blank (toolbar, engine, empty page) | 12.3 (12.3-12.3) | 12.3 (12.3-12.3) | | | | |
| Wikipedia, Rust (programming language) | 66.7 (65.7-67.2) | 55.5 (55.0-55.9) | 52.8 | 275 (271-388) | 291 (290-352) | 766-914 (2 runs) |
| BBC News | 37.5 (34.9-38.0) | 35.6 (34.6-36.2) | 31.9 | 281 (232-404) | 317 (303-327) | 763 (645-923) |
| react.dev | 46.3 (45.9-46.9) | 36.1 (35.6-36.4) | 34.7 | 250 (250-254) | 282 (279-304) | 736 (655-1686) |

MB private. Working sets (resident) were 33, 93, 63 and 75 MB for eb-desktop (33, 81, 61 and
63 before), about 580 to 650 MB for Chrome and Edge and 850 to 1150 MB for Firefox. Chrome and Edge ran 11 to 18
processes, Firefox 11 to 21 (one Firefox run caught no process tree and is left out; Firefox
varies most, and an earlier session caught it at 83 MB before its content processes were up).
eb-desktop was re-measured on 2026-12-09 after the failure census's web APIs
(docs/js/web-apis.md), the same way, with other workers' builds running on the machine during
the first run of each page; the other browsers' columns are from the first session. The pages
now run more of their script: react.dev hydrates (+10 MB), Wikipedia's jQuery and the
MediaWiki modules on it run (+11 MB), BBC gets further (+2 MB).
These are what the pages used, not the budgets: `page_heap` and `js_heap` are caps the
engine's estimate stops at, and these runs (at the then 64 MB) stayed far under them; the
96 MB default changes no page that fit before.

The comparison is not like for like:
- **What eb-desktop left out then:** WebP and SVG images (above), so BBC showed grey boxes; some
  of BBC's script still fails (CSSOM's `<style>.sheet`, docs/js/web-apis.md), while react.dev
  hydrates since the web-API census; no GPU compositing, tabs, extensions or process
  isolation.
- **What the others spend on:** a process per site and per service, a GPU process, a JIT.
- The strip cache was not full in these runs (no scrolling); add up to 8 MB (RGB888) or 4 MB
  (RGB565) after scrolling a long page.

## Packaging

- Windows: `eb-desktop-<version>-windows-x86_64.zip`: `eb-desktop.exe` (MSVC), with the icon
  and version info as a resource, the licences and README.
- Linux: `eb-desktop-<version>-linux-x86_64.tar.gz` and `.AppImage` (appimagetool 1.9.1,
  pinned by digest), built on Ubuntu 22.04 (glibc 2.35 or newer). At run time it needs an X11
  server (libX11, libXcursor, libXrandr, libXi, libxkbcommon-x11) or a Wayland compositor
  (libwayland-client, libxkbcommon), all loaded with dlopen. Nothing else: TLS is rustls,
  fonts are built in.
- CI (`.github/workflows/desktop.yml`): on every PR and push, clippy and tests with `js`, a
  release build, a smoke test (Xvfb on Linux, the runner's session on Windows: load
  `testpages/desktop-smoke.html`, check that its script set the title and that the screenshot
  has the toolbar and a page), the packages as artifacts; on a `v*` tag, the packages are
  attached to the tag's release.

Sizes are in the workflow run's summary ("Sizes" step) of each build; the release binary is
about 26 MB on Windows (the engine, QuickJS-ng, the fonts, the public suffix list and the
Intl tables are all in it).

## Owner decisions (2026-12-08)

- ADR 0027 accepted.
- Search: DuckDuckGo Lite stays the default for text typed in the address bar (no scripts
  needed; DuckDuckGo's HTML page answered with a bot check); `--search URL` sets another
  engine, as the URL the query is appended to.
- Budgets: the 64 MB `page_heap` and 32 MB `js_heap` defaults stay (`--page-heap`,
  `--js-heap` for heavy sites; Wikipedia's Germany article needs 96). Raised on 2026-12-09
  to 96 MB `page_heap`, `js_heap` still 32 (Config, above).
- HiDPI: sharp text at fractional scales is parked; integer pixel replication stays.

## Still open

- ~~WebP (and maybe SVG files) for the desktop~~ (done: the core decodes WebP, ADR 0029; SVG files draw through Blitz's `svg` feature). AVIF is still undecoded.
- The image share: the first cut's image reserve (`cost::image_reserve`, 1 MB, at most an
  eighth of `page_heap`) is a core constant. It did not bind on any measured page: BBC's grey
  images at 64 MB were the budget's room after the JS hold, not the reserve (fixed by the
  96 MB default).
- A pack-file store tier, or puts off the DOM thread (Store, above).

## Known limits

- Window input (clicks, typing, wheel, shortcuts, resize) was tried by hand only through the
  toolbar's unit tests and the screenshot runs; the winit glue itself has no automated test.
  AltGr (Ctrl+Alt) is treated as typing, so `@` on a German layout reaches the field.
- `eb-desktop --help` prints nothing in a Windows console: the release build is a GUI program
  (`windows_subsystem = "windows"`); its output shows when piped.
- HiDPI at 2x and more is pixel replication (above); not tried on a HiDPI screen.
