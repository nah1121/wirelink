"""Rasterize the WireLink icon (same geometry as branding/*.svg) and build the Windows .ico.

Usage: python tools/make_icons.py <out_dir>
Writes app-1024.png (feed it to `npx tauri icon`), small-32.png and icon.ico.
Needs Pillow. Sizes 16-32 use the bolder small design, 48 and up use the full design.
"""
import io
import struct
import sys
from pathlib import Path
from PIL import Image, ImageDraw

SS = 4  # supersampling factor
BLUE, GREEN, WHITE, BG = "#38baf6", "#3bb64e", "#ffffff", "#0d1017"

FULL = dict(
    bg_radius=180,
    tiles=[((76, 308, 470, 716), 88, BLUE), ((554, 308, 948, 716), 88, GREEN)],
    stroke=78,
    shaft=((234, 512), (790, 512)),
    heads=[[(324, 420), (228, 512), (324, 604)], [(700, 420), (796, 512), (700, 604)]],
)
SMALL = dict(
    bg_radius=200,
    tiles=[((44, 236, 484, 788), 110, BLUE), ((540, 236, 980, 788), 110, GREEN)],
    stroke=124,
    shaft=((236, 512), (788, 512)),
    heads=[[(340, 376), (224, 512), (340, 648)], [(684, 376), (800, 512), (684, 648)]],
)


def stroke_path(d, pts, w, fill):
    for a, b in zip(pts, pts[1:]):
        d.line([a, b], fill=fill, width=w)
    r = w / 2
    for x, y in pts:  # round caps and joins
        d.ellipse([x - r, y - r, x + r, y + r], fill=fill)


def render(spec, px):
    n = 1024 * SS
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    s = lambda v: v * SS
    d.rounded_rectangle([0, 0, n - 1, n - 1], radius=s(spec["bg_radius"]), fill=BG)
    for (x0, y0, x1, y1), r, color in spec["tiles"]:
        d.rounded_rectangle([s(x0), s(y0), s(x1), s(y1)], radius=s(r), fill=color)
    w = s(spec["stroke"])
    scale = lambda pts: [(s(x), s(y)) for x, y in pts]
    stroke_path(d, scale(spec["shaft"]), w, WHITE)
    for head in spec["heads"]:
        stroke_path(d, scale(head), w, WHITE)
    return img.resize((px, px), Image.LANCZOS)


def build_ico(images):
    blobs = []
    for im in images:
        buf = io.BytesIO()
        im.save(buf, "PNG")
        blobs.append((im.width, buf.getvalue()))
    out = struct.pack("<HHH", 0, 1, len(blobs))
    offset = 6 + 16 * len(blobs)
    for size, data in blobs:
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return out + b"".join(d for _, d in blobs)


if __name__ == "__main__":
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    render(FULL, 1024).save(out / "app-1024.png")
    render(SMALL, 32).save(out / "small-32.png")
    sizes = [(16, SMALL), (24, SMALL), (32, SMALL), (48, FULL), (64, FULL), (128, FULL), (256, FULL)]
    (out / "icon.ico").write_bytes(build_ico([render(spec, px) for px, spec in sizes]))
    print("wrote", sorted(p.name for p in out.iterdir()))
