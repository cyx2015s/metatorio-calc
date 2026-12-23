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
from typing import NamedTuple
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


class Prototype(NamedTuple):
    kind: str
    width: int
    height: int
    pickup: object
    drop: object
    tunnel: str | None
    distance: int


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
            result[name] = Prototype(kind, w, h, p.get("pickup_position"), p.get("insert_position"),
                                     p.get("related_underground_belt"), p.get("max_distance", 0))
    return result


def endpoint(pos, offset, direction):
    x, y = xy(offset)
    for _ in range(direction):
        x, y = -y, x
    return math.floor(pos["x"] + x), math.floor(pos["y"] + y)


def handoffs(arms, owner, belt_tiles):
    """Count connected sets of direct transfers, separating a machine's two roles.

    A -> B -> C is two contacts, not one 2:2 cell. Several arms between
    the same machines still count as a single pair. An additional belt
    drop may serve a different product, especially on modded recipes.
    """
    neighbors = defaultdict(set)
    discharging = set()
    for src, dst in arms:
        a, b = owner.get(src), owner.get(dst)
        if a is None:
            continue
        if dst in belt_tiles:
            discharging.add(a)
        elif b is not None and b != a:
            neighbors[True, a].add((False, b))
            neighbors[False, b].add((True, a))
    shapes = Counter()
    seen = set()
    alongside = 0
    for start in neighbors:
        if start in seen:
            continue
        pending, sources, sinks = [start], set(), set()
        while pending:
            node = pending.pop()
            if node not in seen:
                seen.add(node)
                out, i = node
                (sources if out else sinks).add(i)
                pending.extend(neighbors[node])
        shapes[f"{len(sources)}:{len(sinks)}"] += 1
        alongside += bool(sources & discharging)
    return shapes, alongside


def contact_faces(arms, owner, belt_tiles, machines=None):
    """Count machines once per shape, using the actual pickup/drop tiles.

    A staggered row has at least three senders and two receivers. The
    middle sender reaches both receivers on the same side. Each receiver
    has a different additional neighbour on that side. This is independent
    of recipe names, arm count and the pitch of the two rows.
    """
    incoming, outgoing = defaultdict(set), defaultdict(set)
    drop, pickup = set(), set()
    for src, dst in arms:
        i, j = owner.get(src), owner.get(dst)
        if src in belt_tiles and j is not None:
            pickup.add(j)
        if i is None:
            continue
        if dst in belt_tiles:
            drop.add(i)
        if j is None or i == j:
            continue
        dx, dy = dst[0] - src[0], dst[1] - src[1]
        if bool(dx) == bool(dy):
            continue
        direction = (dx > 0) - (dx < 0), (dy > 0) - (dy < 0)
        incoming[j, direction].add(i)
        outgoing[i, direction].add(j)

    staggered = set()
    for (i, side), sinks in outgoing.items():
        if len(sinks) < 2:
            continue
        across = [incoming[j, side] for j in sinks if len(incoming[j, side]) > 1]
        if len(across) >= 2 and len(set().union(*across)) >= 3:
            staggered.add(i)

    def corners(contacts):
        return {i for i, (dx, dy) in contacts
                if (i, (dy, -dx)) in contacts or (i, (-dy, dx)) in contacts}

    suppliers = {i for i, _ in outgoing}
    relays = suppliers & {j for j, _ in incoming}
    def opposed(contacts):
        # Inspect each axis once. Another hand reaching the same
        # machine, even from the far side, is not another neighbour.
        for (i, (dx, dy)), first in contacts.items():
            if len(first) < 2 or dx + dy < 0:
                continue
            second = contacts.get((i, (-dx, -dy)), set())
            if len(second) >= 2 and first.isdisjoint(second):
                yield i, first | second

    surrounded = {i for i, senders in opposed(incoming) if len(senders) == 4}
    four, larger, fed = set(), set(), set()
    for i, receivers in opposed(outgoing):
        (four if len(receivers) == 4 else larger).add(i)
        if receivers <= pickup:
            fed.add(i)
    stats = Counter(corner_senders=len(corners(outgoing)),
                    corner_receivers=len(corners(incoming)),
                    four_senders_opposite=len(surrounded),
                    four_receivers_opposite=len(four),
                    more_receivers_opposite=len(larger),
                    belt_fed_receivers_opposite=len(fed),
                    staggered_senders=len(staggered), relays=len(relays),
                    direct_and_belt_senders=len(suppliers & drop))
    if machines is not None:
        # One observation per through direction. Project the two upstream
        # footprints on the transverse axis. A diagonal arm or a turn
        # through the middle machine is not evidence for this layout.
        for contact, sources in incoming.items():
            if len(sources) != 2 or contact not in outgoing:
                continue
            axis = int(contact[1][0] != 0)
            (a, w), (b, _) = sorted((machines[i][axis], machines[i][axis + 2])
                                    for i in sources)
            gap = b - a - w
            if gap < 0:
                continue
            stats["paired_relays"] += 1
            if contact[0] in drop:
                stats["paired_relays_with_discharge"] += 1
            if gap <= 1:
                kind = "touching" if gap == 0 else "one_gap"
                stats["paired_relays_" + kind] += 1
                if len(outgoing[contact]) == 2:
                    stats["paired_forks_" + kind] += 1
    return stats


