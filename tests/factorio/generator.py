"""Measure fluid use, power, spent fluid and pollution on isolated generator grids."""
import argparse
import json
from math import isclose
from pathlib import Path

from sandbox import Game

OUTLETS = {
    "out-missing": ("meter-brine", 0), "out-zero": ("meter-brine", 0),
    "out-positive": ("meter-brine", 0.125), "out-negative": ("meter-brine", -0.125),
    "out-low": ("meter-brine", -5.5), "out-high": ("meter-brine", 100),
    "out-warm": ("water", 15), "out-cold": ("meter-cold-brine", -3.25),
}

# Independent normal-quality expectations. Each row is
# (input/s, output kW, active pollution/min, rated kW, spent/s).
CASES = {
    "se burn-hot": (40, 2000, 60, 2000, 0),
    "kr": (5, 4500, 60, 4500, 0),
    "burn-derived": (60, 3000, 60, 3000, 0),
    "burn-derived-half": (60, 1500, 60, 1500, 0),
    "burn-derived-double heat-short-max": (60, 6000, 60, 6000, 0),
    "burn-derived-hot": (6, 5400, 60, 5400, 0),
    "burn-half": (60, 1500, 45, 2000, 0),
    "burn-double": (20, 2000, 60, 2000, 0),
    "burn-dirty burn-filtered burn-both heat-dirty heat-filtered": (40, 2000, 150, 2000, 0),
    "burn-clean burn-passive": (40, 2000, 0, 2000, 0),
    "burn-waste heat-waste": (60, 2000, 150, 2000, 0),
    "burn-low burn-limited-low heat-low": (60, 600, 18, 2000, 0),
    "burn-limited heat-limited": (20, 1000, 75, 2000, 0),
    "burn-limited-waste": (30, 1000, 75, 2000, 0),
    "burn-limited-below": (30, 300, 9, 2000, 0),
    "heat-limited-below": (30, 300, 22.5, 2000, 0),
    "heat-both": (60, 600, 45, 2000, 0),
    "heat-hot": (45, 9000, 60, 9000, 0),
    "heat-short": (60, 600, 6, 6000, 0),
    "heat-derived": (30, 6000, 60, 6000, 0),
    "heat-derived-low": (60, 600, 15, 6000, 0),
    "heat-derived-keep": (0, 0, 0, 6000, 0),
    "heat-derived-destroy": (60, 0, 0, 6000, 0),
    "burn-spent heat-spent " + " ".join(OUTLETS): (40, 2000, 60, 2000, 20),
    "burn-keep burn-keep-hot burn-limited-zero burn-idle heat-keep heat-with-fuel": (0, 0, 0, 2000, 0),
    "burn-destroy burn-destroy-hot burn-destroy-zero heat-destroy": (60, 0, 0, 2000, 0),
    "burn-spent-destroy heat-spent-destroy burn-default heat-default": (60, 0, 0, 2000, 0),
}
PASSIVE = {"burn-passive", "burn-both", "burn-idle", "heat-both"}


def verify(run):
    data = json.loads((run / "write-data/script-output/generator.json").read_bytes())
    assert data["mods"] == {"base": "2.1.28", "quality": "2.1.28",
                            "recycler": "2.1.28", "metatorio-generator": "1.0.0"}
    assert (data["warm"], data["ticks"]) == (360, 3840)
    seconds = data["ticks"] / 60
    pulses = [p for p in data["pulses"] if p["tick"] > data["warm"]]
    assert len(pulses) == 60 and all(isclose(p["delta"], 3) for p in pulses)
    assert all(b["tick"] - a["tick"] == 64 for a, b in zip(pulses, pulses[1:]))
    rows = data["rows"]
    n = len(rows)
    worst = 0
    for names, normal in CASES.items():
        for name in names.split():
            for quality, q in (("normal", 1), ("rare", 1.6)):
                label = f"meter-{name}-{quality}"
                row = rows.pop(label)
                a, b = row["first"], row["last"]
                assert a["fluid"] == b["fluid"] and a["temperature"] == b["temperature"]
                assert min(a["remaining"], b["remaining"]) > 0 and b["delivered"] < 2e9
                for reading in (a, b):
                    measured_outlet = (reading.get("outlet"), reading.get("spent_temperature"))
                    expect = OUTLETS.get(name, ("water", 30)) if normal[-1] else (None, None)
                    assert measured_outlet == expect, (label, measured_outlet, expect)
                used = b["fed"] - a["fed"] + a["remaining"] - b["remaining"]
                energy = b["delivered"] - a["delivered"] + b["buffer"] - a["buffer"]
                active = b["pollution"] - a["pollution"]
                measured = (used / seconds, energy / seconds / 1000, active * 60 / seconds,
                            b["max"] * 60 / 1000, (b["output"] - a["output"]) / seconds)
                for unit, actual, value in zip(("input/s", "kW", "active/min", "rated kW", "spent/s"),
                                               measured, normal):
                    # 2.1.28 uses finite-precision quality, fluid and power factors.
                    assert isclose(actual, value * q, rel_tol=1e-6, abs_tol=1e-8), (
                        label, unit, actual, value * q)
                    if value:
                        worst = max(worst, abs(actual / (value * q) - 1))
                passive = b["cloud"] - a["cloud"] - active
                assert abs(passive - (180 if name in PASSIVE else 0)) < 1e-4, (label, passive)
    assert not rows, list(rows)
    print(f"{run}: PASS {n} grids. Largest relative meter error {worst:.3g}.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all checks are active")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", type=Path)
    parser.add_argument("--work", type=Path, help="New, non-existing recording directory")
    parser.add_argument("recordings", type=Path, nargs="*")
    args = parser.parse_args()
    if (args.work or not args.recordings) and not args.game:
        parser.error("Specify --game to record, or pass existing recording directories")
    if args.game:
        lab = Game(args.game, "generator", [Path(__file__).with_suffix("")],
                   quality=True, work=args.work)
        lab.simulate(4210)
        verify(lab.work)
    for recording in args.recordings:
        verify(recording)
