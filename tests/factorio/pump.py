"""Measure throughput, energy and pollution of isolated offshore pumps."""
import argparse
import json
from itertools import product
from math import inf, isclose
from pathlib import Path
from sandbox import Game, HERE

# Explicit drain (W) and input limit (W at normal quality) for the 50 kW copies.
CASES = {
    "test-std": (0, inf), "test-zero": (0, inf), "test-seven": (7000, inf),
    "test-limited": (0, 25000), "test-tail": (7000, 50000), "test-open": (0, 0),
    "test-both": (7000, 25000), "test-hard": (20000, 5000), "test-edge": (7000, 52000),
    "test-auto": (0, 25000), "test-hardedge": (20000, 35000), "test-stop": (7000, 0),
    "offshore-pump": (0, inf),
}


def verify(run):
    path = run / "write-data/script-output/pump.json"
    data = json.loads(path.read_bytes())
    assert data["mods"] == {"base": "2.1.28", "quality": "2.1.28",
                            "recycler": "2.1.28", "metatorio-pump": "1.0.0"}
    assert (data["warm"], data["ticks"]) == (360, 3600)
    pending = set(product(CASES, ("normal", "rare"), (False, True)))
    maxima = {"W": 0, "water/s": 0, "pollution/min": 0}
    for label, row in data["rows"].items():
        name, q, work = key = row["name"], row["quality"], row["working"]
        pending.remove(key)
        scale = 1.6 if q == "rare" else 1
        drain, limit = CASES[name]
        cap = limit * scale
        electric = name != "offshore-pump"
        # Refill is limited per tick. A pump consumes energy for work first.
        fraction = min(1, cap / 50000) if work else 0
        watts = min(cap, drain + (50000 if work else 0)) if electric else 0
        a, b = row["first"], row["last"]
        for point in (a, b):
            assert point["generation"] == 0 and point["source"] > 0
            assert point["tile"] == "deepwater"
            assert isclose(point["nominal"], 20 * scale, rel_tol=1e-7)
            assert abs(point["drain"] * 60 - drain) < 1e-6
        used = ((a["load"] - b["load"]) + (a["source"] - b["source"])) / 60
        for unit, measured, expected in (
            ("W", used, watts),
            ("water/s", (b["units"] - a["units"]) / 60, 1200 * scale * fraction),
            ("pollution/min", b["pollution"] - a["pollution"], 6 * fraction if electric else 0),
        ):
            assert isclose(measured, expected, rel_tol=1e-7, abs_tol=1e-6), (label, unit, measured, expected)
            maxima[unit] = max(maxima[unit], abs(measured - expected))
    assert not pending, pending
    print(f"{run}: PASS {len(data['rows'])} lanes. Max absolute errors {maxima}.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all checks are active")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", type=Path)
    parser.add_argument("recordings", type=Path, nargs="*")
    args = parser.parse_args()
    if not args.game and not args.recordings:
        parser.error("Specify a Factorio executable with --game or pass a recording directory")
    if args.game:
        lab = Game(args.game, "pump", [HERE / "pump"], quality=True)
        lab.simulate(3970)
        verify(lab.work)
    for recording in args.recordings:
        verify(recording)
