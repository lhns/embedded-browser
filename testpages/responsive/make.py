"""Write the images of responsive.html: solid squares and bars, green for the candidate the
page means to be chosen at a 1024 px viewport and pixel ratio 1, red for every other.
Run once: python testpages/responsive/make.py (Pillow)."""
import pathlib

from PIL import Image

HERE = pathlib.Path(__file__).parent
GREEN, RED = (40, 160, 60), (210, 40, 40)

IMAGES = {
    "x1.png": (60, 60, GREEN),
    "x2.png": (120, 120, RED),
    "w100.png": (100, 40, RED),
    "w200.png": (200, 80, GREEN),
    "w400.png": (400, 160, RED),
    "narrow.png": (60, 60, RED),
    "pic1.png": (60, 60, GREEN),
    "pic2.png": (120, 120, RED),
    "fallback.png": (60, 60, RED),
}

for name, (w, h, colour) in IMAGES.items():
    Image.new("RGB", (w, h), colour).save(HERE / name, optimize=True)
