"""Shared SVG drawing primitives for the Magnetite technical diagrams."""
from pathlib import Path
from xml.sax.saxutils import escape

W = 880
MARGIN = 24
TOP = 64
BG, PANEL, FG = "#000000", "#121212", "#EDE9E1"
ACCENT, LINE, MUTED = "#FF5A1F", "#4D4840", "#A39C90"
DISPLAY = "'Archivo', 'Arial Narrow', Helvetica, Arial, sans-serif"
MONO = "'IBM Plex Mono', ui-monospace, SFMono-Regular, Menlo, Consolas, monospace"
SANS = "'IBM Plex Sans', -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif"


class Diagram:
    """Use live text with local font fallbacks so labels stay accessible offline."""

    def __init__(self, title, description):
        self.title = title
        self.description = description
        self.out = []
        self.text(MARGIN, 42, title.upper(), 24, FG, 800, font=DISPLAY,
                  extra=' font-stretch="condensed"')
        self.text(W - MARGIN, 40, "MAGNETITE", 13, ACCENT, 500, "end", MONO,
                  extra=' letter-spacing="2.5"')

    def text(self, x, y, value, size=13, fill=FG, weight=400, anchor="start", font=SANS, extra=""):
        self.out.append(
            f'<text x="{x:g}" y="{y:g}" font-family="{font}" font-size="{size}" '
            f'font-weight="{weight}" fill="{fill}" text-anchor="{anchor}"{extra}>{escape(value)}</text>'
        )

    def rect(self, x, y, w, h, fill=PANEL, stroke=LINE, dashed=False):
        dash = ' stroke-dasharray="6 5"' if dashed else ""
        self.out.append(
            f'<rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}" '
            f'fill="{fill}" stroke="{stroke}"{dash}/>'
        )

    def line(self, d, color=ACCENT):
        self.out.append(f'<path d="{d}" fill="none" stroke="{color}" stroke-width="1.5"/>')

    def head(self, x, y, direction="down", color=ACCENT):
        points = {
            "right": f"{x - 8},{y - 4} {x - 8},{y + 4}",
            "left": f"{x + 8},{y - 4} {x + 8},{y + 4}",
            "down": f"{x - 4},{y - 8} {x + 4},{y - 8}",
        }[direction]
        self.out.append(f'<polygon points="{points} {x},{y}" fill="{color}"/>')

    def arrow(self, y, label=""):
        x = MARGIN + 28
        end = y + (40 if label else 28)
        self.line(f"M {x} {y} V {end - 6}")
        self.head(x, end)
        if label:
            self.text(x + 18, y + 24, label, 13, ACCENT, 500, font=MONO)
        return end

    def save(self, path, bottom):
        height = bottom + MARGIN
        parts = [
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {height}" '
            f'width="{W}" height="{height}" role="img" aria-labelledby="title desc">',
            f'<title id="title">Magnetite: {escape(self.title)}</title>',
            f'<desc id="desc">{escape(self.description)}</desc>',
            f'<rect width="{W}" height="{height}" fill="{BG}"/>',
            *self.out,
            "</svg>",
            "",
        ]
        Path(path).write_text("\n".join(parts), encoding="utf-8")
        print(Path(path).name, W, height)
