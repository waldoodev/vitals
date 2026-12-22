"""Draws the pictures of the README from the real window.

    cargo build --release --locked
    python docs/record/record.py

`vitals snapshot --demo` draws the window with demo jobs, frame by frame. This
puts the frames into one SVG per picture: sharp at every size, and small, as a
row that stays the same is kept once. It needs nothing but Python.

The letters are Geist Mono (OFL.txt), cut down to the characters used here.
"""

import base64
import html
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
DOCS = HERE.parent
EXE = DOCS.parent / "target" / "release" / ("vitals.exe" if sys.platform == "win32" else "vitals")

# The moment the demo starts at. The same moment always looks the same.
AT = 1797641335
# Milliseconds between frames. The window itself redraws every 100.
STEP = 125

# One character of the window, in pixels, where the letters stand in it, and
# how thick its lines are.
W, H, BASE = 8, 18, 13
THIN = 1.5
BG, PANEL, LINE, TEXT, DIM = "#0e1016", "#161921", "#2b3042", "#e2e6ee", "#808aa0"
FALLBACK = "ui-monospace,SFMono-Regular,Menlo,Consolas,'DejaVu Sans Mono',monospace"

# The scenes: the keys pressed so far, how long it stays, and what the title
# bar says about it (the key, then the words).
WIDE = [
    ("", 4.0, "", "8 jobs from 3 agents, one is stuck"),
    ("\n", 5.0, "Enter", "silent for 13 hours"),
    ("J", 1.5, "Esc ↓", "the next one"),
    ("J\n", 5.0, "Enter", "it runs, but its calls time out"),
    ("Jp", 4.5, "P", "ask its agent to look"),
]
PHONE = [
    ("", 4.0, "", "one of 8 jobs is stuck"),
    ("J", 3.0, "↓", "its calls time out"),
    ("Jp", 4.5, "P", "ask its agent to look"),
]


# The logo and the wave of colour through it, for a dark and a light page.
LOGO = r"""
__   __ ___  _____    _    _     ___
\ \ / /|_ _||_   _|  /_\  | |   / __|
 \ V /  | |   | |   / _ \ | |__ \__ \
  \_/  |___|  |_|  /_/ \_\|____||___/
""".strip("\n").split("\n")
WAVE_DARK = ["#5edcff", "#6ee6c8", "#5fd38d", "#6ee6c8", "#5edcff", "#7ab4ff"]
WAVE_LIGHT = ["#0a7ea4", "#0b8a78", "#1a8f52", "#0b8a78", "#0a7ea4", "#3b63d6"]
SECONDS = 3

# The states that need a look, in the colours they have in the window.
STATES = {
    "STUCK": "#ff6b6b",
    "DIED": "#ff6b6b",
    "ERRORS": "#ff6b6b",
    "TIMEOUT": "#ffaa5a",
    "CHECK": "#ffaa5a",
    "ASKING": "#ffd166",
    "OVER": "#ffd166",
    "GHOST": "#be8cff",
    "LEFT": "#be8cff",
}
# Outlines of a few letters, for the pictures that are too small for a font.
LETTERS = json.loads((HERE / "letters.json").read_text(encoding="utf-8"))


def frames(keys, at, seconds, columns, rows):
    """The window after these keys, as a list of frames of rows of cells."""
    count = round(seconds * 1000 / STEP)
    with tempfile.TemporaryDirectory(prefix="vitals-frames-") as folder:
        page = Path(folder) / "page.html"
        command = [
            str(EXE), "snapshot", "--demo", "--width", str(columns), "--height", str(rows),
            "--at", str(at), "--keys=" + keys, "--html", str(page),
            "--frames", str(max(count, 2)), "--step", str(STEP),
        ]  # fmt: skip
        subprocess.run(command, check=True)
        pages = [p.read_text(encoding="utf-8") for p in sorted(Path(folder).glob("page-*.html"))]
    return [cells(page) for page in pages[:count]]


