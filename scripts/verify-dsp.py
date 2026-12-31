"""Exercise a vanilla DSP installation without shipping or changing its data.

Use a headless build with dsp-logistics,dsp-tools,highs,stdio. Supply --root and
--headless, or METATORIO_DSP_ROOT and METATORIO_HEADLESS. The reference
calculations use exact rational arithmetic over the frozen local tables.
"""

import argparse
from collections import Counter, defaultdict
from fractions import Fraction
import json
import math
import os
from pathlib import Path
import queue
import struct
import subprocess
import tempfile
import threading


ROOT = Path(__file__).resolve().parents[1]


def text(value):
    if isinstance(value, str):
        return value
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), allow_nan=False)


def close(got, expected):
    if not math.isclose(got, expected, rel_tol=1e-8, abs_tol=1e-10):
        raise AssertionError((got, expected))


def goals(d):
    return [{"item": item, "per_second": amount} for item, amount in d.items()]


def supply(*ids):
    return [{"item": item, "cost": 0} for item in ids]


def make(recipe, machine, **caps):
    return {"kind": "make", "choice": {"recipe": recipe, "machine": machine}, **caps}


def balance(report, item, points=0):
    return next(b for b in report["balances"] if b["item"] == item and b["points"] == points)


class Client:
    def __init__(self, exe, root, directory):
        self.exe = str(exe)
        self.root = str(root)
        self.env = os.environ.copy()
        self.env.pop("METATORIO_PROVIDERS", None)
        self.env["RAYON_NUM_THREADS"] = "2"
        self.data = directory / "catalog.json"
        self.data.write_bytes(self.call("game-data", "dsp", self.root, raw=True))
        self.catalog = json.loads(self.data.read_bytes())

    def call(self, *args, document="", ok=True, raw=False, preference=None):
        env = self.env.copy()
        if preference:
            env["METATORIO_PROVIDERS"] = preference
        result = subprocess.run([self.exe, *map(str, args)], input=text(document).encode(),
                                capture_output=True, timeout=45, env=env)
        if (result.returncode == 0) != ok:
            raise AssertionError((args, result.returncode, result.stderr.decode(errors="replace")[:500]))
        if not ok:
            error = json.loads(result.stderr)
            assert error["code"] == "game-error", error
            return error["message"]
        return result.stdout if raw else json.loads(result.stdout)

    def preview(self, document, options, preference=None, cap=None, provider=None):
        args = []
        if cap:
            args.extend(["--capability", cap])
        if provider:
            args.extend(["--provider", provider])
        return self.call("game", "dsp", "-", "--data", self.data, "--input", text(options), "--view", *args,
                         document=document, preference=preference)

    def apply(self, document, preview, preference=None):
        [e] = [offer for offer in preview["view"]["edits"]
               if (offer["game"], offer["capability"], offer["provider"]) == ("dsp", "adopt", "append")]
        return self.call("game-edit", "dsp", "-", "--data", self.data, "--capability", e["capability"],
                         "--provider", e["provider"], "--input", e["input"], document=document, preference=preference)

    def run(self, document, options=None, cap=None, *, data=None, edit=False, ok=True, preference=None):
        extra = ["--capability", cap] if cap else []
        result = self.call("game-edit" if edit else "game", "dsp", "-", "--data", data or self.data,
                           "--input", text(options or {}), *extra, document=document, ok=ok, preference=preference)
        return result if edit or not ok else result["result"]


def check_tables(client):
    catalog = client.catalog
    devices = defaultdict(list)
    for machine in catalog["equipment"]:
        if "assembler" in machine:
            devices[machine["assembler"]["department"]].append(machine)
    assert {"smelt", "assemble", "chemical", "refine", "particle", "matrix"} <= set(devices)
    assert len(catalog["veins"]) >= 14 and len(catalog["recipes"]) >= 161
    tested = 0
    for recipe in catalog["recipes"]:
        # One complete craft/s. This is independent of the plugin's choice
        # of machine activity units or treatment of repeated material keys.
        inputs, outputs = Counter(), Counter()
        for side, totals in (("inputs", inputs), ("outputs", outputs)):
            for port in recipe[side]:
                totals[port["item"]] += port["units"]
        target, bought = outputs - inputs, inputs - outputs
        assert target, recipe["id"]
        for equipment in devices[recipe["department"]]:
            line = make(recipe["id"], equipment["item"])
            order = {"targets": goals(target), "supplies": supply(*bought), "lines": [line]}
            report = client.run(order, {"solver": "highs", "method": "full"})
            expected = Fraction(recipe["ticks"], 60) / Fraction(str(equipment["assembler"]["speed"]))
            close(report["objective"], expected)
            close(report["rated_kw"], expected * equipment["power"]["work_j_per_tick"] * Fraction(60, 1000))
            assert len(report["lines"]) == 1
            # A single process can obtain its first batch only from the
            # external feed. Net producers may still require that batch.
            stalled = report["startup_blocked"]
            assert len(stalled) == int(not inputs.keys() <= bought.keys())
            if stalled:
                [waiting] = stalled
                assert waiting["line"] == 0
                assert {(k["item"], k["points"]) for k in waiting["missing"]} == {
                    (i, 0) for i in inputs.keys() - bought.keys()
                }
            for item in inputs.keys() | outputs.keys():
                row = balance(report, item)
                close(row["feed"], inputs[item])
                close(row["product"], outputs[item])
                close(row["purchase"], bought[item])
                close(row["target"], target[item])
            tested += 1
    print(f"Native tables: {len(catalog['items'])} items, {len(catalog['recipes'])} timed processes, "
          f"{tested} machine/process pairs, {len(catalog['veins'])} vein types")


