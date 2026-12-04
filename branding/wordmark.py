#!/usr/bin/env python3
"""Axion wordmark, drawn in the manner of Proton's text logo.

One solid magenta on a 32-unit-high box, geometric strokes, flat cuts and
Proton's corner radii. The A and the x are one ligature: the A's right leg is
also the x's falling stroke, and the x's rising stroke sits low inside the A
like a crossbar. The single bit of depth is a short shadow where the rising
stroke comes out from under the leg. The same colour works on light and dark
surfaces.

    python3 branding/wordmark.py   # writes out/wordmark.svg and a preview
"""
from math import atan2, cos, hypot, sin, tan
from pathlib import Path
import re
import subprocess

import render

OUT = Path(__file__).resolve().parent / "out"
SW = 4.45                 # stroke weight (Proton's is about 4.45)
CAP, TOP, BASE = 0.0, 7.7, 24.9
MID = (TOP + BASE) / 2
R = (BASE - TOP) / 2 - SW / 2
GAP = 3.0
LEAN = 9.2    # horizontal travel of each leg of the A
RC = 4.25     # apex radius on the centre line: 2.24 inside, 6.26 outside, as Proton
SLOPE = 0.85  # rising stroke of the x, dx per dy
SHADE = 3.2   # length of the shadow beyond the leg
INK = "#E8005F"
FOLD = "#4A0020"


def glyphs():
    out = []
    x = 0.0
    # A: a centre line with a rounded apex, stroked and cut flat at the
    # baseline. Its right leg is also the x's falling stroke.
    hw = SW / 2
    lean, rcn = LEAN, RC
    h = atan2(lean, BASE)                  # half apex angle
    vx = x + hw / cos(h) + lean            # apex vertex of the centre line
    vy = CAP + hw + rcn - rcn / sin(h)     # so the outer curve touches the cap line
    lf = (vx - lean * (BASE - vy) / BASE, BASE)
    rf = (vx + lean * (BASE - vy) / BASE, BASE)
    tl = rcn / tan(h)                      # tangent length from the vertex
    dl = hypot(lean, BASE)
    ux, uy = lean / dl, BASE / dl
    p1 = (vx - ux * tl, vy + uy * tl)
    p2 = (vx + ux * tl, vy + uy * tl)
    centre = (f"M{lf[0] - ux * 8:.3f} {BASE + uy * 8:.3f}L{p1[0]:.3f} {p1[1]:.3f}"
              f"A{rcn} {rcn} 0 0 1 {p2[0]:.3f} {p2[1]:.3f}L{rf[0] + ux * 8:.3f} {BASE + uy * 8:.3f}")
    leg_a, leg_b = (vx, vy), rf
    left_inner = lambda y: lf[0] + (vx - lf[0]) * (BASE - y) / (BASE - vy) + hw / cos(h)
    out.append(f'<path d="{centre}" class="s" stroke-linejoin="miter" stroke-miterlimit="20" clip-path="url(#cap)"/>')
    # Right leg centre line as a function of y.
    legx = lambda y: leg_a[0] + (leg_b[0] - leg_a[0]) * (y - leg_a[1]) / (leg_b[1] - leg_a[1])
    d = SW * hypot(leg_b[0] - leg_a[0], leg_b[1] - leg_a[1]) / (leg_b[1] - leg_a[1])
    Rr = lambda y: legx(y) + d / 2
    L = lambda y: left_inner(y) - SW
    # Rising stroke of the x: crosses the leg's centre at mid x-height, so all
    # four arms match; its lower arm stays inside the A, clear of the left leg.
    c = (legx(MID), MID)
    slope = SLOPE
    a0 = (c[0] - slope * (BASE - MID), BASE)
    a1 = (c[0] + slope * (MID - TOP), TOP)
    ext = lambda p, q, t: (p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t)
    s0, s1 = ext(a0, a1, -0.3), ext(a0, a1, 1.2)
    out.append(f'<clipPath id="slash"><path d="M{L(BASE) + 0.01} {BASE}L{L(TOP)} {TOP}H400V{BASE}Z"/></clipPath>')
    out.append(f'<path d="M{s0[0]:.2f} {s0[1]:.2f}L{s1[0]:.2f} {s1[1]:.2f}" class="s" clip-path="url(#slash)"/>')
    # Where the rising stroke comes out from under the leg it is in shadow:
    # dark at the leg's edge, fading over SHADE units along the stroke.
    ux, uy = (a1[0] - a0[0]), (a1[1] - a0[1])
    n = hypot(ux, uy)
    ux, uy = ux / n, uy / n
    # Point where the stroke's centre leaves the leg's right edge.
    t = 0.0
    while Rr(a0[1] + uy * t) > a0[0] + ux * t:
        t += 0.02
    e = (a0[0] + ux * t, a0[1] + uy * t)
    shade = (e, (e[0] + ux * SHADE, e[1] + uy * SHADE))
    back = (e[0] - ux * 3, e[1] - uy * 3)  # starts under the leg, hidden
    out.append(f'<path d="M{back[0]:.2f} {back[1]:.2f}L{shade[1][0]:.2f} {shade[1][1]:.2f}" stroke="url(#dive)"/>')
    # Right leg on top.
    out.append(f'<path d="M{legx(TOP - 2):.3f} {TOP - 2}L{legx(BASE + 3):.3f} {BASE + 3}" class="s" clip-path="url(#band)"/>')
    dive = shade
    x = max(Rr(BASE), a1[0] + SW / 2 * hypot(1, slope)) + GAP + 0.6
    # i: stem and a round dot.
    sx = x + SW / 2
    out.append(f'<path d="M{sx} {TOP}V{BASE}" class="s"/>')
    out.append(f'<circle cx="{sx}" cy="{TOP - 4.6}" r="{SW / 2}" class="f"/>')
    x += SW + GAP
    # o
    cx = x + SW / 2 + R
    out.append(f'<circle cx="{cx}" cy="{MID}" r="{R}" class="s"/>')
    x = cx + R + SW / 2 + GAP
    # n: Proton's arch, slightly squared.
    lx, rx = x + SW / 2, x + SW / 2 + 2 * R + 0.6
    out.append(f'<path d="M{lx} {BASE}V{MID}C{lx} {TOP + SW / 2 - 1.2} {rx} {TOP + SW / 2 - 1.2} {rx} {MID}V{BASE}" class="s"/>')
    x = rx + SW / 2
    return out, x, dive


