#!/usr/bin/env python3
"""Build a portable, offline comparison of matched factorio_verify suites.

python scripts/compare_blueprints.py -o target/comparison.html \
    --pair "废料回收" target/scrap-bus target/scrap-dense \
    --triple "SE" target/se-bus target/se-dense-before target/se-dense-after

Use --diagnose on all runs. Archived bus baselines remain readable. Keep
the CLI options, prototype dump, matrix and selection identical within a group.
"""

import argparse
import base64
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import zlib


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def check(ok, message):
    if not ok:
        raise ValueError(message)


def suite(path, mode):
    path = Path(path)
    if path.is_dir():
        path /= "suite_report.json"
    data = read(path)
    options = data["options"].copy()
    flags = (options.pop("bus_only", False), options.pop("dense_only", False))
    # Search limits affect synthesis. Delivery conditions, temperatures
    # and requested rates must still match between archived and current runs.
    current = "search" in options
    options.pop("search", None)
    options.pop("placement_trials", None)
    options.setdefault("renewal", False)
    check(not options.pop("single_bus", False) and not options.pop("cluster_layout", False),
          f"{path} 请使用同一系列工况")
    check(flags == (False, False) if current else sum(flags) == 1, f"{path} 无法识别布局内核")
    compact = current or flags[1]
    if mode != "baseline":
        check(compact == (mode == "dense"), f"{path} 内核类型与对照组不符")
    check(options.get("diagnose"), f"{path} 缺少 --diagnose")
    rows = data["scenarios"]
    ids = [r["slug"] for r in rows]
    check(ids and len(set(ids)) == len(ids), f"{path} 为空或包含重复场景")
    for row in rows:
        name = row["slug"]
        check(name and Path(name).name == name, f"{path} 的场景名无效")
        if row.get("factorio"):
            check(row["factorio"]["slug"] == name, f"{path} 测量场景不符 · {name}")
        if row.get("layout_hash"):
            check(row.get("dense", current) == compact, f"{path} 内核与报告选项不一致 · {name}")
    by_id = {row["slug"]: row for row in rows}
    for message in data.get("errors", []):
        slug, _, detail = message.partition(": ")
        check(slug in by_id, f"{path} 存在整组错误 · {message}")
        by_id[slug].setdefault("errors", []).append(detail)
    return path.parent, options, data


def layout_hash(encoded):
    # Same FNV-1a over the exported string as factorio_verify::layout_hash.
    value = 0xCBF29CE484222325
    for byte in encoded:
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"fnv1a64-{value:016x}"


def symbol(entity, machines, transport=None):
    """Glyph dimensions refer to the local north-facing coordinate system."""
    name = entity["name"]
    label = name
    kind, w, h = "other", 1, 1
    if name in machines:
        kind = "machine"
        (w, h), direct = machines[name]
        # Branch footprints for chutes already include the eastward turn.
        if direct:
            w, h = h, w
    elif transport and name in transport:
        kind = transport[name]
        if kind == "split":
            w = 2
    elif "splitter" in name:
        kind, w = "split", 2
    elif "underground-belt" in name:
        kind = "tunnel"
    elif "belt" in name:
        kind = "belt"
    elif "inserter" in name:
        kind = "arm"
    elif "pipe" in name or name == "pump":
        kind, h = "fluid", 2 if name == "pump" else 1
    elif "pole" in name or "substation" in name:
        kind = "pole"
        if "substation" in name or name == "big-electric-pole":
            w = h = 2
    elif "combinator" in name:
        kind, h = "logic", 1 if name == "constant-combinator" else 2
    elif "beacon" in name:
        kind, w, h = "logic", 3, 3
    signal = entity.get("filter") or next(iter(entity.get("filters", [])), {})
    if isinstance(signal, dict) and signal.get("name"):
        label += " · " + signal["name"]
    # Inserters face their pickup. The diagram arrow points to the drop.
    turn = 8 if kind == "arm" else 0
    return kind, label, w, h, (entity.get("direction", 0) + turn) % 16


def stage(branch):
    quality = branch.get("recipe_quality") or "normal"
    return branch["recipe"] + ("@" + quality if quality != "normal" else "")