def check_starter(client, sweep):
    # Start with the actual desktop entry. No injected supply of items that
    # happen to lack a timed recipe (including critical photons).
    starter = client.call("game-example", "dsp")
    sheet = client.run(starter, cap="worksheet")
    options = json.loads(sheet["presets"][0]["input"])
    assert options["automatic"] and not starter.get("supplies") and not starter.get("lines")
    assert client.run(starter, options, data=client.root) == client.run(starter, options)
    [target] = [g for g in sheet["groups"] if g["id"] == "targets"]
    [record] = target["rows"]
    choices = {int(it["value"]) for it in sheet["lists"]["items"]}
    assert choices == {it["id"] for it in client.catalog["items"]}

    # Independent topological reachability for this particular unrestricted
    # vanilla start. It deliberately does not model capacity or disposal.
    # If the solver disagrees, investigate the material, not just the count.
    veins = {v["id"]: v["product"] for v in client.catalog["veins"]}
    reachable = set()
    for site in starter["sites"]:
        assert site["positions"] is None
        deposit = site["deposit"]
        if deposit["kind"] == "ore":
            reachable.add(veins[deposit["vein"]])
        elif deposit["kind"] == "ocean":
            reachable.add(deposit["item"])
        else:
            assert deposit["kind"] == "oil"
            reachable.add(1007)
    assert reachable == {1000, 1001, 1002, 1003, 1004, 1005, 1006, 1007}
    while True:
        before = len(reachable)
        for r in client.catalog["recipes"]:
            if all(s["item"] in reachable for s in r["inputs"]):
                reachable.update(out["item"] for out in r["outputs"])
        if before == len(reachable):
            break
    sample = {1101, 1104, 1102, 1201, 1202, 1301, 1801, 1203, 1107, 1120, *range(6001, 6006)}
    assert sample <= reachable and 6006 not in reachable and 2105 not in reachable
    for item in sorted(choices if sweep else sample | {6006, 2105}):
        edit = {"kind": "set", "group": target["id"], "row": record["id"],
                "values": {"item": str(item), "rate": "3"}}
        saved = json.loads(client.run(starter, [edit], "worksheet", edit=True)["saved"]["document"])
        assert saved["targets"] == goals({item: 3})
        if item not in reachable:
            assert "infeasible" in client.run(saved, options, ok=False), item
            continue
        result = client.run(saved, options)
        close(balance(result, item)["target"], 3)
        assert result["column_generation"] and not any(b["purchase"] for b in result["balances"])
        if item in sample:
            close(result["objective"], client.run(saved, {**options, "method": "full"})["objective"])
    print("Starter:", len(reachable), "reachable of", len(choices), "checked",
          len(choices) if sweep else len(sample) + 2, "orders and", len(sample), "full/column comparisons")
    return starter


