"""WebP fixtures for testpages/webp, made once with Pillow (libwebp): python testpages/webp/make.py testpages/webp.
Synthetic pictures only; Pillow output can differ between libwebp versions, so they are committed."""
import math, sys
from PIL import Image

out = sys.argv[1]
RED, BLUE = (220, 20, 20), (20, 20, 220)

def split(w=64, h=32, alpha=False):
    # Red left half, blue right half; with alpha, the bottom half is transparent.
    im = Image.new("RGBA" if alpha else "RGB", (w, h))
    for y in range(h):
        for x in range(w):
            c = RED if x < w // 2 else BLUE
            im.putpixel((x, y), c + ((255 if y < h // 2 else 0),) if alpha else c)
    return im

split().save(f"{out}/split-lossy.webp", "WEBP", quality=90, method=6)
split().save(f"{out}/split-lossless.webp", "WEBP", lossless=True)
split(alpha=True).save(f"{out}/split-alpha-lossy.webp", "WEBP", quality=90, method=6)
split(alpha=True).save(f"{out}/split-alpha-lossless.webp", "WEBP", lossless=True)
split(alpha=True).save(f"{out}/split-alpha.png", "PNG")
# Two frames: red, then blue. The first frame is the one shown.
red = Image.new("RGB", (64, 32), RED)
blue = Image.new("RGB", (64, 32), BLUE)
red.save(f"{out}/animated.webp", "WEBP", save_all=True, append_images=[blue], duration=200, loop=0, lossless=True)

# A synthetic photo for the test page: smooth gradients and waves, 480 x 320.
def photo(w, h, alpha=False):
    im = Image.new("RGBA" if alpha else "RGB", (w, h))
    px = im.load()
    for y in range(h):
        for x in range(w):
            fx, fy = x / w, y / h
            r = int(128 + 100 * math.sin(6 * fx + 2 * fy))
            g = int(128 + 100 * math.sin(4 * fy + 3 * fx + 1))
            b = int(128 + 100 * math.cos(5 * fx * fy + 2))
            if alpha:
                d = math.hypot(fx - 0.5, fy - 0.5)
                px[x, y] = (r, g, b, 255 if d < 0.35 else max(0, int(255 - (d - 0.35) * 2000)))
            else:
                px[x, y] = (r, g, b)
    return im

photo(480, 320).save(f"{out}/photo-lossy.webp", "WEBP", quality=75)
photo(240, 160).save(f"{out}/photo-lossless.webp", "WEBP", lossless=True)
photo(240, 240, alpha=True).save(f"{out}/badge-alpha.webp", "WEBP", quality=80)
frames = [Image.new("RGB", (120, 80), c) for c in [(30, 150, 60), (200, 120, 0), (0, 0, 0)]]
frames[0].save(f"{out}/animated-green.webp", "WEBP", save_all=True, append_images=frames[1:], duration=300, loop=0, quality=80)
# A large lossy photo (4000 x 3000) for the row-wise decode's memory bound: the small photo
# scaled up, so it stays small to commit.
photo(400, 300).resize((4000, 3000), Image.BICUBIC).save(f"{out}/large-lossy.webp", "WEBP", quality=30, method=6)
