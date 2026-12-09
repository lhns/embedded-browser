# Test pages

The repo is public, so committed pages are synthetic; real sites are fetched at test time.

| Page | What it stands for |
|---|---|
| `dashboard.html` | Home-Assistant-like dashboard: grid of cards, CSS-only icons, 1024x600 design. No real entities. |
| `article.html` | Encyclopedia-style article about a fictional town: floats, tables, lists, embedded PNG data URIs, ~32 KB of generated text. |
| `links.html` | Link-aggregator front page with login, comment and search forms. |
| `bigpage.html` | Heap-gate stress page: 200 KB stylesheet, infoboxes, tables, six images (1.8 MB decoded). Peaks near the 12 MB cap; see docs/m1/heap.md. No Chromium reference. |
| `form.html` | Sign-up form with fixed-position fields (text, number, textarea, one below the fold), for the on-screen keyboard tests and its golden (`golden/form-keyboard.png`, the page after typing, with a key held). Hand-written, not generated. |
| `responsive.html` | Responsive images: `srcset` with x and w descriptors, `sizes`, `<picture>` with `type` and `media` sources. Green boxes are the candidates meant at 1024 px and pixel ratio 1, red any other. Images from `responsive/make.py`. |
| `textpage.html` | Text-heavy heap case: 6 k nodes of paragraphs, lists and tables, small stylesheet. Tracks the text-block heap cost; gated by `heap-cap` since the Blitz fork's text work (docs/m1/heap.md). No golden or reference. |
| `webp.html` | WebP images decoded in the core (docs/adr/0029): lossy, lossless, alpha over a pattern, an animation's first frame, a CSS background. Golden `golden/webp.png`; no reference. The pictures in `webp/` are synthetic, made once with Pillow (libwebp) by `webp/make.py`. |

- `generate.py` regenerates the pages: `python testpages/generate.py testpages`.
- `fetch.sh` downloads real pages and their stylesheets into `fetched/` (gitignored). Never commit them, and never commit a capture of anyone's own Home Assistant.
- `golden/` holds the engine's renders, checked with a tolerance by `cargo test -p embedded-browser --test golden` (`UPDATE_GOLDENS=1` rewrites them).
- `reference/` holds headless Chromium screenshots for comparison (`scripts/reference-screenshots.sh`); see docs/m1/side-by-side.md.
- `js/` belongs to the JS track.
- `reference-servo/` holds headless Servo screenshots, a second reference (`scripts/servo-screenshots.sh`).
