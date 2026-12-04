#!/usr/bin/env python3
"""Build the Axion mark and the app icons.

The mark is three bound pieces around a triangular core, with a magenta face
and a chrome backing offset up and to the right. The app icons use the same
face, backing and gloss. Everything is plain SVG: paths and linear gradients,
no fonts or images. `wordmark.py` draws the text logo.
"""
from math import cos, hypot, radians, sin
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parent
OUT = ROOT / "out"

DEFS = '''<defs>
  <linearGradient id="face" x1="36" y1="212" x2="220" y2="54" gradientUnits="userSpaceOnUse">
    <stop stop-color="#6A0230"/><stop offset=".45" stop-color="#C00856"/><stop offset=".8" stop-color="#FF3D8F"/><stop offset="1" stop-color="#FF8CC0"/>
  </linearGradient>
  <linearGradient id="rear" x1="26" y1="42" x2="218" y2="220" gradientUnits="userSpaceOnUse">
    <stop stop-color="#D81B6A"/><stop offset="1" stop-color="#5C0128"/>
  </linearGradient>
  <linearGradient id="paper" x1="60" y1="80" x2="180" y2="162" gradientUnits="userSpaceOnUse">
    <stop stop-color="#FFF4F9"/><stop offset="1" stop-color="#E7C3D4"/>
  </linearGradient>
  <linearGradient id="chrome" x1="32" y1="32" x2="232" y2="224" gradientUnits="userSpaceOnUse">
    <stop stop-color="#5E5A62"/><stop offset=".16" stop-color="#C9CCD3"/>
    <stop offset=".28" stop-color="#F4F5F8"/><stop offset=".32" stop-color="#FFFFFF"/>
    <stop offset=".37" stop-color="#9A9AA3"/><stop offset=".5" stop-color="#4A4650"/>
    <stop offset=".56" stop-color="#FF167C"/><stop offset=".62" stop-color="#6A6570"/>
    <stop offset=".75" stop-color="#F2F2F6"/>
    <stop offset=".81" stop-color="#A9A7B0"/><stop offset="1" stop-color="#4C4852"/>
  </linearGradient>
  <linearGradient id="sun" x1="172" y1="82" x2="201" y2="112" gradientUnits="userSpaceOnUse">
    <stop stop-color="#55525A"/><stop offset=".33" stop-color="#D5D7DD"/>
    <stop offset=".47" stop-color="#FFFFFF"/><stop offset=".53" stop-color="#B9B8C0"/>
    <stop offset="1" stop-color="#5A5660"/>
  </linearGradient>
  <linearGradient id="mountain" x1="44" y1="148" x2="186" y2="218" gradientUnits="userSpaceOnUse">
    <stop stop-color="#FFD9EA"/><stop offset="1" stop-color="#F06AA6"/>
  </linearGradient>
  <linearGradient id="far-mountain" x1="142" y1="152" x2="211" y2="216" gradientUnits="userSpaceOnUse">
    <stop stop-color="#FF9FC8"/><stop offset="1" stop-color="#B8125E"/>
  </linearGradient>
  <clipPath id="photo-clip"><rect x="28" y="54" width="194" height="172" rx="24"/></clipPath>
</defs>'''

# ---- Mark -------------------------------------------------------------------
# A nucleus blade with one chrome orbit cut open: an isotope, the same element
# with a different build.

def lerp(a, b, t):
    return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)


def quarks():
    """Three chevrons around a triangular core: three quarks, one bound whole."""
    c, ro, ri = (128, 138), 118, 50
    outer = [(c[0] + ro * cos(radians(-90 + 120 * k)), c[1] + ro * sin(radians(-90 + 120 * k))) for k in range(3)]
    inner = [(c[0] + ri * cos(radians(-90 + 120 * k)), c[1] + ri * sin(radians(-90 + 120 * k))) for k in range(3)]
    # One slanted cut per edge, outer point halfway, inner point a quarter in.
    cuts = [(lerp(outer[k], outer[(k + 1) % 3], .5), lerp(inner[k], inner[(k + 1) % 3], .2)) for k in range(3)]
    shapes = []
    for k in range(3):
        (p_prev, q_prev), (p_next, q_next) = cuts[k - 1], cuts[k]
        pts = [p_prev, outer[k], p_next, q_next, inner[k], q_prev]
        # Pull each piece in a little so the cuts read at small sizes.
        cx = sum(q[0] for q in pts) / 6
        cy = sum(q[1] for q in pts) / 6
        shapes.append([(cx + (q[0] - cx) * .93, cy + (q[1] - cy) * .93) for q in pts])
    return shapes


