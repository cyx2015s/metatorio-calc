#!/usr/bin/env python3
"""Reproduce the Factorithm gallery as empty-factory auto-planning requests.

Run from the Metatorio workspace. The reference is a published blueprint,
never a hand-picked CLI run. Only the demand, allowed inputs and technology
settings are copied into Metatorio. A layout failure is a result.
"""

import argparse
import base64
import hashlib
import json
import math
from pathlib import Path
import re
import subprocess
import zlib

PIN = "b1373202bb9f9e6f9f06d5da1db0ab148ffb83ff"
SITE = "https://factorithm.pages.dev/examples"
ROOT = Path(__file__).resolve().parent.parent
TIERS = {"basic": "", "fast": "fast-", "express": "express-", "turbo": "turbo-"}
SCIENCES = ("automation", "chemical", "logistic", "military", "production", "utility")


def read(path):
    return json.loads(path.read_text("utf-8-sig"))


def write(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", "utf8")


def check(condition, message):
    if not condition:
        raise ValueError(message)


def decode(encoded):
    check(encoded.startswith("0"), "not a Factorio blueprint")
    return json.loads(zlib.decompress(base64.b64decode(encoded[1:], validate=True)))["blueprint"]


def layout_hash(encoded):
    """Match factorio_verify's repeatability key for the production string."""
    h = 0xcbf29ce484222325
    for byte in encoded.encode("ascii"):
        h = ((h ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    return f"fnv1a64-{h:016x}"


def physical(encoded, sizes):
    """Measure real footprints including logistics and power, excluding test fixtures."""
    tiles = []
    for entity in decode(encoded)["entities"]:
        name = entity["name"]
        if name.startswith("ee-"):
            continue
        w, h = sizes[name]
        direction = entity.get("direction", 0)
        if direction % 8:
            w, h = h, w
        x = entity["position"]["x"] - w / 2
        y = entity["position"]["y"] - h / 2
        tiles.append((x, y, w, h, name, direction, entity.get("recipe", "")))
    left = min(t[0] for t in tiles)
    top = min(t[1] for t in tiles)
    return [[x - left, y - top, *rest] for x, y, *rest in tiles]


def dimensions(tiles):
    width = max(x + w for x, _, w, *_ in tiles)
    height = max(y + h for _, y, _, h, *_ in tiles)
    check(width.is_integer() and height.is_integer(), "nonintegral bounds")
    return [int(width), int(height)]


def footprints(data):
    sizes = {}
    for group in data.values():
        for key, proto in group.items():
            box = proto.get("collision_box") if isinstance(proto, dict) else None
            if isinstance(box, list) and len(box) == 2 and all(isinstance(p, list) for p in box):
                (x, y), (u, v) = box
                sizes[key] = (proto.get("tile_width") or math.ceil(u - x),
                              proto.get("tile_height") or math.ceil(v - y))
    return sizes


def job(name, source, ref, data):
    """Translate supply + demand. Never read the reference production graph."""
    if "spm" in source:
        targets = {key + "-science-pack": source["spm"] / 60 for key in SCIENCES}
    else:
        targets = {key: v / 60 for key, v in source["per_min"].items()}
    check(targets == ref["outputs_s"], f"{name}: request and published outputs differ")
    raw = source.get("raw", sorted(ref["inputs_s"]))
    fluids = {k: [data["fluid"][k]["default_temperature"]] * 2 for k in raw if k in data["fluid"]}
    quality = ref["quality"]["machines"]
    check(all(ref["quality"][k] == quality for k in ("modules", "beacons")),
          f"{name}: different equipment grades")
    machines = list(dict.fromkeys(source.get("buildings", {}).values()))
    machines += [m for row in source.get("equipment", {}).values() for m in row]
    planner = {
        "free_items": sorted(set(raw) - set(fluids)),
        "free_fluids": fluids,
        "machine_preferences": machines,
        "equipment_quality": quality,
    }

    def module(kind):
        group = ref["modules"][kind]["tier"]
        return ("speed" if kind == "beacon" else kind) + "-module" + (f"-{group}" if group > 1 else "")

    if source.get("machine_modules", True):
        planner["modules"] = [module("productivity"), module("speed")]
    bonuses = {}
    for key, level in ref["levels"].items():
        for effect in data["technology"][key + "-productivity"]["effects"]:
            if effect["type"] == "change-recipe-productivity" and level:
                recipe = effect["recipe"]
                bonuses[recipe] = round(bonuses.get(recipe, 0) + effect["change"] * level, 9)
    planner["recipe_productivity"] = bonuses
    demand = {"id": name, "planet": source.get("surface", "nauvis"), "targets": targets}
    if source.get("beacons", True):
        demand["beacon"] = {"name": "beacon", "module": module("beacon"), "strategy": "single-column-dense"}
    planner["demands"] = [demand]
    incoming, outgoing = (ref["belts"][key] for key in ("input", "output"))
    check(incoming["tier"] == outgoing["tier"], f"{name}: different boundary belt tiers")
    return {
        "belt": TIERS[incoming["tier"]] + "transport-belt",
        "belt_stack_size": 4 if incoming["stacked"] and outgoing["stacked"] else 1,
        "pole": source.get("power", {}).get("pole", "substation"),
        "inserter": "fast-inserter" if "fast-inserter" in source.get("inserters", ["fast-inserter"]) else "inserter",
        "auto_plan": planner,
    }


def match_logistics(spec, ref, source, data):
    """Read equipment only. No positions, ratios or recipe decisions are imported."""
    grades = {}
    for entity in decode(ref["blueprint"])["entities"]:
        name = entity["name"]
        if name == spec["pole"] or (name in data["inserter"]
                                    and data["inserter"][name]["energy_source"]["type"] == "electric"):
            grades.setdefault(name, set()).add(entity.get("quality", "normal"))
    if "bulk-inserter" in grades:
        spec["inserter"] = "bulk-inserter"
    for part, declared in (("inserter", ref["quality"].get("inserters", "normal")),
                           ("pole", source.get("power", {}).get("quality", "normal"))):
        names = [k for k in grades if k in data["inserter"]] if part == "inserter" else [spec["pole"]]
        check(names and all(grades.get(k) == {declared} for k in names),
              f"{part}: missing, mixed or unexpected quality in published equipment")
        if declared != "normal":
            spec[part + "_quality"] = declared


def reference(args, key, checksum):
    path = args.gallery / f"{key}.json"
    if not path.exists() and args.fetch:
        text = subprocess.check_output(["curl", "--fail", "--location", "--silent",
                                        "--show-error", f"{SITE}/{key}.json"])
        result = json.loads(text)
    else:
        result = read(path)
    digest = hashlib.sha256(result["blueprint"].encode()).hexdigest()
    check(digest == checksum["blueprint_sha256"], f"{key}: published blueprint changed")
    check(result["levels"] == checksum["levels"], f"{key}: research changed")
    if not path.exists():
        write(path, result)
    return result


def prepare(args, data, sizes):
    registry = read(args.source / "web" / "measurements.json")
    gallery = read(args.source / "web" / "gallery.json")
    aliases, cases, inputs = {}, {}, {}
    for item in gallery:
        key = item["id"]
        check(re.fullmatch("[a-z0-9-]+", key) and key not in cases, "invalid gallery id")
        ref = reference(args, key, registry[key])
        source = read(args.source / "examples" / f"{key}.json")
        spec = job(key, source, ref, data)
        if args.strict_sink:
            spec["auto_plan"]["strict_sink"] = True
        if args.match_logistics:
            match_logistics(spec, ref, source, data)
        # Width caps, construction and obstacles are reference-side metadata.
        # Do not count duplicate translated requests as independent successes.
        spec["auto_plan"]["demands"][0]["id"] = "_"
        alias = aliases.setdefault(json.dumps(spec, sort_keys=True), key)
        spec["auto_plan"]["demands"][0]["id"] = alias
        inputs[alias] = spec
        tiles = physical(ref["blueprint"], sizes)
        metrics = ref["metrics"]
        check(dimensions(tiles) == [metrics["width"], metrics["height"]], f"{key}: footprint mismatch")
        record = registry[key]
        observed = {p["product"]: p["target"] for p in record["products"]}
        check(record["mode"] == "demand" and record["window_s"] > 0
              and observed == ref["outputs_s"] and len(observed) == len(record["products"]),
              f"{key}: reference delivery targets differ")
        cases[key] = {
            "measurement": {k: record[k] for k in ("game", "mode", "warmup_s", "window_s", "products")},
            "title": item["title"], "request": alias,
            "sha256": registry[key]["blueprint_sha256"],
            "generator": ref["generator_version"], "levels": ref["levels"],
            "dimensions": dimensions(tiles), "machines": metrics["machines"],
            "beacons": metrics["beacons"], "constraints": source.get("constraints", {}),
            "belts": ref["belts"], "quality": ref["quality"], "objective": source.get("objective"),
            "logistics": {p: spec[p] for p in ("inserter", "pole", "pole_quality", "inserter_quality") if p in spec},
        }
    for name, spec in inputs.items():
        write(args.out / "matrices" / f"{name}.json", spec)
    write(args.out / "references.json", cases)
    return cases, inputs


def run(args, key):
    directory = args.out / key
    if (directory / "suite_report.json").exists() and not args.force:
        raise ValueError(f"{directory} already exists, use --force to rerun")
    command = [args.verifier, "--matrix", args.out / "matrices" / f"{key}.json", "--out-dir",
               directory, "--diagnose"]
    if args.factorio_exe:
        command.extend(["--factorio-exe", args.factorio_exe, "--prefill-timeout-ticks", "32400",
                        "--warmup-ticks", str(args.warmup_ticks), "--window-ticks", str(args.window_ticks),
                        "--sustain-ticks", str(args.sustain_ticks)])
    else:
        command.append("--skip-factorio")
    completed = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    (args.out / f"{key}.log").write_bytes(completed.stdout)
    # Exit 1 can be an ordinary generation failure. Require a fresh report.
    if completed.returncode not in (0, 1) or b"Report written:" not in completed.stdout:
        raise RuntimeError(completed.stdout.decode(errors="replace")[-1000:])


def recovery_activity(layout, game):
    """Report work at the physical overflow receivers, never credit it to the LP."""
    loops = layout.get("recovery_loops", [])
    # Two machines can process the same item repeatedly. A craft is not
    # necessarily a destroyed unit, even on a pure self-return recipe.
    by_item = {}
    for branch in loops:
        row = by_item.setdefault(branch["item"], {"units": 0, "active": 0, "crafts": 0})
        row["units"] += len(branch["units"])
    for d in game.get("diagnostics", []):
        i = d.get("recovery_loop_index")
        if i is None:
            continue
        check(0 <= i < len(loops), "unknown recovery receiver")
        row = by_item[loops[i]["item"]]
        row["active"] += int(d["crafted_sustain"] > 0)
        row["crafts"] += d["crafted_sustain"]
    return by_item


def inspect(directory, name, expected, sizes):
    folder = directory / name
    suite = read(folder / "suite_report.json")
    check(len(suite["scenarios"]) == 1, f"{name}: unexpected suite size")
    row = suite["scenarios"][0]
    check(row["slug"] == name, f"{name}: wrong test")
    spec = suite["matrix"]["spec"]
    defaults = {"recipe_prefix": "", "enable_recipes": False, "platform_tile": None,
                "underground": None, "splitter": None}
    check(spec == {**defaults, **expected}, f"{name}: different auto-planning conditions")
    planner = row["auto_plan"]
    check(planner and planner["targets_per_sec"] == expected["auto_plan"]["demands"][0]["targets"],
          f"{name}: missing planner record or different targets")
    strict = expected["auto_plan"].get("strict_sink", False)
    check(planner.get("strict_sink", False) == strict, f"{name}: output balance mode differs")
    info = {"recipes": len(planner["recipes"]), "planner": planner, "strict": strict,
            "error": row["build_error"], "ok": False, "layout_hash": row["layout_hash"]}
    if not row["build_error"]:
        budget = row["port_budget"]
        check(row["static_verify_passed"] and not row["static_verify_errors"]
              and budget["complete"] and not budget["extra_belts"], f"{name}: invalid layout")
        layout = read(folder / f"{name}.layout.json")
        if strict:
            plan = read(folder / f"{name}.plan.json")
            check(not plan.get("overflow_items") and not plan.get("overflow_fluids"),
                  f"{name}: strict plan contains a surplus outlet")
            for family in ("item_ports", "fluid_ports"):
                for port in layout[family]:
                    if port["output"]:
                        check(port["rate"] > 0 and port["resource"] in planner["targets_per_sec"],
                              f"{name}: strict plan contains a non-target or relief outlet")
        encoded = (folder / f"{name}.clean.bp.txt").read_text().strip()
        check(layout_hash(encoded) == row["layout_hash"], f"{name}: report belongs to a different blueprint")
        tiles = physical(encoded, sizes)
        check(len(tiles) == row["clean_entities"], f"{name}: entity count mismatch")
        metrics = dimensions(tiles)
        check(metrics == [row["clean_width"], row["clean_height"]], f"{name}: inconsistent bounds")
        info.update(ok=True, dimensions=metrics, area=math.prod(metrics),
                    machines=row["total_machines"], beacons=layout["total_beacons"],
                    belts=budget["actual_belts"], entities=row["clean_entities"],
                    physical_belts=len(layout["item_ports"]), pipes=len(layout["fluid_ports"]),
                    reliefs=[p["resource"] for p in layout["item_ports"] if p["rate"] == 0])
        opts = suite["options"]
        check(opts["input_scale"] is None and opts["rate_scale"] == 1 and not opts["free_output"],
              f"{name}: demand or supply changed")
        if not opts["skip_factorio"]:
            game = row.get("factorio")
            check(game is not None, f"{name}: missing in-game results")
            targets = {t["name"]: t["expected_rate"] for t in game["targets"]}
            check(len(targets) == len(game["targets"]) and targets == planner["targets_per_sec"],
                  f"{name}: measured targets differ from the requested ones")
            check(all(t["quality"] == "normal" for t in game["targets"]), f"{name}: different output quality")
            if game["passed"]:
                check(game["expected_entities"] == game["revived_entities"],
                      f"{name}: missing entities in game")
            info["game"] = {
                "passed": game["passed"], "entities": game["revived_entities"],
                "expected_entities": game["expected_entities"],
                "warmup": opts["warmup_ticks"] / 60, "window": opts["window_ticks"] / 60,
                "sustain": opts["sustain_ticks"] / 60, "min_ratio": opts["min_ratio"],
                "failures": game["failure_reasons"],
                "inputs": game.get("inputs", []),
                "recovery": recovery_activity(layout, game) if opts["sustain_ticks"] and game.get("diagnostics") else {},
                "targets": [{k: target[k] for k in ("name", "expected_rate", "delivered_w1_rate",
                            "delivered_w2_rate", "delivered_sustain_rate")} | {
                    "worst": (target.get("sustained_windows") or {}).get("worst_ratio")
                } for target in game["targets"]],
            }
    return info, suite["matrix"]["dump_hash"], suite["options"]["search"]


def write_viewer(args, rows, sizes):
    """Keep the local comparison offline, including the full placement geometry."""
    layouts = {}
    table = []
    for key, ref in rows.items():
        name = ref["request"]
        current = ref["metatorio"]
        path = args.out / name / f"{name}.clean.bp.txt"
        if current["ok"] and name not in layouts:
            encoded = path.read_text().strip()
            layouts[name] = {"tiles": physical(encoded, sizes), "blueprint": encoded}
        published = read(args.gallery / f"{key}.json")["blueprint"]
        old = ref.get("baseline", {})
        table.append({
            "id": key, "name": name, "title": ref["title"] + (" · 严格输出" if args.strict_sink else ""),
            "targets": current["planner"]["targets_per_sec"],
            "logistics": ref["logistics"],
            "our": {k: v for k, v in current.items() if k != "planner"},
            "before": old.get("area", 0) if args.baseline else None,
            "reference": {k: ref[k] for k in ("machines", "beacons", "dimensions", "quality", "measurement")},
            "tiles": physical(published, sizes),
        })
    data = json.dumps({"cases": table, "layouts": layouts}, ensure_ascii=False,
                      separators=(",", ":")).encode()
    data = base64.b64encode(zlib.compress(data, 7)).decode()
    template = Path(__file__).with_suffix(".html").read_text(encoding="utf-8")
    (args.out / "gallery.html").write_text(template.replace("__ENCODED__", data), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True, help=f"Factorithm checkout at {PIN}")
    parser.add_argument("--gallery", type=Path, help="published example JSON cache")
    parser.add_argument("--fetch", action="store_true", help="download missing gallery JSON with curl")
    parser.add_argument("--out", type=Path, required=True, help="output and individual suite directories")
    parser.add_argument("--verifier", type=Path, help="path to factorio_verify (unless --report-only)")
    parser.add_argument("--baseline", type=Path, help="previous --out directory, same planning conditions")
    parser.add_argument("--force", action="store_true", help="replace reports in this directory")
    parser.add_argument("--report-only", action="store_true")
    parser.add_argument("--strict-sink", action="store_true",
                        help="plan all surplus consumption internally using strict output balance")
    parser.add_argument("--match-logistics", action="store_true",
                        help="use the reference electric inserter and pole grades, prefer bulk arms where present")
    parser.add_argument("--factorio-exe", type=Path, help="also measure in the isolated game verifier")
    parser.add_argument("--warmup-ticks", type=int, default=115200)
    parser.add_argument("--window-ticks", type=int, default=7200)
    parser.add_argument("--sustain-ticks", type=int, default=36000)
    parser.add_argument("--html", action="store_true", help="write an offline gallery.html")
    parser.add_argument("--case", action="append", help="gallery ID; repeat to run a subset")
    args = parser.parse_args()
    args.out = args.out.resolve()
    args.gallery = args.gallery or args.out / "gallery"
    if args.factorio_exe:
        if args.report_only or not args.factorio_exe.is_file():
            parser.error("use an existing --factorio-exe when generating, not with --report-only")
        args.factorio_exe = args.factorio_exe.resolve()
    if not args.report_only:
        if not args.verifier or not args.verifier.is_file():
            parser.error("supply the built --verifier or use --report-only")
        args.verifier = args.verifier.resolve()
    head = subprocess.check_output(["git", "-C", args.source, "rev-parse", "HEAD"], text=True).strip()
    check(head == PIN, f"use the pinned Factorithm commit {PIN}")
    data = read(ROOT / "assets" / "data-raw-dump.json")
    sizes = footprints(data)
    cases, inputs = prepare(args, data, sizes)
    selected = args.case or list(cases)
    unknown = set(selected) - cases.keys()
    if unknown:
        parser.error(f"unknown examples {sorted(unknown)}")
    keys = list(dict.fromkeys(cases[k]["request"] for k in selected))
    if not args.report_only:
        for name in keys:
            print(f"Generating {name}", flush=True)
            run(args, name)

    results, baseline = {}, {}
    for name in keys:
        current, digest, search = inspect(args.out, name, inputs[name], sizes)
        results[name] = current
        if args.baseline:
            old, old_digest, old_search = inspect(args.baseline, name, inputs[name], sizes)
            check(old_digest == digest and old_search == search, f"{name}: configuration mismatch")
            check(old["planner"] == current["planner"], f"{name}: different auto-plans")
            baseline[name] = old
    print("Example | AP group | Factorithm | Metatorio | area (% of Factorithm)")
    rows = {}
    for key in selected:
        ref = cases[key]
        name = ref["request"]
        current = results[name]
        w, h = ref["dimensions"]
        vs = current.get("area", 0) / (w * h)
        summary = {**ref, "metatorio": current, "area_ratio": vs or None}
        if args.baseline:
            summary["baseline"] = baseline[name]
        rows[key] = summary
        result = "{}x{} | {:.2%}".format(*current["dimensions"], vs) if vs else current["error"]
        print(f"{key} | {name} | {w}x{h} | {result}")
    print(f"{sum(row['ok'] for row in results.values())}/{len(results)} distinct requests passed static verification")
    games = [row["game"] for row in results.values() if "game" in row]
    if games:
        print(f"{sum(game['passed'] for game in games)}/{len(games)} measured requests passed in game")
    write(args.out / "comparison.json", rows)
    if args.html:
        write_viewer(args, rows, sizes)


if __name__ == "__main__":
    main()
