# Desktop browser (Windows, Linux)

The engine as a PC browser, `eb-desktop`: a native window with the OS's title bar and frame,
back, forward, reload/stop, an address bar and the page title in the window title. The pitch
is RAM: the core that fits a page into 12 MB on the ESP32-P4, on a PC. Embedded stays the
primary target; the desktop adds to the core only what is additive and leaves every board
build unchanged. ADR 0027 holds the decisions; this file the design and the figures.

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
  (`ControlFlow::Wait`) until input, a network completion or the page's next timer.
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
  a moving segment, since the core knows "loading" and "idle", not a fraction.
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
| `page_heap` | 64 MB | 9 MB | `--page-heap MB` |
| `js_heap` | 32 MB | 1.5 MB | `--js-heap MB` |
| `document_bytes` | 16 MB | 2 MB | |
| `subresource_bytes` | 4 MB | 512 KB | |
| `image_bytes` | 8 MB | 1 MB | |
| `image_pixels` | 16 MP | 1 MP | |
| `subresources` | 512 | 128 | |
| `dom_nodes` | 200 000 | 20 000 | |
| `script_bytes` | 4 MB | 512 KB | |
| `strip_margin` | half the window's height | one screen | `--strip-margin PX` |
| Pixel format | RGB888 | RGB565 | `--rgb565` |
| Store | user cache folder, 512 MB, 4096 files | SD, then flash | `--cache-dir`, `--cache-size MB`, `--no-cache` |
| Scripts | on | on | `--no-js` |
| User agent | `DEFAULT_USER_AGENT` | the same | `--user-agent` |

The page budget is the engine's estimate of a page's heap (a ledger fitted on 32-bit, so a
64-bit PC holds somewhat more for the same ledger); 64 MB keeps every measured page whole
while still bounding what one page can take. The strip cache is at most
`(height + 2 margin) / 32 + 1` bands of `width x 32 x 4` bytes: 8.0 MB at 1280 x 760 in
RGB888, 4.0 MB in RGB565; it fills as the page is scrolled.

## Store

ADR 0024's store with one tier: the device's SD card is a folder on disk. Compiled code
(lazy function bodies), the HTTP cache, cookies, `localStorage` and IndexedDB go there, out
of RAM, as on the P4.
- Folder: Windows `%LOCALAPPDATA%\embedded-browser\store`; Linux
  `$XDG_CACHE_HOME/embedded-browser/store` or `~/.cache/embedded-browser/store`.
- `FolderStore`, one file per entry, 512 MB, at most 4096 files: bounded for the start-up
  index scan below, not for RAM (16 bytes a file, 64 KB).
- The store secret (`Config::store_secret`, which authenticates stored compiled code) is 32
  random bytes made on the first run, in `embedded-browser/secret` (mode 0600 on Linux; the
  per-user folder on Windows).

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
syncs.

**Many small files are a problem on Windows.** A put costs about 30 ms, 30 to 150 times the
pack's, almost all of it per-file work (create, close, rename; Defender scans each new file on
close), and the store is called on the DOM thread, synchronously: a page whose 60 responses
go into the HTTP cache spends about 2 s of its load writing them. Opening the store reads
every file, so start-up grows with the count (100 s at 20 000 files, with the disk cache cold
for most of them). Gets are about 1 ms against 0.1 ms. On Linux (ext4, no on-access scanner)
the per-file cost is expected to be far lower; not measured here.

So the folder store ships as decided, bounded at 4096 files to keep start-up near a second,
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
| Wikipedia, Germany | 77 | 0 | 13 | 0 | 0 | 0 | 0 | 0 |
| BBC News front page | 1 | 22 | 0 | 0 | 0 | 0 | 0 | 0 |
| react.dev | 31 | 9 | 3 | 0 | 0 | 0 | 0 | 0 |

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

Windows 11, 1280 x 800 window, fresh profile each run, 25 s after the start (the page loaded
and its scripts ran), the whole process tree; private bytes (what the processes committed)
and working set (resident). Chrome 158, Edge 158 and Firefox (installed) with their defaults.
Servo was not measured: no servoshell is installed and running a downloaded nightly was not
allowed in this environment.

| Page | eb-desktop | eb-desktop `--rgb565` | Chrome | Edge | Firefox |
|---|---|---|---|---|---|
| about:blank (toolbar, engine, no page) | 12.4 / 33 | 10.3 / 32 | | | |
| Wikipedia, Rust (programming language) | 55.8 / 81 | 53.0 / 78 | 328 / 718 | 204 / 522 | 663 / 836 |
| BBC News | 38.3 / 63 | 32.7 / 59 | 269 / 614 | 210 / 522 | 618 / 869 |
| react.dev | 36.6 / 65 | 33.9 / 61 | 269 / 626 | 309 / 709 | 677 / 860 |

MB, private / working set. Chrome and Edge ran 11 to 15 processes, Firefox 10 to 12 (one
earlier Firefox run caught only 3 processes at 83 MB on Wikipedia, before its content
processes were up; the table has the second set). The comparison is not like for like:
- **What eb-desktop leaves out:** WebP and SVG images (above), so BBC shows grey boxes; much
  of react.dev's and BBC's script fails on missing APIs (`matchMedia`, `IntersectionObserver`
  and others are stubs; React hydration throws), so their pages are the server's HTML and CSS,
  which render well; no GPU compositing, no tabs, no extensions, no process isolation.
- **What the others spend on:** a process per site and per service, a GPU process, a JIT.
- The strip cache was not full in these runs (no scrolling); add up to 8 MB (RGB888) after
  scrolling a long page.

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

SIZES

## Open decisions for the owner

- HiDPI: integer pixel replication now; sharp fractional scaling needs a scale in the core.
- WebP (and maybe SVG files) for the desktop: a decoder dependency and its RAM and code size.
- The search engine for text typed in the address bar: DuckDuckGo Lite now (no scripts;
  DuckDuckGo's HTML page answered with a bot check).
- The default `page_heap` (64 MB) and `js_heap` (32 MB): lean, but a heavy single-page app
  may need more (`--page-heap`, `--js-heap`).