def rounded(points, r=7):
    n = len(points)
    d = ""
    for k in range(n):
        a, b, c = points[k - 1], points[k], points[(k + 1) % n]
        la, lc = hypot(a[0] - b[0], a[1] - b[1]), hypot(c[0] - b[0], c[1] - b[1])
        rr = min(r, la / 2.5, lc / 2.5)
        p1 = (b[0] + (a[0] - b[0]) / la * rr, b[1] + (a[1] - b[1]) / la * rr)
        p2 = (b[0] + (c[0] - b[0]) / lc * rr, b[1] + (c[1] - b[1]) / lc * rr)
        d += f"{'M' if k == 0 else 'L'}{p1[0]:.1f} {p1[1]:.1f}Q{b[0]:.1f} {b[1]:.1f} {p2[0]:.1f} {p2[1]:.1f}"
    return d + "Z"


def mark_inner(prefix):
    parts = [DEFS]
    shapes = quarks()
    # The backing is hidden inside the cuts, so each cut reads as a clean slot
    # instead of showing a sliver of chrome wall.
    strips = []
    for k in range(3):
        a, b = shapes[k], shapes[(k + 1) % 3]
        quad = [a[2], a[3], b[5], b[0]]
        out_dir = (a[2][0] - a[3][0] + b[0][0] - b[5][0], a[2][1] - a[3][1] + b[0][1] - b[5][1])
        n = hypot(*out_dir)
        push = (out_dir[0] / n * 14, out_dir[1] / n * 14)
        quad = [(quad[0][0] + push[0], quad[0][1] + push[1]), quad[1], quad[2], (quad[3][0] + push[0], quad[3][1] + push[1])]
        strips.append("M" + "L".join(f"{x:.1f} {y:.1f}" for x, y in quad) + "Z")
    parts.append(f'<clipPath id="slots"><path clip-rule="evenodd" d="M-20 -20H276V276H-20Z{"".join(strips)}"/></clipPath>')
    parts.append('<g clip-path="url(#slots)">')
    for pts in shapes:
        parts.append(path(rounded(pts), 'url(#chrome)', 'transform="translate(6 -6)" stroke="#3A3640" stroke-width=".8"'))
    parts.append('</g>')
    for pts in shapes:
        parts.append(path(rounded(pts), 'url(#face)', 'stroke="#5C0128" stroke-width=".9"'))
    # Gloss only on edges that face the light (up and to the left).
    for pts in shapes:
        for i in range(len(pts)):
            p0, p1 = pts[i], pts[(i + 1) % len(pts)]
            dx, dy = p1[0] - p0[0], p1[1] - p0[1]
            ln = hypot(dx, dy)
            nx, ny = dy / ln, -dx / ln
            mid = lerp(p0, p1, .5)
            # Outward means away from the mark's centre.
            if nx * (mid[0] - 128) + ny * (mid[1] - 138) < 0:
                nx, ny = -nx, -ny
            if ln < 40 or not (nx < -0.5 and ny < 0):
                continue
            nx, ny = nx * ln, ny * ln
            q0, q1 = lerp(p0, p1, .15), lerp(p0, p1, .8)
            q0 = (q0[0] - nx / ln * 3, q0[1] - ny / ln * 3)
            q1 = (q1[0] - nx / ln * 3, q1[1] - ny / ln * 3)
            parts.append(f'<path d="M{q0[0]:.1f} {q0[1]:.1f}L{q1[0]:.1f} {q1[1]:.1f}" fill="none" {GLOSS}/>')
    return scope("\n".join(parts), prefix)


# ---- App icons: the family shapes with a magenta face and chrome backing ----
FOLDER_BACK = 'M48 48H91Q99 48 105 54L117 66Q123 72 132 72H208Q228 72 228 92V200Q228 220 208 220H48Q28 220 28 200V68Q28 48 48 48Z'
FOLDER_FRONT = 'M48 94H89Q97 94 103 100L115 112Q121 118 130 118H208Q228 118 228 138V206Q228 226 208 226H48Q28 226 28 206V114Q28 94 48 94Z'
PLAY = 'M65 37C54 31 40 39 40 52V212C40 225 54 233 65 227L219 141C230 135 230 121 219 115Z'
GLOSS = 'stroke="#FFD1E5" stroke-opacity=".6" stroke-width="1.5" stroke-linecap="round"'


