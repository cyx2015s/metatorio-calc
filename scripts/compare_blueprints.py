#!/usr/bin/env python3
"""Build a portable, offline comparison of matched factorio_verify suites.

python scripts/compare_blueprints.py -o target/comparison.html \
    --pair "废料回收" target/scrap-bus target/scrap-dense \
    --triple "SE" target/se-bus target/se-dense-before target/se-dense-after

Use --diagnose on all runs. Apart from --bus-only vs --dense-only, keep
the CLI options, prototype dump, matrix and selection identical within a group.
"""

import argparse
import base64
from collections import Counter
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
    check(flags == (mode == "bus", mode == "dense"), f"{path} 必须使用 --{mode}-only")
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
            check(row["dense"] == (mode == "dense"), f"{path} 内核与报告选项不一致 · {name}")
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


def symbol(entity, machines):
    """Glyph dimensions refer to the local north-facing coordinate system."""
    name = entity["name"]
    label = name
    kind, w, h = "other", 1, 1
    if name in machines:
        kind = "machine"
        (w, h), direct, recipes = machines[name]
        # Branch footprints for chutes already include the eastward turn.
        if direct:
            w, h = h, w
        recipe = entity.get("recipe") or (next(iter(recipes)) if len(recipes) == 1 else "")
        if recipe:
            label += " · " + recipe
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


def geometry(directory, row):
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
    machines = {}
    for branch in plan["branches"]:
        machines.setdefault(branch["machine"], (
            branch["footprint"], branch["is_direct_drop"], set()
        ))[2].add(branch["recipe"])

    # Emit each SVG glyph only once per diagram. Half-tile coordinates keep
    # splitters and even-sized buildings aligned on the same grid as belts.
    # Furnaces infer a recipe from the input. Resolve it only where a
    # unique planned branch actually contains the physical machine.
    produced = {key for b in plan["branches"] for key, _ in b["item_outputs"]}
    secondary = {(b["machine"], b["recipe"]) for b in plan["branches"]
                 if b["is_direct_drop"] and any(k in produced for k, _ in b["item_inputs"])}
    focus = []
    marks = {}
    counts = Counter()
    occupied = 0
    for entity in bp["entities"]:
        pos = entity["position"]
        name = entity["name"]
        if name in machines and machines[name][1] and not entity.get("recipe"):
            recipes = {b["recipe"] for b in layout["branch_layouts"]
                       if b["machine"] == name and b.get("machine_rows")
                       and b["x_start"] <= pos["x"] < b["x_end"] + 1
                       and b["machine_rows"][0] <= pos["y"] < b["machine_rows"][1] + 1}
            if len(recipes) == 1:
                entity = {**entity, "recipe": recipes.pop()}
        glyph = symbol(entity, machines)
        if (name, entity.get("recipe")) in secondary:
            w, h = glyph[2:4]
            if glyph[4] in (4, 12):
                w, h = h, w
            focus.append([pos["x"]-x0, pos["y"]-y0, w, h, entity["recipe"]])
        counts[glyph[0]] += 1
        if glyph[0] == "machine":
            occupied += glyph[2] * glyph[3]
        marks.setdefault(glyph, []).extend((
            round(2 * (pos["x"] - x0)), round(2 * (pos["y"] - y0))
        ))
    return {
        "w": width, "h": height, "area": row["clean_area"], "occupied": occupied,
        "counts": counts, "secondary": focus,
        "marks": [[*glyph, points] for glyph, points in marks.items()],
        "machines": row["total_machines"], "entities": row["clean_entities"],
        "poles": row["clean_poles"], "hash": row["layout_hash"], "code": encoded.decode("ascii"),
        "ports": [row.get("input_ports", "—"), row.get("output_ports", "—")],
        "belts": [(row.get("port_budget") or {}).get(k, "—")
                  for k in ("actual_belts", "minimum_belts")],
    }, dict(plan["target_outputs"])


def item_key(item):
    return item["name"] + ("@" + item["quality"] if item["quality"] != "normal" else "")


def materials(row, game):
    """Include unscheduled relief drains without inventing planned flows."""
    items = {}
    for budget in (row.get("port_budget") or {}).get("items", []):
        key = ("出" if budget["output"] else "入") + budget["item"]
        items[key] = [budget["rate"], budget["actual_belts"], budget["minimum_belts"]]
    for drain in game.get("drains", []):
        item = items.setdefault("出" + item_key(drain), [None, None, None])
        if len(item) == 3:
            item.extend([0, 0, 0])
        for i, metric in enumerate(("w1", "w2", "wrong_items"), start=3):
            item[i] += drain[metric]
    return items


def result(directory, row, live):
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
    drawing, targets = None, {}
    if row.get("layout_hash") and not row.get("skipped_cold_start"):
        drawing, targets = geometry(directory, row)
    if not drawing and not reason:
        raise ValueError(f"{row['slug']} 缺少蓝图")
    measured, requested = {}, {}
    for item in game.get("targets", []):
        key = item_key(item)
        measured[key] = [item["delivered_w1_rate"], item["delivered_w2_rate"]]
        requested[key] = item["expected_rate"]
    declared = (row.get("auto_plan") or {}).get("targets_per_sec", {})
    if requested and declared:
        check(same_rates(requested, declared), f"{row['slug']} 自动规划与测量目标不同")
    return {
        "plot": drawing, "reason": reason, "measured": measured,
        "items": materials(row, game),
        "inputs": {
            entry["resource"]: [entry["expected_rate"], entry["net_use_w1_rate"], entry["net_use_w2_rate"]]
            for entry in game.get("inputs", [])
        },
    }, requested or declared or targets


def same_rates(a, b):
    return a.keys() == b.keys() and all(math.isclose(a[k], b[k], abs_tol=1e-9) for k in a)


def comparison(name, bus, *dense):
    keys = ["bus", "previous", "dense"] if len(dense) == 2 else ["bus", "dense"]
    directory, opts, base = suite(bus, "bus")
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
            row[key], rates = result(directory, case, not opts["skip_factorio"])
            # A failed build may have no targets. Compare any remaining
            # successful runs with each other, even when the bus failed.
            if rates:
                check(not row["targets"] or same_rates(row["targets"], rates),
                      f"{directory} · {slug} 目标物料或速率不同")
                row["targets"] = rates
        rows.append(row)
    return {"name": name, "options": opts, "keys": keys, "rows": rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("-o", "--output", type=Path, required=True)
    parser.add_argument("--pair", nargs=3, action="append", dest="groups",
                        metavar=("GROUP", "BUS", "DENSE"))
    parser.add_argument("--triple", nargs=4, action="append", dest="groups",
                        metavar=("GROUP", "BUS", "OLD_DENSE", "NEW_DENSE"))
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
