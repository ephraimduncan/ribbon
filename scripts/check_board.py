#!/usr/bin/env python3
"""Compare a headless element tree of a Ribbon screen with its design board.

design/boards.json holds each board of the Paper file as Paper reports it: every node's
rectangle, text and computed styles. A tree comes from `Ribbon --scene NAME --tree FILE`.
Text nodes are matched by what they say, then compared in position, size, type and colour.
Painted boxes (a fill, a border or a shadow) are matched by rectangle and compared in fill
and corner radius.

    scripts/check_board.py 08 target/screens/first-run.json Quire=Ribbon

A pair like Quire=Ribbon replaces a word in the board's text before it is compared.
only=ID checks one node of the board and what is inside it. inside=KEY takes the element
with that key as the frame of the board, for a board that the app shows as a dialog.
"""
import json
import math
import re
import sys
from pathlib import Path

TOKENS = {
    "wall": (1.0, 0, 0), "ink": (0.2, 0.004, 60), "label": (0.46, 0.004, 60), "plinth": (0.962, 0.003, 80),
    "hairline": (0.93, 0.002, 80), "ribbon": (0.6, 0.21, 31), "night": (0, 0, 0), "night-ink": (0.92, 0, 0),
    "night-label": (0.72, 0, 0), "night-hairline": (0.27, 0, 0), "leader": (0.86, 0.003, 80), "mark": (0.93, 0.14, 100),
}
RADII = {"cover": 2.0, "control": 6.0}
LIGHTS = {"#FF5F57", "#FEBC2E", "#28C840"}
PLACE = 1.0
TEXT_SLACK = 4.0
TEXT_WIDTH = 0.04


def oklch(l, c, h):
    a, b = c * math.cos(math.radians(h)), c * math.sin(math.radians(h))
    lms = [(l + 0.3963377774 * a + 0.2158037573 * b) ** 3, (l - 0.1055613458 * a - 0.0638541728 * b) ** 3, (l - 0.0894841775 * a - 1.2914855480 * b) ** 3]
    rgb = [
        4.0767416621 * lms[0] - 3.3077115913 * lms[1] + 0.2309699292 * lms[2],
        -1.2684380046 * lms[0] + 2.6097574011 * lms[1] - 0.3413193965 * lms[2],
        -0.0041960863 * lms[0] - 0.7034186147 * lms[1] + 1.7076147010 * lms[2],
    ]
    gamma = lambda v: 12.92 * v if v <= 0.0031308 else 1.055 * v ** (1 / 2.4) - 0.055
    return tuple(round(255 * min(1.0, max(0.0, gamma(v)))) for v in rgb) + (255,)


def colour(value):
    """An (r, g, b, a) tuple for a CSS colour from the board, or a hex from the tree."""
    if not value:
        return None
    token = re.fullmatch(r"var\(--color-([a-z-]+)\)", value)
    if token:
        return oklch(*TOKENS[token.group(1)])
    hexed = re.fullmatch(r"#([0-9a-fA-F]{6})([0-9a-fA-F]{2})?", value)
    if hexed:
        digits = hexed.group(1) + (hexed.group(2) or "ff")
        return tuple(int(digits[i:i + 2], 16) for i in (0, 2, 4, 6))
    return None


def near_colour(a, b):
    return a is not None and b is not None and all(abs(x - y) <= 3 for x, y in zip(a, b))


def px(value, default=None):
    if isinstance(value, (int, float)):
        return float(value)
    token = re.fullmatch(r"var\(--radius-([a-z]+)\)", value or "")
    if token:
        return RADII[token.group(1)]
    number = re.fullmatch(r"(-?[\d.]+)px", value or "")
    return float(number.group(1)) if number else default


def squash(text):
    return re.sub(r"\s+", " ", (text or "").replace("\u00a0", " ")).strip().lower()


def letters(text):
    """A paragraph by its letters alone: Ribbon adds hyphens where it breaks a word."""
    return re.sub(r"[\W_]+", "", text or "").lower()


def same_text(shown, said):
    if squash(shown) == squash(said):
        return True
    a, b = letters(shown), letters(said)
    # A page shows a paragraph that it cuts whole and clips it; the board holds the visible part.
    return len(b) > 60 and (a == b or a.startswith(b))


def within(board, root):
    """The id of a node and of everything inside it."""
    out = {root}
    grew = True
    while grew:
        more = {n["id"] for n in board["nodes"] if n.get("parent") in out} - out
        out |= more
        grew = bool(more)
    return out


def hidden(board):
    """Ids of nodes the board draws at no opacity, with everything inside them."""
    out = {n["id"] for n in board["nodes"] if str(n["style"].get("opacity", "1")) == "0"}
    grew = True
    while grew:
        more = {n["id"] for n in board["nodes"] if n.get("parent") in out} - out
        out |= more
        grew = bool(more)
    return out


