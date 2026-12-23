#!/usr/bin/env python3
"""Sample local Factorio blueprints for repeatable machine and belt geometry.

No download, recipe inference or simulation. Give --dump the prototype dump
that matches the book. Measurements are counts of physical opportunities.
"""

import argparse
import base64
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import zlib


MACHINES = {"assembling-machine", "furnace", "rocket-silo"}
BELTS = {"transport-belt", "underground-belt", "splitter"}
DIRECTIONS = [(0, -1), (1, 0), (0, 1), (-1, 0)]


def decode(path):
    text = path.read_text(encoding="utf-8-sig").strip()
    if text.startswith("{"):
        doc = json.loads(text)
        if "blueprintString" not in doc:
            return doc
        text = doc["blueprintString"].strip()
    if not text.startswith("0"):
        raise ValueError(f"{path} has no supported blueprint string")
    return json.loads(zlib.decompress(base64.b64decode(text[1:])))


def pages(doc, path=()):
    if "blueprint" in doc:
        yield "/".join(map(str, path)), doc["blueprint"]
    for i, entry in enumerate(doc.get("blueprint_book", {}).get("blueprints", [])):
        yield from pages(entry, (*path, entry.get("index", i)))


def xy(v):
    return (v["x"], v["y"]) if isinstance(v, dict) else v


def prototypes(dump):
    result = {}
    for kind, group in dump.items():
        if not isinstance(group, dict):
            continue
        for name, p in group.items():
            if not isinstance(p, dict):
                continue
            w, h = p.get("tile_width"), p.get("tile_height")
            if not (w and h):
                box = p.get("collision_box")
                if not box:
                    continue
                if isinstance(box, dict):
                    box = box["left_top"], box["right_bottom"]
                x, y = xy(box[0])
                u, v = xy(box[1])
                w = w or max(1, math.ceil(u - x))
                h = h or max(1, math.ceil(v - y))
            result[name] = kind, w, h, p.get("pickup_position"), p.get("insert_position")
    return result


def endpoint(pos, offset, direction):
    x, y = xy(offset)
    for _ in range(direction):
        x, y = -y, x
    return math.floor(pos["x"] + x), math.floor(pos["y"] + y)


def measure(bp, proto):
    entities = bp.get("entities", [])
    step = 2 if bp.get("version", 2 << 48) >> 48 < 2 else 4
    counts, gaps = Counter(), Counter()
    machines, belts, arms = {}, {}, []
    active, bounds = 0, []
    for i, e in enumerate(entities):
        name = e["name"]
        if name not in proto:
            counts["unknown"] += 1
            continue
        kind, w, h, pickup, drop = proto[name]
        counts[kind] += 1
        angle = e.get("direction", 0)
        d = angle // step % 4
        if d % 2:
            w, h = h, w
        pos = e["position"]
        x, y = round(pos["x"] - w / 2), round(pos["y"] - h / 2)
        bounds.append((x, y, x + w, y + h))
        if kind in MACHINES or kind == "beacon":
            active += w * h
        if kind in MACHINES:
            machines[i] = x, y, w, h
        elif kind == "transport-belt" and w == h == 1:
            belts[x, y] = name, d
        elif kind == "inserter" and pickup and drop and angle % step == 0:
            # Custom pickup/drop positions have their own mod semantics.
            if not any(k in e for k in ("pickup_position", "drop_position", "insert_position")):
                arms.append((endpoint(pos, pickup, d), endpoint(pos, drop, d)))

    n = len(machines)
    pieces = sum(counts[k] for k in BELTS)
    recipes = {i: entities[i].get("recipe") for i in machines}
    configured = {recipe for recipe in recipes.values() if recipe}
    if n < 6 or pieces < 4 or len(configured) < 2:
        return None
    if counts["unknown"] or counts["logistic-container"] or counts["inserter"] < n:
        return None
    left, top, right, bottom = zip(*bounds)
    area = (max(right) - min(left)) * (max(bottom) - min(top))
    owner = {(x + u, y + v): i for i, (x, y, w, h) in machines.items()
             for u in range(w) for v in range(h)}
    # One ray per positive axis. Stop at the first machine, even if
    # it runs the same recipe. Ignore gaps over 24 tiles.
    for i, (x, y, w, h) in machines.items():
        for u, v, dx, dy in [(x + w, y + (h - 1) // 2, 1, 0),
                             (x + (w - 1) // 2, y + h, 0, 1)]:
            for gap in range(25):
                j = owner.get((u + gap * dx, v + gap * dy))
                if j is not None:
                    if recipes[i] and recipes[j] and recipes[i] != recipes[j]:
                        gaps[gap] += 1
                    break

    # Keep only continuous, straight surface runs. A turn, change of tier,
    # splitter or tunnel ends the sample, even if it carries the same item.
    runs = {}
    for (x, y), spec in belts.items():
        dx, dy = DIRECTIONS[spec[1]]
        if belts.get((x - dx, y - dy)) != spec:
            u, v = x, y
            while belts.get((u, v)) == spec:
                runs[u, v] = (x, y)
                u, v = u + dx, v + dy
    faces = defaultdict(set)
    stats = Counter(machines=n, belts=pieces, arms=counts["inserter"])
    for a, b in arms:
        if a in owner and b in owner and owner[a] != owner[b]:
            stats["direct"] += 1
        for producer, tile, role in [(a, b, "outputs"), (b, a, "inputs")]:
            if producer not in owner or tile not in runs:
                continue
            dx, dy = DIRECTIONS[belts[tile][1]]
            u, v = producer[0] - tile[0], producer[1] - tile[1]
            if (u or v) and dx * u + dy * v == 0:
                faces[role, runs[tile]].add((owner[producer], dx * v > dy * u))
    for (role, _), contacts in faces.items():
        stats[role] += 1
        if any(i != j and a != b for i, a in contacts for j, b in contacts):
            stats["both_" + role] += 1
    return dict(area=area, fraction=active / area, counts=stats, gaps=gaps)


def totals(rows):
    counts, gaps = Counter(), Counter()
    for row in rows:
        counts.update(row["counts"])
        gaps.update(row["gaps"])
    return dict(pages=len(rows), counts=counts, gaps=dict(sorted(gaps.items())))


def sample(paths, proto, details=False):
    seen, rows = 0, []
    for path in paths:
        for index, bp in pages(decode(path)):
            seen += 1
            if row := measure(bp, proto):
                rows.append(dict(file=path.name, index=index, label=bp.get("label", ""), **row))
    rows.sort(key=lambda r: -r["fraction"])
    result = dict(pages=seen, selected=totals(rows), dense=totals(rows[:max(1, len(rows) // 4)]))
    if details:
        result["examples"] = rows
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("books", nargs="+", type=Path)
    parser.add_argument("--dump", type=Path, default=Path("assets/data-raw-dump.json"))
    parser.add_argument("--details", action="store_true", help="include measurements per blueprint")
    args = parser.parse_args()
    proto = prototypes(json.loads(args.dump.read_text(encoding="utf-8-sig")))
    print(json.dumps(sample(args.books, proto, args.details), ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