def cells(page):
    """Rows of (character, colour, background, bold) out of one HTML page."""
    body = page.split("<pre", 1)[1].split(">", 1)[1].split("</pre>", 1)[0]
    grid = []
    for line in body.strip("\n").split("\n"):
        row = []
        for style, text in re.findall(r'<span style="([^"]*)">([^<]*)</span>', line):
            part = dict(p.split(":", 1) for p in style.split(";") if p)
            look = (part["color"], part["background"], "font-weight" in part)
            row += [(char, *look) for char in html.unescape(text)]
        grid.append(row)
    return grid


def number(value):
    return f"{value:.3f}".rstrip("0").rstrip(".")


def box(x, y, w, h):
    return f"M{number(x)} {number(y)}h{number(w)}v{number(h)}h-{number(w)}z"


def shape(char, x, n):
    """What a character that no font draws well looks like, n of them side by
    side: straight parts first, then slanted and round ones. The letters
    stand on y = 0."""
    top, middle, right = -BASE, 8 - BASE, x + W
    if char in "▁▂▃▄▅▆▇█":
        tall = H * ("▁▂▃▄▅▆▇█".index(char) + 1) / 8
        return box(x, top + H - tall, W * n, tall), ""
    straight = {
        "─": lambda: box(x, middle, W * n, THIN),
        "━": lambda: box(x, middle - 0.5, W * n, 3),
        "▀": lambda: box(x, top, W * n, H / 2),
        "╸": lambda: box(x, middle - 0.5, W / 2, 3),
        "▎": lambda: box(x, top, 2, H),
        "│": lambda: box(x + 4, top, THIN, H),
        "├": lambda: box(x + 4, top, THIN, H) + box(x + 4, middle, W - 4, THIN),
        "└": lambda: box(x + 4, top, THIN, 8 + THIN) + box(x + 4, middle, W - 4, THIN),
    }
    if char in straight:
        return straight[char](), ""
    r, edge = 4 - THIN, x + 4 + THIN
    slanted = {
        "╱": lambda: f"M{x - 0.7} {top + H}L{right - 0.7} {top}h1.4L{x + 0.7} {top + H}z",
        "╲": lambda: f"M{x - 0.7} {top}h1.4L{right + 0.7} {top + H}h-1.4z",
        "▶": lambda: f"M{x + 1} {middle - 4}l6 4.5l-6 4.5z",
        "▾": lambda: f"M{x + 0.5} {middle - 2}h7l-3.5 5z",
        "→": lambda: f"M{x + 0.6} {middle}h4.8l-2.2-2.4l.9-.8l3.6 3.7l-3.6 3.7l-.9-.8l2.2-2.4h-4.8z",
        "←": lambda: f"M{x + 7.4} {middle}h-4.8l2.2-2.4l-.9-.8l-3.6 3.7l3.6 3.7l.9-.8l-2.2-2.4h4.8z",
        # Corners: along the outside of the curve and back along the inside.
        "╭": lambda: f"M{x + 4} {top + H}V{middle + 4}a4 4 0 0 1 4-4v{THIN}a{r} {r} 0 0 0-{r} {r}V{top + H}z",
        "╰": lambda: f"M{x + 4} {top}V{middle + THIN - 4}a4 4 0 0 0 4 4v-{THIN}a{r} {r} 0 0 1-{r}-{r}V{top}z",
        "╮": lambda: f"M{edge} {top + H}V{middle + 4}a4 4 0 0 0-4-4H{x}v{THIN}H{edge - 4}a{r} {r} 0 0 1 {r} {r}V{top + H}z",
        "╯": lambda: f"M{edge} {top}V{middle + THIN - 4}a4 4 0 0 1-4 4H{x}v-{THIN}H{edge - 4}a{r} {r} 0 0 0 {r}-{r}V{top}z",
    }
    return "", slanted[char]()


SHAPES = set("▁▂▃▄▅▆▇█─━▀╸▎│├└╱╲▶▾→←╭╰╮╯")
REPEAT = set("▁▂▃▄▅▆▇█─━▀")


