"""Build a local, offline comparison from the Space Exploration Rust example.

Usage: python scripts/space_exploration_report.py CONTEXT RESULTS OUTPUT
No dependencies. Does not modify the game context or require a running app.
"""
import argparse
import csv
import json
import shutil
from pathlib import Path
from statistics import median

SCENARIOS = [
    (1, "全科研", "28 种科研包，各净交付 60 个/分钟"),
    (0, "六色科研", "红、绿、军、蓝、紫、黄各净交付 120 个/分钟"),
    (2, "深空四级", "仅深空四级包净交付 60 个/分钟"),
    (5, "深空四种", "深空一级至四级各净交付 60 个/分钟"),
    (3, "脚本产物加价", "同全科研，5 项脚本输入的单位成本从 0 提高到 100"),
    (4, "本地四色 · 放宽", "红、绿、军、蓝各 60 个/分钟，仅限本地供给，忽略表面条件"),
    ("ground", "本地四色 · 常规", "同本地四色，同时执行表面属性与地砖判定"),
    ("default", "默认项目", "新建项目的科技可达性和表面条件，本地四色各 60 个/分钟"),
    ("default-relaxed", "默认科技 · 放宽", "保留默认科技推算，仅忽略表面与地砖条件，本地四色各 60 个/分钟"),
]
STATES = {"used": "已采用", "marginal": "临界", "loss": "亏模",
          "unpriced": "无可比价", "numerical": "数值异常"}


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def best_score(row):
    if row["status"] == "used":
        return (False, -row["amount"], row["id"])
    return (True, row["loss"] if row["loss"] is not None else float("inf"),
            -row["amount"], row["reduced_cost"], row["id"])


