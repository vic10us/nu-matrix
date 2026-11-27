"""Generates the nu-matrix brand assets into assets/brand/ (run from anywhere):

    python tools/brand/make_brand.py

The mark: a rounded tile with a 3x3 grid of matrix cross-points, two of them joined by
amber and blue signal wires (a route through the matrix). One geometry (100 x 100 units) feeds
the SVG files and the rasterised PNG / ICO files; below 32 px a simplified mark is drawn
(no inactive points, thicker wires) so it stays legible.
Requires Pillow. The wordmark PNG uses Segoe UI Semibold (Windows); the SVG wordmark names
Inter / Segoe UI and falls back to the system sans-serif.
"""
import os
from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
OUT = os.path.join(ROOT, 'assets', 'brand')

# Palette (matches the app: theme::ACCENT and the Router's accent / canvas).
TILE = (0x1B, 0x1F, 0x26)
TILE_EDGE = (0x34, 0x3B, 0x49)
DOT = (0x3A, 0x42, 0x52)
AMBER = (0xF0, 0xC8, 0x30)
BLUE = (0x5B, 0x9D, 0xF5)
INK = (0xE7, 0xEA, 0xF0)      # wordmark on dark
INK_DARK = (0x1B, 0x20, 0x28)  # wordmark on light

GRID = [28, 50, 72]
# Wires: (start, control 1, control 2, end, colour, width).
WIRES = [
    ((28, 28), (56, 28), (44, 72), (72, 72), AMBER, 9),
    ((28, 72), (52, 72), (48, 50), (72, 50), BLUE, 7),
]


def covered(gx, gy):
    """A grid point under a wire (not drawn, it would peek out from under the stroke)."""
    for p0, p1, p2, p3, _, w in WIRES:
        if any((x - gx) ** 2 + (y - gy) ** 2 < (w / 2 + 6) ** 2 for x, y in bezier(p0, p1, p2, p3)):
            return True
    return False


def hexc(c):
    return '#%02X%02X%02X' % c


def bezier(p0, p1, p2, p3, n=64):
    pts = []
    for i in range(n + 1):
        t = i / n
        u = 1 - t
        x = u ** 3 * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t ** 3 * p3[0]
        y = u ** 3 * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t ** 3 * p3[1]
        pts.append((x, y))
    return pts


# ---------------------------------------------------------------- SVG

def svg_mark(simple=False, standalone=True, x=0, y=0, size=100):
    s = size / 100
    g = [f'<g transform="translate({x} {y}) scale({s})">']
    g.append(f'<rect x="4" y="4" width="92" height="92" rx="22" fill="{hexc(TILE)}" stroke="{hexc(TILE_EDGE)}" stroke-width="2"/>')
    active = {w[0] for w in WIRES} | {w[3] for w in WIRES}
    if not simple:
        for gy in GRID:
            for gx in GRID:
                if (gx, gy) not in active:
                    g.append(f'<circle cx="{gx}" cy="{gy}" r="5" fill="{hexc(DOT)}"/>')
    for p0, p1, p2, p3, c, w in WIRES:
        ww = w * (1.4 if simple else 1)
        # Halo in the tile colour: the wire passes cleanly over the grid points and the other wire.
        g.append(f'<path d="M{p0[0]} {p0[1]} C{p1[0]} {p1[1]} {p2[0]} {p2[1]} {p3[0]} {p3[1]}" fill="none" stroke="{hexc(TILE)}" stroke-width="{ww + 6}" stroke-linecap="round"/>')
        g.append(f'<path d="M{p0[0]} {p0[1]} C{p1[0]} {p1[1]} {p2[0]} {p2[1]} {p3[0]} {p3[1]}" fill="none" stroke="{hexc(c)}" stroke-width="{ww}" stroke-linecap="round"/>')
        for p in (p0, p3):
            g.append(f'<circle cx="{p[0]}" cy="{p[1]}" r="{7 if not simple else 9}" fill="{hexc(c)}"/>')
    g.append('</g>')
    body = '\n  '.join(g)
    if not standalone:
        return body
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="512" height="512">\n  <title>nu-matrix</title>\n  {body}\n</svg>\n'


def svg_logo(ink):
    mark = svg_mark(standalone=False, x=0, y=0, size=100)
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 430 100" width="860" height="200">\n'
            f'  <title>nu-matrix</title>\n  {mark}\n'
            f'  <text x="122" y="68" font-family="Inter, \'Segoe UI\', system-ui, sans-serif" font-size="56" font-weight="600" letter-spacing="-1" fill="{hexc(ink)}">'
            f'nu<tspan fill="{hexc(AMBER)}">-</tspan>matrix</text>\n</svg>\n')


# ---------------------------------------------------------------- raster

