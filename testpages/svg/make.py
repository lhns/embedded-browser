"""SVG files for testpages/svg-files.html: python testpages/svg/make.py testpages/svg.
Synthetic, the shapes of what a Wikipedia page loads as <img src=x.svg>: UI icons of a few hundred
bytes (paths drawn after Wikimedia's MIT-licensed OOUI icons), a logo with gradients, and a detailed
map-like drawing of many paths."""
import math, random, sys

OUT = sys.argv[1]
random.seed(7)

def write(name, body, w, h, vb=None):
    vb = vb or f"0 0 {w} {h}"
    with open(f"{OUT}/{name}", "w", newline="\n") as f:
        f.write(f'<?xml version="1.0" encoding="UTF-8"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="{vb}">\n{body}\n</svg>\n')

# Icons: 20 x 20, one or two paths each.
icons = {
    "search": '<path d="M12.2 13.6a7 7 0 1 1 1.4-1.4l5.4 5.4-1.4 1.4zM3 8a5 5 0 1 0 10 0A5 5 0 0 0 3 8"/>',
    "menu": '<path d="M1 3h18v2H1zm0 6h18v2H1zm0 6h18v2H1z"/>',
    "edit": '<path d="m16.77 8 1.94-2a1 1 0 0 0 0-1.41l-3.34-3.3a1 1 0 0 0-1.41 0L12 3.23zM1 14.25V19h4.75l9.96-9.96-4.75-4.75z"/>',
    "star": '<path d="M10 1l2.8 6 6.2.6-4.7 4.2 1.4 6.2L10 14.8 4.3 18l1.4-6.2L1 7.6l6.2-.6z"/>',
    "language": '<path d="M20 18h-1.44a.6.6 0 0 1-.4-.12.8.8 0 0 1-.23-.31L17 15h-5l-1 2.54a.8.8 0 0 1-.22.3.6.6 0 0 1-.4.14H9l4.55-11.47h1.89zm-3.53-4.31L14.89 9.5a12 12 0 0 1-.39-1.24q-.09.37-.19.69l-.19.56-1.58 4.19zm-6.3-1.58a13.4 13.4 0 0 1-2.91-1.41 11.46 11.46 0 0 0 2.81-5.37H12V4H7.31a4 4 0 0 0-.2-.56C6.87 2.79 6.6 2 6.6 2l-1.47.5s.4.89.6 1.5H0v1.33h2.15A11.23 11.23 0 0 0 5 10.7a17.2 17.2 0 0 1-5 2.1q.56.82.87 1.38a23.3 23.3 0 0 0 5.22-2.51 15.6 15.6 0 0 0 3.56 1.77zM3.63 5.33h4.91a8.1 8.1 0 0 1-2.45 4.45 9.1 9.1 0 0 1-2.46-4.45"/>',
    "bell": '<path d="M16 7a5.38 5.38 0 0 0-4.46-4.85C11.6 1.46 11.53 0 10 0S8.4 1.46 8.46 2.15A5.38 5.38 0 0 0 4 7v6l-2 2v1h16v-1l-2-2zm-6 13a3 3 0 0 0 3-3H7a3 3 0 0 0 3 3"/>',
    "user": '<path d="M10 11c-5.92 0-8 3-8 5v3h16v-3c0-2-2.08-5-8-5"/><circle cx="10" cy="5.5" r="4.5"/>',
    "watch": '<path d="M20 7h-7L10 .5 7 7H0l5.46 5.47-1.64 7 6.18-3.7 6.18 3.73-1.63-7z"/>',
    "info": '<path d="M4 10a6 6 0 1 0 12 0 6 6 0 0 0-12 0m6-8a8 8 0 1 1 0 16 8 8 0 0 1 0-16m1 7v5H9V9zm0-1V6H9v2z"/>',
    "expand": '<path d="m17.5 4.75-7.5 7.5-7.5-7.5L1 6.25l9 9 9-9z"/>',
    "close": '<path d="m4.34 2.93 12.73 12.73-1.41 1.41L2.93 4.35z"/><path d="M17.07 4.34 4.34 17.07l-1.41-1.41L15.66 2.93z"/>',
    "link": '<path d="M4.83 15h2.91a4.9 4.9 0 0 1-1.55-2H5a3 3 0 1 1 0-6h3a3 3 0 0 1 2.82 4h2.08a5 5 0 0 0 .1-1 5 5 0 0 0-5-5H5a5 5 0 0 0-.17 10"/><path d="M16.83 5h-2.91a4.9 4.9 0 0 1 1.55 2H17a3 3 0 1 1 0 6h-3a3 3 0 0 1-2.82-4H9.1a5 5 0 0 0-.1 1 5 5 0 0 0 5 5h3a5 5 0 0 0 .17-10z"/>',
}
for name, body in icons.items():
    write(f"icon-{name}.svg", f'<g fill="#36c">{body}</g>', 20, 20)

# A logo: gradients and shapes, 135 x 135.
write("logo.svg", '''<defs><radialGradient id="g" cx="40%" cy="35%" r="70%"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#888"/></radialGradient>
<linearGradient id="h" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#335"/><stop offset="1" stop-color="#99a"/></linearGradient></defs>
<circle cx="67.5" cy="67.5" r="62" fill="url(#g)" stroke="url(#h)" stroke-width="4"/>
''' + "\n".join(
    f'<path d="M{67.5 + 55 * math.cos(a):.1f} {67.5 + 55 * math.sin(a):.1f} L{67.5 + 30 * math.cos(a + 0.3):.1f} {67.5 + 30 * math.sin(a + 0.3):.1f} L{67.5 + 30 * math.cos(a - 0.3):.1f} {67.5 + 30 * math.sin(a - 0.3):.1f}z" fill="#222" opacity="0.6"/>'
    for a in [i * math.pi / 8 for i in range(16)]), 135, 135)

# A map: 300 regions with jagged outlines, strokes and fills, about 150 KB.
regions = []
for i in range(300):
    cx, cy = random.uniform(20, 780), random.uniform(20, 480)
    pts = []
    n = random.randint(20, 40)
    for k in range(n):
        a = 2 * math.pi * k / n
        r = random.uniform(8, 22)
        pts.append(f"{cx + r * math.cos(a):.2f},{cy + r * math.sin(a):.2f}")
    fill = f"#{random.randint(0x99, 0xee):02x}{random.randint(0x99, 0xee):02x}{random.randint(0x66, 0xcc):02x}"
    regions.append(f'<path d="M{" L".join(pts)}z" fill="{fill}" stroke="#555" stroke-width="0.6"/>')
write("map.svg", '<rect width="800" height="500" fill="#bde"/>\n' + "\n".join(regions), 800, 500)
