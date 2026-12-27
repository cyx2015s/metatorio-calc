"""Offline attribution for the Py lines in crates/metatorio-blueprint/tests/real_turd.rs.

python -B tests/factorio/turd_trace.py --headless CLI --existing PATH/TO/script-output
python -B tests/factorio/turd_trace.py --headless CLI --dump PATH/TO/derived/path1.json

The first mode materializes path1 in a temporary directory. The second reads
an already frozen dump. Both analyze without an installed script or a game.
"""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile

from sandbox import write
from turd import COMPILER, PROVIDER, mapping, profile


def item(name):
    return {"id": name, "quality": "normal"}


def project(context, located):
    # One full-load machine each: a substituted reactor, the buffed recipe
    # and a scripted transmitter. All ingredients are purchased externally.
    lines = [
        ("sea-sponge-sprouts", "advanced-bio-reactor-mk01-turd1", "sea-sponge", "sea-sponge-sprouts", 4/15),
        ("aeroorgan-buffed", "slaughterhouse-mk01", "guts-numal", "aeroorgan", 3/40),
        ("format-neuromorphic-chip", "data-array", "empty-neuromorphic-chip", "neuromorphic-chip", 1.1/10),
    ]
    location = {"kind": "planet", "name": "nauvis"}

    def port(name):
        flow = "Electricity" if name == "Electricity" else {"Item": item(name)}
        return {"location": location, "flow": flow} if located else flow

    factory = {"id": 2, "strict_source": True, "mechanics": [], "targets": [], "external_inputs": []}
    if not located:
        factory["settings"] = {"planet": "nauvis"}
    for i, (recipe, machine, _, product, amount) in enumerate(lines):
        row = {"type": "recipe", "recipe": item(recipe), "machine": item(machine)}
        if machine == "advanced-bio-reactor-mk01-turd1":
            row["fuel"] = {"kind": "item", "item": item("xeno-egg")}
        if located:
            row = {"type": "local", "location": location, "mechanic": row}
        factory["mechanics"].append({"id": 3+i, "enabled": True, "mechanic": row})
        factory["targets"].append({"id": 6+i, "flow": port(product), "amount": amount})
    for i, name in enumerate([line[2] for line in lines] + ["Electricity", "xeno-egg"]):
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