def raster_mark(px):
    """The mark at px x px (supersampled 8x, then downscaled)."""
    simple = px < 32
    ss = 8
    S = px * ss
    k = S / 100
    im = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    edge = max(1, int(2 * k)) if px >= 48 else 0
    d.rounded_rectangle([4 * k, 4 * k, 96 * k, 96 * k], radius=22 * k, fill=TILE + (255,), outline=TILE_EDGE + (255,) if edge else None, width=edge)
    active = {w[0] for w in WIRES} | {w[3] for w in WIRES}
    if not simple:
        for gy in GRID:
            for gx in GRID:
                if (gx, gy) not in active:
                    r = 5 * k
                    d.ellipse([gx * k - r, gy * k - r, gx * k + r, gy * k + r], fill=DOT + (255,))
    for p0, p1, p2, p3, c, w in WIRES:
        ww = w * (1.6 if simple else 1) * k
        pts = [(x * k, y * k) for x, y in bezier(p0, p1, p2, p3)]
        if not simple:
            hw = ww + 6 * k
            d.line(pts, fill=TILE + (255,), width=int(hw), joint='curve')
            for x, y in pts[:: max(1, len(pts) // 32)] + [pts[-1]]:
                d.ellipse([x - hw / 2, y - hw / 2, x + hw / 2, y + hw / 2], fill=TILE + (255,))
        d.line(pts, fill=c + (255,), width=int(ww), joint='curve')
        for x, y in pts[:: max(1, len(pts) // 32)] + [pts[-1]]:
            r = ww / 2
            d.ellipse([x - r, y - r, x + r, y + r], fill=c + (255,))
        for p in (p0, p3):
            r = (9 if simple else 7) * k
            d.ellipse([p[0] * k - r, p[1] * k - r, p[0] * k + r, p[1] * k + r], fill=c + (255,))
    return im.resize((px, px), Image.LANCZOS)


def raster_logo(height, ink, bg=None):
    mark = raster_mark(height)
    font_path = r'C:\Windows\Fonts\seguisb.ttf'
    font = ImageFont.truetype(font_path, int(height * 0.56)) if os.path.exists(font_path) else ImageFont.load_default()
    words = [('nu', ink), ('-', AMBER), ('matrix', ink)]
    probe = ImageDraw.Draw(Image.new('RGBA', (1, 1)))
    widths = [probe.textlength(w, font=font) for w, _ in words]
    gap = int(height * 0.22)
    W = height + gap + int(sum(widths)) + int(height * 0.1)
    im = Image.new('RGBA', (W, height), (bg + (255,)) if bg else (0, 0, 0, 0))
    im.alpha_composite(mark, (0, 0))
    d = ImageDraw.Draw(im)
    x = height + gap
    asc, desc = font.getmetrics()
    y = (height - (asc + desc)) // 2 - int(height * 0.04)
    for (w, c), wd in zip(words, widths):
        d.text((x, y), w, font=font, fill=c + (255,))
        x += wd
    return im


def main():
    os.makedirs(os.path.join(OUT, 'png'), exist_ok=True)
    open(os.path.join(OUT, 'nu-matrix-mark.svg'), 'w', encoding='utf-8').write(svg_mark())
    open(os.path.join(OUT, 'nu-matrix-mark-small.svg'), 'w', encoding='utf-8').write(svg_mark(simple=True))
    open(os.path.join(OUT, 'nu-matrix-logo.svg'), 'w', encoding='utf-8').write(svg_logo(INK))
    open(os.path.join(OUT, 'nu-matrix-logo-light.svg'), 'w', encoding='utf-8').write(svg_logo(INK_DARK))
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256, 512, 1024]
    marks = {s: raster_mark(s) for s in sizes}
    for s, im in marks.items():
        im.save(os.path.join(OUT, 'png', f'nu-matrix-{s}.png'))
    ico_sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    marks[256].save(os.path.join(OUT, 'nu-matrix.ico'), sizes=[(s, s) for s in ico_sizes], append_images=[marks[s] for s in ico_sizes if s != 256])
    raster_logo(200, INK).save(os.path.join(OUT, 'png', 'nu-matrix-logo-dark-bg.png'))
    raster_logo(200, INK_DARK).save(os.path.join(OUT, 'png', 'nu-matrix-logo-light-bg.png'))
    # Social / README banner.
    banner = Image.new('RGBA', (1280, 640), (0x13, 0x16, 0x1B, 255))
    logo = raster_logo(180, INK)
    banner.alpha_composite(logo, ((1280 - logo.width) // 2, 200))
    d = ImageDraw.Draw(banner)
    f = ImageFont.truetype(r'C:\Windows\Fonts\segoeui.ttf', 34) if os.path.exists(r'C:\Windows\Fonts\segoeui.ttf') else ImageFont.load_default()
    tag = 'Audio routing matrix and node router for Windows'
    tw = d.textlength(tag, font=f)
    d.text(((1280 - tw) / 2, 430), tag, font=f, fill=(0x98, 0xA2, 0xB3, 255))
    banner.convert('RGB').save(os.path.join(OUT, 'png', 'nu-matrix-banner.png'))
    print('written to', OUT)


if __name__ == '__main__':
    main()
