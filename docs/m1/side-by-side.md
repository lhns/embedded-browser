# M1 side-by-side: engine vs Servo vs Chromium

For the owner's review (roadmap node `eng-m1-side-by-side-review`). After sign-off, the goldens are frozen for regression.

- **Engine:** `testpages/golden/<page>.png` is what `cargo test` checks. It is the core API at 1024x600, rendered in 32px bands, RGB565 expanded to 8-bit for the PNG. **Dithering is on** (2026-11-29): the RGBA to RGB565 conversion uses a 4x4 ordered (Bayer) dither keyed on page coordinates. The goldens were regenerated with it, 18-28 % of their pixels changed (dashboard 26 %). The difference shares in the table below were measured before it and are not recomputed; gradients and anti-aliased edges now sit closer to Chromium, flat colours do not change.
- **Reference:** `testpages/reference/<page>.png` is headless Chromium from the pinned Playwright image. Viewport 1024x600, scale 1, scrollbars hidden (`scripts/reference-screenshots.sh`).
  - **Fonts:** both sides use only the two committed Noto Sans TTFs (`crates/embedded-browser-assets/fonts`), so serif and monospace fall back to Noto Sans on both.
  - **JS:** it is not switched off in Chromium. `--blink-settings=scriptEnabled=false` makes `--screenshot` write nothing. Instead, the script refuses pages that contain scripts or event handlers; none of the corpus does.
- **Servo:** `testpages/reference-servo/<page>.png` is real Servo (servoshell 0.8.0-f10f711bc, the pinned v0.8.0-rc1 Linux x86_64 release build) run headless in Docker, 1024x600, same Noto-only fontconfig and no-scripts guard (`scripts/servo-screenshots.sh`). It is a second reference: our engine (Blitz) shares only html5ever and Stylo with Servo, so this answers "renders like Servo?". Servo and Chromium disagree with each other, so neither is ground truth.
- **Difference share:** pixels whose per-channel difference, converted to luma, is over 24 (8-bit), over the whole screen. "Within 1px" is the share left when each engine pixel may match any reference pixel up to 1px away, which separates glyph rasterization (antialiasing, hinting, gamma) from layout shifts.

Differing pixels, same method for every pair (the "within 1px" figure is in brackets):

| page | ours vs Chromium | ours vs Chromium, before the Blitz fork | ours vs Servo | Servo vs Chromium | verdict (proposed) |
|---|---|---|---|---|---|
| dashboard | 1.9 % (0.9 %) | 1.9 % (0.9 %) | 10.6 % (6.6 %) | 11.0 % (7.0 %) | we match Chromium; the gradient differs only by RGB565 banding; Servo lays the grid out differently |
| article | 10.3 % (4.5 %) | 13.8 % (7.9 %) | 11.8 % (5.5 %) | 10.1 % (4.5 %) | caption, placeholder and input width fixed in our Blitz fork (ADR 0009); now as close to Chromium as Servo is |
| links | 4.0 % (2.3 %) | 4.0 % (2.3 %) | 9.2 % (3.6 %) | 9.7 % (3.4 %) | layout matches in all three; Servo's text is slightly wider |

Our render is much closer to Chromium than to Servo on dashboard and links. On article it is now as close to Chromium as Servo is (10.3 % vs 10.1 %, 4.5 % within 1px for both). "Before the Blitz fork" is the render at stock Blitz 0.3.0-beta.6. The script that computed these numbers reproduces the earlier table exactly.

## dashboard

| ours | Servo | Chromium |
|---|---|---|
| ![ours](../../testpages/golden/dashboard.png) | ![Servo](../../testpages/reference-servo/dashboard.png) | ![Chromium](../../testpages/reference/dashboard.png) |

