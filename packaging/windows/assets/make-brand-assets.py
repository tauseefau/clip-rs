#!/usr/bin/env python3
"""Regenerate the branded Windows installer artwork in this folder.

Usage (needs Pillow):
    uv run --with pillow python3 packaging/windows/assets/make-brand-assets.py

Inputs:
    logo-mark-512.png       official diyyourdata mark
    logo-horizontal-dark.png  official diyyourdata wordmark (dark background)
    SpaceGrotesk.ttf        Space Grotesk variable font (SIL OFL)

Outputs:
    clip.ico                multi-size app / installer / shortcut icon
    installer-welcome.bmp   NSIS welcome/finish panel, 164x314
    installer-header.bmp    NSIS header strip, 150x57
"""
import os
import re

from PIL import Image, ImageDraw, ImageFont

ASSETS = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(ASSETS, "..", "..", ".."))
FONT = os.path.join(ASSETS, "SpaceGrotesk.ttf")

with open(os.path.join(REPO, "Cargo.toml"), encoding="utf-8") as handle:
    VERSION = re.search(r'^version = "([^"]+)"', handle.read(), re.M).group(1)

GROUND = (7, 10, 16)      # #070a10
SURFACE = (11, 16, 23)    # #0b1017
HAIRLINE = (30, 42, 60)   # #1e2a3c
INK = (232, 238, 247)     # #e8eef7
MUTED = (147, 164, 188)   # #93a4bc
ACCENT = (91, 124, 250)   # #5b7cfa


def font(size, weight=700):
    face = ImageFont.truetype(FONT, size)
    try:
        face.set_variation_by_axes([weight])
    except Exception:
        pass
    return face


def fit_rgba(path, width):
    img = Image.open(path).convert("RGBA")
    height = round(img.height * width / img.width)
    return img.resize((width, height), Image.LANCZOS)


# 1. Multi-size app icon from the official diyyourdata mark
mark = Image.open(os.path.join(ASSETS, "logo-mark-512.png")).convert("RGBA")
mark.save(
    os.path.join(ASSETS, "clip.ico"),
    format="ICO",
    sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
)

# 2. Welcome / finish side panel: 164 x 314
W, H = 164, 314
welcome = Image.new("RGB", (W, H), GROUND)
draw = ImageDraw.Draw(welcome)
# soft brand glow behind the mark
for y in range(H):
    t = max(0.0, 1.0 - abs(y - 84) / 150.0)
    color = tuple(round(GROUND[i] + (24, 36, 82)[i] * t) for i in range(3))
    draw.line([(0, y), (W, y)], fill=color)
# logo mark
logo = Image.open(os.path.join(ASSETS, "logo-mark-512.png")).convert("RGBA").resize((84, 84), Image.LANCZOS)
welcome.paste(logo, ((W - 84) // 2, 42), logo)
# wordmark
word = fit_rgba(os.path.join(ASSETS, "logo-horizontal-dark.png"), 136)
welcome.paste(word, ((W - word.width) // 2, 140), word)
# divider + product name/version
draw.line([(28, 196), (W - 28, 196)], fill=HAIRLINE, width=1)
draw.text((W // 2, 214), "Clip", font=font(28, 700), fill=INK, anchor="mm")
draw.text((W // 2, 242), f"Version {VERSION}", font=font(12, 500), fill=MUTED, anchor="mm")
# accent pill + website at bottom
draw.line([(46, 270), (W - 46, 270)], fill=ACCENT, width=2)
draw.text((W // 2, 288), "diyyourdata.com", font=font(12, 700), fill=INK, anchor="mm")
welcome.save(os.path.join(ASSETS, "installer-welcome.bmp"), format="BMP")

# 3. Header strip: 150 x 57
HW, HH = 150, 57
header = Image.new("RGB", (HW, HH), SURFACE)
hdraw = ImageDraw.Draw(header)
# subtle top highlight line and accent bar
hdraw.line([(0, 0), (HW, 0)], fill=HAIRLINE, width=1)
hdraw.rectangle([0, HH - 3, HW, HH], fill=ACCENT)
hword = fit_rgba(os.path.join(ASSETS, "logo-horizontal-dark.png"), 128)
header.paste(hword, ((HW - hword.width) // 2, (HH - hword.height) // 2 - 1), hword)
header.save(os.path.join(ASSETS, "installer-header.bmp"), format="BMP")

print(f"generated installer assets for Clip {VERSION} in {ASSETS}")
