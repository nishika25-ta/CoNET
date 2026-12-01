"""Draws the CoNET mark: a C-shaped screen with a second screen plugged into its opening.

Small sizes are drawn with thicker strokes instead of being scaled down, so they stay legible.
Run from the repository root: python host/assets/make_icons.py
"""
from pathlib import Path
from PIL import Image, ImageDraw

INK, PAPER, CABLE = (22, 24, 26, 255), (244, 245, 242, 255), (255, 196, 0, 255)
ROOT = Path(__file__).resolve().parents[2]
SS = 8  # supersampling


def mark(size, plate=True, scale=1.0):
    n = size * SS
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    u = n / 112
    if plate:
        d.rounded_rectangle((0, 0, n - 1, n - 1), radius=(25 if size >= 32 else 18) * u, fill=INK)
    # (stroke, C box, tablet box) on a 112 grid, optically adjusted per size
    if size >= 64:
        w, c, t = 11, (24, 28, 78, 84), (52, 44, 92, 68)
    elif size >= 32:
        w, c, t = 13, (22, 26, 80, 86), (50, 42, 94, 70)
    else:
        w, c, t = 16, (18, 22, 82, 90), (50, 40, 100, 72)
    k = lambda v: (56 + (v - 56) * scale) * u
    half = w / 2
    x0, y0, x1, y1 = c
    gap = 6 + half  # how far the arms reach past the corner, toward the opening
    ink = PAPER
    r = lambda a, b, cc, dd, col: d.rectangle((k(a), k(b), k(cc) - 1, k(dd) - 1), fill=col)
    r(x0 - half, y0 - half, x1 + half, y0 + half, ink)
    r(x0 - half, y1 - half, x1 + half, y1 + half, ink)
    r(x0 - half, y0 - half, x0 + half, y1 + half, ink)
    r(x1 - half, y0 - half, x1 + half, y0 + gap, ink)
    r(x1 - half, y1 - gap, x1 + half, y1 + half, ink)
    r(*t, CABLE)
    return img.resize((size, size), Image.LANCZOS)


def main():
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    frames = [mark(s) for s in sizes]
    frames[-1].save(ROOT / "host/assets/conet.ico", sizes=[(s, s) for s in sizes], append_images=frames[:-1])
    mark(512).save(ROOT / "host/assets/conet-512.png")
    # Android adaptive icon foreground: 108 dp canvas with the art inside the 66 dp safe zone.
    res = ROOT / "client/app/src/main/res"
    for name, dpi in (("mdpi", 1), ("hdpi", 1.5), ("xhdpi", 2), ("xxhdpi", 3), ("xxxhdpi", 4)):
        out = res / f"mipmap-{name}" / "ic_launcher_foreground.png"
        out.parent.mkdir(parents=True, exist_ok=True)
        mark(round(108 * dpi), plate=False, scale=0.72).save(out)
    for name, dpi in (("mdpi", 1), ("hdpi", 1.5), ("xhdpi", 2), ("xxhdpi", 3), ("xxxhdpi", 4)):
        mark(round(40 * dpi)).save(res / f"mipmap-{name}" / "ic_mark.png")
    # White silhouette for the status bar.
    for name, dpi in (("mdpi", 1), ("hdpi", 1.5), ("xhdpi", 2), ("xxhdpi", 3), ("xxxhdpi", 4)):
        art = mark(round(24 * dpi), plate=False, scale=1.1)
        white = Image.new("RGBA", art.size, (255, 255, 255, 0))
        white.putalpha(art.getchannel("A"))
        out = res / f"drawable-{name}" / "ic_status.png"
        out.parent.mkdir(parents=True, exist_ok=True)
        white.save(out)


if __name__ == "__main__":
    main()