def belt_confluences(arms, owner, recipes, belts, hoods):
    """Count two-sided surface joins and nearby same-recipe sources.

    Restrict the witness to straight arms of the T. Stop at the first
    bend or second join. An underground outlet can complete an approach
    but is never traced through its tunnel. No item or rate is inferred.
    """
    drops = defaultdict(set)
    for src, dst in arms:
        if src in owner:
            drops[dst].add(owner[src])
    feeds = {p: d for p, (_, d) in belts.items()}
    feeds.update({p: d for p, d, role in hoods if role == "output"})

    def before(tile, d):
        x, y = tile
        u, v = DIRECTIONS[d]
        return x - u, y - v

    def incoming(tile, d):
        return feeds.get(before(tile, d)) == d

    def witnesses(tile, d):
        ids = set()
        for _ in range(12):
            tile = before(tile, d)
            if feeds.get(tile) != d:
                break
            ids.update(drops.get(tile, ()))
            if tile not in belts or any(incoming(tile, k) for k in ((d + 1) % 4, (d - 1) % 4)):
                break
        return ids

    count = Counter()
    for tile, (_, d) in belts.items():
        a, b = (d + 1) % 4, (d - 1) % 4
        if not (incoming(tile, a) and incoming(tile, b)) or incoming(tile, d):
            continue
        count["opposed_joins"] += 1
        left, right = witnesses(tile, a), witnesses(tile, b)
        if not left or not right:
            continue
        count["fed_joins"] += 1
        labels = {recipes[i] for i in left | right}
        if len(labels) == 1 and all(labels) and left.isdisjoint(right):
            count["like_recipe_joins"] += 1
    return count


def pole_pockets(arms, hoods, poles):
    """Count poles directly straddled by a matching pair of belt mouths.

    Count a pole once even when several lanes cross it. This is a
    geometric observation. A mod may impose extra connection rules.
    """
    touched = {p for pair in arms for p in pair}
    bridged, shared = set(), set()
    for i, (x, y, w, h) in poles.items():
        for d, (dx, dy) in enumerate(DIRECTIONS):
            across, along = (h, w) if dx else (w, h)
            for j in range(across):
                a = (x + j * abs(dy) - dx + (w - 1 if dx < 0 else 0),
                     y + j * abs(dx) - dy + (h - 1 if dy < 0 else 0))
                b = a[0] + (along + 1) * dx, a[1] + (along + 1) * dy
                name = hoods.get((a, d, "input"))
                if name and name == hoods.get((b, d, "output")):
                    bridged.add(i)
                    if a in touched or b in touched:
                        shared.add(i)
    return len(bridged), len(shared)


