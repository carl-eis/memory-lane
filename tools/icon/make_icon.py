"""Draws Memory Lane's app icon: a brain in an amber ring on a dark tile, in the family of
Asset Studio's and Sonic Studio's icons.

Writes crates/memory-lane/assets/icon/memory-lane.ico (Windows .exe icon, all sizes) and
memory-lane.png (256 px, the window and taskbar icon set at run time).

    python tools/icon/make_icon.py [--sheet FILE]

Needs Pillow. `--sheet` also writes every size on light and dark, to look at. Each size is
drawn 8x larger and scaled down.
"""

import math
import sys
from pathlib import Path

from PIL import Image, ImageDraw

AMBER = (0xF5, 0xB5, 0x44, 255)  # theme::AMBER
TILE = (0x15, 0x18, 0x1C, 255)  # theme::CARD
EDGE = (0x2A, 0x2F, 0x36, 255)  # a lighter rim, so the tile reads on a dark taskbar
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
SS = 8
# How much larger the brain is than its coordinates.
GROW = 1.12

# The right half of the brain, in units where the ring is 24 wide; the left half mirrors it.
# Arcs are (from, to, bulge): the bulge is how far the arc swells to the left of its
# direction, so the outline, which runs clockwise from the top, swells outward.
OUTLINE = [
    ((0.0, -5.3), (3.7, -4.5), 1.5),
    ((3.7, -4.5), (5.7, -0.9), 1.2),
    ((5.7, -0.9), (4.7, 3.4), 1.3),
    ((4.7, 3.4), (0.0, 5.3), 1.9),
]
# The folds, left out where they would close up.
FOLDS = [
    ((5.7, -0.9), (2.9, -1.5), -0.7),
    ((4.7, 3.4), (2.5, 1.9), 0.6),
]


def arc(a, b, bulge):
    """The points of a circle's arc from `a` to `b`."""
    (ax, ay), (bx, by) = a, b
    dx, dy = bx - ax, by - ay
    chord = math.hypot(dx, dy)
    radius = (chord * chord / 4 + bulge * bulge) / (2 * bulge)
    # The left of the direction, with y pointing down.
    nx, ny = dy / chord, -dx / chord
    cx = (ax + bx) / 2 - nx * (radius - bulge)
    cy = (ay + by) / 2 - ny * (radius - bulge)
    start = math.atan2(ay - cy, ax - cx)
    turn = math.atan2(by - cy, bx - cx) - start
    turn = (turn + math.pi) % (2 * math.pi) - math.pi
    return [
        (cx + abs(radius) * math.cos(start + turn * i / 48), cy + abs(radius) * math.sin(start + turn * i / 48))
        for i in range(49)
    ]


def draw(size: int) -> Image.Image:
    s = size * SS
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    # Small icons get a tighter margin and a heavier line, or the ring turns to mush.
    small = size <= 24
    margin = s * (0.02 if small else 0.04)
    d.rounded_rectangle(
        [margin, margin, s - margin, s - margin],
        radius=s * 0.22,
        fill=TILE,
        outline=EDGE,
        width=max(SS, round(s * 0.012)),
    )
    logo = s - 2 * margin - s * (0.10 if small else 0.16)
    k = logo / 24.0
    w = k * (2.0 if small else 1.8)
    c = s / 2
    d.ellipse([c - logo / 2, c - logo / 2, c + logo / 2, c + logo / 2], outline=AMBER, width=round(w))

    # The brain has more lines than its siblings' glyphs, so they are a little finer.
    pen = w if small else k * 1.5

    def stroke(points):
        points = [(c + x * k * GROW, c + y * k * GROW) for x, y in points]
        d.line(points, fill=AMBER, width=round(pen))
        # A dot at every point rounds the ends and closes the cracks between the pieces.
        for x, y in points:
            d.ellipse([x - pen / 2, y - pen / 2, x + pen / 2, y + pen / 2], fill=AMBER)

    stroke([(0.0, -5.3), (0.0, 5.3)])
    for a, b, bulge in OUTLINE + ([] if size < 32 else FOLDS):
        points = arc(a, b, bulge)
        stroke(points)
        stroke([(-x, y) for x, y in points])
    return img.resize((size, size), Image.Resampling.LANCZOS)


def sheet(images: dict[int, Image.Image]) -> Image.Image:
    width = sum(images) + 20 * (len(images) + 1)
    out = Image.new("RGB", (width, 592), (0xF0, 0xF0, 0xF0))
    out.paste((0x20, 0x20, 0x20), (0, 296, width, 592))
    for top in (20, 316):
        x = 20
        for n, image in images.items():
            out.paste(image, (x, top), image)
            x += n + 20
    return out


def main() -> None:
    out = Path(__file__).resolve().parents[2] / "crates/memory-lane/assets/icon"
    out.mkdir(parents=True, exist_ok=True)
    images = {n: draw(n) for n in SIZES}
    images[256].save(out / "memory-lane.png")
    images[256].save(
        out / "memory-lane.ico",
        sizes=[(n, n) for n in SIZES],
        append_images=[images[n] for n in SIZES[:-1]],
    )
    if sys.argv[1:2] == ["--sheet"]:
        sheet(images).save(sys.argv[2])
    print(f"wrote {out}")


if __name__ == "__main__":
    main()
