"""Generates the package and app icons (run once; the PNGs are committed).

A page with text lines on DSM's blue, drawn at 4x and downsampled for clean
edges at small sizes.
"""
import sys
from PIL import Image, ImageDraw

out = sys.argv[1]
S = 1024
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle([40, 40, S - 40, S - 40], radius=180, fill=(0, 134, 229, 255))
d.rounded_rectangle([260, 170, S - 260, S - 170], radius=40, fill=(255, 255, 255, 255))
for i, w in enumerate([1.0, 0.85, 1.0, 0.6, 0.9, 0.7]):
    y = 270 + i * 85
    d.rounded_rectangle([340, y, 340 + int((S - 680) * w), y + 36], radius=18, fill=(0, 134, 229, 255))

for size in [16, 24, 32, 48, 64, 72, 256]:
    img.resize((size, size), Image.LANCZOS).save(f"{out}/icon_{size}.png")