def through_tracks(arms, owner, belts, hoods, proto):
    """Follow straight runs across compatible tunnels, retaining both mouths.

    Count only arm contacts. An apparent round trip may use distinct items,
    or be a loop returning the same one. No payload is inferred here.
    """
    tiles = {p: (d, proto[name].tunnel or name, None) for p, (name, d) in belts.items()}
    mouths = defaultdict(list)
    for (p, d, role), name in hoods.items():
        x, y = p
        tiles[p] = d, name, role
        mouths[name, d, x if d % 2 == 0 else y].append((p, role))

    jump, spans = {}, defaultdict(list)
    for (name, d, axis), ends in mouths.items():
        ends.sort(reverse=d in (0, 3))
        for (p, a), (q, b) in zip(ends, ends[1:]):
            if a != "input" or b != "output":
                continue
            u, v = sorted((p[1 - d % 2], q[1 - d % 2]))
            if v - u <= proto[name].distance:
                jump[p] = q
                spans[d % 2, axis].append((u, v, name))

    counts = Counter(tunnels=len(jump))
    for line in spans.values():
        line.sort()
        for i, (start, end, name) in enumerate(line):
            for j in range(i + 1, len(line)):
                a, b, other = line[j]
                if a >= end:
                    break
                if name != other and start < a < end < b:
                    counts["interleaved_tunnels"] += 1

    tracks, exits = {}, set(jump.values())
    for (x, y), (d, tier, role) in tiles.items():
        dx, dy = DIRECTIONS[d]
        prev = x - dx, y - dy
        if role == "output" and (x, y) in exits:
            continue
        if role != "output" and prev in tiles and tiles[prev] in (
                (d, tier, None), (d, tier, "output")):
            continue
        p = x, y
        while p in tiles:
            tracks[p] = (x, y)
            if tiles[p][2] == "input":
                if p not in jump:
                    break
                p = jump[p]
            else:
                p = p[0] + dx, p[1] + dy
                if tiles.get(p) not in ((d, tier, None), (d, tier, "input")):
                    break

    taken, given = defaultdict(set), defaultdict(set)
    for src, dst in arms:
        if src in tracks and dst in owner:
            taken[tracks[src]].add(owner[dst])
        if dst in tracks and src in owner:
            given[tracks[dst]].add(owner[src])
    for run in taken.keys() & given.keys():
        common = taken[run] & given[run]
        counts["take_and_drop"] += len(common)
        if len(common) >= 2:
            counts["repeated_take_and_drop"] += 1
    return counts


def measure(bp, proto, include_uniform=False):
    entities = bp.get("entities", [])
    step = 2 if bp.get("version", 2 << 48) >> 48 < 2 else 4
    counts, gaps = Counter(), Counter()
    machines, belts, arms, belt_tiles = {}, {}, [], set()
    hoods, poles = {}, {}
    active, bounds = 0, []
    for i, e in enumerate(entities):
        name = e["name"]
        if name not in proto:
            counts["unknown"] += 1
            continue
        kind, w, h, pickup, drop, _, _ = proto[name]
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
        elif kind == "electric-pole" and w * h > 1:
            poles[i] = x, y, w, h
        elif kind in BELTS:
            if kind == "underground-belt" and w == h == 1:
                hoods[(x, y), d, e.get("type")] = name
            belt_tiles.update((x + u, y + v) for u in range(w) for v in range(h))
            if kind == "transport-belt" and w == h == 1:
                belts[x, y] = name, d
        elif kind == "inserter" and pickup and drop and angle % step == 0:
            # Custom pickup/drop positions have their own mod semantics.
            if not any(k in e for k in ("pickup_position", "drop_position", "insert_position")):
                arms.append((endpoint(pos, pickup, d), endpoint(pos, drop, d)))

    n = len(machines)
    pieces = sum(counts[k] for k in BELTS)
    recipes = {i: entities[i].get("recipe") for i in machines}
    configured = {recipe for recipe in recipes.values() if recipe}
    if n < 6 or pieces < 4 or (not include_uniform and len(configured) < 2):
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
    stats.update(contact_faces(arms, owner, belt_tiles, machines))
    stats.update(belt_confluences(arms, owner, recipes, belts, hoods))
    stats.update(through_tracks(arms, owner, belts, hoods, proto))
    shapes, alongside = handoffs(arms, owner, belt_tiles)
    stats["with_belt_drop"] = alongside
    stats["large_poles"] = len(poles)
    stats["between_hoods"], stats["shared_hood"] = pole_pockets(arms, hoods, poles)
    return dict(area=area, fraction=active / area, counts=stats, gaps=gaps, handoffs=shapes)


def totals(rows):
    counts, gaps, shapes = Counter(), Counter(), Counter()
    for row in rows:
        counts.update(row["counts"])
        gaps.update(row["gaps"])
        shapes.update(row["handoffs"])
    return dict(pages=len(rows), counts=counts, gaps=dict(sorted(gaps.items())),
                handoffs=dict(sorted(shapes.items())),
                unequal_pages=sum(any(a != b for a, b in (s.split(":") for s in row["handoffs"]))
                                  for row in rows),
                with_belt_drop_pages=sum(row["counts"]["with_belt_drop"] > 0 for row in rows))


def sample(paths, proto, details=False, include_uniform=False):
    seen, rows = 0, []
    for path in paths:
        for index, bp in pages(decode(path)):
            seen += 1
            if row := measure(bp, proto, include_uniform):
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
    parser.add_argument("--include-uniform", action="store_true",
                        help="also sample rows with one or no explicitly assigned recipes")
    args = parser.parse_args()
    proto = prototypes(json.loads(args.dump.read_text(encoding="utf-8-sig")))
    print(json.dumps(sample(args.books, proto, args.details, args.include_uniform), ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