def check_plans(client):
    # The bounded calibration order still owns its original configured lines.
    iron = json.loads((ROOT / "crates/metatorio-dsp/examples/iron.json").read_text("utf8"))
    reference = client.run(iron, data=client.root)
    assert reference == client.run(iron)
    close(reference["active_machines"], 4)
    close(reference["rated_kw"], 1500)
    automatic = {"automatic": True, "solver": "highs"}
    plan = client.run(iron, automatic)
    close(plan["objective"], 1.5)
    assert plan["column_generation"] and plan["submitted"] <= plan["retained_activities"] < plan["candidates"]
    report = client.run(iron, {"solver": "highs", "method": "columns"})
    close(report["objective"], 4)
    reduced = client.run(iron, automatic, preference="dsp/mechanisms=extract+make")
    close(reduced["objective"], plan["objective"])
    assert "extract" in client.run(iron, preference="dsp/mechanisms=make", ok=False)
    # The manual zero bound must survive both adoption and a second planning pass.
    frozen = {"targets": goals({1101: 3}), "supplies": supply(1001), "lines": [make(1, 2319, max_machines=0)]}
    offer = client.preview(frozen, automatic)
    update = client.apply(frozen, offer)
    assert update["changed"]
    saved = json.loads(update["saved"]["document"])
    assert saved["schema_version"] == {"game": "dsp", "requires": ["line-replay"]}
    assert {k: v for k, v in saved["lines"][0].items() if k != "replay"} == frozen["lines"][0]
    assert len(saved["lines"]) == 2
    recipe = next(r for r in client.catalog["recipes"] if r["id"] == 1)
    for line in saved["lines"]:
        equipment = next(e for e in client.catalog["equipment"] if e["item"] == line["choice"]["machine"])
        proof = line["replay"]
        assert proof["machine"] == equipment["item"] and proof["method"] == 1
        assert proof["ports"] == [["feed", 1001, 0, 1], ["product", 1101, 0, 1]]
        close(proof["machine_seconds"], recipe["ticks"] / 60 / equipment["assembler"]["speed"])

    # Keep all ids and candidate choices. Change only the duration in a
    # disposable catalog beside the export. No game file is edited.
    altered = client.data.with_name("altered-duration.json")
    changed = json.loads(client.data.read_bytes())
    next(r for r in changed["recipes"] if r["id"] == 1)["ticks"] *= 2
    altered.write_text(text(changed), "utf8")
    assert "设备秒" in client.run(saved, data=altered, ok=False)
    edit, = [e for e in offer["view"]["edits"] if e["capability"] == "adopt"]
    for original in [frozen, {**frozen, "lines": []}]:
        error = client.call("game-edit", "dsp", "-", "--data", altered, "--capability", "adopt",
                            "--provider", edit["provider"], "--input", edit["input"], document=original, ok=False)
        assert "不兼容" in error or "缺少原方案" in error, error
    assert "缺少物理回放" in client.run({**frozen, "schema_version": saved["schema_version"]}, ok=False)
    close(client.run(saved)["objective"], 1.5)
    close(client.run(saved, automatic)["objective"], 1.5)
    assert not client.preview(saved, automatic)["view"].get("edits")
    no_pricer = "dsp/pricing=-"
    preview = client.preview(frozen, automatic, no_pricer)
    assert not json.loads(preview["raw"])["result"]["column_generation"]
    other = client.apply(frozen, preview, no_pricer)
    assert other["saved"]["document"] == update["saved"]["document"]
    assert client.run(frozen, {**automatic, "method": "columns"}, preference=no_pricer, ok=False)
    assert client.run(frozen, {**automatic, "pricing": "throughput"}, preference=no_pricer, ok=False)
    assert not client.preview(frozen, automatic, "dsp/adopt=-")["view"].get("edits")
    assert client.run({**frozen, "supplies": supply(1001, 1001)}, ok=False)
    assert client.run({**iron, "targets": iron["targets"] * 2}, ok=False)
    assert client.run(iron, {"method": "full", "pricing": "throughput"}, ok=False)

    # No fictional disposal for unrequested oil coproducts.
    oil = {"targets": goals({1114: 2}), "supplies": supply(1007), "lines": [make(16, 2308)]}
    assert client.run(oil, ok=False)
    oil["rules"] = {"allow_surplus": [1120]}
    close(balance(client.run(oil), 1120)["surplus"], 1)
    report = client.run({"targets": goals({1114: 1}), "supplies": supply(1120, 1006), "lines": [make(121, 2308)]})
    row = balance(report, 1114)
    assert (row["feed"], row["product"], row["purchase"]) == (2, 3, 0)
    assert {"item": 1114, "points": 0} in report["recirculated"]
    assert report["startup_blocked"] == [{"line": 0, "missing": [{"item": 1114, "points": 0}]}]

    # All medium-scale goals with primary inputs available, compared against
    # the unpruned all-column problem, including coupled coproduct chains.
    sources = sorted({i["id"] for i in client.catalog["items"]} -
                     {o["item"] for r in client.catalog["recipes"] for o in r["outputs"]})
    checked = 0
    for goal in (1101, 1202, 1301, 1106, 1511, 1801, 1121, 6001, 6002, 6003, 6004, 6005, 6006):
        if goal in sources or not any(goal == i["id"] for i in client.catalog["items"]):
            continue
        order = {"targets": goals({goal: 1}), "supplies": [{"item": i, "cost": 1} for i in sources],
                 "rules": {"allow_surplus": [i["id"] for i in client.catalog["items"]], "cost_per_kw": 0.0001}}
        full = client.run(order, {**automatic, "method": "full"})
        generated = client.run(order, {**automatic, "method": "columns"})
        close(generated["objective"], full["objective"])
        assert generated["max_violation"] < 1e-6
        checked += 1
    assert checked >= 10
    print(f"Iron: {plan['candidates']} candidates, {plan['retained_activities']} retained, "
          f"{plan['submitted']} submitted. {checked} full/columns comparisons")
    return iron


def check_buildings(client):
    # Use a real order with no installed lines, no defaults for progress.
    # Manufacturing access and the list of allowed production machines
    # are independent. Excluding a craft from planning does not revoke it.
    def browse(grants):
        document = {"targets": goals({1101: 1}), "supplies": supply(1101),
                    "rules": {"researched": grants, "machines": [], "exclude": [120]}}
        result = client.run(document, {"kind": "item", "direct_only": True}, "catalog")
        return {it["item"]["id"]: it for it in result["items"]}

    def native(record):
        # serde_json prints the shortest f32 decimal in the file, but
        # the report passes through a JSON Value (f64). Compare exact
        # native bits, including signed zero.
        return {**record, **{key: struct.pack("<f", record[key])
                             for key in ("sttf", "delayf")}}

    early = browse([1601, 1120])
    late = browse([1601, 1607])
    for item in (2040, 2014):
        assert not early[item]["equipment_unlocked"] and late[item]["equipment_unlocked"]
    assert early[2011]["equipment_unlocked"] and early[2106]["equipment_unlocked"]
    assert not early[2020]["equipment_unlocked"] and not late[2106]["equipment_unlocked"]
    assert not early[2207]["equipment_unlocked"] and early[2207]["construction"] == []
    assert all(early[item]["construction"] is None for item in [1131, 5001, 5111])
    # Check that the World published via the CLI preserves the actual
    # portable descriptors, including fields unknown to this tool.
    for device in client.catalog["equipment"]:
        seen = early[device["item"]]
        for field, value in device.items():
            if field == "item":
                continue
            observed = seen[field]
            if field == "inserter":
                observed, value = native(observed), native(value)
            assert observed == value, (device["item"], field, observed, value)
    print("Building roles, connections, energy descriptors and construction grants:",
          len(client.catalog["equipment"]), "placeable devices")