def wordmark(prefix="wm", ink=INK):
    body, width, (fx, fy) = glyphs()  # fold shadow runs from fx (dark) to fy
    defs = f'''<defs>
  <linearGradient id="{prefix}-dive" x1="{fx[0]:.2f}" y1="{fx[1]:.2f}" x2="{fy[0]:.2f}" y2="{fy[1]:.2f}" gradientUnits="userSpaceOnUse">
    <stop stop-color="{FOLD}" stop-opacity=".9"/><stop offset="1" stop-color="{FOLD}" stop-opacity="0"/></linearGradient>
  <clipPath id="{prefix}-cap"><rect x="-10" y="{CAP}" width="400" height="{BASE - CAP}"/></clipPath>
  <clipPath id="{prefix}-band"><rect x="-10" y="{TOP}" width="400" height="{BASE - TOP}"/></clipPath>
</defs>'''
    svg = "\n".join(body)
    svg = svg.replace('class="s"', f'stroke="{ink}"').replace('class="f"', f'fill="{ink}" stroke="none"')
    svg = re.sub(r"url\(#([a-z]+)\)", lambda m: f"url(#{prefix}-{m[1]})", svg)
    svg = re.sub(r'id="([a-z]+)"', lambda m: f'id="{prefix}-{m[1]}"', svg)
    return width, f'{defs}\n<g fill="none" stroke-width="{SW}" stroke-linecap="butt">\n{svg}\n</g>'


def standalone(prefix="wm"):
    width, body = wordmark(prefix)
    w = width + 1
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="{w * 4:.0f}" height="104" viewBox="-0.5 -0.5 {w:.2f} 26" role="img" aria-label="Axion">\n<title>Axion</title>\n{body}\n</svg>\n'


def preview():
    cells = []
    for i, bg in enumerate(["#100E10", "#F5F4F5"]):
        y = i * 340
        cells.append(f'<rect y="{y}" width="1400" height="340" fill="{bg}"/>')
        _, wm = wordmark(f"w{i}")
        cells.append(f'<g transform="translate(70 {y + 70}) scale(7.6)">{wm}</g>')
        cells.append(f'<g transform="translate(760 {y + 40}) scale(.9)">{render.mark_inner(f"t{i}")}</g>')
        for j, size in enumerate([16, 24, 32, 48]):
            cells.append(f'<g transform="translate({1040 + j * 70} {y + 110 - size / 2}) scale({size / 256})">{render.mark_inner(f"t{i}{size}")}</g>')
        _, wm = wordmark(f"s{i}")
        cells.append(f'<g transform="translate(1040 {y + 200}) scale({32 / 256})">{render.mark_inner(f"ts{i}")}</g>')
        cells.append(f'<g transform="translate(1082 {y + 205}) scale(.88)">{wm}</g>')
        _, wm = wordmark(f"u{i}")
        cells.append(f'<g transform="translate(1040 {y + 270}) scale(.6)">{wm}</g>')
    (OUT / "brand-preview.svg").write_text('<svg xmlns="http://www.w3.org/2000/svg" width="1400" height="680">' + "\n".join(cells) + "</svg>")
    subprocess.run(["rsvg-convert", str(OUT / "brand-preview.svg"), "-o", str(OUT / "brand-preview.png")], check=True)


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    (OUT / "wordmark.svg").write_text(standalone())
    preview()
