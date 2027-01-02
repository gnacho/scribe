#!/usr/bin/env python3
"""Write data/lucide/icons.tsv from an unpacked `lucide-static` package.

    npm pack lucide-static@1.98.0 && tar xzf lucide-static-*.tgz
    scripts/update-lucide.py package

One line per icon: name, words to search it by, and its drawing as one path
in a square of 24. The other names of a drawing are among its words.
"""
import json
import pathlib
import re
import sys
import xml.etree.ElementTree as ET

source = pathlib.Path(sys.argv[1])
target = pathlib.Path(__file__).resolve().parent.parent / "data/lucide"
tags = json.loads((source / "tags.json").read_text())


def path_of(el):
    kind = el.tag.rsplit("}", 1)[-1]
    n = lambda key: float(el.get(key, 0))
    f = lambda *values: " ".join(f"{v:g}" for v in values)
    if kind == "path":
        # A path may start with a relative move, which counts from the corner.
        # After another path it would count from where that one ended, and the
        # pairs that follow a move are lines of the same kind as it.
        d = el.get("d").strip()
        number = r"[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?"
        start = re.match(rf"m\s*({number})[\s,]*({number})\s*", d)
        if not start:
            return d
        rest = d[start.end() :].lstrip(", ")
        line = "l" if rest and not rest[0].isalpha() else ""
        return f"M{start[1]} {start[2]}{line}{rest}"
    if kind == "line":
        return f"M{f(n('x1'), n('y1'))}L{f(n('x2'), n('y2'))}"
    if kind in ("polyline", "polygon"):
        points = el.get("points").replace(",", " ").split()
        pairs = [" ".join(points[i : i + 2]) for i in range(0, len(points), 2)]
        return "M" + "L".join(pairs) + ("Z" if kind == "polygon" else "")
    if kind in ("circle", "ellipse"):
        rx = n("r") or n("rx")
        ry = n("r") or n("ry")
        return (
            f"M{f(n('cx') - rx, n('cy'))}a{f(rx, ry)} 0 1 0 {f(2 * rx, 0)}"
            f"a{f(rx, ry)} 0 1 0 {f(-2 * rx, 0)}z"
        )
    if kind == "rect":
        x, y, w, h = n("x"), n("y"), n("width"), n("height")
        r = min(float(el.get("rx") or el.get("ry") or 0), w / 2, h / 2)
        if not r:
            return f"M{f(x, y)}h{f(w)}v{f(h)}h{f(-w)}z"
        arc = lambda dx, dy: f"a{f(r, r)} 0 0 1 {f(dx, dy)}"
        return (
            f"M{f(x + r, y)}h{f(w - 2 * r)}{arc(r, r)}v{f(h - 2 * r)}{arc(-r, r)}"
            f"h{f(2 * r - w)}{arc(-r, -r)}v{f(2 * r - h)}{arc(r, -r)}z"
        )
    raise SystemExit(f"do not know how to draw <{kind}>")


def drawing(name):
    parts = ET.parse(source / "icons" / f"{name}.svg").getroot()
    return " ".join(" ".join(path_of(p).split()) for p in parts)


names = {}
for file in sorted((source / "icons").glob("*.svg")):
    names.setdefault(drawing(file.stem), []).append(file.stem)

lines, skipped = [], []
for name in sorted(tags):
    file = source / "icons" / f"{name}.svg"
    if not file.exists():
        skipped.append(name)
        continue
    parts = list(ET.parse(file).getroot())
    # What is not a plain stroke would come out as something else.
    if any(p.get("transform") or p.get("stroke-width") for p in parts):
        skipped.append(name)
        continue
    path = drawing(name)
    others = [n.replace("-", " ") for n in names[path] if n not in tags]
    words = ",".join(" ".join(t.lower().split()) for t in others + tags[name])
    lines.append(f"{name}\t{words}\t{path}\n")
(target / "icons.tsv").write_text("".join(lines))
print(len(lines), "icons; left out:", ", ".join(skipped) or "none")