def check_progress(client, iron):
    gates = {m: t["id"] for t in client.catalog["technologies"] for m in t["unlocks"]}
    assert 1 not in gates and (gates[40], gates[115]) == (1142, 1134)
    early = {**iron, "rules": {"researched": [1, 1001, 1401]}}
    for method in ["full", "columns"]:
        close(client.run(early, {"automatic": True, "method": method})["objective"], 4)
    for ids in ([1, 1001], [1, 1001, 1401, 1401], [1, 1001, 1401, 999999]):
        assert client.run({**iron, "rules": {"researched": ids}}, ok=False)

    # The two routes to the same product do not share an unlock, input
    # ratio, physical limit or interpretation of their output rate.
    for tech, family, hydrogen in [(1134, "fractionate", 1), (1142, "make", 2)]:
        options = {"automatic": True, "allow_approximate": True}
        order = {"targets": goals({1121: 1}), "supplies": supply(1120),
                 "rules": {"researched": [tech, 1604], "parameters": {"fractionate": {"belt": 2003}}}}
        for method in ["full", "columns"]:
            report = client.run(order, {**options, "method": method})
            close(balance(report, 1120)["purchase"], hydrogen)
            assert [l["candidate"]["line"]["kind"] for l in report["lines"]] == [family]
        saved = json.loads(client.apply(order, client.preview(order, options))["saved"]["document"])
        assert saved["rules"]["researched"] == [tech, 1604]
        close(balance(client.run(saved, {"allow_approximate": True}), 1120)["purchase"], hydrogen)
        saved["rules"]["researched"] = [1604, 1142 if tech == 1134 else 1134]
        assert "未解锁" in client.run(saved, options, ok=False)
        order["rules"]["researched"] = [tech]  # tower research does not unlock the belt
        assert "2003" in client.run(order, options, ok=False)
    print("Technology: explicit grants, both deuterium routes, equipment and belt gates")


def check_transport(client):
    loop = json.loads((ROOT / "crates/metatorio-dsp-logistics/examples/deuterium.json").read_text("utf8"))
    assert "allow_approximate" in client.run(loop, ok=False)
    assert "fractionate" in client.run(loop, preference="dsp/mechanisms=make+extract", ok=False)
    belt = {"belt": 2003}

    def transport(doc, solve, ok=True, **extra):
        return client.run(doc, {"solve": solve, "transport": belt, **extra}, "transport", ok=ok)

    def mining(machine):
        return {"kind": "extract", "choice": {"machine": machine, "site": "mine"}}

    mine = {"targets": goals({1001: 4.5}), "rules": {"max_rated_kw": 1680, "machines": [2301, 2316]},
            "sites": [{"id": "mine", "positions": 1, "deposit": {"kind": "ore", "vein": 1,
                         "coverage": [{"machine": m, "nodes": 6} for m in (2301, 2316)]}}],
            "lines": [mining(2301), mining(2316)]}
    for method in ("full", "columns"):
        for auto in (False, True):
            options = {"method": method, "automatic": auto, "solver": "highs"}
            mixed = transport(mine, options)["plan"]
            assert mixed["sites"][0]["shortfall"] == 1
            for line in mixed["lines"]:
                close(line["machines"], 0.5)
            assert transport(mine, options, ok=False, require_site_capacity=True)
            result = transport(loop, {**options, "allow_approximate": True})
            answer = result["plan"]
            close(answer["objective"], Fraction(13, 3))
            close(answer["active_machines"], Fraction(10, 3))
            row = balance(answer, 1120)
            for key, expected in [("feed", 100), ("purchase", 1), ("returned", 99)]:
                close(row[key], expected)
            assert [c["minimum_lanes"] for c in result["cuts"]] == [4, 4, 1]
        for target, count in ((30, 12), (30.0000001, 13)):
            pressure = {"targets": goals({2211: target}), "supplies": supply(1107, 1205, 1124, 1303),
                        "lines": [make(113, 2304)]}
            result = transport(pressure, {"method": method})
            assert result["cuts"][0]["minimum_lanes"] == count
            assert next(b for b in result["boundary"] if b["item"] == 1107)["minimum_lanes"] == count
        for goal, count in [(3.5, 7), (5.5, 11), (math.nextafter(3.5, math.inf), 8)]:
            press = {"targets": goals({2211: goal}), "supplies": supply(1107, 1205, 1124, 1303),
                     "lines": [make(113, 2303)]}
            result = client.run(press, {"solve": {"method": method}, "transport": {"belt": 2001}}, "transport")
            for side in ("cuts", "boundary"):
                row = next(c for c in result[side] if c["item"] == 1107)
                assert row["minimum_lanes"] == count, (goal, method, side, row)
        water = {"targets": goals({1000: 50 / 60}),
                 "sites": [{"id": "mine", "positions": 1, "deposit": {"kind": "ocean", "item": 1000}}],
                 "lines": [mining(2306)]}
        result = transport(water, {"method": method}, require_site_capacity=True)
        assert result["plan"]["sites"][0]["minimum_installed"] == 1
        close(result["plan"]["active_machines"], 1)
        # Three large miners, eleven covered veins each, 4.5x speed,
        # one second per cycle. The next representable order needs a fourth.
        for target, positions in ((148.5, 3), (math.nextafter(148.5, math.inf), 4)):
            drills = {"targets": goals({1001: target}), "rules": {"mining_speed": 4.5},
                      "lines": [mining(2316)],
                      "sites": [{"id": "mine", "positions": positions, "deposit": {"kind": "ore", "vein": 1,
                                 "coverage": [{"machine": 2316, "nodes": 11}]}}]}
            result = transport(drills, {"method": method}, require_site_capacity=True)
            assert result["sites"][0]["minimum"] == positions
            close(balance(result["plan"], 1001)["target"], target)
        # A site has a *different* set of suitable placements for each miner.
        selective = {"targets": goals({1001: 1}), "lines": [],
                     "sites": [{"id": "mine", "positions": 1, "deposit": {"kind": "ore", "vein": 1,
                                "coverage": [{"machine": 2301, "nodes": 2}, {"machine": 2316, "nodes": 1}]}}]}
        close(client.run(selective, {"method": method, "automatic": True})["active_machines"], 1)
        selective["sites"][0]["deposit"]["coverage"].pop()
        selective["lines"] = [mining(2316)]
        assert "2316" in client.run(selective, {"method": method}, ok=False)
    purchased = transport({"targets": goals({1101: 70}), "supplies": supply(1101)}, {})
    assert purchased["cuts"] == [] and [r["minimum_lanes"] for r in purchased["boundary"]] == [3, 3]
    split = json.loads((ROOT / "crates/metatorio-dsp/examples/iron.json").read_text("utf8"))
    split["lines"].append(make(1, 2315, max_machines=1))
    sections = []
    for provider in ("belts", "trunks"):
        view = client.preview(split, {"transport": belt}, cap="transport", provider=provider)["view"]
        sections.append(next(t for t in view["tables"] if t["title"] == "参考干线")["total"])
    assert sections == [5, 3], sections
    print("Transport: closed-loop feed 100/s, return 99/s, purchase 1/s. Site and integer boundaries passed")