def resolve_machine(entity, w, h, recipes, samples, areas):
    """Resolve unmarked furnaces by observed recipe or unambiguous tile bounds."""
    name, pos = entity["name"], entity["position"]
    quality = entity.get("quality") or "normal"
    x, y = pos["x"], pos["y"]
    observed = samples.get((name, x, y), set())
    if entity.get("recipe"):
        recipe = entity["recipe"]
        if (not observed or observed == {recipe}) and stage(entity) in recipes.get((name, quality, recipe), ()):
            return stage(entity)
        return None
    if not observed:
        # Never take the first X match. Compacted rows can overlap in X,
        # and legacy/folded layouts may lack reliable Y bounds.
        observed = set()
        for area in areas:
            if area["machine"] != name or not area["x_start"] <= x < area["x_end"] + 1:
                continue
            rows = area.get("machine_rows")
            if not rows:
                return None
            if (area["x_start"] <= x-w/2 and x+w/2 <= area["x_end"]+1
                    and rows[0] <= y-h/2 and y+h/2 <= rows[1]+1):
                observed.add(area["recipe"])
    if len(observed) == 1:
        choices = recipes.get((name, quality, next(iter(observed))), set())
        if len(choices) == 1:
            return next(iter(choices))
    return None


def process_links(branches, sites):
    """Match potential suppliers by planned material, never by recipe naming."""
    def flows(branch, side):
        return {(kind, key) for kind in ("item", "fluid")
                for key, rate in branch[kind + "_" + side] if rate > 0}

    expected = Counter()
    sources, consumers = defaultdict(set), defaultdict(set)
    direct, multiple = set(), set()
    signatures, ambiguous = {}, set()
    for b in branches:
        name = stage(b)
        expected[name] += b["machine_count"]
        inputs, products = flows(b, "inputs"), flows(b, "outputs")
        # One recipe can be run by machines with different fuels or yields.
        # Don't count every site as handling every material in that case.
        if signatures.setdefault(name, (inputs, products)) != (inputs, products):
            ambiguous.add(name)
        if b["is_direct_drop"]:
            direct.add(name)
        for material in inputs:
            consumers[material].add(name)
        if len(products) > 1:
            multiple.add(name)
        for material in products:
            sources[material].add(name)

    # A missing machine can change the nearest neighbour on either side.
    complete = {k: v for k, v in sites.items() if len(v) == expected[k] and k not in ambiguous}
    links, secondary = [], set()
    for material in sorted(consumers.keys() & sources.keys()):
        for dest in sorted(consumers[material]):
            upstream = sources[material] - {dest}
            if not upstream:
                continue
            if dest in direct and material[0] == "item":
                secondary.add(dest)
            priority = (0 if multiple & upstream else 2) + int(dest in direct)
            links.append([dest, *material, sorted(upstream), priority])
    return {
        "links": links, "sites": complete,
        "secondary": [[*rect, k] for k in sorted(secondary) for rect in complete.get(k, [])],
    }