- Layout, text, toggles, radial-gradient bulbs, shadows, status list and chart match.
- The "on" cards' `linear-gradient(160deg, #fff8e1, #fff 60%)` looks like it runs diagonally in our render and nearly vertically in Chromium. **This is RGB565 banding, not Blitz.** Over the first card, our pixels are within 4 levels (8-bit) of the spec's colours everywhere except glyph edges, i.e. within RGB565's half-step. On a 300x200 `linear-gradient(160deg, red, blue 60%)` test box they are within 2 levels. The fade spans only 7 levels of green and 30 of blue, so RGB565 shows it as a few bands whose last edge is the visible diagonal. Dithering in the RGB565 conversion hides it, and has been on since 2026-11-29: the golden shows a dithered fade, not bands.
- The remaining difference against Chromium is on text edges: same font and positions, different glyph rasterization.
- **Servo renders the gradient like Chromium.** Sampled on the first "on" card, the colours are within 3 levels of Chromium's. Ours differ only by RGB565 rounding (e.g. 255,255,247 vs 255,253,248 on the right edge).
- **Servo gets the grid wrong, we get it right.** Servo's three card columns are about 14px wider and the right column about 42px narrower than in Chromium, and "Humidity 40 %" stays on one line instead of wrapping under its label. Our positions match Chromium.

## article

| ours | Servo | Chromium |
|---|---|---|
| ![ours](../../testpages/golden/article.png) | ![Servo](../../testpages/reference-servo/article.png) | ![Chromium](../../testpages/reference/article.png) |

- **`<caption>`, fixed in our Blitz fork:** stock Blitz skipped captions, so the infobox started about 27px higher. Now "Lindmoor" is rendered above the infobox's border and background, and the table box starts at y=170 against Chromium's 169 (caption glyphs within 1px).
- **Search box, fixed in our Blitz fork:** the `<input type="search">` now shows its grey "Search" placeholder. It is 182px wide instead of 314px; Chromium's is 191px. The `flex: 1` input sits inside a `<form>`, so it is not a flex item, and browsers use the default 20-character width; our fork takes 0.6em per character.
- **Still different in the infobox:** we keep the table's 4px padding under `border-collapse: collapse` (Chromium drops it), so cells start 3px further right, and our rows are slightly taller (the box ends at y=509 vs 502). The search box sits 2px higher than in Chromium.
- **Servo, caption: correct.** The "Lindmoor" caption is rendered above the infobox, at Chromium's position (both within 1px).
- **Servo, search input: placeholder correct, width wrong.** The "Search" placeholder shows, as in Chromium. The box is about 123px wide: neither Chromium's 191px nor our 182px (314px before the fork).
- **Servo text wraps differently from Chromium and from us.** Its glyph advances are about 1 % wider, so most paragraph lines break one word earlier (e.g. "had" moves to the next line); Chromium and our render wrap identically. That is why Servo scores no better than 10 % against either.
- Against Chromium, our body text wraps identically, line for line. Floats, links, the colour-grid PNG and the table rows match. Most of the rest is on text edges (glyph rasterization).

## links

| ours | Servo | Chromium |
|---|---|---|
| ![ours](../../testpages/golden/links.png) | ![Servo](../../testpages/reference-servo/links.png) | ![Chromium](../../testpages/reference/links.png) |

- Header bar, numbering, vote arrows, titles, domains and subtext lines match position for position.
- Servo has the same layout, but its text is about 1.3 % wider (domain tags end about 14px later after long titles). Each of the three renderers rasterizes text differently.
- The difference against Chromium is on text edges, mostly the small grey text; about half of it disappears with a 1px tolerance, the rest is glyph rasterization (weight/gamma), not layout.

## Not covered by these screenshots
- Only the first screen of each page is compared. Scrolling is tested against a full-screen render at the same offset (`crates/embedded-browser/src/scroll_tests.rs`), not against Chromium.
- Fetched real pages (Wikipedia, HN) are not committed (corpus policy). `embedded-browser-sim --headless <url> --out x.png` renders them for ad-hoc checks.
