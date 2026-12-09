#!/usr/bin/env python3
"""Check eb-desktop --screenshot PNGs (the desktop smoke test, docs/desktop.md): the toolbar's
background is at the top and the page below it is not blank. Standard library only."""
import struct
import sys
import zlib

TOOLBAR = (0xEE, 0xF1, 0xF5)
HEIGHT = 40


def read_png(path):
    data = open(path, "rb").read()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    pos, idat, w = 8, b"", 0
    while pos < len(data):
        n, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + n]
        if kind == b"IHDR":
            w, h, depth, colour = struct.unpack(">IIBB", body[:10])
            assert (depth, colour) == (8, 2), "expected 8-bit RGB"
        elif kind == b"IDAT":
            idat += body
        pos += 12 + n
    raw, stride, rows, prev = zlib.decompress(idat), w * 3, [], bytearray(w * 3)
    for y in range(h):
        f, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - 3] if i >= 3 else 0
            b, c = prev[i], prev[i - 3] if i >= 3 else 0
            if f == 1:
                line[i] = (line[i] + a) & 255
            elif f == 2:
                line[i] = (line[i] + b) & 255
            elif f == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(line)
        prev = line
    return w, h, rows


def check(path):
    w, h, rows = read_png(path)
    px = lambda x, y: tuple(rows[y][x * 3:x * 3 + 3])
    assert px(w // 2, 2) == TOOLBAR, f"{path}: no toolbar at the top: {px(w // 2, 2)}"
    page = {px(x, y) for y in range(HEIGHT + 4, h, 7) for x in range(0, w, 7)}
    assert len(page) > 2, f"{path}: the page is blank"
    print(f"{path}: {w}x{h}, toolbar and page drawn ({len(page)} colours sampled)")


for p in sys.argv[1:]:
    check(p)