def check_outlets(client, iron):
    for method in ("full", "columns"):
        for machine, source, short in [(2301, "direct", 1), (2316, "station", 0)]:
            order = {"targets": goals({1001: 150}), "sites": iron["sites"],
                     "rules": {"mining_speed": 50, "machines": [machine]}}
            request = {"solve": {"method": method, "automatic": True}, "transport": {"belt": 2001}}
            result = client.run(order, request, "transport")
            site, = result["sites"]
            assert site["shortfall"] == short and site["by_work"] == 1
            outlet = site["machines"][0]["outlet"]
            assert outlet["source"] == source
            if machine == 2301:
                # Even the fastest four-stacked belt cannot evacuate 150/s.
                # The chosen 6/s trunk must not be imposed at the outlet.
                assert outlet["per_machine"] == 1 and outlet["optimistic_belt_capacity"] == 120
                assert site["minimum"] == 2
                assert client.run(order, {**request, "require_site_capacity": True}, "transport", ok=False)
                order["sites"] = [{**iron["sites"][0], "positions": 2}]
                client.run(order, {**request, "require_site_capacity": True}, "transport")
            else:
                assert "first_span" not in outlet and site["notes"]

        # At 159/s rated speed, (120/159)*159 is one floating point step
        # over 120. These two different orders even have the same rounded
        # duty. Use each order's equality, never a tolerance around the belt.
        for rate, lanes in [(math.nextafter(120., 0.), 1), (120., 1), (math.nextafter(120., math.inf), 2)]:
            order = {"targets": goals({1001: rate}), "sites": iron["sites"],
                     "rules": {"mining_speed": 53, "machines": [2301]}}
            request = {"solve": {"method": method, "automatic": True}, "transport": {"belt": 2003, "stack": 4}}
            result = client.run(order, request, "transport")
            site, = result["sites"]
            outlet = site["machines"][0]["outlet"]
            assert balance(result["plan"], 1001)["product"] == rate == outlet["output_per_second"]
            assert site["minimum"] == lanes == outlet["first_span"]["minimum_devices"]
            for section in ("cuts", "trunks", "boundary"):
                row, = result[section]
                assert (row["per_second"], row["minimum_lanes"]) == (rate, lanes), (method, section, row)
            client.run(order, {**request, "require_site_capacity": True}, "transport", ok=lanes == 1)

        # Each row fixes the same six nodes. The feeder's native discharge
        # depends on rated mining speed, even when running part time. The
        # optional uninterrupted first span is not a hard site constraint.
        basic = [1001, 1601]
        for rate, speed, grants, fastest, items_in_cargo, devices in [
            (12, 4, basic, 6, 1, 2),
            (12, 4, None, 30, 1, 1),
            (20, 10, basic, 6, 1, 4),       # exactly 30/s rated
            # These bracket the native dispatch threshold after the game
            # reads the speed multiplier into a single-precision field.
            (20, 10.00005565, basic, 6, 1, 4),
            (20, 10.000056, basic, 6, 2, 2),
            (20, 20, basic, 6, 2, 2),       # exactly 60/s, one-third load
            (20, 20.01, basic, 6, 3, 2),
            (18, 30, basic, 6, 3, 1),
            (20, 30.01, basic, 6, 4, 1),
        ]:
            rules = {"mining_speed": speed, "machines": [2301]}
            if grants:
                rules["researched"] = grants
            order = {"targets": goals({1001: rate}), "sites": iron["sites"], "rules": rules}
            request = {"solve": {"method": method, "automatic": True},
                       "transport": {"belt": 2001, "stack": 4}, "require_site_capacity": True}
            result = client.run(order, request, "transport")
            site, = result["sites"]
            assert site["minimum"] == 1 and site["shortfall"] == 0
            span = site["machines"][0]["outlet"]["first_span"]
            assert span["fastest_cargo_per_second"] == fastest
            assert span["minimum_devices"] == devices, (rate, speed, span)
            close(span["minimum_cargo_per_second"], Fraction(rate, items_in_cargo))
            close(result["plan"]["active_machines"], rate / (speed * 3))
            if rate == 12:
                saved = json.loads(client.apply(order, client.preview(order, request["solve"]))["saved"]["document"])
                manual = {**request, "solve": {}}
                replayed = client.run(saved, manual, "transport")
                assert replayed["sites"] == result["sites"]
                # Alter only the saved packing limit. A four-field port
                # ends with the LP quantity, which must remain unchanged.
                port, = saved["lines"][0]["replay"]["ports"]
                assert port == ["product", 1001, 0, 12, 1], port
                port[4] = 4
                assert client.run(saved, manual, "transport", ok=False)

        for machine, item, deposit, speed, target, load in [
            (2306, 1000, {"kind": "ocean", "item": 1000}, 40, 4, Fraction(3, 25)),
            (2307, 1007, {"kind": "oil", "base_per_second": 2}, 20, 10, Fraction(1, 4)),
        ]:
            order = {"targets": goals({item: target}), "rules": {"mining_speed": speed},
                     "sites": [{"id": "pump", "positions": 1, "deposit": deposit}],
                     "lines": [{"kind": "extract", "choice": {"site": "pump", "machine": machine}}]}
            result = client.run(order, {"solve": {"method": method}, "transport": {"belt": 2001}}, "transport")
            close(result["plan"]["active_machines"], load)
            span = result["sites"][0]["machines"][0]["outlet"]["first_span"]
            close(span["minimum_cargo_per_second"], target / 2)
    print("Outlets: load, first span at four rated packing levels, independent station path and replay")


