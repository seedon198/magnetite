"""Build the Magnetite lockups and GitHub preview. See docs/assets/README.md."""
import subprocess
import sys
from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

FONTS, OUT = map(Path, sys.argv[1:])
OUT.mkdir(parents=True, exist_ok=True)

ARCHIVO = instantiateVariableFont(TTFont(FONTS / "Archivo[wdth,wght].ttf"), {"wdth": 75, "wght": 800})
MONO = TTFont(FONTS / "IBMPlexMono-Medium.ttf")
SIGNAL = "#FF5A1F"
THEMES = {"light": ("#121212", "#4D4840"), "dark": ("#EDE9E1", "#A39C90")}
TITLE = "Magnetite by HexGuard Security"


def lettering(font, text, cap, tracking=0.0):
    """Outline at a given capital height. Return the path and advance width."""
    gs = font.getGlyphSet()
    cmap = font.getBestCmap()
    scale = cap / font["OS/2"].sCapHeight
    gap = tracking * font["head"].unitsPerEm * scale
    pen = SVGPathPen(gs, ntos=lambda n: f"{n:.3f}".rstrip("0").rstrip("."))
    x = 0.0
    for ch in text:
        glyph = gs[cmap[ord(ch)]]
        glyph.draw(TransformPen(pen, (scale, 0, 0, -scale, x, cap)))
        x += glyph.width * scale + gap
    return pen.getCommands(), x - gap


def place(d, x, y, fill):
    return f'<path transform="translate({x:.2f} {y:.2f})" fill="{fill}" d="{d}"/>'


def write(name, width, height, body, title=TITLE):
    (OUT / f"{name}.svg").write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" '
        f'width="{width}" height="{height}" role="img" aria-label="{title}">'
        f'<title>{title}</title>{body}</svg>\n'
    )


# Cut the angular M out of a regular, flat-topped hexagon. The negative
# space stays transparent at icon size and on both document backgrounds.
mark = (
    f'<path fill="{SIGNAL}" fill-rule="evenodd" '
    'd="M4 50 27 10.2H73L96 50 73 89.8H27Z '
    'M26 72V28H37L50 46 63 28H74V72H62V48L50 65 38 48V72Z"/>'
)
write("icon", 100, 100, mark, "Magnetite")

word, advance = lettering(ARCHIVO, "MAGNETITE", 50.867)
endorsement, _ = lettering(MONO, "BY HEXGUARD SECURITY", 9.07, 0.30)
width = round(134 + advance)


def lockup(theme, endorsed):
    fg, muted = THEMES[theme]
    body = f'<g transform="translate(4 0)">{mark}</g>'
    body += place(word, 123, 13.48 if endorsed else 24.57, fg)
    if endorsed:
        body += place(endorsement, 125, 77.35, muted)
    return body


for theme in THEMES:
    write(f"logo-{theme}", width, 100, lockup(theme, False), "Magnetite")
    write(f"banner-{theme}", width, 100, lockup(theme, True))

# Keep the preview centred inside the safe area of a 2:1 share card.
scale = 960 / width
body = '<rect width="1280" height="640" fill="#000000"/>'
body += f'<g transform="translate(160 {285 - 50 * scale:.2f}) scale({scale:.6f})">{lockup("dark", True)}</g>'
subtitle, length = lettering(MONO, "CAPABILITY MICROKERNEL  /  X86-64  /  RUST", 17, 0.10)
body += place(subtitle, (1280 - length) / 2, 437, THEMES["dark"][0])
write("social-preview", 1280, 640, body, TITLE + " - capability microkernel for x86-64 in Rust")
subprocess.run(["resvg", OUT / "social-preview.svg", OUT / "social-preview.png"], check=True)