def belt_runs(segments, x0, y0):
    """Straight geometry on verified blueprints, independent of planned flows.

    Each splitter has two through positions. Never jump between those positions
    or follow a side load. The static verifier already checked underground reach.
    """
    steps = {0: (0, -1), 4: (1, 0), 8: (0, 1), 12: (-1, 0)}
    tiles, mouths = {}, defaultdict(list)
    for kind, entity in segments:
        pos = entity["position"]
        x, y = math.floor(pos["x"]) - x0, math.floor(pos["y"]) - y0
        d = entity.get("direction", 0)
        if d not in steps:
            return None
        tiles[x, y] = (d, entity.get("type"))
        if kind == "split":
            dx, dy = steps[d]
            tiles[x - abs(dy), y - abs(dx)] = d, None
        elif kind == "tunnel":
            # Same name, axis and line. The closest mouth along the axis
            # interrupts pairing even when it faces the opposite way.
            horizontal = d in (4, 12)
            mouths[entity["name"], horizontal, y if horizontal else x].append((x, y))
    tunnels = {}
    for line in mouths.values():
        line.sort()
        for a, b in zip(line, line[1:]):
            d = tiles[a][0]
            start, end = (a, b) if d in (4, 8) else (b, a)
            if tiles[start] == (d, "input") and tiles[end] == (d, "output"):
                tunnels[start] = end
    if len(tunnels) * 2 != sum(map(len, mouths.values())):
        return None

    links = {}
    for p, (d, port) in tiles.items():
        if p in tunnels:
            links[p] = tunnels[p]
        elif port != "input":
            dx, dy = steps[d]
            dest = p[0] + dx, p[1] + dy
            if dest in tiles and tiles[dest][0] == d and tiles[dest][1] != "output":
                links[p] = dest
    # Runs encode start tile, heading, inclusive span and pairs of
    # underground entrance/exit offsets from that start.
    runs = []
    for x, y in sorted(tiles.keys() - set(links.values())):
        p, distance, gaps = (x, y), 0, []
        while p in links:
            q = links[p]
            step = abs(p[0] - q[0]) + abs(p[1] - q[1])
            if step > 1:
                gaps.extend([distance, distance + step])
            p, distance = q, distance + step
        runs.append([x, y, tiles[x, y][0], distance + 1, gaps])
    return runs


def mixed_taps(segments, x0, y0):
    """The eastbound three-splitter pickup, in physical order along each belt."""
    east, belts = {}, {}
    for kind, entity in segments:
        pos = entity["position"]
        x, y = math.floor(pos["x"]) - x0, math.floor(pos["y"]) - y0
        if kind == "split" and entity.get("direction") == 4:
            east[x, y] = entity.get("output_priority"), entity.get("filter")
        elif kind == "belt":
            belts[x, y] = entity.get("direction", 0)
    taps = []
    for (x, y), (priority, item) in sorted(east.items(), key=lambda e: e[0][::-1]):
        if (priority == "right" and item and east.get((x + 1, y + 1)) == ("right", None)
                and east.get((x + 2, y)) == ("left", None)
                and belts.get((x + 1, y - 1)) == 4 and belts.get((x + 2, y + 1)) == 8):
            quality = item.get("quality") or "normal"
            key = item["name"] + ("@" + quality if quality != "normal" else "")
            taps.append([x, y, key])
    return taps


