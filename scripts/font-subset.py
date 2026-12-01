#!/usr/bin/env python3
"""Regenerate the WGL4-class font subset the ESP32-S3 build embeds
(crates/embedded-browser-assets/fonts-wgl4/, feature `fonts-wgl4`).

Needs fontTools (`pip install fonttools`; the committed files were made with 4.65.0).
Run from anywhere: python scripts/font-subset.py [--check]
--check regenerates into a temp dir and fails if the committed files differ.
"""
import pathlib
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
ASSETS = ROOT / "crates" / "embedded-browser-assets"
SRC = ASSETS / "fonts"
DST = ASSETS / "fonts-wgl4"

# Unicode ranges kept (inclusive). Everything else falls back as for any missing glyph.
RANGES = [
    "0020-007E",  # Basic Latin
    "00A0-00FF",  # Latin-1 Supplement
    "0100-017F",  # Latin Extended-A
    "0180-024F",  # Latin Extended-B
    "0370-03FF",  # Greek and Coptic
    "0400-04FF",  # Cyrillic
    "2000-206F",  # General punctuation
    "20A0-20CF",  # Currency symbols
    "2100-214F",  # Letterlike symbols
    "2190-21FF",  # Arrows
    "2200-22FF",  # Mathematical operators
    "25A0-25FF",  # Geometric shapes
]
FONTS = ["NotoSans-Regular.ttf", "NotoSans-Bold.ttf"]


def command(src, out):
    unicodes = ",".join("U+" + r for r in RANGES)
    return [
        sys.executable, "-m", "fontTools.subset", str(src),
        f"--unicodes={unicodes}",
        "--layout-features=*",  # keep kerning and ligatures
        "--notdef-outline",
        f"--output-file={out}",
    ]


def build(out_dir):
    out_dir.mkdir(parents=True, exist_ok=True)
    for name in FONTS:
        subprocess.run(command(SRC / name, out_dir / name), check=True)


def main():
    if "--check" in sys.argv:
        with tempfile.TemporaryDirectory() as tmp:
            build(pathlib.Path(tmp))
            bad = [n for n in FONTS if (pathlib.Path(tmp) / n).read_bytes() != (DST / n).read_bytes()]
        if bad:
            sys.exit(f"font-subset: {bad} differ from the committed subset")
        print("font-subset: committed subset is up to date")
    else:
        build(DST)
        for n in FONTS:
            print(n, (DST / n).stat().st_size)


if __name__ == "__main__":
    main()