def path(d, fill, extra=""):
    return f'<path d="{d}" fill="{fill}" {extra}/>'


def chrome_back(d):
    return path(d, 'url(#chrome)', 'transform="translate(6 -6)" stroke="#3A3640" stroke-width=".8" stroke-linejoin="round"')


def artwork(app):
    if app == "drive":
        return '\n'.join([
            chrome_back(FOLDER_BACK),
            path(FOLDER_BACK, 'url(#rear)', 'stroke="#5C0128" stroke-width=".8"'),
            '<rect x="72" y="82" width="132" height="112" rx="10" fill="url(#paper)" stroke="#FFF" stroke-width="1"/>',
            '<rect x="51" y="97" width="140" height="109" rx="10" fill="url(#paper)" stroke="#FFF" stroke-width="1"/>',
            chrome_back(FOLDER_FRONT),
            path(FOLDER_FRONT, 'url(#face)', 'stroke="#5C0128" stroke-width=".9"'),
            f'<path d="M32 113Q32 98 48 98H89Q95 98 100 103L112 115Q120 122 130 122H208Q224 122 224 138" fill="none" {GLOSS}/>',
        ])
    if app == "stream":
        return '\n'.join([
            chrome_back(PLAY),
            path(PLAY, 'url(#face)'),
            f'<clipPath id="prism"><path d="{PLAY}"/></clipPath>',
            '<g clip-path="url(#prism)">',
            '<path d="M20 150C58 128 92 168 132 150C164 136 194 124 236 128V240H20Z" fill="url(#far-mountain)"/>',
            '<path d="M20 182C62 160 98 198 140 178C170 164 198 152 236 150V240H20Z" fill="url(#mountain)"/>',
            '</g>',
            path(PLAY, 'none', 'stroke="#5C0128" stroke-width=".9" stroke-linejoin="round"'),
            f'<path d="M44 69V52C44 42 54 36 63 41L217 119" fill="none" {GLOSS}/>',
        ])
    return f'''<rect x="48" y="34" width="180" height="182" rx="24" fill="url(#chrome)" stroke="#3A3640" stroke-width=".8"/>
<rect x="42" y="40" width="180" height="182" rx="24" fill="url(#rear)" stroke="#5C0128" stroke-width=".8"/>
<rect x="34" y="48" width="194" height="172" rx="24" fill="url(#chrome)" stroke="#3A3640" stroke-width=".8"/>
<rect x="28" y="54" width="194" height="172" rx="24" fill="url(#face)"/>
<g clip-path="url(#photo-clip)">
  <path d="M108 226L167 154Q173 147 180 154L229 205V230Z" fill="url(#far-mountain)"/>
  <path d="M24 199L81 136Q88 128 95 136L178 226H24Z" fill="url(#mountain)"/>
</g>
<rect x="28" y="54" width="194" height="172" rx="24" fill="none" stroke="#5C0128" stroke-width=".9"/>
<path d="M32 78Q32 58 52 58H198Q218 58 218 78" fill="none" {GLOSS}/>
<circle cx="185" cy="97" r="16" fill="url(#sun)" stroke="#3A3640" stroke-width=".8"/>'''


def scope(content, prefix):
    content = re.sub(r'id="([^"]+)"', lambda m: f'id="{prefix}-{m[1]}"', content)
    return re.sub(r'url\(#([^)]+)\)', lambda m: f'url(#{prefix}-{m[1]})', content)


def app_inner(app, prefix):
    return scope(DEFS + '\n' + artwork(app), prefix)


APPS = {"drive": "Drive", "photos": "Photos", "stream": "Stream"}
ART = {"drive": "drive", "photos": "gallery", "stream": "stream"}


def standalone(body, title, w=256, h=256):
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="img" aria-label="{title}">
{body}
</svg>
'''


def g(x, y, scale, body):
    return f'<g transform="translate({x:.1f} {y:.1f}) scale({scale:.4f})">{body}</g>'


def main():
    OUT.mkdir(exist_ok=True)
    (OUT / "mark.svg").write_text(standalone(mark_inner("mark"), "Axion"))
    for app in APPS:
        (OUT / f"{app}.svg").write_text(standalone(app_inner(ART[app], app), f"Axion {APPS[app]}"))
    print("wrote", OUT)


if __name__ == "__main__":
    main()