def geometry(directory, row, spec=None):
    stem = row["slug"]
    encoded = (directory / (stem + ".clean.bp.txt")).read_bytes().strip()
    check(layout_hash(encoded) == row["layout_hash"], f"{directory} · {stem} 蓝图与报告哈希不符")
    bp = json.loads(zlib.decompress(base64.b64decode(encoded[1:], validate=True)))["blueprint"]
    check(len(bp["entities"]) == row["clean_entities"], f"{stem} 蓝图实体数不符")
    layout = read(directory / (stem + ".layout.json"))
    x0, y0, x1, y1 = layout["bounding_box"]
    width, height = row["clean_width"], row["clean_height"]
    check((x1-x0+1, y1-y0+1, width*height) == (width, height, row["clean_area"]),
          f"{stem} 布局与报告的包围盒不符")
    plan = read(directory / (stem + ".plan.json"))
    machines, recipes = {}, defaultdict(set)
    towers = {}
    for branch in plan["branches"]:
        tower = branch.get("beacon")
        if tower and (geometry := tower.get("geometry")):
            towers[tower["beacon"], tower.get("quality") or "normal"] = geometry
        name = branch["machine"]
        machines[name] = branch["footprint"], branch["is_direct_drop"]
        recipes[name, branch["machine_quality"] or "normal", branch["recipe"]].add(stage(branch))
    samples = defaultdict(set)
    for d in (row.get("factorio") or {}).get("diagnostics", []):
        if d.get("recipe") and d["recipe"] != d["machine"]:
            name = d.get("blueprint_machine") or d["machine"]
            samples[name, d["blueprint_x"], d["blueprint_y"]].add(d["recipe"])
    areas = [] if row.get("folded") else layout["branch_layouts"]

    # Emit each SVG glyph only once per diagram. Half-tile coordinates keep
    # splitters and even-sized buildings aligned on the same grid as belts.
    sites = defaultdict(list)
    transport = {spec[k]: kind for k, kind in
                 (("belt", "belt"), ("splitter", "split"), ("underground", "tunnel"))
                 if spec and spec.get(k)}
    segments = []
    marks = {}
    counts = Counter()
    occupied = 0
    for entity in bp["entities"]:
        pos = entity["position"]
        quality = entity.get("quality") or "normal"
        tower = towers.get((entity["name"], quality))
        if tower:
            label = f"{entity['name']} · {quality} · 覆盖半径 {tower['radius']} 格"
            glyph = ("tower", label, *tower["beacon_size"], 0, tower["radius"])
        else:
            glyph = (*symbol(entity, machines, transport), 0)
        counts[glyph[0]] += 1
        if glyph[0] in ("belt", "split", "tunnel"):
            segments.append((glyph[0], entity))
        if glyph[0] == "machine":
            w, h = glyph[2:4]
            occupied += w * h
            if glyph[4] in (4, 12):
                w, h = h, w
            recipe = resolve_machine(entity, w, h, recipes, samples, areas)
            if recipe:
                sites[recipe].append([pos["x"]-x0, pos["y"]-y0, w, h])
                glyph = (glyph[0], glyph[1] + " · " + recipe, *glyph[2:])
        marks.setdefault(glyph, []).extend((
            round(2 * (pos["x"] - x0)), round(2 * (pos["y"] - y0))
        ))
    return {
        "w": width, "h": height, "area": row["clean_area"], "occupied": occupied,
        "counts": counts, **process_links(plan["branches"], sites),
        "taps": mixed_taps(segments, x0, y0) if row["static_verify_passed"] else [],
        "runs": belt_runs(segments, x0, y0) if row["static_verify_passed"] else None,
        "marks": [[*glyph[:5], points, glyph[5]] for glyph, points in marks.items()],
        "machines": row["total_machines"], "entities": row["clean_entities"],
        "poles": row["clean_poles"], "hash": row["layout_hash"], "code": encoded.decode("ascii"),
        "ports": [row.get("input_ports", "—"), row.get("output_ports", "—")],
        "belts": [(row.get("port_budget") or {}).get(k, "—")
                  for k in ("actual_belts", "minimum_belts")],
    }, dict(plan["target_outputs"]), plan


def item_key(item):
    return item["name"] + ("@" + item["quality"] if item["quality"] != "normal" else "")


def materials(row, game, plan):
    """Include unscheduled relief drains without inventing planned flows."""
    items = {}
    for budget in (row.get("port_budget") or {}).get("items", []):
        key = ("出" if budget["output"] else "入") + budget["item"]
        items[key] = [budget["rate"], budget["actual_belts"], budget["minimum_belts"]]
    for name, rate in plan.get("external_fluids", []):
        items["入fluid:" + name] = [rate, None, None]
    for field in ("target_outputs", "terrain_demand_fluids", "overflow_fluids"):
        for name, rate in plan.get(field, []):
            if field != "target_outputs":
                name = "fluid:" + name
            if name.startswith("fluid:"):
                items.setdefault("出" + name, [0, None, None])[0] += rate
    for drain in game.get("drains", []):
        item = items.setdefault("出" + item_key(drain), [None, None, None])
        if len(item) == 3:
            item.extend([0, 0, 0, None, None])
        if drain.get("min_temperature") is not None:
            lo, hi = drain["min_temperature"], drain["max_temperature"]
            item[6] = lo if item[6] is None else min(lo, item[6])
            item[7] = hi if item[7] is None else max(hi, item[7])
        for i, metric in enumerate(("w1", "w2", "wrong_items"), start=3):
            item[i] += drain[metric]
    return items