def check_spraying(client):
    """Compute the lower envelope independently, per *delivered* ingot."""
    belt = {"belt": 2003}
    agents = {a["item"]: (a["points"], a["charges"]) for a in client.catalog["proliferators"]}
    assert agents == {1141: (1, 12), 1142: (2, 24), 1143: (4, 60)}
    coater = next(m for m in client.catalog["equipment"] if m["item"] == 2313)
    assert coater["connections"] == {"direct": 0, "inserters": 0, "attachments": 2}
    assert coater["power"]["work_j_per_tick"] == 1500 and coater["coater"]["buffer"] == 600

    def coat(item, agent=1143, own=False):
        return {"kind": "spray", "choice": {"operation": "coat", "coater": 2313, "transport": belt,
                "item": item, "agent": agent, "self_spray": own}}

    def process(mode, points=4, recipe=1, machine=2302):
        return {"kind": "spray", "choice": {"operation": "manufacture", "mode": mode,
                "machine": machine, "recipe": recipe, "points": points}}

    def iron(agent, lines):
        return {"targets": goals({1101: 3}), "lines": lines, "rules": {"machines": [2302, 2313]},
                "supplies": [{"item": 1001, "cost": 10}, {"item": agent, "cost": 6}]}

    # One graphite/s fixes X-ray cracking at one batch/s. Speed coating
    # splits the hydrogen loop across two machines without changing net yield.
    # Only the extra unit of hydrogen demand forces the offered purchase to run.
    for method in ("full", "columns"):
        for sprayed, can_buy, bought in [(False, False, 0), (True, False, 0), (True, True, 0), (True, True, 1)]:
            lines = [coat(1120), coat(1114), process("speed", 4, 58, 2308)] if sprayed else [make(58, 2308)]
            inputs = supply(1114, 1143) if sprayed else supply(1114)
            if can_buy:
                inputs.extend(supply(1120))
            order = {"targets": goals({1120: 1 + bought, 1109: 1}), "supplies": inputs, "lines": lines}
            result = client.run(order, {"method": method})
            assert len(result["lines"]) == len(lines)
            close(balance(result, 1109)["product"], 1)
            close(balance(result, 1114)["purchase"], 1)
            hydrogen = balance(result, 1120)
            close(hydrogen["feed"], 2)
            close(hydrogen["product"], 3)
            close(hydrogen["purchase"], bought)
            close(hydrogen["target"], 1 + bought)
            # A quoted source cannot start the selected lines until a
            # purchase actually occurs. Report the direct missing feeds of
            # each stalled line, not an order to buy all those materials.
            waiting = {
                result["lines"][row["line"]]["candidate"]["process"]["machine"]:
                    {(m["item"], m["points"]) for m in row["missing"]}
                for row in result["startup_blocked"]
            }
            expected = {} if bought else (
                {2313: {(1120, 0)}, 2308: {(1120, 4)}} if sprayed else {2308: {(1120, 0)}}
            )
            assert len(result["startup_blocked"]) == len(expected) and waiting == expected
            if not sprayed:
                assert result["recirculated"] == [{"item": 1120, "points": 0}]
                continue
            assert result["recirculated"] == []
            close(balance(result, 1143)["purchase"], Fraction(3, 60))
            for item, rate in [(1120, 2), (1114, 1)]:
                treated = balance(result, item, 4)
                close(treated["product"], rate)
                close(treated["feed"], rate)

    # (extra output, speed, active power, whole self-coated charge count)
    effects = {1: (Fraction(9, 8), Fraction(5, 4), Fraction(13, 10), 13),
               2: (Fraction(6, 5), Fraction(3, 2), Fraction(17, 10), 28),
               4: (Fraction(5, 4), Fraction(2), Fraction(5, 2), 75)}
    for agent, (points, uses) in agents.items():
        extra, speed, load, treated = effects[points]
        for own in (False, True):
            for mode in ("speed", "extra"):
                ore = 3 / extra if mode == "extra" else Fraction(3)
                smelters = ore if mode == "extra" else ore / speed
                # One charge goes to closing the replenishment loop itself.
                bought = ore / (treated - 1 if own else uses)
                coaters = (ore + (bought if own else 0)) / 30
                lines = [coat(1001, agent, own), process(mode, points)]
                if own:
                    lines.append(coat(agent, agent, True))
                order = iron(agent, lines)
                result = client.run(order)
                close(balance(result, 1001)["purchase"], ore)
                close(balance(result, agent)["purchase"], bought)
                close(balance(result, 1001, points)["feed"], ore)
                close(result["active_machines"], smelters + coaters)
                close(result["rated_kw"], 360 * smelters * load + 90 * coaters)
                close(result["objective"], smelters + coaters + ore * 10 + bought * 6)
                assert result["recirculated"] == ([{"item": agent, "points": points}] if own else [])
                # Raw proliferator is purchased in both cases. It can't
                # prime the self-sprayer's charge of pre-coated agent.
                if own:
                    assert len(result["startup_blocked"]) == 3
                    assert any({"item": agent, "points": points} in row["missing"]
                               for row in result["startup_blocked"])
                else:
                    assert result["startup_blocked"] == []
    manual = iron(1143, [coat(1001), process("extra")])
    assert "spray" in client.run(manual, preference="dsp/mechanisms=make+extract", ok=False)
    assert client.run(iron(1143, [coat(1001), process("extra", 2)]), ok=False)
    delivery = client.run(manual, {"transport": belt}, "transport")
    feeds = {(c["item"], c["points"]): c["per_second"] for c in delivery["cuts"] if c["direction"] == "feed"}
    close(feeds[1001, 0], 2.4)
    close(feeds[1001, 4], 2.4)
    close(feeds[1143, 0], .04)
    for t in delivery["trunks"]:
        assert len({(delivery["cuts"][i]["item"], delivery["cuts"][i]["points"]) for i in t["cuts"]}) == 1

    auto = iron(1143, [])
    change = {"mode": "both", "agent": "1143", "belt": "2003"}
    edited = client.run(auto, change, cap="spray-settings", edit=True)
    assert edited["changed"]
    assert client.run(auto, change, cap="spray-settings", edit=True,
                      preference="dsp/mechanisms=make+extract", ok=False)
    auto = json.loads(edited["saved"]["document"])
    settings = auto["rules"]["parameters"]["spray"]
    assert settings == {"coater": 2313, "transport": {"belt": 2003, "stack": 1},
                        "agents": [1143], "modes": ["speed", "extra"], "self_spray": False}
    # At cost 10 per ore and 6 per agent the speed point lies strictly
    # above the segment between raw and productive. A halfway power cap
    # forces half of the *output* from each, not half the machine count.
    for cap, expected, kw in ((None, 26.72, 2167.2), (1623.6, 29.86, 1623.6), (1080, 33, 1080)):
        order = {**auto, "rules": {**auto["rules"], "max_rated_kw": cap}}
        for method in ("full", "columns"):
            preview = client.preview(order, {"automatic": True, "method": method})
            result = json.loads(preview["raw"])["result"]
            close(result["objective"], expected)
            close(result["rated_kw"], kw)
            assert result["column_generation"] == (method == "columns")
            applied = json.loads(client.apply(order, preview)["saved"]["document"])
            close(client.run(applied)["objective"], expected)
    # Item flags constrain ingredients, not products. The basic belt can be
    # made productively despite belts not qualifying as productive inputs.
    specs = {r["id"]: r for r in client.catalog["recipes"]}
    belts = {m["item"]: m["belt"]["cargo_per_second"] for m in client.catalog["equipment"] if "belt" in m}
    assert [belts[k] for k in (2001, 2002, 2003)] == [6, 12, 30]
    for code, item in ((84, 2001), (89, 2002), (92, 2003)):
        needs = [x["item"] for x in specs[code]["inputs"]]
        order = {"targets": goals({item: 3.75}), "supplies": supply(*needs, 1143),
                 "lines": [coat(i) for i in needs] + [process("extra", recipe=code, machine=2304)]}
        if code == 84:
            result = client.run(order)
            close(balance(result, 1101)["purchase"], 2)
            close(balance(result, 1201)["purchase"], 1)
            close(balance(result, 1143)["purchase"], .05)
            close(result["active_machines"], 1.1)
            # Neither excess purchases nor coating the other input twice
            # can replace the missing separate coating of the gear.
            assert client.run({**order, "lines": order["lines"][::2]}, ok=False)
        else:
            assert "额外产出" in client.run(order, ok=False)
        order["lines"][-1] = process("speed", recipe=code, machine=2304)
        report = client.run(order)
        assembly = next(line for line in report["lines"] if line["candidate"]["process"]["machine"] == 2304)
        close(assembly["machines"], .625)
        close(balance(report, item)["product"], 3.75)
    # Recipe and ingredient restrictions are independent gates.
    for recipe, machine in ((40, 2310), (46, 2304)):
        bad = {"targets": goals({1101: 1}), "supplies": supply(1101),
               "lines": [process("extra", recipe=recipe, machine=machine)]}
        assert "额外产出" in client.run(bad, ok=False)
        bad["lines"] = [process("speed", recipe=recipe, machine=machine)]
        client.run(bad)
    print("Spray: 12 physical settings, mixed power envelope, adoption, separate cargo states, empty starts and blocked modes")


