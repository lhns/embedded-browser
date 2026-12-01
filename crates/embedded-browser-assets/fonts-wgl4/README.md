# WGL4 font subset (ESP32-S3 only)

Noto Sans Regular and Bold cut down to about WGL4, used by the `fonts-wgl4` feature of
`embedded-browser-assets` (enabled by `boards/s3-qemu-browser`). Default builds, the host and the
P4 are unchanged. Decision: owner, 2026-12-01 (`docs/js/j2-design.md`, section 12).

- **Source:** `../fonts/NotoSans-{Regular,Bold}.ttf`, Noto Sans version 1.04 (Monotype Imaging /
  Google, from the `ttf-noto-sans` 0.1.2 crate).
- **Licence:** Apache-2.0 (the source fonts' name table says so), `LICENSE-2.0.txt` here. The
  subsets are derivative works under the same licence.
- **Regenerate:** `python scripts/font-subset.py` (fontTools 4.65.0, `fontTools.subset` = `pyftsubset`;
  `--check` fails if these files are stale). It runs, per font:
  `pyftsubset <src> --unicodes=<ranges> --layout-features=* --notdef-outline --output-file=<dst>`
- **Ranges** (also in the script; the set PR #48 measured at 172 KB): U+0020-007E, 00A0-00FF
  (Latin-1), 0100-017F (Latin Extended-A), 0180-024F (Latin Extended-B), 0370-03FF (Greek),
  0400-04FF (Cyrillic), 2000-206F (punctuation), 20A0-20CF (currency), 2100-214F (letterlike),
  2190-21FF (arrows), 2200-22FF (maths), 25A0-25FF (geometric shapes).
- **Not included:** Vietnamese and other Latin Extended Additional, IPA, spacing modifiers and
  combining marks, box drawing, CJK, the rest. Those characters fall back as for any glyph the
  fonts lack.
- **Size:** 86 084 B Regular + 86 312 B Bold = 172 396 B (full fonts: 408 KB, so about 235 KB saved).