class Picture:
    def __init__(self, columns, rows, margin, bar):
        self.columns, self.rows = columns, rows
        self.margin, self.bar = margin, bar
        self.colours = {TEXT: ""}
        self.body = []
        self.css = []
        self.moving = 0

    def look(self, value, *more):
        """The class that fills with this colour, and any others."""
        names = [self.colours.setdefault(value, f"c{len(self.colours)}"), *more]
        names = " ".join(n for n in names if n)
        return f' class="{names}"' if names else ""

    def row(self, line):
        """One row of the window as SVG, with its letters on y = 0."""
        out = []
        # Behind the letters.
        behind = {}
        at = 0
        while at < len(line):
            end = at
            while end < len(line) and line[end][2] == line[at][2]:
                end += 1
            if line[at][2] != BG:
                behind.setdefault(line[at][2], []).append(box(at * W, -BASE, (end - at) * W, H))
            at = end
        for value, parts in behind.items():
            out.append(f'<path{self.look(value)} d="{"".join(parts)}"/>')
        # Lines and bars, then the letters.
        crisp, smooth, texts = {}, {}, []
        at = 0
        while at < len(line):
            char, colour, _, bold = line[at]
            if char == " ":
                at += 1
            elif char in SHAPES:
                end = at + 1
                while char in REPEAT and end < len(line) and line[end][:2] == (char, colour):
                    end += 1
                a, b = shape(char, at * W, end - at)
                if a:
                    crisp.setdefault(colour, []).append(a)
                if b:
                    smooth.setdefault(colour, []).append(b)
                at = end
            else:
                end = at
                while end < len(line) and self.goes_on(line, end, colour, bold):
                    end += 1
                text = "".join(c[0] for c in line[at:end]).rstrip()
                texts.append(self.text(at * W, text, colour, bold))
                at = max(end, at + 1)
        for value, parts in crisp.items():
            out.append(f'<path{self.look(value)} d="{"".join(parts)}"/>')
        for value, parts in smooth.items():
            out.append(f'<path{self.look(value, "o")} d="{"".join(parts)}"/>')
        return "".join(out + texts)

    @staticmethod
    def goes_on(line, at, colour, bold):
        """Whether the text goes on here: two spaces in a row end it."""
        char, own, _, heavy = line[at]
        if char == " ":
            return at + 1 < len(line) and line[at + 1][0] != " "
        return char not in SHAPES and own == colour and heavy == bold

    def text(self, x, text, colour=TEXT, bold=False):
        look = self.look(colour, "b" if bold else "")
        # The width keeps the columns in line if another font has to do.
        width = f' textLength="{len(text) * W}"' if len(text) > 1 else ""
        return f'<text{look} x="{number(x)}"{width}>{html.escape(text, quote=False)}</text>'

    def strip(self, x, y, width, states, total):
        """One row of the picture and what it shows over time: every state
        once, under each other, and an animation that jumps between them."""
        kinds = list(dict.fromkeys(s for _, s in states))
        if len(kinds) == 1:
            if kinds[0]:
                self.body.append(f'<g transform="translate({x} {y + BASE})">{kinds[0]}</g>')
            return
        space = H + 12
        name = f"r{self.moving}"
        self.moving += 1
        jumps = {}
        last = None
        for at, state in states:
            if state != last:
                jumps.setdefault(kinds.index(state), []).append(number(at / total * 100) + "%")
            last = state
        rules = "".join(
            f'{",".join(when)}{{transform:translateY({-space * kind}px)}}' for kind, when in jumps.items()
        )
        self.css.append(f".{name}{{animation-name:{name}}}@keyframes {name}{{{rules}}}")
        inside = "".join(
            f'<g transform="translate(0 {space * i + BASE + 2})">{kind}</g>' for i, kind in enumerate(kinds) if kind
        )
        # Two pixels of room keep the edges out of the cut.
        self.body.append(
            f'<svg x="{x}" y="{y - 2}" width="{width}" height="{H + 4}"><g class="m {name}">{inside}</g></svg>'
        )

    def play(self, scenes):
        """All scenes, one after the other."""
        seconds = 0.0
        rows = [[] for _ in range(self.rows)]
        bar = []
        for keys, stay, key, words in scenes:
            at = AT + int(seconds)
            for i, frame in enumerate(frames(keys, at, stay, self.columns, self.rows)):
                now = seconds + i * STEP / 1000
                for y, line in enumerate(frame):
                    rows[y].append((now, self.row(line)))
            bar.append((seconds, self.title(key, words)))
            seconds += stay
        self.total = seconds
        width = self.columns * W
        self.strip(self.margin, (self.bar - H) // 2, width, bar, seconds)
        for y, states in enumerate(rows):
            self.strip(self.margin, self.bar + y * H, width, states, seconds)

    def title(self, key, words):
        """What the title bar says: the key at the right end, words before it."""
        out = []
        x = self.columns * W
        for cap in reversed(key.split()):
            wide = len(cap) * W + 12
            x -= wide
            out.append(
                f'<rect class="k" x="{x + 0.5}" y="{-BASE - 0.5}" width="{wide - 1}" height="{H}" rx="4"/>'
                + self.text(x + 6, cap, TEXT, True)
            )
            x -= 6
        if words:
            x -= len(words) * W + (6 if key else 0)
            out.append(self.text(x, words, DIM))
        return "".join(out)

    def save(self, name, title, description):
        width = self.columns * W + 2 * self.margin
        height = self.bar + self.rows * H + 12
        font = base64.b64encode((HERE / "geist-mono.woff2").read_bytes()).decode()
        colours = "".join(f".{c}{{fill:{v}}}" for v, c in self.colours.items() if c)
        style = (
            f"@font-face{{font-family:G;font-weight:400 700;src:url(data:font/woff2;base64,{font})}}"
            f"text{{font:400 {number(W / 0.6)}px G,{FALLBACK};fill:{TEXT};white-space:pre}}"
            f"path{{fill:{TEXT};shape-rendering:crispEdges}}.o{{shape-rendering:auto}}.b{{font-weight:700}}"
            f".k{{fill:{LINE};stroke:#454d66}}{colours}"
            f".m{{animation:{number(self.total)}s step-end infinite}}{''.join(self.css)}"
            "@media(prefers-reduced-motion:reduce){.m{animation:none}}"
        )
        svg = (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"'
            f' viewBox="0 0 {width} {height}" role="img" aria-labelledby="t d">'
            f'<title id="t">{html.escape(title)}</title><desc id="d">{html.escape(description)}</desc>'
            f"<style>{style}</style>"
            f'<rect x=".5" y=".5" width="{width - 1}" height="{height - 1}" rx="9.5" fill="{BG}" stroke="{LINE}"/>'
            f'<path fill="{PANEL}" style="fill:{PANEL}" class="o"'
            f' d="M1 {self.bar - 4}V10a9 9 0 0 1 9-9H{width - 10}a9 9 0 0 1 9 9V{self.bar - 4}z"/>'
            f'<g transform="translate({self.margin} {(self.bar - H) // 2 + BASE})">{self.text(0, "vitals demo", DIM)}</g>'
            f'{"".join(self.body)}</svg>\n'
        )
        (DOCS / name).write_text(svg, encoding="utf-8", newline="\n")
        print(name, f"{width}x{height}", f"{len(svg.encode()) / 1024:.0f} KB,", f"{self.total:g} s")


def logo(name, left, width, colours, pulse):
    """The logo of the window (src/tui/logo.rs) with a heartbeat under it. A
    phone gets the middle part only: `left` and `width` say what to show."""
    size, down = 20, 17.5
    step = size * 0.6
    full, line = 836, 98
    start = (full - max(map(len, LOGO)) * step) / 2
    out = []
    # A wave of colour runs through the letters, column by column.
    phases = 2 * len(colours)
    for phase in range(phases):
        place = ""
        for y, text in enumerate(LOGO):
            for x, char in enumerate(text):
                if char != " " and x // 2 % phases == phase:
                    at = f"{number(start + x * step)} {number(18 + y * down)}"
                    place += f'<path transform="translate({at}) scale({size / 1000})" d="{LETTERS[char]}"/>'
        delay = number(-SECONDS * (phases - phase) / phases)
        out.append(f'<g class="w" style="fill:{colours[phase // 2]};animation-delay:{delay}s">{place}</g>')
    steps = "".join(f"{number(100 * i / len(colours))}%{{fill:{c}}}" for i, c in enumerate(colours))
    # The beat, the same as in the window: ____/\___/\/\_______
    beat = "h48l12-17l12 17h36l12-17l12 17l12-17l12 17h84"
    path = f"M-18 {line}" + beat * 4
    svg = (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="116" viewBox="{left} 0 {width} 116"'
        ' role="img" aria-label="Vitals">'
        "<style>"
        f".w{{animation:w {SECONDS}s steps(4) infinite}}@keyframes w{{{steps}100%{{fill:{colours[0]}}}}}"
        f".s{{animation:s 4.5s linear infinite}}@keyframes s{{from{{transform:translateX(-320px)}}to{{transform:translateX({full}px)}}}}"
        "@media(prefers-reduced-motion:reduce){.w,.s{animation:none}}"
        "</style>"
        "<defs>"
        '<linearGradient id="tail"><stop stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="#fff"/></linearGradient>'
        f'<linearGradient id="ends" gradientUnits="userSpaceOnUse" x1="{left}" x2="{left + width}">'
        '<stop stop-color="#fff" stop-opacity="0"/><stop offset=".12" stop-color="#fff"/>'
        '<stop offset=".88" stop-color="#fff"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient>'
        f'<mask id="beam" maskUnits="userSpaceOnUse" x="0" y="70" width="{full}" height="40">'
        '<rect class="s" y="70" width="320" height="40" fill="url(#tail)"/></mask>'
        f'<mask id="edge" maskUnits="userSpaceOnUse" x="0" y="70" width="{full}" height="40">'
        f'<rect y="70" width="{full}" height="40" fill="url(#ends)"/></mask>'
        "</defs>"
        f'{"".join(out)}'
        f'<g mask="url(#edge)" fill="none" stroke="{pulse}" stroke-width="2" stroke-linejoin="round">'
        f'<path opacity=".28" d="{path}"/><path mask="url(#beam)" d="{path}"/></g>'
        "</svg>\n"
    )
    (DOCS / name).write_text(svg, encoding="utf-8", newline="\n")
    print(name, f"{width}x116", f"{len(svg) / 1024:.0f} KB")


def label(word, colour):
    """A state as the window shows it, as a label for a table."""
    size, width, height = 12, 66, 20
    x = (width - len(word) * size * 0.6) / 2
    letters = "".join(
        f'<path transform="translate({number(x + i * size * 0.6)} 14.3) scale({size / 1000})" d="{LETTERS[c]}"/>'
        for i, c in enumerate(word)
    )
    svg = (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"'
        f' role="img" aria-label="{word}"><rect width="{width}" height="{height}" rx="4" fill="{colour}"/>'
        f'<g fill="{BG}">{letters}</g></svg>\n'
    )
    folder = DOCS / "states"
    folder.mkdir(exist_ok=True)
    (folder / f"{word.lower()}.svg").write_text(svg, encoding="utf-8", newline="\n")


def main():
    for word, colour in STATES.items():
        label(word, colour)
    print("states:", " ".join(STATES).lower())
    logo("logo-dark.svg", 0, 836, WAVE_DARK, "#5fd38d")
    logo("logo-light.svg", 0, 836, WAVE_LIGHT, "#1a8f52")
    logo("logo-phone-dark.svg", 178, 480, WAVE_DARK, "#5fd38d")
    logo("logo-phone-light.svg", 178, 480, WAVE_LIGHT, "#1a8f52")
    if not EXE.exists():
        sys.exit("Build the program first: cargo build --release --locked")
    wide = Picture(columns=100, rows=28, margin=18, bar=38)
    wide.play(WIDE)
    wide.save(
        "vitals.svg",
        "Vitals with the demo jobs",
        "A list of jobs by session. One import has been silent for 13 hours, and its page shows a flat line and an "
        "open connection. Another job runs, but its calls time out. Then a message to its agent, ready to send.",
    )
    phone = Picture(columns=48, rows=27, margin=13, bar=38)
    phone.play(PHONE)
    phone.save(
        "vitals-phone.svg",
        "Vitals with the demo jobs",
        "A list of jobs by session. One import has been silent for 13 hours, another job keeps timing out.",
    )


if __name__ == "__main__":
    main()