def check_exchange(client):
    order = json.loads((ROOT / "crates/metatorio-dsp-logistics/examples/collector.json").read_text("utf8"))
    assert "exchange" in client.run(order, preference="dsp/mechanisms=make+extract", ok=False)
    assert "grid.surplus" in client.run({**order, "rules": {}}, ok=False)
    for method in ("full", "columns"):
        for auto in (False, True):
            trial = {**order, "lines": [] if auto else order["lines"]}
            options = {"automatic": auto, "method": method}
            plan = client.run(trial, options)
            # 20 filled accumulators per orbital collector at one every
            # 200 seconds. 540 MJ each at 54 MW requires exactly one hub.
            hub, = [l for l in plan["lines"] if l["candidate"]["line"]["kind"] == "exchange"]
            close(hub["activity_per_second"], Fraction(1, 10))
            close(hub["machines"], 1)
            close(hub["candidate"]["rated_kw"], 0)
            close(balance(plan, 2207)["product"], Fraction(1, 10))
            close(balance(plan, 2206)["purchase"], Fraction(1, 10))
            grid, = plan["capacities"]
            assert grid["key"] == "grid.surplus"
            assert grid["owner"] == {"mechanism": "exchange"} and grid["unit"] == "kW"
            close(grid["used"], 54000)
            assert plan["rated_kw"] < 200
            small = {"parameters": {"exchange": {"mode": "charge", "available_kw": 53999}}}
            assert "infeasible" in client.run({**trial, "rules": small}, options, ok=False)
            reverse = {"targets": goals({2206: 0.1}), "supplies": supply(2207),
                       "rules": {"parameters": {"exchange": {"mode": "discharge", "available_kw": 54000}}},
                       "lines": [] if auto else [{"kind": "exchange", "choice": {"mode": "discharge", "machine": 2209}}]}
            discharged = client.run(reverse, options)
            close(discharged["active_machines"], 1)
            assert discharged["capacities"][0]["key"] == "grid.demand"
            close(discharged["capacities"][0]["used"], 54000)
        # Rationing power changes the optimum between charging and buying
        # filled accumulators. A pricing implementation ignoring this row loses.
        capped = {"targets": goals({2207: 0.2}), "supplies": supply(2206) + [{"item": 2207, "cost": 50}],
                  "rules": order["rules"]}
        mix = client.run(capped, {"method": method, "automatic": True})
        close(mix["objective"], 6)
        close(balance(mix, 2207)["purchase"], Fraction(1, 10))
    print("Energy exchange: charge, discharge, transportable storage, scarce external power and mixed purchases")


