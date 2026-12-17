#!/usr/bin/env python3
"""Generate the Angelos brand vectors in this directory.

    uv run --with fonttools --with uharfbuzz assets/branding/generate.py /path/to/Poppins-SemiBold.ttf

The mark is drawn on a 100 unit grid. The wordmark is "Angelos" in Poppins SemiBold
(SIL OFL 1.1), shaped with HarfBuzz and written as outlines, so the SVGs need no font at run time.
"""
import pathlib
import sys

import uharfbuzz as hb
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont

OUT = pathlib.Path(__file__).parent
GRAPHITE, PAPER, MINT, WHITE, DEEP = "#141416", "#F4F4F5", "#48D597", "#FFFFFF", "#00965E"

# The mark, 100 unit grid: two 40 x 56 screens (radius 13) leaning 14 degrees on each other,
# centres 17 either side of x = 50 at y = 54, the whole scaled 106% about the centre.
OFF, ANG, W, H, RX, CY, INSET, R, SCALE, GAP = 17, 14, 40, 56, 13, 54, 2, 7, 1.06, 4.5
FRONT = f'x="{50 - OFF - W / 2:g}" y="{CY - H / 2:g}" width="{W}" height="{H}" rx="{RX}" transform="rotate({ANG} {50 - OFF} {CY})"'
BACK = f'x="{50 + OFF - W / 2:g}" y="{CY - H / 2:g}" width="{W}" height="{H}" rx="{RX}" transform="rotate({-ANG} {50 + OFF} {CY})"'
EYES = ((50 - OFF + INSET, CY + 1), (50 + OFF - INSET, CY + 1))
SCALED = f'transform="translate(50 50) scale({SCALE}) translate(-50 -50)"'


def eyes(colour, glint, bodies):
    out = ""
    for (cx, cy), body in zip(EYES, bodies):
        out += f'<circle cx="{cx}" cy="{cy}" r="{R}" fill="{colour}"/>'
        if glint:
            out += f'<circle cx="{cx - R * 0.4:g}" cy="{cy - R * 0.44:g}" r="{R * 0.33:g}" fill="{body}"/>'
    return out


def mark(front=PAPER, back=MINT, eye=GRAPHITE, glint=True, uid="m"):
    """Two-colour mark on a transparent ground: the gap between the screens is real transparency."""
    return (
        f'<g {SCALED}><mask id="{uid}-gap" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">'
        f'<rect width="100" height="100" fill="#fff"/><rect {FRONT} fill="#000" stroke="#000" stroke-width="{GAP}"/></mask>'
        f'<rect {BACK} fill="{back}" mask="url(#{uid}-gap)"/><rect {FRONT} fill="{front}"/>'
        f"{eyes(eye, glint, (front, back))}</g>"
    )


def mono(colour="#000000", uid="o"):
    """One colour: the gap and the eyes are holes. For template, tinted and themed icons."""
    holes = "".join(f'<circle cx="{cx}" cy="{cy}" r="{R}" fill="#000"/>' for cx, cy in EYES)
    return (
        f'<g {SCALED}><mask id="{uid}-back" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">'
        f'<rect width="100" height="100" fill="#fff"/><rect {FRONT} fill="#000" stroke="#000" stroke-width="{GAP}"/>{holes}</mask>'
        f'<mask id="{uid}-front" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">'
        f'<rect width="100" height="100" fill="#fff"/>{holes}</mask>'
        f'<rect {BACK} fill="{colour}" mask="url(#{uid}-back)"/><rect {FRONT} fill="{colour}" mask="url(#{uid}-front)"/></g>'
    )


def svg(width, height, body, viewbox=None):
    vb = viewbox or f"0 0 {width} {height}"
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{vb}">{body}</svg>\n'


def icon(tile, **kw):
    """Full-bleed square app icon, 1024 px: the mark fills 80% of the tile."""
    return svg(1024, 1024, f'<rect width="1024" height="1024" fill="{tile}"/><g transform="translate(102.4 102.4) scale(8.192)">{mark(**kw)}</g>')


def wordmark(font_path, text="Angelos", tracking=-0.025):
    """Outline `text`; returns (path data, advance width, cap height) in font units, y down, baseline at 0."""
    blob = hb.Blob.from_file_path(font_path)
    face = hb.Face(blob)
    font = hb.Font(face)
    buf = hb.Buffer()
    buf.add_str(text)
    buf.guess_segment_properties()
    hb.shape(font, buf, {"kern": True, "liga": True})
    tt = TTFont(font_path)
    glyphs, order, upm = tt.getGlyphSet(), tt.getGlyphOrder(), tt["head"].unitsPerEm
    pen, x = SVGPathPen(glyphs), 0.0
    for info, pos in zip(buf.glyph_infos, buf.glyph_positions):
        glyphs[order[info.codepoint]].draw(TransformPen(pen, (1, 0, 0, -1, x + pos.x_offset, -pos.y_offset)))
        x += pos.x_advance + tracking * upm
    return pen.getCommands(), x - tracking * upm, tt["OS/2"].sCapHeight


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    path, adv, cap = wordmark(sys.argv[1])
    files = {
        "angelos-icon.svg": icon(GRAPHITE),
        "angelos-icon-small.svg": icon(GRAPHITE, glint=False),
        "angelos-icon-alt.svg": icon(MINT, front=WHITE, back=DEEP),
        "angelos-mark.svg": svg(512, 512, mark(), "0 0 100 100"),
        "angelos-mark-mono.svg": svg(512, 512, mono(), "0 0 100 100"),
    }
    # Wordmark alone: cap height 100 units, 12 units of air around it, below the descender of the "g" too.
    k = 100 / cap
    ww = adv * k
    desc = 40  # the "g" reaches about 39 units below the baseline
    files["angelos-wordmark.svg"] = svg(round(ww + 24), 128 + desc + 12, f'<path fill="currentColor" transform="translate(12 128) scale({k:.6f})" d="{path}"/>')
    # Lockup: mark 1.6 x cap height, gap a quarter of the mark; on dark it is the bare mark, on light the icon tile.
    # The canvas runs below the mark far enough to hold the descender.
    m, gap = 160, 40
    word = f'<path fill="{{ink}}" transform="translate({m + gap} {30 + 100}) scale({k:.6f})" d="{path}"/>'
    total = round(m + gap + ww)
    lh = max(m, 130 + desc + 4)
    files["angelos-lockup-dark.svg"] = svg(total, lh, f'<g transform="scale({m / 100})">{mark(uid="l")}</g>' + word.format(ink=PAPER))
    tile = f'<rect width="{m}" height="{m}" rx="{m * 0.225:g}" fill="{GRAPHITE}"/><g transform="translate({m * 0.1:g} {m * 0.1:g}) scale({m * 0.8 / 100})">{mark(uid="l")}</g>'
    files["angelos-lockup-light.svg"] = svg(total, lh, tile + word.format(ink=GRAPHITE))
    for name, data in files.items():
        (OUT / name).write_text(data)
        print(name, len(data))


if __name__ == "__main__":
    main()
