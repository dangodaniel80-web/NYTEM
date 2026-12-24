#!/usr/bin/env python3
"""Draws the app icon from Hoot, the owl of the logo: install/mynte.{png,ico,icns} and the picture
in crates/mynte-cli/src/window/index.html. The owl itself is in crates/mynte-cli/src/chat.rs.
Run it only when the logo changes. Needs Pillow. Usage: python3 tools/make_icon.py"""
import re
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
LIGHT, DEEP, SHADE, WHITE = (195, 171, 255), (109, 75, 216), (20, 0, 60), (255, 255, 255)

source = (ROOT / "crates/mynte-cli/src/chat.rs").read_text(encoding="utf-8")
owl = re.findall(r'"([.BDEPL]{16})"', source.split("const HOOT", 1)[1].split("];", 1)[0])
assert len(owl) == 16, "the owl was not found in chat.rs"


def mix(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def colour(pixel, x, y):
    body = mix(LIGHT, DEEP, (y * 0.85 + x * 0.15) / 15)
    return {"B": body, "D": mix(body, SHADE, 0.35), "E": WHITE, "P": (33, 20, 63), "L": mix(LIGHT, WHITE, 0.75)}[pixel]


small = Image.new("RGBA", (16, 16), (0, 0, 0, 0))
rects = []
for y, row in enumerate(owl):
    for x, pixel in enumerate(row):
        if pixel != ".":
            small.putpixel((x, y), colour(pixel, x, y) + (255,))
    for run in re.finditer(r"([BDEPL])\1*", row):
        # A little too high, so no line shows between two rows.
        rects.append(f'<path class="{run[1].lower()}" d="M{run.start()} {y}h{len(run[0])}v1.02h-{len(run[0])}z"/>')

out = ROOT / "install"
# Every size is made from the pixels themselves, so the owl stays sharp.
size = lambda s: small.resize((s, s), Image.NEAREST if s % 16 == 0 else Image.BOX)
size(256).save(out / "mynte.png", optimize=True)
sizes = (16, 24, 32, 48, 64, 128, 256)
size(256).save(out / "mynte.ico", sizes=[(s, s) for s in sizes], append_images=[size(s) for s in sizes[:-1]])
size(512).save(out / "mynte.icns")

page = ROOT / "crates/mynte-cli/src/window/index.html"
picture = f"""<svg class="logo" viewBox="0 0 16 16" aria-hidden="true">
    <defs><linearGradient id="hoot" gradientUnits="userSpaceOnUse" x1="7" y1="0" x2="9" y2="16"><stop class="light"/><stop class="deep" offset="1"/></linearGradient></defs>
    {"".join(rects)}
  </svg>"""
html = page.read_text(encoding="utf-8")
page.write_text(re.sub(r'<svg class="logo".*?</svg>', lambda _: picture, html, count=1, flags=re.S), encoding="utf-8", newline="\n")