def check_stdio(client, starter, iron):
    proc = subprocess.Popen([client.exe, "game-stdio"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, env=client.env)
    responses = queue.Queue()

    def pump():
        for line in proc.stdout:
            responses.put(line)
        responses.put(None)

    def rpc(method, params, seq=None):
        req = {"jsonrpc": "2.0", "method": method, "params": params}
        if seq is not None:
            req["id"] = seq
        proc.stdin.write((text(req) + "\n").encode())
        proc.stdin.flush()
        if seq is not None:
            while True:
                answer = json.loads(responses.get(timeout=20))
                if answer.get("id") == seq:
                    return answer

    threading.Thread(target=pump, daemon=True).start()
    try:
        params = {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "local", "version": "1"}}
        assert "result" in rpc("initialize", params, 1)
        rpc("notifications/initialized", {})
        tools = rpc("tools/list", {}, 2)["result"]["tools"]
        assert {t["name"] for t in tools} == {"game_capabilities", "game_example", "evaluate_game", "copy_game_document",
                                              "edit_game_copy", "cancel_analysis"}
        sample = rpc("tools/call", {"name": "game_example", "arguments": {"game": "dsp"}}, 5)
        native = sample["result"]["structuredContent"]["document"]
        assert native.encode() == client.call("game-example", "dsp", raw=True)
        assert json.loads(native) == starter
        args = {"run_id": "iron", "request": {"game": "dsp", "input": '{"automatic":true}'},
                "document": native, "data": client.data.read_text("utf8")}
        call = {"name": "evaluate_game", "arguments": args}
        report = rpc("tools/call", call, 3)["result"]["structuredContent"]
        assert report["result"] == client.run(starter, {"automatic": True})
        args.update(run_id="bounded", document=text(iron))
        bounded = rpc("tools/call", call, 6)["result"]["structuredContent"]
        assert bounded["result"] == client.run(iron, {"automatic": True})
        # Reopen an edited native copy via another request. The MCP client
        # uses the selected provider's controls and the same live preset.
        args.update(run_id="sheet", document=native, request={"game": "dsp", "capability": "worksheet"})
        sheet = rpc("tools/call", call, 7)["result"]["structuredContent"]["result"]
        [group] = [g for g in sheet["groups"] if g["id"] == "targets"]
        [target] = group["rows"]
        edit = {"kind": "set", "group": group["id"], "row": target["id"],
                "values": {"item": "1104", "rate": "5"}}
        args["request"]["input"] = text([edit])
        args["run_id"] = "switch"
        reply = rpc("tools/call", {"name": "edit_game_copy", "arguments": args}, 8)["result"]["structuredContent"]
        assert reply["changed"]
        args.update(run_id="reopen", document=reply["saved"]["document"],
                    request={"game": "dsp", "input": sheet["presets"][0]["input"]})
        plan = rpc("tools/call", call, 9)["result"]["structuredContent"]["result"]
        assert [(b["item"], b["target"]) for b in plan["balances"] if b["target"]] == [(1104, 5)]
        args.update(run_id="raw-path", data=client.root)
        assert "error" in rpc("tools/call", call, 4)
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    assert proc.returncode == 0, proc.stderr.read().decode(errors="replace")
    print("MCP stdio: exact CLI match. Inline directory path rejected")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=os.getenv("METATORIO_DSP_ROOT"), type=Path)
    parser.add_argument("--headless", default=os.getenv("METATORIO_HEADLESS"), type=Path)
    parser.add_argument("--all-targets", action="store_true", help="switch the starter to every item and compare to recipe reachability")
    parser.add_argument("--all-devices", action="store_true", help="solve every timed process on each compatible machine")
    parser.add_argument("--stdio", action="store_true", help="exercise a detached stdio MCP server too")
    args = parser.parse_args()
    if not args.headless or not args.root or not __debug__:
        parser.error("provide a local DSP installation and a headless binary, run without -O")
    with tempfile.TemporaryDirectory(prefix="metatorio-dsp-") as temp:
        client = Client(args.headless.resolve(), args.root.resolve(), Path(temp))
        descriptor = next(g for g in client.call("games")["games"] if g["id"] == "dsp")
        assert descriptor["document"]["data_directory"]
        starter = check_starter(client, args.all_targets)
        iron = check_plans(client)
        check_buildings(client)
        check_progress(client, iron)
        check_transport(client)
        check_outlets(client, iron)
        check_exchange(client)
        check_spraying(client)
        if args.stdio:
            check_stdio(client, starter, iron)
        if args.all_devices:
            check_tables(client)


if __name__ == "__main__":
    main()
