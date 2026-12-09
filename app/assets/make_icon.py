"""Draws the Borderless app icon: a cursor breaking out through the edge of a screen,
the frame cut away where it passes, so the border no longer holds it.

Run from anywhere:  python3 -I app/assets/make_icon.py [output-dir]
Writes borderless.png (256x256, embedded in the app) and icons/<size>.png next to this file.
"""
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

S = 4  # draw at 4x (1024 px) and scale down for smooth edges
N = 256 * S
HERE = Path(__file__).resolve().parent

# Classic arrow cursor, tip at the origin, in its own units.
CURSOR = [(0, 0), (0, 250), (62, 192), (108, 292), (150, 274), (104, 176), (184, 176)]


def px(v):
    return int(round(v * S))


def gradient(c1, c2):
    """Diagonal gradient, top-left c1 to bottom-right c2."""
    small = Image.new("RGBA", (256, 256))
    p = small.load()
    for y in range(256):
        for x in range(256):
            t = (x + y) / 510
            p[x, y] = tuple(int(a + (b - a) * t) for a, b in zip(c1, c2)) + (255,)
    return small.resize((N, N), Image.BICUBIC)


def shape_mask(draw_fn):
    m = Image.new("L", (N, N), 0)
    draw_fn(ImageDraw.Draw(m))
    return m


def draw():
    img = Image.new("RGBA", (N, N), (0, 0, 0, 0))

    # Background tile.
    tile = shape_mask(lambda d: d.rounded_rectangle([px(8), px(8), px(248), px(248)], radius=px(56), fill=255))
    img.paste(gradient((0x5B, 0x4B, 0xF5), (0x10, 0xB4, 0xE6)), (0, 0), tile)

    # Cursor outline in pixels.
    tip, k = (114, 84), 0.44
    pts = [(px(tip[0] + x * k), px(tip[1] + y * k)) for x, y in CURSOR]
    cursor = shape_mask(lambda d: d.polygon(pts, fill=255))
    # The frame stops short of the cursor: cut a clear band around it.
    # Grown with a blur and a threshold so the frame's cut ends come out rounded.
    clearance = cursor.filter(ImageFilter.GaussianBlur(px(7))).point(lambda v: 255 if v > 12 else 0)

    def frame(box, alpha=255):
        outer = shape_mask(lambda d: d.rounded_rectangle([px(v) for v in box], radius=px(24), fill=255))
        inset = 11
        inner_box = [box[0] + inset, box[1] + inset, box[2] - inset, box[3] - inset]
        inner = shape_mask(lambda d: d.rounded_rectangle([px(v) for v in inner_box], radius=px(14), fill=255))
        ring = ImageChops.subtract(outer, inner)
        ring = ImageChops.subtract(ring, clearance)
        ring = ImageChops.multiply(ring, Image.new("L", (N, N), alpha))
        img.paste(Image.new("RGBA", (N, N), (255, 255, 255, 255)), (0, 0), ImageChops.multiply(ring, tile))

    frame((34, 40, 172, 168))

    # Soft shadow, then the cursor: white with a deep outline.
    shadow = cursor.filter(ImageFilter.GaussianBlur(px(4)))
    shadow = ImageChops.multiply(shadow.transform(shadow.size, Image.AFFINE, (1, 0, 0, 0, 1, -px(4))), Image.new("L", (N, N), 90))
    img.paste(Image.new("RGBA", (N, N), (0x12, 0x10, 0x40, 255)), (0, 0), ImageChops.multiply(shadow, tile))
    d = ImageDraw.Draw(img)
    d.polygon(pts, fill=(255, 255, 255, 255), outline=(0x1E, 0x1B, 0x4B, 255), width=px(3))
    return img


def main():
    out_dir = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE
    big = draw()
    big.resize((256, 256), Image.LANCZOS).save(out_dir / "borderless.png")
    icons = out_dir / "icons"
    icons.mkdir(exist_ok=True)
    for size in (16, 24, 32, 48, 64, 128, 256, 512):
        big.resize((size, size), Image.LANCZOS).save(icons / f"{size}.png")


if __name__ == "__main__":
    main()
