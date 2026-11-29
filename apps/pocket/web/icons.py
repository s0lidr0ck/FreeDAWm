#!/usr/bin/env python3
"""Draws FreeDAWm Pocket's home-screen icon: icon.svg and the PNG sizes Android asks for.

Original artwork for this project (MIT OR Apache-2.0): a small piece of the honeycomb keyboard,
three natural keys with two sharps nestled above, on the app's dark background. The PNGs are
drawn from the same geometry as the SVG (Pillow), not rasterised from it.

    python3 apps/pocket/web/icons.py          # rewrites icon.svg, icon-192.png, icon-512.png here
"""

import math
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SIZE = 512
BG = "#1e1e1e"
NATURAL = "#d8d8d6"
SHARP = "#4084c4"
R = 70.0  # hexagon radius (centre to corner)
GAP = 6.0  # drawn this much smaller, so the gaps show
W = math.sqrt(3) * R


def hexes():
    """(cx, cy, colour) for the five keys, centred on the canvas."""
    lines = 1.5 * R
    top_y = 256 - lines / 2 - 12  # sharps' line
    low_y = top_y + lines  # naturals' line
    keys = [(256 + (i - 1) * W, low_y, NATURAL) for i in range(3)]
    keys += [(256 + (i - 0.5) * W, top_y, SHARP) for i in range(2)]
    return keys


def corners(cx, cy, r, scale=1.0):
    return [(cx * scale + r * scale * math.cos(math.radians(a)), cy * scale + r * scale * math.sin(math.radians(a))) for a in (-90, -30, 30, 90, 150, 210)]


def svg():
    parts = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIZE} {SIZE}">', f'<rect width="{SIZE}" height="{SIZE}" rx="96" fill="{BG}"/>']
    for cx, cy, colour in hexes():
        pts = " ".join(f"{x:.1f},{y:.1f}" for x, y in corners(cx, cy, R - GAP))
        parts.append(f'<polygon points="{pts}" fill="{colour}"/>')
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


def png(size):
    from PIL import Image, ImageDraw

    big = size * 4  # drawn large, then scaled down: smooth edges
    s = big / SIZE
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([0, 0, big - 1, big - 1], radius=96 * s, fill=BG)
    for cx, cy, colour in hexes():
        d.polygon(corners(cx, cy, R - GAP, s), fill=colour)
    return img.resize((size, size), Image.LANCZOS)


def main():
    with open(os.path.join(HERE, "icon.svg"), "w") as f:
        f.write(svg())
    for size in (192, 512):
        png(size).save(os.path.join(HERE, f"icon-{size}.png"), optimize=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
