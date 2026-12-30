"""Offline attribution for the three path1 machines measured by turd.py --cycles.

python -B tests/factorio/turd_trace.py --headless CLI --existing PATH/TO/script-output
python -B tests/factorio/turd_trace.py --headless CLI --dump PATH/TO/derived/path1.json

The first mode materializes path1 in a temporary directory. The second reads
an already frozen dump. Both analyze without an installed script or a game.
"""
import argparse
from collections import Counter
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile

from sandbox import write
from turd import COMPILER, LINES, PROVIDER, mapping, profile

NAUVIS = {"kind": "planet", "name": "nauvis"}


def item(name):
    return {"id": name, "quality": "normal"}


def purchases():
    amounts = Counter()
    for line in LINES:
        amounts[line["ingredient"]] += line["consumed"] / line["seconds"]
        if "fuel" in line:
            amounts[line["fuel"]] += line["fuel_per_second"]
        else:
            amounts["Electricity"] += line["watts"]
    return amounts


def project(context, located):
    def port(name):
        flow = "Electricity" if name == "Electricity" else {"Item": item(name)}
        return {"location": NAUVIS, "flow": flow} if located else flow

    factory = {"id": 2, "strict_source": True, "mechanics": [], "targets": [], "external_inputs": []}
    if not located:
        factory["settings"] = {"planet": "nauvis"}
    for i, line in enumerate(LINES):
        row = {"type": "recipe", "recipe": item(line["recipe"]), "machine": item(line["machine"])}
        if "fuel" in line:
            row["fuel"] = {"kind": "item", "item": item(line["fuel"])}
        if located:
            row = {"type": "local", "location": NAUVIS, "mechanic": row}
        factory["mechanics"].append({"id": 3+i, "enabled": True, "mechanic": row})
        factory["targets"].append({"id": 6+i, "flow": port(line["product"]),
                                   "amount": line["produced"] / line["seconds"]})
    for i, name in enumerate(purchases()):
        factory["external_inputs"].append({"id": 9+i, "flow": port(name), "penalty": 0})
    return {"schema_version": 2, "projects": [{
        "id": 1, "context_id": context, "settings": {"all_accessible": True},
        ("universes" if located else "factories"): [factory],
    }]}


def analyze(cli, dump, context, tmp, located):
    scope = "universe" if located else "factory"
    file = tmp / f"{scope}.metatorio"
    write(file, project(context, located))
    request = {"project": 1, "scope": {scope: 2}, "candidates": False, "query": {"frontier": {
        "x": "cost", "y": "external-cost", "budget": 4, "budgets": [], "tolerance": 1e-6}}}
    run = subprocess.run([cli, "analyze", file, "--request", "-", "--dump", dump],
                         env={k: v for k, v in os.environ.items() if not k.upper().startswith("METATORIO_")},
                         input=json.dumps(request).encode(), capture_output=True, timeout=300)
    assert run.returncode == 0, run.stderr.decode()
    frontier = json.loads(run.stdout)["report"]["result"]["frontier"]
    assert frontier["points"] and not frontier["pending"]
    for point in frontier["points"]:
        assert len(point["mechanics"]) == 3 and all(math.isclose(m["amount"], 1) for m in point["mechanics"])
        # One machine at the pinned output must also consume the measured
        # ingredients, egg fuel and total electric load, in both scopes.
        expected = purchases()
        for supply in point["supplies"]:
            resource = supply["resource"]
            assert resource["location"] == (NAUVIS if located else None)
            flow = resource["flow"]
            name = "Electricity" if flow == "Electricity" else flow["Item"]["id"]
            assert flow == "Electricity" or flow["Item"] == item(name), supply
            assert math.isclose(supply["amount"], expected.pop(name), rel_tol=1e-6), supply
        assert not expected, expected
        inspector, = [i for i in point["inspections"] if i["id"] == "factorio:rule-targets"]
        # The reactor's recipe is also a force default. Count the configuration
        # once overall and once per matched source, including that default.
        facts = mapping([(f["label"], f["value"]) for f in inspector["facts"]])
        assert facts == {
            "命中任一选择的生产配置": 3,
            f"{PROVIDER}/bioreactor-upgrade · aerators": 1,
            f"{PROVIDER}/choices · force": 1,
            f"{PROVIDER}/data-array-upgrade · booster": 1,
            f"{PROVIDER}/numal-upgrade · d2o": 1,
        }, facts
        print(f"{scope}: cost {point['cost']}, three active configurations and four distinct rule sources")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--headless", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--existing", type=Path)
    mode.add_argument("--dump", type=Path)
    args = parser.parse_args()
    cli = args.headless.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="metatorio-turd-trace-") as scratch:
        tmp = Path(scratch)
        if args.existing:
            dump = tmp / "path1.json"
            result = profile(cli, args.existing / "data-raw-dump.json", "--compiler", COMPILER,
                             "--capture", args.existing / "turd/path1.json", "--output", dump)
        else:
            dump = args.dump.resolve(strict=True)
            result = profile(cli, dump)
        assert result["profile"]["force"] == "path1"
        for located in (False, True):
            analyze(cli, dump, result["context_id"], tmp, located)