def csv_file(path, columns, rows):
    with path.open("w", encoding="utf-8-sig", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(columns)
        for row in rows:
            # Preserve negative numbers, but never execute a mod-supplied label.
            writer.writerow("'" + x if isinstance(x, str) and x.lstrip().startswith(("=", "+", "-", "@"))
                            else x for x in row)


def surface_changes(tables, label, machine):
    """Compare identical local targets. The full-science run is a separate valuation."""
    for scope, normal, relaxed in [("默认科技", "default", "default-relaxed"), ("全部可达", "ground", 4)]:
        before, after = tables[normal], tables[relaxed]
        # A machine cap can displace an existing alternative. Report both directions.
        for change, source, other in [("新增", after, before), ("移出", before, after)]:
            devices = {m for _, m in other}
            recipes = {k for k, _ in other}
            for key, device in sorted(source.keys() - other.keys(), key=lambda pair: pair[::-1]):
                local = source[key, device]
                full = tables[1].get((key, device))
                yield [
                    scope, change, machine(local), device, device not in devices,
                    label(key), key, key not in recipes, STATES[local["status"]],
                    STATES[full["status"]] if full else "未枚举",
                    full["amount"] if full else None, full["reduced_cost"] if full else None,
                    full["loss"] * 100 if full and full["loss"] is not None else None,
                ]


def build(context, results, output):
    meta = read(context / "context.json")
    recipe = read(context / "data-raw-dump.json")["recipe"]
    names = read(context / "locale.json")
    mods = {m["name"]: m["version"] for m in meta["mods"]}
    output.mkdir(parents=True, exist_ok=True)

    def label(key):
        return names.get("recipe/" + key) or names.get("item/" + key) or key

    def machine(row):
        key = row["machine"]["id"]
        return names.get("entity/" + key) or key

    def fields(row):
        return [STATES[row["status"]], row["loss"] * 100 if row["loss"] is not None else None,
                row["reduced_cost"], row["amount"], machine(row), row["machine"]["id"],
                row["cost"], row["inputs"], row["outputs"], row["budget_cost"], row["burden"]]

    def flow_key(flow):
        return json.dumps(flow, ensure_ascii=False, separators=(",", ":"))

    def flow_unit(flow):
        kind = flow if isinstance(flow, str) else next(iter(flow))
        return "W" if kind in {"Electricity", "Heat", "HeatAt", "HeatSupply", "FluidHeat", "FluidFuel", "ItemFuel",
                               "ItemFuelSupply"} else "/s"

    controls = read(results / "controls.json")
    for control in controls:
        if control.get("error"):
            raise ValueError(f"默认科技对照无有效解 {control['tag']} {control['error']}")
    scenarios, best, complete, prices = [], [], [], []
    by_machine = {}
    for code, title, description in SCENARIOS:
        report = read(results / f"prices-{code}.json")
        p = report["result"]["recipe-loss"]
        prices.append(p["prices"])
        rows = {}
        devices = by_machine[code] = {}
        for row in p["recipes"]:
            key = row["recipe"]["id"]
            if row["recipe"]["quality"] != "normal" or row["location"] is not None:
                raise ValueError("此报告仅适用于普通品质、单工厂的太空探索示例")
            if key not in rows or best_score(row) < best_score(rows[key]):
                rows[key] = row
            pair = (key, row["machine"]["id"])
            if pair not in devices or best_score(row) < best_score(devices[pair]):
                devices[pair] = row
        for row in p["recipes"]:
            key = row["recipe"]["id"]
            complete.append([title, key, label(key), row["id"], rows[key] is row, len(row["terms"]), *fields(row)])
        best.append(rows)
        counts = [sum(x["status"] == state for x in rows.values()) for state in STATES]
        if isinstance(code, int) or code == "ground":
            description += "，全部可达"
        if code not in ("ground", "default", "default-relaxed", 4):
            description += "，忽略表面条件"
        scenarios.append(dict(name=title, info=description, counts=counts, cost=p["cost"],
                              gap=abs(p["cost"] - p["dual_cost"]), configs=len(p["recipes"])))
        print(f"{title}  {len(rows)}  " + "  ".join(f"{s} {n}" for s, n in zip(STATES.values(), counts)))

    columns = ["判定", "亏模度 (%)", "检验数", "活动量", "设备", "设备 ID", "直接成本",
               "投入价值", "产出价值", "预算影响", "计价负担"]
    csv_file(output / "configurations.csv",
             ["场景", "配方 ID", "配方名称", "候选 ID", "代表配置", "净流项数", *columns], complete)
    csv_file(output / "surface-changes.csv",
             ["可达性", "放宽表面后", "设备", "设备 ID", "设备也随之新增或移出",
              "配方名称", "配方 ID", "配方也随之新增或移出", "本地四色判定", "全科研判定",
              "全科研活动量", "全科研检验数", "全科研亏模度 (%)"],
             surface_changes(by_machine, label, machine))
    keys = sorted(recipe, key=lambda key: (-(best[0].get(key, {}).get("loss") or 0), key))
    csv_file(output / "recipes.csv",
             ["配方 ID", "配方名称", "隐藏", *columns, *[s["name"] + " · " + c for s in scenarios[1:] for c in columns[:3]]],
             ([key, label(key), bool(recipe[key].get("hidden"))]
              + (fields(best[0][key]) if key in best[0] else ["未枚举"] + [None] * (len(columns)-1))
              + [v for table in best[1:] for v in (fields(table[key])[:3] if key in table else ["未枚举", None, None])]
              for key in keys))
    # Hold technology, available resources and surface policy fixed. Require a
    # comparable, priced configuration in every pooled-resource scenario.
    pooled = [i for i, (code, _, _) in enumerate(SCENARIOS) if code in (0, 1, 2, 3, 5)]
    stability = []
    for key in keys:
        rows = [best[i].get(key) for i in pooled]
        if any(row is None or row["loss"] is None for row in rows):
            continue
        values = [100 * row["loss"] for row in rows]
        losses = sum(row["status"] == "loss" for row in rows)
        stability.append([key, label(key), losses, min(values), median(values), max(values),
                          *[v for row, value in zip(rows, values) for v in (STATES[row["status"]], value)]])
    stability.sort(key=lambda r: (-r[2], -r[3], r[0]))
    csv_file(output / "stability.csv", ["配方 ID", "配方名称", "亏模场景数", "最低 (%)", "中位数 (%)", "最高 (%)",
             *[scenarios[i]["name"] + " · " + c for i in pooled for c in columns[:2]]], stability)
    csv_file(output / "flows.csv", ["场景", "流", "计价单位", "影子价格"],
             ([scenario["name"], flow_key(p["resource"]["flow"]), flow_unit(p["resource"]["flow"]), p["price"]]
              for scenario, table in zip(scenarios, prices) for p in table))
    csv_file(output / "terms.csv",
             ["场景", "配方 ID", "配方名称", "最佳配置 ID", "设备 ID", "流", "计价单位", "净流量", "影子价格", "流量 × 价格"],
             ([scenario["name"], key, label(key), row["id"], row["machine"]["id"], flow_key(term["resource"]["flow"]),
               flow_unit(term["resource"]["flow"]), term["amount"], term["price"],
               term["amount"] * term["price"] if term["price"] is not None else None]
              for scenario, table in zip(scenarios, best) for key, row in table.items() for term in row["terms"]))
    quotes = read(results / "quotes-0.json")["result"]["recipe-loss"]
    if not quotes["quotes"]:
        raise ValueError("折点试算必须沿用当前工厂影子价格")
    quote_states = {**STATES, "opportunity": "可能改善", "missing-price": "缺少影子价"}
    csv_file(output / "point-0-quotes.csv",
             ["配方 ID", "配方名称", "设备", "设备 ID", "判定", "检验数", "亏模度 (%)", "缺少影子价格的流"],
             ([r["recipe"]["id"], label(r["recipe"]["id"]), machine(r), r["machine"]["id"],
               quote_states[r["status"]], r["reduced_cost"], r["loss"] * 100 if r["loss"] is not None else None,
               " | ".join(flow_key(t["resource"]["flow"]) for t in r["terms"] if t["missing"])]
              for r in quotes["recipes"]))

    def compact(row):
        if not row:
            return None
        return [row["status"], round(row["loss"]*100, 6) if row["loss"] is not None else None,
                float(f'{row["reduced_cost"]:.8g}'), float(f'{row["amount"]:.7g}'),
                machine(row), float(f'{row["burden"]:.8g}')]

    frontier = read(results / "frontier.json")["result"]["frontier"]
    points = []
    for i, point in enumerate(frontier["points"]):
        applied = read(results / f"applied-prices-{i}.json")
        if abs(applied["cost"] - point["cost"]) > 1e-4:
            raise ValueError(f"折点 {i+1} 复算成本不符")
        supplies = {x["resource"]["flow"]["Entity"]["id"]: x["amount"] for x in point["supplies"]
                    if isinstance(x["resource"]["flow"], dict) and "Entity" in x["resource"]["flow"]}
        points.append([point["x"] or 0.0, point["y"] or 0.0, point["exchange"], point["cost"],
                       supplies.get("se-core-fragment-iron-ore", 0)])
    csv_file(output / "frontier.csv", ["普通铁矿外供 /s", "用电 MW", "边际交换量", "总成本", "铁矿核心碎片外供 /s"], points)
    data = {
        "versions": [meta["game_version"], mods["space-exploration"], mods["space-exploration-official-modpack"]],
        "scenarios": scenarios, "states": STATES, "points": points,
        "rows": [[k, label(k), bool(recipe[k].get("hidden")), [compact(t.get(k)) for t in best]] for k in keys],
    }
    template = Path(__file__).with_suffix(".html").read_text(encoding="utf-8")
    payload = json.dumps(data, ensure_ascii=False, separators=(",", ":"), allow_nan=False).replace("<", r"\u003c")
    (output / "report.html").write_text(template.replace("__PAYLOAD__", payload), encoding="utf-8")
    for filename in ["current-factory.metatorio", "space-exploration.metatorio", "universe.metatorio",
                     "ground.metatorio", "default.metatorio", "default-relaxed.metatorio", *[f"point-{i}.metatorio" for i in range(len(points))]]:
        if (results / filename).resolve() != (output / filename).resolve():
            shutil.copyfile(results / filename, output / filename)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ["context", "results", "output"]:
        parser.add_argument(arg, type=Path)
    opts = parser.parse_args()
    build(opts.context, opts.results, opts.output)
