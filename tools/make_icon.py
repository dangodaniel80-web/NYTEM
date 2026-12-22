#!/usr/bin/env python3
"""Draws the app icon from the logo and writes install/triple-m.{png,ico,icns}.
Run it only when the logo changes. Needs Pillow. Usage: python3 tools/make_icon.py"""
from pathlib import Path

from PIL import Image, ImageDraw

M = ["XXX...XXX", "XXXX.XXXX", "XXXXXXXXX", "XX.XXX.XX", "XX..X..XX", "XX.....XX", "XX.....XX", "XX.....XX"]
SIZE, PIXEL = 1024, 64
INK, LAYERS = (22, 40, 58, 255), [(2, (125, 62, 66)), (1, (182, 74, 74)), (0, (255, 112, 100))]

icon = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
draw = ImageDraw.Draw(icon)
draw.rounded_rectangle((64, 64, SIZE - 64, SIZE - 64), 190, fill=INK)
left, top = (SIZE - 11 * PIXEL) // 2, (SIZE - 10 * PIXEL) // 2
for back, colour in LAYERS:
    for y, row in enumerate(M):
        for x, cell in enumerate(row):
            if cell == "X":
                px, py = left + (x + 2 - back) * PIXEL, top + (y + 2 - back) * PIXEL
                draw.rectangle((px, py, px + PIXEL - 1, py + PIXEL - 1), fill=colour)

out = Path(__file__).resolve().parent.parent / "install"
icon.resize((256, 256), Image.LANCZOS).save(out / "triple-m.png", optimize=True)
icon.save(out / "triple-m.ico", sizes=[(s, s) for s in (16, 24, 32, 48, 64, 128, 256)])
icon.resize((512, 512), Image.LANCZOS).save(out / "triple-m.icns")