def result(directory, row, live, spec=None):
    game = row.get("factorio") or {}
    reason = []
    if row.get("skipped_cold_start"):
        reason = ["跳过冷启动"]
    elif row.get("build_error"):
        reason = [row["build_error"]]
    elif not row["static_verify_passed"]:
        reason = row["static_verify_errors"] or ["静态校验失败"]
    elif live and (not game.get("passed") or game.get("failure_reasons") or not game.get("targets")):
        reason = game.get("failure_reasons") or ["未通过实机验证或缺少实收结果"]
    if not reason:
        reason = row.get("errors", [])
    drawing, targets, plan = None, {}, {}
    if row.get("layout_hash") and not row.get("skipped_cold_start"):
        drawing, targets, plan = geometry(directory, row, spec)
    if not drawing and not reason:
        raise ValueError(f"{row['slug']} 缺少蓝图")
    measured, requested = {}, {}
    for item in game.get("targets", []):
        key = item_key(item)
        measured[key] = [item["delivered_w1_rate"], item["delivered_w2_rate"], item.get("delivered_sustain_rate")]
        requested[key] = item["expected_rate"]
    declared = (row.get("auto_plan") or {}).get("targets_per_sec", {})
    if requested and declared:
        check(same_rates(requested, declared), f"{row['slug']} 自动规划与测量目标不同")
    return {
        "plot": drawing, "reason": reason, "measured": measured,
        "items": materials(row, game, plan),
        "inputs": {
            entry["resource"]: [entry["expected_rate"], entry["net_use_w1_rate"], entry["net_use_w2_rate"]]
            for entry in game.get("inputs", [])
        },
    }, requested or declared or targets


def same_rates(a, b):
    return a.keys() == b.keys() and all(math.isclose(a[k], b[k], abs_tol=1e-9) for k in a)


def comparison(name, bus, *dense):
    keys = ["bus", "previous", "dense"] if len(dense) == 2 else ["bus", "dense"]
    directory, opts, base = suite(bus, "baseline")
    compact_base = not base["options"].get("bus_only", False)
    runs = [(directory, base)]
    ids = [r["slug"] for r in base["scenarios"]]
    for path in dense:
        directory, other, data = suite(path, "dense")
        mismatches = sorted(k for k in opts.keys() | other.keys() if opts.get(k) != other.get(k))
        check(opts == other, f"{name} · {path} 测量设置不同 · {', '.join(mismatches)}")
        check(base.get("matrix") == data.get("matrix"), f"{name} · {path} 测试矩阵或原型数据不同")
        check(ids == [r["slug"] for r in data["scenarios"]],
              f"{name} · {path} 场景集合或顺序不同，请使用同一 --filter")
        runs.append((directory, data))

    rows = []
    for i, slug in enumerate(ids):
        row = {"slug": slug, "targets": {}}
        for key, (directory, data) in zip(keys, runs):
            case = data["scenarios"][i]
            check(case["planet"] == base["scenarios"][i]["planet"], f"{slug} 生产地点不同")
            spec = (data.get("matrix") or {}).get("spec", {})
            row[key], rates = result(directory, case, not opts["skip_factorio"], spec)
            # A failed build may have no targets. Compare any remaining
            # successful runs with each other, even when the bus failed.
            if rates:
                check(not row["targets"] or same_rates(row["targets"], rates),
                      f"{directory} · {slug} 目标物料或速率不同")
                row["targets"] = rates
        rows.append(row)
    return {"name": name, "options": opts, "keys": keys, "rows": rows, "compactBase": compact_base}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("-o", "--output", type=Path, required=True)
    parser.add_argument("--pair", nargs=3, action="append", dest="groups",
                        metavar=("GROUP", "BASELINE", "DENSE"))
    parser.add_argument("--triple", nargs=4, action="append", dest="groups",
                        metavar=("GROUP", "BASELINE", "OLD_DENSE", "NEW_DENSE"))
    args = parser.parse_args()
    try:
        check(args.groups, "至少提供一组 --pair 或 --triple")
        groups = [comparison(*p) for p in args.groups]
        check(len({g["name"] for g in groups}) == len(groups), "组名重复")
        payload = json.dumps(groups, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
        template = Path(__file__).with_suffix(".html").read_text(encoding="utf-8")
        page = template.replace("__SUITES__", payload.replace("<", "\\u003c"))
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(page, encoding="utf-8")
        print(f"{args.output} · {len(groups)} 组 · {sum(len(g['rows']) for g in groups)} 个工况")
    except (OSError, ValueError, KeyError, TypeError, zlib.error) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
