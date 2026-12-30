# M1: read the page while it downloads, and decode images at display size (design)

Date: 2026-12-01. Roadmap node `eng-design-streaming-images`. Status: plan accepted by the owner on 2026-12-01 ([Owner decisions](#owner-decisions-2026-12-01)). Measure first, then design; no production code. Measured on main `b165523` (Blitz fork `97958da9`) with scratch patches that are not on any branch. wasm32-wasip1 under Node, MiB written as MB, as in docs/m1/heap.md and truncate.md. ADR: [0014](../adr/0014-cut-documents-and-scaled-images.md) (Accepted).

## Short answer

- **A. Streaming parse: build the cheap slice now, the stream later if at all.**
  - **Holding the whole body costs no peak.** On every page measured, the parse phase (body included) peaks below the later phases: by 3.5-6 MB on Wikipedia, 0.1-0.7 MB on the light generated `heap-cap-hidden`. The body is freed before styling, so it never sets the engine peak.
  - **Dropping the body from the parse stop** (the `html.len()` term) changes what is shown on none of the 32 P4 pages and on one S3 page: bigpage cut at 512 KB, 265 → 335 KB.
  - **The real losses are refusals.** A page over `document_bytes` gets a placeholder:
    - P4 (2 MB): 4 of 18 fetched pages (Wikipedia Obama, Moon, Trump, United States);
    - S3 (512 KB): 10 of 18 fetched pages, bigpage and 6 of the 9 generated gate pages.
  - **Slice A1, a `Request::truncate` flag:** adapters stop reading at `max_bytes` and return what they have, marked truncated. Those pages are then cut instead of refused: 247-305 KB of the four P4 articles at 9.2-9.8 MB, and 51-86 KB of the S3 articles. The download stops at the limit, and the body stays in RAM as today (which, above, costs no peak). About 200 lines, no fork change.
  - **On the S3, A1 needs a fix first:** its `page_heap` of 3 MB lets pages reach 4.3-4.9 MB against the 4 MB tier, and refused pages (0.5 MB today) would join them.
  - **Full streaming** (push parse, bounded buffer, stop the download at the parse stop) would add the saved download (1.2-1.6 MB per long Wikipedia article on the P4, 355-406 KB on the S3) and parse-during-download time. Its price: a fork entry point, a new stream kind on `Net`, streaming gzip and an appendable `BlobStore`. It is designed below, but recommended only after A1, and only if H1 shows load time on real Wi-Fi to be worth it.
- **B. Images at display size: yes, and it pays more than A.**
  - **A photo over 1 MP is a grey box today,** even on the P4 (`image_pixels`): a 1280 x 853 JPEG is. An image over 1 MB encoded (256 KB on the S3) is not shown at all. The APOD archive pages lose 11-15 MP each, in 4-5 grey boxes over the pixel cap and 7 over the ledger.
  - **Images cost about twice what the ledger charges.**
    - Today's decode peaks at 7 B per pixel, not 4: `image` decodes JPEG and PNG to RGB (3 B/px), and Blitz copies that to RGBA (4 B/px) while the RGB buffer is alive. vello_cpu then keeps a premultiplied copy (4 B/px) of every image the band draws.
    - Measured: one 1200 x 800 JPEG (0.96 MP) adds 7.36 MB to an empty page's peak, 8.0 B per pixel, against a ledger charge of 3.7 MB.
    - The APOD archive pages, shown whole on the P4, peak at 11.4-11.96 MB of the 12 MB cap. This is a defect today, independent of B.
  - **Slice B1:** the core decodes only the images that would get a placeholder, at 1/2, 1/4 or 1/8 scale: JPEG with `jpeg-decoder` (DCT scaling), PNG and GIF with the `png` and `gif` crates row by row. It hands Blitz the pixels with their intrinsic size (a fork patch: layout keeps the intrinsic size, paint scales).
    - PNG and GIF images that fit today keep today's path bit for bit.
    - Full-size JPEGs move to the new decoder, so their pixels may differ by rounding. No golden has a JPEG, so the goldens do not change.
    - jpeg-decoder replaces zune-jpeg rather than joining it. By a wasm proxy that makes the build about 80 KB smaller, against the S3's 89 KB of room.
  - **Progressive JPEG and interlaced PNG** need whole-image working memory, about 3 B per source pixel. That is charged from the header, and over budget they keep the placeholder.

## A. Streaming parse

### Today

- `Engine::open_document` gets the whole body (`Net` buffers it, up to `Limits::document_bytes`: 2 MB on the P4, 512 KB on the S3 board). Over the limit it is a placeholder page: `NetError::TooLarge` from the adapter, or the length check in `open_document`.
- The parse runs in 0.5-1 KB chunks (fork `from_html_until`) and stops at the first of:
  1. `dom_nodes`;
  2. `style_cost + step + max(CSS reserve, html.len())` reaching `page_heap`: the bytes are live during the parse and freed before the sheets arrive, so the larger of the two is held back;
  3. the read-ahead limit `parse_ahead`.
- The body is freed when `on_document` returns, before the first style and cut, so it is live only during the parse.
- If the parse stopped, the unparsed rest is scanned for `<script`, and a hit turns the page's scripts off (docs/js/j2-design.md section 2, step 3).

### Measurements

Scratch switches on `heap-cap-page` (a scratch worktree from `b165523`, not pushed):
- `--stream-parse` drops term 2's `html.len()`: the streamed case, where only a bounded buffer is live.
- `--cut-doc` makes `FileNet` read only the first `max_bytes` of a larger file instead of failing with `TooLarge` (slice A1).
- `--s3` applies the `boards/s3-qemu-browser` config: 800 x 480, `strip_margin` 64, `document_bytes` 512 KB, `subresource_bytes` and `image_bytes` 256 KB, `image_pixels` 800 x 480, 32 subresources, `dom_nodes` 5000, `page_heap` 3 MB.
- Runs are uncapped (`--cap-mb 200`), so the peaks are what the page needs, not where a cap aborted it. The tool also prints which stop ended the parse, its byte offset, how many `<script` follow it, and the image placeholders by cause.

**Pages:**
- the corpus: dashboard, article, links, bigpage, textpage;
- the nine generated `heap-cap-*` gate pages;
- 18 fetched with `testpages/fetch.sh` on 2026-12-01:
  - Wikipedia: ESP32, Home automation, Python, Einstein, WWI, WWII, Moon, Obama, Trump, United States, Hubble Space Telescope;
  - HN front, MDN Array, the Bash manual, the Wikimedia Commons main page;
  - three APOD pages (ap240101, ap230615, ap220712), which are photo pages with a 31-image archive strip.

**A1. Which stop ends the parse**

| page set | P4 | S3 |
|---|---|---|
| dashboard, article, links, bigpage | none (shown whole) | dashboard, article, links: none; bigpage: refused |
| textpage | none (cut at style time) | read-ahead at 36 KB |
| generated gate pages (9) | read-ahead | read-ahead on the 3 under 512 KB; 6 refused |
| Wikipedia over 900 KB (9 fetched) | read-ahead at 392-521 KB (4 of them are refused before that) | refused (all) |
| Wikipedia ESP32, Home automation; Commons, MDN, APOD | none | term 2 at 77-169 KB: the parse bound plus, where a sheet is linked, the 1.25 MB CSS reserve (APOD links none; its stop is the same with and without `html.len()`) |

- **The `html.len()` term:** it binds only where the body is larger than the 1.25 MB CSS reserve (or there is no linked sheet) and the read-ahead has not stopped the parse first. That happened on none of the P4 pages: every page over 1.25 MB stops on the read-ahead at 392-521 KB. On the S3 it happened once, on bigpage cut at 512 KB (it has no linked sheet, so no reserve): 265 KB shown with the term, 335 KB without, at 4.88 and 4.82 MB.
- **Peaks**, parse phase (body included) against the run's engine peak:
  - P4, Einstein (1.8 MB body) 5.13 against 9.51 MB; WWII 5.40 against 9.87; ESP32 3.37 against 9.50; bigpage 5.55 against 10.09; heap-cap-hidden 2.97 against 3.64;
  - S3, ESP32 1.50 against 4.26; heap-cap-hidden cut at 512 KB 1.27 against 1.41.
  - So the body never sets the engine peak, and streaming would not lower the engine peak of any page measured.

**A2. Pages over `document_bytes`, refused today.** "Cut" is A1: the first 2 MB (P4) or 512 KB (S3) read and parsed. KB shown, engine peak in MB.

| page | HTML KB | P4 today | P4 cut | S3 today | S3 cut |
|---|---|---|---|---|---|
| Wikipedia Trump | 3114 | refused | 258, 9.24 | refused | 68, 3.54 |
| Wikipedia United States | 2942 | refused | 305, 9.82 | refused | 70, 3.64 |
| Wikipedia Obama | 2672 | refused | 278, 9.56 | refused | 72, 3.68 |
| Wikipedia Moon | 2107 | refused | 247, 9.37 | refused | 63, 3.55 |
| Wikipedia WWII | 2031 | 316, 9.87 | same | refused | 86, 3.79 |
| Wikipedia Einstein | 1822 | 291, 9.51 | same | refused | 65, 3.53 |
| Wikipedia WWI | 1680 | 304, 9.31 | same | refused | 68, 3.49 |
| Wikipedia Hubble | 1636 | 273, 9.54 | same | refused | 66, 3.59 |
| Bash manual | 1016 | 159, 8.17 | same | refused | 51, 3.17 |
| Wikipedia Python | 982 | 289, 9.22 | same | refused | 58, 3.78 |
| bigpage | 640 | all, 10.09 | same | refused | 265, 4.88 |
| heap-cap-truncated | 1712 | 166, 8.51 | same | refused | 54, 3.13 |
| heap-cap-prose | 1602 | 220, 9.42 | same | refused | 72, 3.59 |
| heap-cap-pre | 1355 | 63, 6.32 | same | refused | 31, 3.40 |
| heap-cap-grid | 886 | 75, 9.70 | same | refused | 24, 3.20 |
| heap-cap-hidden | 704 | 146, 3.64 | same | refused | 48, 1.41 |
| heap-cap-oversized | 526 | 53, 8.26 | same | refused | 17, 2.97 |

- On the P4 the cut pages land where other cut articles do (9.2-9.8 MB, under the 12 MB gate).
- On the S3 every cut page is at 3.1-3.8 MB, except bigpage at 4.88.

**A3. The S3**

- **Refusals:** the S3 refuses 10 of the 18 fetched pages (every one over 512 KB), bigpage and 6 of the 9 generated pages. A1 shows the first 51-86 KB of each article instead.
- **Finding: the S3 bound is not 4 MB.** The S3 config's `page_heap` of 3 MB bounds 2.0 + 3 = 5 MB, not the 4 MB tier that README and heap.md quote. Measured at the S3 config, without A1:
  - ESP32 4.26 MB (56 KB shown);
  - the Commons main page 3.86;
  - Home automation 3.97.

  With A1: bigpage 4.88 and five articles at 3.6-3.8 MB.
- **Why the gate misses it:** the heap-cap gate's "S3 tier" column runs the P4 config, so it does not see this.
- **Hence chunk A0 before A1 on the S3:** gate the S3 config itself at 4 MB, and lower its `page_heap` (or its fixed part, which is smaller at 800 x 480) until every row passes.

**A4. Download saved by stopping at the parse stop** (full streaming, over A1)

| page | HTML KB | A1 reads, P4 KB | parse stop, P4 KB | saved, P4 KB | A1 reads, S3 KB | parse stop, S3 KB | saved, S3 KB |
|---|---|---|---|---|---|---|---|
| Wikipedia Trump | 3114 | 2048 | 449 | 1599 | 512 | 114 | 398 |
| Wikipedia United States | 2942 | 2048 | 521 | 1527 | 512 | 135 | 377 |
| Wikipedia Obama | 2672 | 2048 | 449 | 1599 | 512 | 134 | 378 |
| Wikipedia WWII | 2031 | 2031 | 507 | 1524 | 512 | 157 | 355 |
| Wikipedia Einstein | 1822 | 1822 | 464 | 1358 | 512 | 113 | 399 |
| Wikipedia Hubble | 1636 | 1636 | 405 | 1231 | 512 | 106 | 406 |
| Bash manual | 1016 | 1016 | 159 | 857 | 512 | 53 | 459 |
| Wikipedia ESP32 | 347 | 347 | (whole) | 0 | 347 | 77 | 270 |

- **On the P4,** a long Wikipedia article downloads 1.4-2 MB of which the parse reads 0.4-0.5 MB.
- **At an assumed 1-2 MB/s of Wi-Fi throughput,** that is 0.6-1.6 s per article. A guess until H1; the page's own parse, style and layout take longer than that on the device anyway.
- **Bytes, gzip and the cache:** the figures are decoded bytes. Over gzip the wire carries about a quarter of them. A cached page is not downloaded at all.

**A5. Scripts after the parse stop**

- **Every Wikipedia page whose parse stopped** has `<script` after the stop: all 9 on the P4 and all 11 on the S3 (MediaWiki puts its loader at the end of the body). So the rule "a body cut by the download counts as a dropped script" turns off scripts on no page where today's scan keeps them on. That covers A1, where the parse rarely reaches the truncation, and A2, which stops at the parse stop.
- **One exception, for A2 only:** MDN Array on the S3 stops at 105 KB with all its scripts (at 0-88 KB) before the stop and none after. Today its scripts can run; under A2's rule they would not. The other pages with scripts after their stop are APOD (33 on the S3) and the Commons page (2); only the generated pages and the Bash manual have none.

### Design

#### Slice A1: cut instead of refuse

- **API:** `Request::truncate: bool` (the struct is `non_exhaustive`, so it is additive) and `Response::truncated: bool`. With `truncate`, an adapter that reaches `max_bytes` stops reading, closes the connection and returns the bytes it has with `truncated` set, instead of `TooLarge`. Adapters that ignore the flag still return `TooLarge`, and the page is refused as today.
  - `FileNet::read`: read the first `max_bytes`.
  - `SimNet`: `ureq`'s body reader with a limit (`take`).
  - `EspNet::http`: break out of the read loop at the limit and return the body. Its `content-length` pre-check is skipped under the flag.
- **Set by:** the engine, on document requests only (`load`, `back`, navigations). Subresources keep `TooLarge`: a cut stylesheet or image is worse than none.
- **Wire layer:** `encoding::decode` on a truncated gzip or deflate body returns the output so far: `miniz_oxide`'s `DecompressError` carries it (`output`) for `FailedCannotMakeProgress`. Without `truncated`, that stays an error, as today. The decoded cap (`max_bytes`, enforced while inflating) gets the same treatment: past it, return the first `max_bytes` and set `truncated`. Redirects and cookies are unchanged: a `3xx` has no body.
- **Cache:** `CacheNet` never stores a truncated response, so `back()` and the stale copy refetch such a page. That is today's behaviour for those pages (they were refused, so never stored).
- **Engine:**
  - `open_document` drops its length check; `on_document` no longer maps `TooLarge` to a placeholder for a truncating request.
  - A truncated body whose parse did not stop is cut where the bytes end: `PageCut::parsed` is set to the body's length, so the cut ends on the last whole block (`cost::last_block`, as for a parse stop) and the note is appended.
  - **The note's total:** the length is unknown. The note says "showing the first N KB" without "of M KB" when the body was truncated, and keeps "of M KB" when the whole body arrived. `Content-Length` is not used: it is the encoded length under gzip.
  - **Scripts:** a truncated body counts as a dropped script (scripts off), the same rule as a parse stop with a `<script` in the rest. A5 shows that this changes no page measured.
  - `LoadStatus`: `Loaded`, not `Failed`: the page is cut short by the device, as for a page cut by the ledger.
- **Built (chunk A1):** as designed, with these calls. `FileNet::read_with(url, max_bytes, truncate)` beside `read`. The decoder is `encoding::decode(.., truncate, input_cut)`: `miniz_oxide`'s `decompress_to_vec_*` pads a failed run's output with zeros, so `encoding.rs` runs the inflate loop itself and returns the bytes decoded; "deflate" picks zlib or raw by its header instead of retrying after an error. A cut stream that turns out complete (only the gzip trailer missing) clears `truncated`. The engine also cuts a body over `document_bytes` that an adapter returned whole (`data:` URLs, a `Net` that ignores the flag), so `LoadStatus::Failed` for size remains only for an adapter that answers `TooLarge`. `CacheNet` drops the stored copy of a URL whose new reply is truncated. `heap-cap` lost its stand-in `CutNet` and has a `bigdoc` row (3 MB).
- **What it does not do:** the body is still in RAM during the parse, and the download still runs to `document_bytes` when the parse stops earlier.
- **Size:** about 200 lines with tests, three adapters, no fork change.

#### Full streaming (later, optional)

The same outcome as A1, plus the download stops where the parse stops and the parse runs while the bytes arrive. Each point below was asked for in the brief.

- **Push parse in the fork.** `from_html_until` takes the whole `&str`. The parser borrows a `DocumentMutator` that borrows the document, so it cannot live across ticks as it is.
  - New entry: `HtmlStream::new(config)`, `feed(&mut self, bytes: &[u8], stop) -> bool` and `finish(self) -> (HtmlDocument, bool)`. It owns the document and the html5ever parser. The sink keeps the mutator's deferred state (eager ops, style nodes, forms) and opens a `DocumentMutator` per batch instead of holding one, so there is no self-reference. Estimated at 150-250 lines in blitz-html and blitz-dom.
  - **No layout per chunk.** `feed` only builds the tree. Style, the cut and layout run once, after the parse, as today.
  - **Same stops as today:** `feed` keeps up to two chunks of input (1 KB) and cuts its internal chunks at the same offsets `from_html_until` uses, so the stop falls on the same byte whatever sizes the network delivers. Goldens and the heap gate then do not depend on the delivery.
  - **UTF-8:** `feed` holds back an incomplete trailing sequence (up to 3 bytes) for the next call, and replaces invalid bytes as `from_utf8_lossy` does today. There is no charset sniffing today, and there is none here.
  - `from_html_until` becomes `HtmlStream` fed once, so the whole-body path and the stream share one code path.
- **On `Net`: a new `StreamKind::Body`** on #39's `open`.
  - Any method and body. `Open` carries the status and headers, then `Data` chunks, then `Closed`.
  - **Wire layer:** unlike EventSource, a body stream is not forced `same_origin` (a navigation may be redirected anywhere), carries `Accept-Encoding`, and is decoded as it arrives. Redirects reuse the EventSource path (`reopen` and `follow`: method and body rules per status, `Authorization` dropped across origins); each hop's `set-cookie` goes to the jar under the hop's URL, as today. The final URL is the wire's: it knows each hop's request.
  - **Decoding:** gzip and deflate through `miniz_oxide::inflate::stream` (`InflateState`, about 43 KB with its 32 KB window, freed with the stream). The gzip header is parsed once 10+ bytes are in.
  - **Flow control:** the `Net` trait has no pause. The contract becomes: an adapter keeps at most 32 KB of undelivered `Data` per body stream and stops reading the socket until `poll_stream` takes it (TCP flow control does the rest). The engine parses what it drained in the same tick, up to 32 KB per tick, and leaves the rest queued.
    - Head-of-line blocking: `poll_stream` yields every stream in arrival order, so leaving a document's data queued would stall other streams. During a document load there are none: the old page's scripts and streams are dropped when the navigation starts.
  - **Fallback:** `open` returns `None` on an adapter without body streams, and the engine falls back to `fetch` with `truncate` (A1). The `Net` default is `None`, so existing adapters keep working.
  - **EspNet:** body streams on its workers. A worker that holds a document stream is busy until the stream closes, so with the default 2 workers one is left for stylesheets and images, which the parse now discovers while the document is still arriving. Recommended: 3 workers (one more 24 KB PSRAM stack; TLS buffers only while a request runs). `cancel` must stop a running read (today a request in flight runs to its end).
- **Stopping the download:** when the parse stops, the engine closes the stream.
  - **Scripts:** the rest is not known, so the page counts as having dropped a script (scripts off), as in A1.
    - The alternative is to read on, discarding, until a `<script` shows up. On Wikipedia that is the whole page: the first `<script` after the stop is in the last 20-30 KB (Einstein at 1808 of 1822 KB, Trump at 3085 of 3114). So reading on would cost all the download that streaming saves, on every article.
    - What the rule costs: one page measured, MDN Array on the S3, whose scripts would run today and would not under A2 (A5).
    - Recommended: the rule (scripts off), accepting the loss on pages shaped like MDN on the S3.
  - **The note's total:** unknown, as in A1.
- **HTTP cache, back() and the stale copy** all read a stored whole body.
  - `BlobStore` cannot append: `put` replaces a value whole. Spooling needs two defaulted methods, `append(key, bytes)` and `get_range(key, offset, len)`. The defaults go through `get` and `put`, so existing stores stay correct, only slow. `FolderStore` and the board's SD store implement them natively.
  - **Spooling is storage as a cache, not swap (ADR 0010):** the body goes to the store as it arrives, written in 32 KB pieces from the DOM thread, and a hit is read back in ranges and fed to the parser, so a cached page does not need its body in RAM either.
  - **Partial entries:** a download stopped at the parse stop is stored with a `complete` flag cleared and its length. It serves `back()`, the stale copy and fresh hits as a truncated body: the parse stops at the same place on the same device, or earlier if less room is left (for example with the JS reservation). A partial entry is never revalidated into a complete one.
  - Without a store (`NoStore`), back refetches, as today.
- **Size:** fork entry 150-250 lines; core 600-900 lines (stream kind, wire decode, engine state machine, cache spool, `BlobStore` methods, adapters).

### What A would gain, in numbers

| | today | A1 | full streaming |
|---|---|---|---|
| pages over `document_bytes` | placeholder | first part shown | same as A1 |
| download of a page cut at the parse stop | whole body up to the limit, or refused | up to `document_bytes` | up to the parse stop (A4) |
| body in RAM during the parse | up to `document_bytes` | same | 32 KB buffer, 43 KB gzip window |
| engine peak | set by style, layout and raster | unchanged (the parse never sets it) | unchanged |
| time to first frame | download, then parse | same | parse overlaps the download |
| `back()` and stale copy of such a page | none | none (not stored) | from a partial entry |

## B. Images at display size

### Today

- **Path:** `Engine::deliver` checks the encoded size (`image_bytes`: 1 MB on the P4, 256 KB on the S3), the header's pixel count (`image_pixels`: 1 MP on the P4, 800 x 480 on the S3) and the ledger (4 B per pixel). Past any of them it hands Blitz a 1 x 1 grey PNG. Otherwise it hands Blitz the encoded bytes, and Blitz's `ImageHandler::parse` (fork `97958da9`, `blitz-dom/src/net.rs`) decodes them on the DOM thread: `ImageReader::decode()` then `into_rgba8()`. Over `image_bytes` the adapter already failed with `TooLarge`, so the image is not shown at all, not even as a grey box.
- **Where pixels go:** `RasterImageData { width, height, data }` is the decoded size. Layout reads it as the intrinsic size (`layout/mod.rs`), paint as the object size for `object-fit` and as the image's pixel size (`render.rs` `draw_image` and `to_peniko_image`, `background.rs` `draw_raster_image_layer`). So a smaller decode today would also lay out smaller.
- **vello_cpu's copy:** the renderer (one instance since #41, resized, not rebuilt) keeps a premultiplied copy of each image the last band drew (`ImageCacheConfig { max_bytes: 0 }`). While a band crosses an image, that is a second 4 B per pixel that the ledger does not charge. Since #41 the renderer outlives a canvas resize but not a navigation; the cache's rule is unchanged.
- **Measured, one image:** a page with one 1200 x 800 baseline JPEG (0.96 MP, 117 KB, just under the P4's pixel cap) peaks at 7.87 MB; the same page without it at 0.51 MB. The image costs 7.36 MB, 8.0 B per pixel, where the ledger charges 3.7 MB. That is the raster: RGBA plus vello's premultiplied copy is 8 B/px (7.32 MB); the decode transient (7 B/px, B1 below, plus the encoded bytes) is about 6.5 MB.
- **Animated GIF:** `decode()` returns the first frame only (measured: byte-identical to the `gif` crate's frame 1 of 7). Blitz shows a still image.

### Measurements

**B1. Decode cost** (`imgbench`, wasm32 under Node; peak is heap above the encoded bytes, in 10^6 bytes in this table; time is best of 3 and only relative, see below).

| image | today's path: peak (ms) | per pixel | jpeg-decoder 1/2 | 1/4 | 1/8 |
|---|---|---|---|---|---|
| JPEG 1280 x 853 (1.1 MP), baseline | 7.64 MB (35) | 7.0 B | 1.25 MB (14) | 0.33 MB (10) | 0.14 MB (9) |
| JPEG 2400 x 1600 (3.8 MP), baseline | 26.9 MB (109) | 7.0 B | 4.34 MB (38) | 1.10 MB (27) | 0.30 MB (20) |
| JPEG 3820 x 2964 (11.3 MP), baseline | 79.3 MB (363) | 7.0 B | 17.0 MB (211) | 4.27 MB (136) | 1.08 MB (118) |
| JPEG 1280 x 853, progressive | 7.64 MB (52) | 7.0 B | 4.57 MB (43) | 3.64 MB (28) | 3.41 MB (26) |
| JPEG 4262 x 2841 (12.1 MP), progressive | 84.8 MB (609) | 7.0 B | 50.2 MB (469) | 39.9 MB (350) | 37.4 MB (314) |
| PNG 1800 x 1300 (2.3 MP), rows, box filter | 16.4 MB (83) | 7.0 B | 2.64 MB | 0.88 MB | 0.44 MB |
| PNG 1600 x 1067, Adam7 interlaced | 11.95 MB (116) | 7.0 B | whole-image decode: 5.41 MB (3 B/px), then scale | | |
| GIF 596 x 503, 7 frames | 1.54 MB (7) | 5.1 B | | | |

- **7 B per pixel today** while decoding, for every format: the decoder's RGB (3 B/px) and the RGBA copy (4 B/px) are alive at once. At raster time vello's copy makes it 8 B/px, which sets the peak; the ledger charges 4.
- **A defect today, independent of B:** a 1 MP image is under-charged by about 4 MB, four times the 1 MB margin. The three APOD archive pages, shown whole on the P4, peak at 11.43-11.96 MB uncapped, against the 12 MB gate (their 16-17 shown images pass the ledger at 4 B/px). Suggested roadmap defect, fixed in B1a: either charge 8 B/px for every image, or keep 4 B/px per image and reserve the extra 4 B/px for the images one band can draw at once (vello keeps only the last band's images; one image decodes at a time). A flat 8 B/px would halve what image-heavy pages show, so B1a decides between the two by measuring the gate and the APOD pages.
- **Scaled baseline JPEG** (jpeg-decoder's DCT scaling) needs little more than its output (RGB, 3 B/px of the scaled size): 1/4 of 11 MP is 4.3 MB against 79 MB today.
- **Progressive JPEG** keeps every coefficient (about 3 B per source pixel at 4:2:0) whatever the scale: 37 MB for 12 MP at 1/8. It is charged from the header, and a 1 MP progressive JPEG (3.4 MB at 1/8) fits the P4.
- **PNG rows:** `png`'s `next_row` with a box filter needs the output plus a row. Interlaced PNG yields the seven passes as sub-images, so it needs a whole-image buffer (3 B/px) or a pass-aware filter; the first slice charges the buffer.
- **Time:** scaling saves the IDCT and output, not the entropy decode: 11 MP takes 118 ms at 1/8 against 363 ms in full (wasm on the host). On the P4 that is roughly 10-20 times longer (truncate.md's host-to-device factor, an estimate until H1): a 1 MP JPEG is about 0.35-0.7 s of the DOM thread, a 4 MP one at 1/2 about 0.4-0.8 s.

**B2. Code size** (proxy: wasm32, `opt-level = "s"`, fat LTO, stripped; KB of 1000 bytes in this table). Each binary decodes an image through `image` to RGBA, so the PNG and GIF code the engine keeps is in all three.

| build | wasm32 | delta |
|---|---|---|
| `image` 0.25 with `png`, `gif` (what stays) | 237.8 KB | base |
| plus `jpeg` (today: zune-jpeg, moxcms, the JPEG glue) | 383.0 KB | +145.2 KB |
| plus `jpeg-decoder` 0.3 instead (no default features) | 303.0 KB | +65.2 KB |

- The S3 js image has about 89 KB left; zune-jpeg alone is about 82-85 KB of it on Xtensa (docs/m0/esp-build-results.md).
- **Replace, not add:** beside zune-jpeg, jpeg-decoder would take about three quarters of the S3's room by this proxy. Instead of it, the proxy says the JPEG path shrinks by about 80 KB. So the `image` crate's `jpeg` feature is turned off and the core decodes every JPEG itself, full size where it fits and scaled where not. JPEG headers for `image_pixels` then come from jpeg-decoder's `read_info`.
- The Xtensa number is chunk B1a's gate; wasm is only a proxy. The 89 KB predates the table-driven JS bindings that landed on main after `b165523`, so the S3's room has likely moved: B1a re-reads replace against add from the size gate.
- **Goldens:** the corpus has PNG images only (article, bigpage: data URIs), so a different JPEG decoder changes no golden. Full-size JPEGs on fetched pages may differ by rounding (IDCT and chroma upsampling).
- **Cost of the swap at full size:** jpeg-decoder is slower than zune-jpeg at 1/1 (1 MP: 44 against 35 ms; 11 MP: 508 against 363 ms, wasm on the host) and also returns RGB, so a full-size decode still peaks at 7 B/px until the RGB-to-RGBA step is done in place.

**B3. What placeholders cost today**

| page | images | shown | placeholder: pixel or ledger cap | not shown: over `image_bytes` | undecodable (SVG, WebP) |
|---|---|---|---|---|---|
| corpus (article 3, bigpage 6) | 9 | 9 | 0 | 0 | 0 |
| hn-front | 2 | 1 | 0 | 0 | 1 |
| Commons main page | 21 | 17 | 0 | 0 | 4 |
| Wikipedia ESP32, Home automation, Python | 14, 25, 11 | 6, 17, 8 | 3, 3, 0 (ledger) | 0 | 5, 5, 3 |
| Wikipedia Einstein, WWI, WWII, Hubble | 34, 21, 36, 37 | 11, 12, 16, 7 | 21, 6, 17, 26 (ledger) | Hubble 1 (a 2 MB GIF) | 2-3 each |
| Wikipedia Moon, Obama, Trump, USA (with A1) | 29, 19, 15, 26 | 9, 8, 6, 12 | 16, 8, 6, 11 (ledger) | 0 | 3-4 each |
| APOD ap240101, ap230615, ap220712 | 29, 29, 30 | 16, 16, 17 | 5, 4, 5 (pixels) + 7 each (ledger); 11-15 MP lost per page | 1, 2, 1 | 0 |
| APOD pages on the S3 (cut at 166 KB) | 7-8 | 4-5 | 2 (pixels) | 1 | 0 |
| one photo per page: 1280 x 853 JPEG, 135 KB (baseline or progressive) | 1 | 0 | 1 on both tiers (pixels: 1.09 MP over 1 MP) | | |
| 2400 x 1600 JPEG, 397 KB | 1 | 0 | P4: 1 (pixels) | S3: 1 (over 256 KB) | |
| 3820 x 2964 JPEG, 2.4 MB | 1 | 0 | | 1 | |
| 1800 x 1300 PNG, 3 MB | 1 | 0 | | 1 | |
| 596 x 503 animated GIF, 1.15 MB | 1 | 0 | | 1 | |

- "Images" counts the requests the kept part of the page made; images after the cut are never requested. `testpages/fetch.sh` fetches `<img src>` only, and Wikipedia's `src` is the 1x thumbnail, so `srcset` and lazy-loaded images are not counted.
- **Photos lose to the pixel cap:** APOD's main pictures (2032 x 2048, 2048 x 2048, 2048 x 1365) and its 1920 x 1080 archive frames are over 1 MP. Every photo site or blog that serves its picture at 1280-2400 px does the same.
- **Wikipedia loses to the ledger:** at the cut, its thumbnails are each small but together over the room left (6-26 per article). A scaled image costs a quarter or less, so B1b shows many of them, at lower resolution.
- **The honest charge comes first:** with images charged at about 8 B/px (B1a), more images go over the ledger than today, and the APOD peaks fall from 11.4-12 MB. B1b's scaling then wins them back at a quarter of the cost.
- **Over `image_bytes`:** Wikipedia's animated GIFs (543 KB to 2 MB, 250 px wide) and APOD's 1 MB picture. Scaling does not help them, since the bytes are never fetched.

### Design

- **Golden rule:** scaling applies only where today shows a placeholder: over `image_pixels`, or over the ledger. Every image shown today is shown at full size: PNG and GIF through today's path bit for bit, JPEG through jpeg-decoder (B2: possibly a rounding difference, no golden affected).
- **Scale:** the largest of 1/2, 1/4 and 1/8 at which the image's output fits under `image_pixels` and the ledger's room, charging encoded bytes, working memory and output. None fits: the placeholder, as today.
  - **Just over the cap:** a 1280 x 853 photo (1.09 MP) halves to 640 x 427, which a 1024 px screen shows upscaled 1.6 times. A follow-up can resample the power-of-two result down to the exact fit (1235 x 823 here), at the cost of the larger intermediate (3.3 MB for this photo). Not in B1b; worth it if the photo page looks poor.
  - The decode runs in `deliver`, before layout, so the display size is not known. The cap and the ledger are known, and `image_pixels` is about the screen (1 MP on the P4, the screen on the S3), so a scaled image is never much below the screen. Re-decoding at the laid-out size is not proposed.
  - **Working memory, from the header:** jpeg-decoder returns RGB and Blitz needs RGBA, so a JPEG costs 7 B per output pixel while it is converted (4 B once done; an in-place expansion from the end of the buffer avoids the copy when the allocator can grow it); PNG rows: the RGBA output plus a row; progressive JPEG: 3 B per source pixel (4:2:0; 6 B at 4:4:4) plus the output; interlaced PNG: 3 B (RGB) or 4 B (RGBA) per source pixel plus the output; GIF: the first frame at source size (1 B/px index plus 4 B/px RGBA) then scaled.
- **Decoders in the core:** `jpeg-decoder` 0.3 (`default-features = false`: no rayon threads), and the `png` and `gif` crates that `image` already links. The `image` crate's `jpeg` feature goes; it keeps `png` and `gif` for full-size decodes and header reads (`image_pixels`).
- **Fork patch (Blitz, one commit):**
  - `RasterImageData` gains `natural_width`/`natural_height`. Layout's intrinsic size and paint's `object-fit` and background sizing use them. Paint's image transform scales by natural over pixel size, so a scaled image covers the same box. Images decoded at full size have both equal, so their output is unchanged.
  - `NetHandler` (blitz-traits) gains a defaulted `pixels(self, url, natural: (u32, u32), size: (u32, u32), rgba: Arc<Vec<u8>>)`. Blitz's image handler implements it; the default reports an error.
  - About 60-100 lines.
- **Animated GIF:** the first frame, scaled when it does not fit, as today's full-size path shows it. No animation (it would need a timer and per-frame decode; not asked for).
- **DOM thread:** B1 decodes synchronously in `deliver`. By the estimate above, a scaled 1-4 MP JPEG is 0.35-0.8 s on the P4, over a 200 ms frame budget, so the mitigation is planned as chunk B2, not left open:
  - A photo page joins the P4 speed suite (docs/m1/p4-speed-estimate.md, chunk B1c) and replaces the estimate with a count.
  - **Off the DOM thread, not resumable (a deviation from the brief, for the owner):** the brief asked for resumable decoding. jpeg-decoder and zune-jpeg have no row-resumable API, so that would mean a decoder fork. The decoders are pure functions of the bytes, so instead the board runs them: `Config` gains an optional executor (`fn(Box<dyn FnOnce() + Send>)`); the boards spawn the job on a PSRAM thread (`spawn_psram`), and the core receives the pixels in a later `tick` and calls `pixels` on the DOM thread. The core stays thread-free: wasm32-wasip1, where the heap gate runs, has no `std::thread`, so there the executor is absent and decoding stays inline, which keeps the gate deterministic.
  - The image's room is charged when the job starts, so the ledger is the same either way.
- **`image_bytes`:** unchanged in B1. A photo over 1 MB (256 KB on the S3) is still not fetched. Raising it costs the encoded bytes in RAM during the decode; spooling the image to the store and decoding from ranges (A's `get_range`) would avoid that. Only if B3's census shows such images in practice.
- **Storage:** no scaled copy in the store. The HTTP cache already keeps the encoded image, a scaled decode of a 1-4 MP photo takes about the time a 1-4 MB SD read would, and ADR 0010's "decoded at display size into a bounded RAM cache" needs no new entry. Revisit if the speed suite measures decode well above an SD read.
- **Gates:**
  - The charge: B1a charges the measured decode and raster peak, and the gate re-runs the APOD pages (their peak, today 11.4-12 MB, must fall).
  - Placeholder count on the heap-cap corpus and fetched set, before and after: the pixel and ledger causes must fall, nothing else may rise. `heap-cap-page` prints the counts (the scratch patch's fields, made permanent).
  - A heap-cap row `heap-cap-photo`: a generated page with a 2400 x 1600 baseline JPEG and a 1280 x 853 progressive one, written by the generator with `image`'s encoder (no third-party photo committed), under the 12 MB cap. Today both are grey; after, both are shown scaled.
  - Goldens unchanged.

## Chunks and order

Building starts after the engine.rs split (after the raster, JS-bindings and shared-budget branches land): images first, then streaming, one fork pin bump at a time.

| # | chunk | needs | size | done when |
|---|---|---|---|---|
| B1a | Decoder swap and size gate: jpeg-decoder in the core, `image`'s `jpeg` off, every JPEG decoded in the core at full size through a `pixels` entry; images charged at their measured decode and raster peak (about 8 B/px) | fork patch (natural size, `pixels`): **fork pin bump 1** | core 250, fork 80 | S3 js image size measured in CI, not larger than before; host tests pass; APOD-like gate row under 12 MB; goldens unchanged, or the owner accepts an image that now gets the placeholder (bigpage's six images are the ones to check) |
| B1b | Scaled decode: scale choice, working-memory charge, PNG rows with box filter, GIF first frame; placeholder counts in `heap-cap-page`; `heap-cap-photo` row | B1a | 400 | placeholder counts fall on the corpus and fetched set, nothing else changes; photo row under 12 MB |
| B1c | Photo page in the P4 speed suite | B1b | 50 | P4 instruction counts for both photos in docs/m1/p4-speed-estimate.md |
| B2 | Decode off the DOM thread through a board executor (if B1c is over 200 ms per photo) | B1c | 200 | the photo page's tick stays under 200 ms in the P4 suite; host and gate unchanged (inline) |
| A0 | S3 bound: gate the S3 config itself at 4 MB in `heap-cap`, lower its `page_heap` until every row passes | none | 50 plus doc | S3 rows of the gate under 4 MB, including the pages A1 will cut |
| A1 | Cut instead of refuse: `Request::truncate`, `Response::truncated`, three adapters, truncated decode, engine note and script rule | A0 for the S3 | 200 | pages over `document_bytes` cut with a note (tests with `FixtureNet`, `FileNet`); the gate's refused rows become cut rows on both tiers, under their caps |
| A2a | Fork: `HtmlStream` (push parse, same chunk offsets, UTF-8 carry); `from_html_until` on top of it (**fork pin bump 2**) | A1, the owner's go | fork 200 | fork tests; goldens and gate unchanged with the whole-body path |
| A2b | `StreamKind::Body` on `Net`, wire layer: redirects, cookies per hop, streaming gzip and deflate; `FixtureNet` and `SimNet` support | A2a | 300 | wire tests: redirect across origins, cookie per hop, gzip split anywhere |
| A2c | Engine: document as a stream, parse per tick with the 32 KB budget, close at the parse stop, whole-body fallback | A2b | 250 | download stops at the parse stop (test); an adapter without streams loads as in A1 |
| A2d | Cache spool: `BlobStore::append` and `get_range` (defaulted), partial entries, hits fed as a stream; `FolderStore` native | A2c | 250 | back and the stale copy of a cut page work without the network, body never whole in RAM |
| A2e | `EspNet` body streams: bounded queue, cancel that stops a read, 3 workers | A2b | 150 | builds in the board CI; QEMU smoke if networked, else H1 |

B1a, B1b and A0 then A1 are one worker each, in that order. B1c can run beside A0 and A1 (it touches the board's speed feature, not the core). B2 follows B1c only if needed. A2 waits for the owner, then A2a, A2b, A2c, A2d in order; A2e can run beside A2c.

## Open questions for the owner

Answered on 2026-12-01; see [Owner decisions](#owner-decisions-2026-12-01) below.

1. **Streaming (A2):** build only A1 now, and decide on full streaming after H1 measures load time over real Wi-Fi? Recommended: yes. A1 gives every page the cut; A2 adds saved download and overlap, which no host number can price, and costs a fork entry and a `Net` and `BlobStore` change.
2. **JPEG decoder:** replace zune-jpeg (through `image`) with jpeg-decoder 0.3, a new dependency (MIT OR Apache-2.0, no new licence), for DCT-scaled decoding? Recommended: yes, gated on B1a's measured S3 size (proxy: about 80 KB smaller). The costs: full-size JPEG pixels may change by rounding (no golden has one), and full-size decodes are 25-40 % slower. jpeg-decoder is in maintenance mode upstream; the fallback is a scaling patch to zune-jpeg in a fork. Adding it beside zune-jpeg would keep today's full-size path but take about 65 of the S3's 89 KB (a figure from before the table-driven bindings; B1a re-reads it).
3. **The S3 bound:** the S3 config's `page_heap` of 3 MB lets pages reach 4.3-4.9 MB, and A1 makes it worse: pages the S3 refuses today (0.5 MB) would be cut at up to 4.9 MB. Gate the S3 config at 4 MB and lower its `page_heap` first (chunk A0)? Recommended: yes; A1 is not enabled on the S3 before A0.
4. **Decoding off the DOM thread** through a board executor instead of resumable decoding (B2), if the P4 count says it is slow? Recommended: yes; resumable decoding needs a decoder fork.
5. **The image under-charge** (8 B/px real against 4 B/px charged; APOD pages at 11.4-12 MB of 12): fix it as a defect now, ahead of the sequencing above, rather than in B1a? It is a few lines in `deliver` and `fit_page` (a flat 8 B/px, or a per-band reserve for the raster copy, chosen by measurement), but some images that show today become placeholders until B1b. Recommended: yes, since the gate's margin is what it eats.

## Owner decisions (2026-12-01)

The owner accepted the recommended plan:

1. **Streaming:** only A1 (cut instead of refuse) is built now. Full streaming (A2a-e) is decided after H1.
2. **S3 bound first:** A0 comes before A1, and A1 is not enabled on the S3 until A0's gate passes.
3. **Decoding off the DOM thread** goes through a board-provided executor (B2), not resumable decoding. The core stays thread-free, and the wasm gate decodes inline.
4. **The image under-charge is fixed now,** as a defect ahead of the sequencing above, even though some images that show today become placeholders until B1b. B1a's charge work moves into that fix.
5. **jpeg-decoder replaces zune-jpeg,** gated on B1a's measured S3 size. Main's S3 font subset, if it lands first, leaves about 379 KB of S3 js headroom. The gate is then easy to meet, but the decision stays replace, not add.

**Defects, by proposed node id** (the coordinator adds the nodes):
- `eng-defect-s3-page-heap-over-tier`: the S3 config's `page_heap` of 3 MB lets pages reach 4.3-4.9 MB against the 4 MB tier, and the gate's S3 column runs the P4 config. The fix is chunk A0.
- `eng-defect-image-undercharge`: images cost about 8 B/px at the raster peak (7 B/px while decoding) but are charged 4 B/px. APOD pages shown whole peak at 11.4-11.96 MB of 12. The fix is a flat 8 B/px or a per-band reserve, chosen by measuring the gate and the APOD pages.

**Order now:**
1. `eng-defect-image-undercharge`;
2. A0 (`eng-defect-s3-page-heap-over-tier`);
3. then, after the engine.rs split: B1a, B1b, B1c, B2 if needed, A1.

Settled here without asking (minor): the note drops "of M KB" when the total is unknown; a truncated or stopped body counts as a dropped script; truncated bodies are not cached in A1; no scaled copies in the store; animated GIFs stay still; `image_bytes` unchanged.

## B1a results (2026-12-02)

Roadmap node `eng-image-b1a-jpeg-decoder`. The core decodes every JPEG with jpeg-decoder 0.3 (`src/jpeg.rs`) at full size and hands Blitz the RGBA pixels through `NetHandler::pixels` (Blitz fork `a4e354c7`, ADR 0009); `image` keeps `png` and `gif` only.

- **Size (CI, against main `61904e7`):**

| image | before | after | delta |
|---|---|---|---|
| S3 plain (`s3-qemu-browser`) | 7,480,800 | 7,433,392 | -47.4 KB |
| S3 js (`s3-qemu-browser-js`) | 8,235,728 | 8,189,328 | -46.4 KB |
| P4 QEMU speed build (has the core) | 8,956,048 | 8,922,976 | -33.1 KB |
| P4 size-gate images (`measured-set`: M0 hello firmware, `image` with JPEG, no core) | 6,628,992 / 7,357,008 | 6,630,352 / 7,358,608 | +1.4 / +1.6 KB (fork patch) |

  Smaller, as the gate requires, but about half the wasm proxy's 80 KB.
- **Decode** (wasm32 under Node, best of 3, peak heap above the encoded bytes per pixel; the bench decodes through `src/jpeg.rs`):

| JPEG | zune today: ms, B/px | jpeg-decoder: ms, B/px | charge model, B/px |
|---|---|---|---|
| 1280 x 853 baseline 4:2:0 | 29.3, 7.00 | 34.8, 7.00 | 7.00 |
| 1280 x 853 progressive 4:2:0 | 47.2, 7.00 | 53.9, 7.58 | 7.56 |
| 1280 x 853 baseline 4:4:4 | 29.9, 7.00 | 38.1, 6.03 | 7.00 |
| 1280 x 853 progressive 4:4:4 | 68.5, 9.22 | 67.7, 12.05 | 12.03 |
| 1280 x 853 grey | 63.2, 5.00 | 13.9, 5.00 | 5.00 |
| 2400 x 1600 baseline | 107.0, 7.00 | 131.9, 7.00 | 7.00 |
| 3004 x 2003 baseline | 320.0, 7.00 | 363.6, 7.00 | 7.00 |

  - Full-size decodes take -1 to +27 % longer (grey 4.5 times faster).
  - The RGB-to-RGBA expansion reuses the output buffer, with an exact reserve. A plain `resize` doubled the capacity: 9 B/px while it moved, and 6 B/px held by Blitz for the page's life.
- **Charge:** an image costs the larger of the raster's 8 B/px and, for a JPEG, its encoded bytes plus the decode peak from the frame header: planes (1 B per sample, padded to MCUs) plus the output, plus 2 B per coefficient when progressive; or the output and its RGBA expansion. The model matches the measured peaks (table above). Only a progressive JPEG without chroma subsampling goes over 8 B/px (12), and is charged that.
- **Pixels against zune-jpeg** (same files): 0.4-6.4 % of pixels differ, by at most 4 levels (mean 0.004-0.05); 0.1-2.0 % of pixels change on the RGB565 panel. No golden has a JPEG, and the goldens are unchanged.
- **heap-cap:** `heap-cap-photo` (generated 1000 x 1000 JPEG, two PNGs, 14 JPEG thumbnails) peaks at 8.30 MB, was 9.23; S3 2.35, was 2.44. Still 1 shown and 16 grey: the charge did not change for baseline JPEGs. Boxing `ImageData::Raster` in the fork (it sits inline in every element's background and mask layers) lowers pages without images too: heap-cap-pseudo 10.65 -> 10.13 MB, with the keyboard 11.52 -> 11.00 (S3 3.37 -> 3.25). Other rows are unchanged.
- **Thread-free, through a fork:** upstream jpeg-decoder has no switch for its worker and, on non-wasm targets, decodes images over 128 px wide with one `std::thread` per component (wasm uses the inline worker). That would have put three pthreads per JPEG on the boards, against owner decision 3, while the wasm gate measured the inline path. Our fork `lhns/jpeg-decoder` (`350b9160`, ADR 0009) always takes the inline worker; test `jpegs_decode_on_the_calling_thread` checks it on Linux.

## B1b results (2026-12-02)

Roadmap node `eng-image-b1b-scaled-decode`. JPEGs that would be a grey placeholder are decoded at 1/2, 1/4 or 1/8 (`jpeg::decode_scaled`, jpeg-decoder's `scale()`; the rule is `plan`/`choices` in `engine/images.rs`). PNG and GIF are unchanged: no reduced decode, as before (the chunk table's PNG rows and GIF first frame stay a follow-up).

- **Rule:** a JPEG that fits at full size (pixel cap, encoded cap, ledger room) is decoded in full, byte for byte as in B1a: goldens unchanged. Otherwise the largest of 1/2, 1/4 and 1/8 whose output is under `image_pixels` and whose cost fits the room; then no larger than the panel needs, that is the largest divisor whose width is still at least `Config::width` (the CSS box is unknown in `deliver`), when that is smaller. None fits: the placeholder.
- **Charge** from the header, as in B1a, at the scaled size: the larger of the raster (8 B per output pixel) and the encoded bytes plus the decode peak (planes 64 B per block over div squared, the output, and its RGBA expansion); a progressive frame's coefficients (128 B per block, about 3 B per source pixel) are charged at every scale. The cut's reserve for held images uses the smallest scale under the pixel cap.
- **Greedy** (a page's first images share the room since: "Fair share between images (2026-12-28)"): each image takes the largest scale that fits what the earlier ones left, so the order on the page matters. A 2400 x 1600 photo at 1/2 (0.96 MP) costs 7.7 MB and leaves nothing; a page of several such photos shows the first at 1/2 and the rest smaller or grey.
- **heap-cap** (wasm32, P4 config, cap 12 MB; before is main `f83159a`):

| row | before: shown + grey, peak | after: shown + grey, peak |
|---|---|---|
| heap-cap-photo (1000 x 1000 JPEG, two PNGs, 14 JPEGs of 640 x 360) | 1 + 16, 9.20 MB | 7 + 10, 9.20 MB |
| heap-cap-photo-big (1280 x 853 progressive, 2400 x 1600 baseline) | 0 + 2, 0.59 MB | 2 + 0, 4.92 MB |

  S3 config: heap-cap-photo 2.55 to 2.91 MB, heap-cap-photo-big 0.59 to 2.38 MB, both under 4 MB. Every other row, corpus included, is identical before and after (`bigpage` stays at 4 + 2).
- **Fixture:** `testpages/jpeg/photo-progressive.jpg` (1280 x 853, 21 KB, synthetic, made once with Pillow): `image`'s encoder is baseline only, and `jpeg-encoder` carries the IJG licence, which `deny.toml` does not allow.
- **Not measured here:** the fetched APOD and Wikipedia pages (they need the network); the generated rows stand in for them.

## WebP (2026-12-08)

Roadmap node `eng-webp-images`, ADR [0029](../adr/0029-webp-in-the-core.md). WebP was undecodable (the table under B. Measurements): 22 of 23 missing images on a BBC News front page, 9 on react.dev. The core now decodes it with `image-webp` 0.2.5 (`src/webp.rs`), like JPEG, and hands Blitz RGBA through `NetHandler::pixels`. `image`'s `webp` feature stays off.

- **Kinds:** lossy (VP8), lossless (VP8L), alpha (an ALPH plane, raw or compressed, or VP8L's own), and animations: the first frame, still, as GIF.
- **No scaled decode.** image-webp decodes whole frames only, and VP8 predicts each block from its reconstructed neighbours, so there is no DCT-scaling shortcut as in jpeg-decoder. libwebp's own scaled output decodes each macroblock row in full and resamples it, which saves the full-size buffers but not the decode; image-webp keeps the whole frame. A WebP over `image_pixels` or the ledger's room is a placeholder, as PNG and GIF. A row-wise decode (a fork of image-webp) would let large WebPs show scaled; built since, see "WebP shrunk while it decodes" below.
- **Header:** our own walk of the RIFF chunks (canvas, alpha, animation, the first frame's bitstream and ALPH). The lossy decoder sizes its planes from the VP8 frame header before it compares them with the canvas, so a file whose bitstream size differs from its canvas or animation frame has no header: a placeholder, never an allocation from a lying header.
- **Charge:** the larger of the raster (8 B per pixel) and the encoded bytes plus the decode peak, from the header. Our RGBA output (allocated once; an RGB image is decoded into its front and expanded in place) plus what image-webp holds at the same time:

  | kind | decoder buffers | measured peak, B per pixel (beside the encoded bytes) | charged |
  |---|---|---|---|
  | lossy | YUV planes (384 B per macroblock), the copied partitions | 5.69-5.91 | 5.81-5.92 |
  | lossy with alpha | planes, and the alpha plane decoded through a 4 B per pixel lossless image | 10.51-10.52 | 10.89-11.00 |
  | lossless | without alpha an RGBA image copied out (4 B); Huffman groups and transform images (up to 0.12 B) | 8.12-8.35 (4.16 with alpha) | 8.30-9.10 (4.32) |
  | animated | the canvas (4 B) and the first frame's buffers | 11.0-12.0 | 12.8-14.9 |

  Measured with a counting allocator (release, host) on the fixtures and on 0.5-0.7 MP pictures made with Pillow (libwebp); the test `webp_charge_covers_the_decode` holds every fixture's peak at or under its charge. Fixed parts (32 KB, more for lossless) are charged too. Lossy and lossless photos stay under the raster's 8 B, so only alpha and animations raise the charge above it.
- **Lossless tables, pre-parsed** (review of PR 159): a lossless stream's entropy image picks up to 65 536 Huffman groups of five tables, read before any pixel. A 1 x 1 VP8L of 164 KB made the decoder hold 27 MB, one of 256 KB with 1024-entry tables 47 MB, against a 0.2 MB charge. `src/webp_lossless.rs` decodes the transforms and the entropy image as image-webp does and sizes every table; the charge includes them (36.7 MB for the first on the host), so such files are placeholders. Compressed ALPH streams are parsed the same way.
- **Refused before decoding:** VP8 partitions past the chunk (the decoder allocates each at its declared size, up to 16 MB, before reading: a 108-byte file peaked at 16.8 MB); a secondary Huffman table over 4 096 entries (the decoder's `assert!`).
- **Robustness:** every prefix of every fixture (truncated downloads) gives no header or a decode error, never a panic; crafted headers (canvas over frame, frame off the canvas, an animation without frames, a 2^48-pixel canvas, a chunk size near 4 GB, which stalled the walk on 32-bit targets) are refused or charged without overflow (`image_tests.rs`). A mutation fuzz of 200 000 inputs (`image_tests::webp_fuzz`, host, with catch_unwind; and the same on wasm32-wasip1 under Node) finds no panic and no decode over its charge.
- **heap-cap** (wasm32, cap 12 MB): new row `heap-cap-webp`, a news front page: a 1000 x 1000 lossy hero, two 800 x 500 lossless pictures with alpha, the badge and the animation from `testpages/webp`, and 14 lossy pictures of 640 x 360, all made by image-webp's encoder. P4: 8.53 MB, 3 shown and 16 grey (the hero takes 8 MB of the ledger, as `heap-cap-photo`'s JPEG did before B1b); S3: 3.40 MB.
- **Real pages** (fetched 2026-12-09 with `testpages/fetch.sh`, `heap-cap-page`, native; shown + grey):
  - BBC News front page, 22 WebP of 480 x 270 and a PNG: 20 + 3 at the P4 board's budget (`--page-heap-mb 26`, engine peak 17.8 MB); 3 + 20 at the tool's default 9 MB, where the ledger runs out after three; S3 config 1 + 13.
  - react.dev, 8 WebP of 800 x 513-735 among 34 images: 30 + 4 at 26 MB, 25 + 9 at 9 MB, S3 15 + 1.
  Before, none of the WebPs showed. Each 480 x 270 WebP costs about 1 MB in the ledger (8 B per pixel), so pages of many pictures hit the budget, as JPEG pages did before B1b; a scaled WebP decode would need the row-wise decoder above.
- **Test page:** `testpages/webp.html` and golden `webp`: every kind, alpha over a pattern, a CSS background.
- **Flash** (CI against main `a6436bf`): +98,880 bytes on `p4-function-ev-real`, +108,784 on `s3-real` (docs/plat/firmware-size.md). On by default on every board.
- **On the P4:** the QEMU HTTPS test (`scripts/qemu-p4-browser.sh`) loads `webp.html` after the dashboard and requires all nine images shown: 3.45 s in QEMU.

## WebP shrunk while it decodes (2026-12-26)

Roadmap node `eng-webp-shrink-decode`, ADR [0031](../adr/0031-image-webp-fork-row-wise-decode.md). A still lossy WebP decodes macroblock row by row through our image-webp fork (`read_image_rows`), and `webp::decode_scaled` box-filters the rows to 1/2, 1/4 or 1/8 as they arrive. The scale is picked as for JPEG: full size if it fits, else the largest scale that fits, but no more detail than the panel's width needs.
- **Memory:** the output, one row of the filter's sums, a 16-row strip, two macroblock rows of Y, U and V, and the partitions. A 4000 x 3000 photo (`testpages/webp/large-lossy.webp`, 42 KB) at 1/8 (500 x 375) peaks at about the 750 KB output plus 0.5 MB on the host. The whole decode needed over 60 MB.
- **Not streamed:** lossless (back-references reach any earlier pixel) and animated WebPs decode whole, shrink, and free the full-size image at once. Their charge is the full-size peak, and their full size must be within `image_pixels`. A lossy WebP with alpha streams its colour, but its alpha plane is decoded first, at full size (a compressed ALPH goes through the lossless decoder). So it keeps the full-size charge and cap too.
- **Exactness:** the fork's rows are `read_image`'s bytes (fork test). The scaled output equals the full-size decode put through the same filter (test `scaled_webps_are_the_whole_picture_shrunk`). The filter weights colour by alpha, so transparent pixels lend no colour.
- **CPU bound:** a scaled decode still decodes every source pixel. So a WebP, JPEG, PNG or GIF over 16 Mi source pixels is a placeholder at any scale (`images::SCALED_SOURCE_PIXELS`). A 4000 x 4000 photo passes.
- **Cache:** unchanged. Only encoded responses are stored, so no reduced picture can be served for another.

## Responsive images (2026-12-09)

`srcset`, `sizes` and `<picture>` were ignored: a page always loaded `src`, often far larger than shown, and never a `<source>`.

- **Where:** in the Blitz fork's `load_image` (`responsive.rs`, ADR 0009 amendment 2026-12-09). Only it knows which node asks for which URL, and it sees every DOM change that should re-select (attributes, `<picture>` children, script-built pictures). The core's request path sees URLs only.
- **Selection, per the HTML spec:**
  - The first `<source>` of a `<picture>` whose `media` matches the viewport (stylo's `MediaList`), whose `type` the engine decodes (`images::image_type`: JPEG, WebP, PNG, GIF, SVG with feature `svg`) and whose `srcset` has a candidate. Else the `<img>`'s own `srcset`, plus `src` as `1x` unless the set has a `1x` or uses widths.
  - Width descriptors become densities through `sizes` (stylo's `SourceSizeList`, `100vw` when absent).
  - The smallest density that reaches `Config::device_pixel_ratio` (1 on the boards and on the desktop, which paints at scale 1: docs/desktop.md), else the densest.
  - The image is laid out at its natural size over its density, so a `2x` file fills the box `1x` would.
- **Re-selection:**
  - A script's change (`src`, `srcset`, `sizes`, a `<source>`'s attributes, a `<picture>`'s children) always takes the new choice. A late answer for a candidate no longer chosen is dropped, for a plain `src` too.
  - A viewport or ratio change re-selects too, but keeps a larger image of the same source set while it still covers the display: shrinking never fetches. Growing fetches the larger candidate only when the one shown no longer covers. Another `<source>` (art direction) is always taken.
  - On the boards that means the on-screen keyboard (a shorter viewport) fetches nothing unless a `sizes` or `media` depends on the viewport's height and wants more pixels.
- **Scripts:** `img.src`, `img.srcset`, `img.sizes` and `source.srcset`/`sizes`/`media`/`type` are reflected properties now (`embedded-browser-js`, `bind.rs`). Before, `img.src = ...` set a plain JS property, and lazy loaders that set it did nothing.
- **Images and redirects:** the fork files an image result under the URL it asked for, whatever URL the provider answers with. Before, a redirect's final URL never matched, so a redirected `<img>` stayed empty and a redirect to an undecodable body left it pending forever (tests `a_redirected_image_is_shown`, fork `an_image_answered_from_another_url_is_filed_under_the_one_asked_for`).
- **Failed images:** a failed image now clears its pending entry. Before, every later request for that URL waited on it forever. A page change that chooses the image again fetches it again; a resize that chooses the same failed candidate does not.
- **Scripts:** `img.src` returns the absolute URL, and `img.currentSrc` returns the chosen candidate.
- **Not done:** `sizes="auto"` (falls back to `100vw`), a `<source>`'s `width`/`height`, density for SVG images.

### Measured (eb-desktop, 2026-12-09)

The release desktop build with `--features js,report`, `--no-cache --image-report --wait 6000`, live pages:
- before: main `34ae375`;
- after: this branch;
- before again, right after "after", since live pages drift.

The report counts the image responses below the HTTP cache (their bytes as received) and the core's shown and placeholder images. "Peak" is the counted Rust heap of the whole process (page, scripts, toolbar), so it varies by a few MB from run to run.

| page, config | before: KB, shown + grey, peak MB | after | before again |
|---|---|---|---|
| BBC News, P4 (`--p4`, 1024 x 600, ratio 1) | 282, 1 + 21, 27.7 | 288, 1 + 22, 35.2 | 263, 1 + 22, 34.4 |
| BBC News, desktop 1280 x 800, ratio 1 | 282, 1 + 21, 34.4 | 248, 1 + 22, 37.1 | 263, 1 + 22, 39.4 |
| BBC News, desktop, ratio 2 (`--scale 2`) | 282, 1 + 21, 29.3 | 864, 1 + 22, 30.2 | 263, 1 + 22, 29.3 |
| Wikipedia, Rust, P4 | 289, 22 + 0, 32.8 | 293, 22 + 0, 32.5 | 289, 22 + 0, 32.6 |
| Wikipedia, Rust, desktop, ratio 1 | 290, 22 + 0, 46.9 | 294, 22 + 0, 46.3 | 290, 22 + 0, 46.3 |
| Wikipedia, Rust, desktop, ratio 2 | 290, 22 + 0, 40.1 | 606, 17 + 5, 40.3 | 290, 22 + 0, 40.8 |

- **BBC:** every photo is a `.jpg.webp` URL, so all stay grey until WebP lands (#159). Only the bytes move.
  - BBC's lead images carry `sizes="(min-width: 768px) 50vw, 100vw"` over 240w to 1536w candidates, with `src` at 480w; other images on the page carry other `sizes`.
  - On the P4 that is 512 px, so the 640w file is chosen over the 480w `src`: +25 KB in all against the run after it. At 1280 the total came out 15 KB lower.
- **Wikipedia:** its `srcset` offers only `1.5x` and `2x`, so at ratio 1 `src` stays. The 4 KB are the footer's two `<picture>` logos: their `media="(min-width: 500px)"` source (an SVG, not drawn without feature `svg`) replaces the compact one, as in browsers.
- **Ratio 2 (the desktop's zoom; measured, then not adopted: the desktop passes 1):** the desktop's zoom draws CSS pixels 2 x 2 from a raster at scale 1, so the 2x files cost 2-3 times the bytes and look the same. On Wikipedia, 5 of them went over the page's image room and turned grey.
- **Neither page loads an oversized `src`,** so neither shows the saving that motivated this. The gain is on pages whose `src` is a large default with smaller `srcset` candidates, and in `<picture>` sources the engine can decode. The synthetic `responsive.html` and the tests cover those.
- **RAM:** within the run-to-run spread on every row. Images are a small part of these pages' peaks.

**BBC again, with WebP decoded (main `ac75c5e` with #159; desktop at ratio 1, 2026-12-09).** Same flags; main, this branch, then main again.

| config | main: KB, shown + grey, peak MB | this branch | main again |
|---|---|---|---|
| P4 (`--p4`, 1024 x 600) | 269, 18 + 5, 30.9 | 243, 23 + 0, 31.0 | 269, 19 + 4, 40.2 |
| desktop 1280 x 800 | 269, 23 + 0, 46.3 | 404, 21 + 2, 47.4 | 269, 23 + 0, 49.0 |

- **On the P4,** the candidates chosen are 10 % fewer bytes than the `src` files, and all 23 images show: the 4-5 that ran out of ledger room before now fit.
- **At 1280,** `sizes` asks for more than the 480w `src` (50vw is 640 px), so it fetches 50 % more bytes. Two or three images then go grey.
  - **Cause: the page budget's room.** It is not the first cut's image reserve (`cost::image_reserve`, at most 1 MB). The desktop's `page_heap` of 64 MB holds 32 MB back for `js_heap`, and the 640 x 360 pictures cost about 1.8 MB each at 8 B per pixel.
  - **Check:** with `--page-heap 96`, or `--js-heap 8`, all 23 show; the reserve is the same in both runs.
  - **Boards:** unchanged, the P4 shows 23 + 0. Whether the desktop's budget should grow is a desktop setting, not changed here.
- **Peak:** within the run-to-run spread (main's own two runs differ by 3-9 MB).

### What the cache stores (owner rule)

No reduced or alternate image may be served as another, and no change of a selection or reduction rule may leave stale data.

- **Encoded bytes only.** The HTTP cache (`cache.rs`) stores the response body as received (content coding removed), keyed by URL. Decoded or scaled pixels are never written: B1b's reduced decodes and a selection's size live in RAM only, so decoder, scale and selection rules can change freely. Test `responsive_tests::no_decoded_pixels_are_stored` writes a page with a scaled JPEG, PNGs and a `srcset` at two ratios through a recording store. Every blob must be an entry header or, byte for byte, a body the network served.
- **A future pixel cache** must key on the URL, the entry's validator (`ETag` or `Last-Modified`), the target size and the decoder's version.
- **Candidates are URLs,** so separate entries. Test `a_smaller_candidate_after_a_larger_one_is_its_own_entry` covers that the 1x file is fetched after the 2x one was cached, and the 2x one is served again at 2x.
- **`Vary`, fixed.** Before, "other `Vary` headers are ignored, so a URL maps to one copy": a server varying on `Accept` or a client hint could hand the first variant back forever, for instance after a firmware update starts sending `Accept: image/webp`.
  - Now an entry stores the value each `Vary`-named request header had (absent as absent). A request whose value differs is a full miss: no validators (a `304` would bless the other variant), no fresh, stale or `allow_stale` copy, no copy on a network failure.
  - A `304` is applied only to the copy its validators came from, so another variant stored meanwhile is not served.
  - `User-Agent` and `Accept` are compared at their values on the wire. The wire layer adds both when a request has none (`Accept: */*`, which ureq would otherwise add on its own and the ESP client not). `Accept-Encoding` is not compared, since the body is stored decoded. `Cookie` keeps `Vary: Cookie` uncached.
  - Review fixes (2026-12-09):
    - A network failure's stale copy is checked against the request when the failure comes back, not when it was sent: another variant stored meanwhile is not served.
    - Every `Vary` and `Cache-Control` line counts. A second `Vary: Cookie` or `Vary: *` line, or `no-store`, used to be missed.
    - A response that came through redirects is stored under its final URL. The hops' `Vary` and status are not seen here, and a temporary redirect that moves was served from the old target.
      - The URL asked for keeps a body-less redirect record that is never fresh. It is used only offline, on a failure or on `back`, to find the final copy, which keeps an offline boot through `http`→`https` working.
      - A redirect that now ends in an error drops the old copy.
      - A `#fragment` the adapter dropped is no redirect.
    - A 304 whose copy is gone is sent once more without validators, instead of failing. A second 304 to that resend is a failure.
    - The first `max-age` wins, and one that does not parse makes the response stale.
    - A body stored already as it is is not written to flash again.
    Each has a test that failed before the fix.
  - The header format went to version 2, so version-1 entries (no `Vary` values) read as misses and are replaced.
  - Test `wire_adds_only_headers_the_cache_compares` fails if the wire layer starts adding a header the cache cannot account for.
  - No client hints are sent. If any are added (`Sec-CH-Width`, `DPR`), they are request headers like `Accept`, so the same rule covers them (tested with `Sec-CH-Width`).

## PNG and GIF at display size (2026-12-26)

Roadmap node `eng-image-png-gif-scaled`. PNGs and GIFs over the pixel cap or the ledger were grey placeholders; they are now decoded in the core at the largest of 1/2, 1/4 and 1/8 that fits (the `plan`/`choices` rule, as for JPEG) and handed to Blitz as pixels. One that fits whole still goes to Blitz's `image` decode, unchanged (goldens unchanged).

- **Non-interlaced PNG** (`src/png_scaled.rs`): `png`'s reader row by row (`read_row`, `EXPAND`), each row into a box filter (`src/shrink.rs`, shared with WebP's scaled decode: alpha-weighted averages of div x div cells, partial cells at the edges). The heap holds the RGBA output, one expanded row, 16 B of sums per output column and the decoder's window.
- **Interlaced PNG and GIF** need the whole frame: the PNG frame in the decoder's own layout (1-8 B per pixel), the GIF's first frame as palette indices (1 B per pixel), shrunk and freed before Blitz gets the pixels. The charge holds the frame. GIF: the first frame only, placed on the logical screen as `image` places it (transparent around it and at the transparent index, an index past the palette transparent black).
- **Headers first:** IHDR (dimensions, depth and colour type as the PNG spec allows) and the chunk heads up to IDAT (tRNS), or the GIF screen and first image descriptor, are read without allocating, before any decoder exists. A GIF's first frame is charged, not only its screen: main charged a 10 x 10 screen whose frame claims 8000 x 8000 as 100 pixels, and `image` would then allocate the frame (256 MB as RGBA). The divisors stop at 1/8, and a source over `SCALED_SOURCE_PIXELS` (16 Mi pixels, ADR 0031; for a GIF its screen or first frame, whichever is larger) is a placeholder, as for JPEG and WebP.
- **Metadata:** `png` 0.18 cannot skip an eXIf before the image data: it buffers and clones it, so three times its size is charged at every scale (a placeholder only if that does not fit, as any cost). iCCP and text chunks are skipped in our decode, but `image` keeps them and inflates the ICC profile to a size the header does not give, so a PNG with either is decoded in the core even at full size (same pixels, test `pngs_with_large_icc_profiles_or_text_are_shown`).
- **Fallible buffers:** the output, the interlaced PNG frame and the GIF frame are reserved with `try_reserve`; a failure is a decode error (no picture), as #184 did for strips.
- **GIF with an empty logical screen** (0 on an axis): the screen is the first frame's extent, as browsers show it, decoded in the core at every scale (`image` would give an empty picture).
- **Charge** (the larger of the raster's 8 B per output pixel and the encoded bytes plus the decode peak, as for JPEG; the peak stays on the ledger, as a progressive JPEG's coefficients do):
  - scaled PNG: output, sums, a row, and the decoder window (fixed 32 KB, two raw rows, and an inflate buffer that grows until a shift frees `max(4 rows, 128 KB)` and is held twice while it moves: up to 4 times that, at most 3 times the stream plus 32 KB). Measured, the window is 0.37-0.44 MB on every picture over a few hundred pixels wide, whatever its row width, so a scaled PNG costs at least about 0.5 MB on the ledger; interlaced adds the frame;
  - scaled GIF: frame indices, output, sums, 16 KB and 8 B per frame column;
  - full-size PNG (Blitz): `image`'s output (`EXPAND`) and its RGBA8 copy unless it is RGBA8 already. **16-bit PNGs:** the flat 8 B per pixel was wrong for RGB16 and RGBA16, measured at 12 B per pixel for RGBA16 (the 16-bit buffer and the RGBA8 copy at once; test `sixteen_bit_pngs_cost_more_than_8_bytes_a_pixel_at_full_size`). They are charged by depth now, and one that no longer fits whole is decoded at 1/2 by rows. The decoder's window is not charged at full size (transient, one decode at a time; charging it to every icon for the page's life would turn icons grey);
  - full-size GIF (Blitz): the screen as RGBA, the frame's indices, and the frame as RGBA when it does not span the screen from its left edge.
  - **Full size, charged more than before** where the decode peak beats the raster's 8 B per pixel: 16-bit RGB and RGBA; an RGB8 or palette PNG over about 1 B per pixel encoded (7 B per pixel of decode plus the encoded bytes); a GIF whose first frame is offset or narrower than its screen. Such an image that no longer fits whole is now decoded at 1/2 (or smaller) instead of in full.
  `png_charges_cover_the_decode` and the GIF test hold every kind's measured peak (counting allocator) under its charge.
- **Memory, a 4000 x 3000 RGB PNG** (host, release, counting allocator): shown at 1/4 (1000 x 750). The decode peaks at 3.44 MB, of which 3.00 MB is the output; `image`'s full decode, which a full-size path would need, peaks at 84 MB (7 B per pixel). Before, a grey placeholder.
- **Pixels:** each row converts to RGBA8 as `image`'s `into_rgba8` does (16-bit samples rounded, `(c + 128) / 257`; grey, grey and alpha, palette and tRNS expanded by `png`), checked pixel for pixel against `image` for every colour type and depth; the shrunk images equal a plain box filter of `image`'s full decode (PNG, interlaced PNG, GIF with an offset frame, interlaced GIF).
- **Cache:** unchanged rule, only encoded bodies are stored. Test `a_cached_image_is_reduced_for_each_load`: one cached PNG shown at 1/2, then from the store under a tighter cap at 1/4, then at 1/2 again.
- **heap-cap** (CI, P4 and S3 configs): every row identical to main `e55606b`, peaks and shown + grey counts. No gate page has a PNG or GIF that was grey and now fits: `heap-cap-photo`'s two 800 x 500 PNGs (photo noise) stay grey: even their 1/8 charge is over the room the 1000 x 1000 JPEG before them leaves (not broken down further), and `bigpage`'s four grey 300 x 250 PNGs meet 0.25 MB of room, under even a 1/8 decode: `png`'s inflate buffer alone peaks at about 0.36 MB on them (measured; charged 0.52 MB).
- **Flash** (CI, commit `3d3ffd4` before merging #186, against main `e55606b`): smaller on every board, because the core reads PNG and GIF headers itself instead of through `image`'s format probe. `p4-function-ev-real` -4,176 B, `p4-qemu-browser` -4,000, `s3-real` -3,984, `s3-qemu-browser` -3,616, `s3-qemu-browser-js` -4,064.
- **Speed** (cross-p4, instructions): unchanged within noise except the cut: `article` 3.4 to 3.2 M, `bigpage` 26.4 to 26.0 M.
- **Done:** the decode peak no longer stays on the ledger; see "Decode peaks only while decoding" below.
- **Not done (possible follow-ups):** Adam7 passes could accumulate straight into the scaled output (the sums at output size), with no full frame; a non-interlaced GIF frame could stream through `gif`'s `fill_buffer` the same way. Both would drop the frame from the charge. Integer divisors other than powers of two (a box filter takes any) would fit the panel closer.

## Decode peaks only while decoding (2026-12-28)

An image fits at a scale if its peak (the larger of the raster and the encoded bytes plus the decode's peak) is within the room when it is decoded. Once the decode returns, the ledger keeps only the held raster, 8 B per output pixel: the encoded body and the decoder's buffers are freed. This holds for JPEG, WebP, PNG and GIF, and for Blitz's own full-size PNG and GIF decode, which runs inside `handler.bytes`. Before, the peak stayed on the ledger for the page's life, so the png reader's 0.4 MB window sat on every scaled PNG. The fit rule is unchanged: scales on a fresh page do not move.

Decodes are sequential: `deliver` decodes on the DOM thread, and the first cut delivers the held images one after another. So each decode checks its peak against the room at that moment, with the rasters before it counted: a reload, an image asked for again after a cut, a responsive re-selection and a script setting `src` all do.

- **First cut:** the room kept for held images is the sum of their held bytes plus the largest single excess of a peak over its raster, at most the image reserve (`held_reserve`).
- **Bodies still waiting:** while the cut delivers the held images, the encoded bytes of those not yet delivered are alive but off the ledger (the cut reassigns it). `held_waiting` takes them off the room of each decode.
- **Bodies the net and the store hold** (`Net::held_bytes`, `BlobStore::held_bytes`, as last sampled) are alive and off the ledger too: they come off each decode's room.
- **Real peaks, not only arithmetic:** test `real_decode_peaks_stay_within_their_planned_peak_and_room` loads JPEG, WebP, PNG and GIF pictures under the counting allocator at three budgets and holds every decode's real peak (the encoded body included) under the peak it was planned with, and that peak under its room. It found two parts left out at full size: JPEG's tables and state (20 to 27 KB, now `jpeg::DECODER_FIXED`, 32 KB at every scale) and the parts of `image`'s whole PNG decode behind Blitz (fixed parts, two rows and inflate's window: 46 KB on a 64 x 32 icon, 66 KB on a 300 x 250 picture; `png_scaled::Header::whole_decode_parts`), and the GIF decoder's 37 KB (was charged 16). They count toward the fit only. A first try charged the row reader's growing window (up to 559 KB on `bigpage`'s pictures) at full size too: `bigpage` then decoded four more pictures at 1/4 and the P4 speed gate's cut phase rose 86 %; the whole decode does not hold that window.
- **Fragmentation:** the room is bytes, not a block. The guards are the measured check's `Fragmented` alarm (ADR 0030: below PSRAM's block line, subresource starts are refused) and fallible buffers (#184, #185): every output, frame and expansion buffer of our decoders is reserved with `try_reserve`, so a failure is a decode error, not an abort (JPEG's expansion and the whole-WebP output since this change). Not covered: the allocations inside `jpeg-decoder`, `image-webp`, `png`'s inflate and Blitz's `image` decode, which would need their forks.
- **heap-cap** (wasm32, P4 config, caps 12 / 18 MB; before is main `9f2e5e8`): `heap-cap-photo` 5 + 12 shown + grey to 6 + 11 (engine 9.21 MB both), `heap-cap-webp` 5 + 17 to 6 + 16 (8.66 to 8.79 MB); S3 column 1.55 to 1.65 MB on `heap-cap-webp`, every other row identical. The image that now fits is one the old lifelong peak had left no room for.

## Fair share between images (2026-12-28)

Roadmap node `eng-image-fair-share`. Greedy order let one photo take the room and grey the later images: heap-cap-photo (a 1000 x 1000 JPEG, two 800 x 500 PNGs and 14 JPEGs of 640 x 360) showed 6 and left 11 grey.

- **The batch.** A page's first images are held and planned together. The batch closes once the page was cut once and every request made so far has answered, or after `CUT_WAIT_MS` (2 s) since the first cut check, whichever comes first. Before, images were held only on pages that the first cut waits for (pages that lose content); on a page that fits, the first cut ran before any image arrived, and every image was greedy.
- **Paint does not wait.** The first cut, layout and paint run as before; held images are drawn when the batch closes. On a slow network a page's images can appear up to 2 s later than before (one that answers after the batch closed is greedy, as before).
- **Held bodies count.** While held, their encoded bytes are alive: they come off every room (the ledger's, the decodes'), and the cut keeps them in its image reserve beside the held images' rasters and largest decode, within the reserve's cap so text wins. Counted outside the reserve, they cost `heap-cap-photo-prose` 53 of its 154 KB of text and `bigpage` its last 2 KB.
- **Order:** request order, which for a parsed page is document order (Blitz requests images as it parses), not the order the answers arrive in. Images a script inserts come in the order it inserted them.
- **The plan, by levels** (`plan_batch`, `engine/images.rs`):
  - each image's choices come from the same function as a single image's (`choices`: 1/8, 1/4, 1/2 or full size within the caps, the pixel cap and no more detail than the panel needs);
  - every image first gets its cheapest choice by peak, in order, while the whole still fits; one that fits at no choice gets the placeholder;
  - then rounds walk the images in the same order, each moving to its next sharper choice that keeps the whole fitting, until a round moves nothing.

  The guarantee: at the end, no image can be made one choice sharper without the whole passing the room. Equal images end at most one scale apart; unequal ones get no promise beyond that (a later image can end sharper, since fewer bodies wait behind its decode).
- **Fit.** For each shown image, the rasters of the shown ones before it, its own peak and the encoded bodies of every later image (still waiting) must be within the room. Decodes run one after another, so this is the exact need.
- **Bounded:** for `n` images the plan makes at most `4n(3n + 2)` fit checks of `n` steps each, so at most 64 images are planned together (`BATCH`); the rest of a larger batch is greedy, in order. Test `ten_thousand_data_images_plan_with_bounded_work` counts the images planned together and the checks.
- **Over the room at the first cut:** when the first cut leaves less room than the held images need, those that fit at no choice beside the bodies kept before them get the placeholder at once and their bodies go, instead of waiting for the batch to close.
- **Unchanged:** images requested after the batch closed (scripts, lazy loading, responsive re-selection) are greedy; a single image gets the scale `plan` gives it for every room (test `a_single_held_image_is_planned_as_alone`).
- **heap-cap** (wasm32, P4 config, caps 12 / 18 MB; before is this change's base, the decode-peak change): `heap-cap-photo` 6 + 11 shown + grey at 9.21 MB to 17 + 0 at 5.90 MB; `heap-cap-webp` 6 + 16 at 8.79 MB to 19 + 3 at 5.98 MB (three still fit at no scale beside the rest; not broken down, likely the lossless and animated pictures, whose whole-frame decode does not shrink with the scale). The hero is shown smaller and the engine peak falls: the room goes to many small rasters instead of one large one. S3 column: `heap-cap-photo` 1.96 to 1.84 MB, `heap-cap-webp` 1.65 MB both. Every other row identical.

## Reproduce

The scratch patches are small and not pushed: flags `--stream-parse`, `--cut-doc` and `--s3` on `heap-cap-page`, a `FileNet` that truncates under `--cut-doc`, and counters for the stop and the placeholders. Pages: the corpus, `heap-cap`'s generated pages, `testpages/fetch.sh` with more `fetch` lines (listed under Measurements). The decoder bench (`imgbench`) uses Wikimedia Commons featured pictures, some resized or re-encoded with Pillow (progressive, Adam7), and a counting allocator.
