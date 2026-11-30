#!/usr/bin/env python3
"""Zeichnet das Symbol von IDA Info (Standort-Nadel mit Augen auf dunkelblauem Grund, hellblauer Ortungs-Ring) im Stil der
anderen IDA-Symbole. Nur bei Änderungen am Symbol laufen lassen; die PNGs liegen im Repo (der Build braucht kein Pillow).

  pip install pillow && python3 scripts/make-icons.py      (aus android-info/)

Erzeugt:
  android-info/icons/icon-512.png                     Quelle für „tauri icon“ (Workflow)
  android-info/icons/mipmap-*/ic_launcher_foreground.png   Vordergrund des adaptiven Android-Symbols (Figur in der sicheren Mitte)
  frontend/info/icons/*                               Website: favicon, Startbildschirm, maskable
"""
import pathlib

from PIL import Image, ImageDraw

BG = (22, 48, 74)          # #16304a – auch in patch-android.py (ida_icon_bg)
FG = (236, 232, 247)       # wie bei Chats/Launcher
EYE = BG
ACCENT = (143, 208, 255)   # Ortungs-Ring
SS = 4                     # so viel größer zeichnen, dann verkleinern (glatte Kanten)

ROOT = pathlib.Path(__file__).resolve().parents[2]


def figure(d: ImageDraw.ImageDraw, size: int, scale: float, dy: float = 0.0):
    """Nadel + Augen + Ring. Entwurf auf 512er-Raster, mittig skaliert um `scale`."""
    def p(x, y):
        return ((256 + (x - 256) * scale) * size / 512, (256 + (y - 256 + dy) * scale) * size / 512)

    def box(cx, cy, rx, ry):
        (x0, y0), (x1, y1) = p(cx - rx, cy - ry), p(cx + rx, cy + ry)
        return [x0, y0, x1, y1]

    w = lambda v: max(1, round(v * scale * size / 512))
    # Ring unter der Spitze (hinter der Nadel)
    d.ellipse(box(256, 418, 118, 34), outline=ACCENT, width=w(16))
    # Nadel: Kreis + Dreieck zur Spitze (Tangenten bei ±53°)
    cx, cy, r = 256, 210, 124
    d.ellipse(box(cx, cy, r, r), fill=FG)
    d.polygon([p(256 - 99, cy + 74), p(256 + 99, cy + 74), p(256, 414)], fill=FG)
    # Augen
    d.ellipse(box(212, 206, 19, 30), fill=EYE)
    d.ellipse(box(300, 206, 19, 30), fill=EYE)


def render(size: int, scale: float, bg: str, dy: float = 0.0) -> Image.Image:
    big = size * SS
    im = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    if bg == "full":
        d.rectangle([0, 0, big, big], fill=BG)
    elif bg == "rounded":
        d.rounded_rectangle([0, 0, big - 1, big - 1], radius=round(big * 0.22), fill=BG)
    figure(d, big, scale, dy)
    return im.resize((size, size), Image.LANCZOS)


def save(im: Image.Image, path: pathlib.Path, rgb: bool = False):
    path.parent.mkdir(parents=True, exist_ok=True)
    (im.convert("RGB") if rgb else im).save(path, optimize=True)
    print(path.relative_to(ROOT))


app = ROOT / "android-info/icons"
save(render(512, 0.78, "rounded", dy=-6), app / "icon-512.png")
# adaptives Symbol: 108 dp, sichtbar ist nur die Mitte (66 dp, oft rund) – Figur deshalb klein
for name, px in {"mdpi": 108, "hdpi": 162, "xhdpi": 216, "xxhdpi": 324, "xxxhdpi": 432}.items():
    save(render(px, 0.56, "full", dy=-6), app / f"mipmap-{name}/ic_launcher_foreground.png", rgb=True)

web = ROOT / "frontend/info/icons"
save(render(512, 0.78, "rounded", dy=-6), web / "icon-512.png")
save(render(192, 0.78, "rounded", dy=-6), web / "icon-192.png")
save(render(512, 0.66, "full", dy=-6), web / "maskable-512.png")
save(render(192, 0.66, "full", dy=-6), web / "maskable-192.png")
save(render(180, 0.74, "full", dy=-6), web / "apple-touch-icon.png", rgb=True)
save(render(64, 0.86, "rounded", dy=-6), web / "favicon-64.png")
save(render(32, 0.9, "rounded", dy=-6), web / "favicon-32.png")