def main():
    board_id, tree_path = sys.argv[1], sys.argv[2]
    renames = dict(pair.split("=") for pair in sys.argv[3:])
    # "only=ID" checks one part of a board: the node with that id and what is inside it.
    only = renames.pop("only", None)
    # "inside=KEY" is for a board that the app shows as a dialog: the element with that key is
    # the frame of the board.
    frame = renames.pop("inside", None)
    board = json.loads((Path(__file__).parent.parent / "design" / "boards.json").read_text())[board_id]
    tree = json.loads(Path(tree_path).read_text())
    if frame:
        left, top = next(e["rect"][:2] for e in tree["elements"] if e.get("key") == frame)
        for e in tree["elements"]:
            e["rect"] = [e["rect"][0] - left, e["rect"][1] - top, *e["rect"][2:]]
    shown = [e for e in tree["elements"] if e.get("opacity", 1) > 0.01]
    texts = [e for e in shown if e.get("text")]
    wrong, missing, checked = [], [], 0

    unseen = hidden(board)
    inside = within(board, only) if only else None
    for node in board["nodes"]:
        if node["id"] in unseen or (inside is not None and node["id"] not in inside):
            continue
        style, rect = node["style"], node["rect"]
        if node["kind"] == "Text":
            said = node["text"] or ""
            for old, new in renames.items():
                said = said.replace(old, new)
            same = [e for e in texts if same_text(e["text"], said)]
            # An empty field says its placeholder through its label.
            same = same or [e for e in shown if e.get("role") == "textbox" and not e.get("text") and squash(e.get("label")) == squash(said)]
            if not same:
                missing.append(f'{rect[0]:.0f},{rect[1]:.0f}  "{said[:70]}"')
                continue
            el = min(same, key=lambda e: abs(e["rect"][0] - rect[0]) + abs(e["rect"][1] - rect[1]))
            ts, got = el.get("textStyle", {}), el["rect"]
            size = px(style.get("fontSize"), 0)
            faults = []
            if abs(got[0] - rect[0]) > TEXT_SLACK or abs(got[1] - rect[1]) > PLACE:
                # Right-aligned and centred text is laid out from its box's other edge.
                if abs(got[0] + got[2] - rect[0] - rect[2]) > TEXT_SLACK or abs(got[1] - rect[1]) > PLACE:
                    faults.append(f"at {got[0]:.1f},{got[1]:.1f} not {rect[0]:.1f},{rect[1]:.1f}")
            if abs(got[3] - rect[3]) > PLACE and el.get("role") != "textbox":
                faults.append(f"height {got[3]:.1f} not {rect[3]:.1f}")
            if "width" not in style and el.get("role") != "textbox" and abs(got[2] - rect[2]) > max(2.0, TEXT_WIDTH * rect[2]) and style.get("flexGrow") != "1":
                faults.append(f"width {got[2]:.1f} not {rect[2]:.1f}")
            if abs(ts.get("size", 0) - size) > 0.01:
                faults.append(f"size {ts.get('size')} not {size}")
            if abs(ts.get("weight", 400) - float(style.get("fontWeight", 400))) > 1:
                faults.append(f"weight {ts.get('weight')} not {style.get('fontWeight', 400)}")
            if abs(ts.get("lineHeight", 0) - px(style.get("lineHeight"), 0)) > 0.01:
                faults.append(f"line height {ts.get('lineHeight')} not {style.get('lineHeight')}")
            if ts.get("italic", False) != (style.get("fontStyle") == "italic"):
                faults.append(f"italic {ts.get('italic')}")
            em = re.fullmatch(r"(-?[\d.]+)em", style.get("letterSpacing", "0em"))
            if em and abs(ts.get("tracking", 0) - float(em.group(1)) * size) > 0.02:
                faults.append(f"tracking {ts.get('tracking')} not {float(em.group(1)) * size:.2f}")
            # The tree gives a field's text colour, not its placeholder's.
            want = None if el.get("role") == "textbox" else colour(style.get("color"))
            if want and not near_colour(colour(el.get("color")), want):
                faults.append(f"colour {el.get('color')} not {style.get('color')}")
            checked += 1
            if faults:
                wrong.append(f'"{said[:40]}": ' + "; ".join(faults))
            continue
        fill = style.get("backgroundColor")
        painted = fill or style.get("boxShadow") or any(k.startswith("border") and k.endswith("Width") for k in style)
        if not painted or (fill or "").upper() in LIGHTS or node is board["nodes"][0]:
            continue
        # A box beside text sits where the text ends, and Paper's browser and Rune shape a line
        # of Literata to slightly different widths.
        slack = [TEXT_SLACK, PLACE, PLACE if "width" in style else TEXT_SLACK, PLACE]
        box = [e for e in shown if all(abs(a - b) <= s for a, b, s in zip(e["rect"], rect, slack))]
        label = f'{node["name"]} {rect[0]:.0f},{rect[1]:.0f} {rect[2]:.0f}×{rect[3]:.0f}'
        if not box:
            missing.append(f"box {label}")
            continue
        checked += 1
        faults = []
        want = colour(fill)
        if want and want[3] > 0 and not any(near_colour(colour(e.get("fill")), want) for e in box):
            faults.append(f"fill {[e.get('fill') for e in box]} not {fill}")
        radius = px(style.get("borderRadius"))
        if radius is not None and not any(abs(e.get("radius", 0) - radius) <= 0.5 for e in box):
            faults.append(f"radius {[e.get('radius') for e in box]} not {radius}")
        if faults:
            wrong.append(f"box {label}: " + "; ".join(faults))

    print(f'{board["name"]}: {checked} nodes compared, {len(wrong)} differ, {len(missing)} not found')
    for line in wrong:
        print("  differs  " + line)
    for line in missing:
        print("  missing  " + line)
    return 1 if wrong or missing else 0


if __name__ == "__main__":
    sys.exit(main())
