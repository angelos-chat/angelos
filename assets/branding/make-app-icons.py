#!/usr/bin/env python3
"""Render the app icons of the three apps from the brand vectors in this directory.

    python3 assets/branding/make-app-icons.py

Needs `rsvg-convert` (librsvg) on PATH; nothing else. It reads `angelos-icon.svg`,
`angelos-icon-small.svg`, `angelos-mark.svg`, `angelos-mark-mono.svg` and `angelos-icon-1024.png`,
and writes:

- iOS:     apps/ios/Angelos/Assets.xcassets/AppIcon.appiconset/Angelos.png (1024, no alpha)
- Android: the adaptive icon's foreground and monochrome layers, the legacy launcher PNGs and the
           notification status icon, at mdpi to xxxhdpi
- macOS:   apps/desktop/Support/Hermes.icns (16 to 1024 px, on the macOS rounded tile)

Run it again after `generate.py` whenever the mark changes, and commit the results.
"""
import pathlib
import re
import shutil
import struct
import subprocess
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
RES = ROOT / "apps/android/app/src/main/res"
GRAPHITE = "#141416"
DENSITIES = {"mdpi": 1, "hdpi": 1.5, "xhdpi": 2, "xxhdpi": 3, "xxxhdpi": 4}

# The mark's painted area on its 100 unit grid, measured from a 2000 px render of angelos-mark.svg.
MARK_W, MARK_CX, MARK_CY = 85.7, 50.0, 54.225


def cut(pattern, text):
    """The first group of `pattern` in `text`; fails loudly if the brand SVGs change shape."""
    found = re.search(pattern, text, re.S)
    if not found:
        raise SystemExit(f"make-app-icons: pattern not found: {pattern}")
    return found.group(1)


def inner(name):
    """The drawing inside a brand SVG, without its outer <svg> element."""
    return cut(r"<svg[^>]*>(.*)</svg>", (HERE / name).read_text())


def svg(size, body):
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 {size} {size}">{body}</svg>'


def render(source, px, out):
    """Rasterise SVG text to a square PNG of `px` pixels."""
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile("w", suffix=".svg") as tmp:
        tmp.write(source)
        tmp.flush()
        subprocess.run(["rsvg-convert", "-w", str(px), "-h", str(px), tmp.name, "-o", str(out)], check=True)


def placed(drawing, box, size):
    """`drawing` (100 unit grid) in a centred square of `box` units on a `size` unit canvas."""
    off = (size - box) / 2
    return f'<g transform="translate({off:g} {off:g}) scale({box / 100:g})">{drawing}</g>'


def android():
    mark, mono = inner("angelos-mark.svg"), inner("angelos-mark-mono.svg").replace("#000000", "#FFFFFF")
    # Adaptive icon layers are 108 dp, of which a launcher shows the middle 72 dp. The mark takes
    # 80% of those 72 dp, the same share as in the full-bleed icon, and stays inside the 66 dp safe zone.
    fore = svg(108, placed(mark, 57.6, 108))
    themed = svg(108, placed(mono, 57.6, 108))
    # Status bar icon: 24 dp, the painted area 22 dp wide and centred. Only its alpha is used.
    k = 22 / MARK_W
    status = svg(24, f'<g transform="translate({12 - MARK_CX * k:g} {12 - MARK_CY * k:g}) scale({k:g})">{mono}</g>')
    # Pre-adaptive launcher icon (unused from API 26, kept for tools that read it): a rounded tile.
    legacy = svg(100, f'<rect width="100" height="100" rx="22.5" fill="{GRAPHITE}"/>' + placed(mark, 80, 100))
    for name, scale in DENSITIES.items():
        render(fore, round(108 * scale), RES / f"drawable-{name}/ic_launcher_foreground.png")
        render(themed, round(108 * scale), RES / f"drawable-{name}/ic_launcher_monochrome.png")
        render(status, round(24 * scale), RES / f"drawable-{name}/ic_stat_angelos.png")
        render(legacy, round(48 * scale), RES / f"mipmap-{name}/ic_launcher.png")


def ios():
    # App Store icons must have no alpha channel; the committed 1024 px render is plain RGB.
    out = ROOT / "apps/ios/Angelos/Assets.xcassets/AppIcon.appiconset/Angelos.png"
    shutil.copyfile(HERE / "angelos-icon-1024.png", out)
    assert out.read_bytes()[25] == 2, "angelos-icon-1024.png must be RGB without alpha"


def macos():
    # macOS icon grid: an 824 px rounded tile (radius 185.4) centred on a 1024 px canvas.
    def tile(source):
        drawing = cut(r'(<g transform="translate\(50 50\).*</g>)</g>', inner(source))
        mark = f'<g transform="translate(182.4 182.4) scale(6.592)">{drawing}</g>'  # 80% of the tile
        return svg(1024, f'<rect x="100" y="100" width="824" height="824" rx="185.4" fill="{GRAPHITE}"/>{mark}')

    full, small = tile("angelos-icon.svg"), tile("angelos-icon-small.svg")
    entries = [("icp4", 16), ("icp5", 32), ("icp6", 64), ("ic07", 128), ("ic08", 256), ("ic09", 512),
               ("ic10", 1024), ("ic11", 32), ("ic12", 64), ("ic13", 256), ("ic14", 512)]
    with tempfile.TemporaryDirectory() as tmp:
        pngs = {}
        for px in sorted({px for _, px in entries}):
            path = pathlib.Path(tmp, f"{px}.png")
            render(small if px < 32 else full, px, path)  # no glint under 32 px
            pngs[px] = path.read_bytes()
    body = b"".join(kind.encode() + struct.pack(">I", len(pngs[px]) + 8) + pngs[px] for kind, px in entries)
    (ROOT / "apps/desktop/Support/Hermes.icns").write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)


if __name__ == "__main__":
    android()
    ios()
    macos()
    print("app icons written")
