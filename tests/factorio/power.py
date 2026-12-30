"""Measure powered machines on an isolated map or recheck a recorded trace."""
import argparse
import json
from itertools import product
from pathlib import Path
from sandbox import Game, HERE

# W nominal, W drain (None = manufacturer's 1/30 default), base effect,
# active energy quality multiplier, continuous units per 1200 ticks.
BASIC = {
    "assembling-machine-2": (150000, None, 0, 1, 30),
    "melec-limit": (150000, 12000, 0, 1, 30),
    "melec-zero": (150000, 0, 0, 1, 30),
    "melec-base": (150000, None, .3, 1, 30),
    "melec-both": (150000, 12000, .3, 1, 30),
}
EXTRA = {
    "melec-rare": (150000, None, 0, 1.6, 30),
    "melec-rare12": (150000, 12000, 0, 1.6, 30),
    "melec-rare-global": (150000, None, 0, 1.2, 30),
    "melec-rare-off": (150000, None, 0, 1, 30),
    "electric-mining-drill": (90000, 0, 0, 1, 10),
    "melec-miner": (90000, 7000, 0, 1, 10),
    "electric-furnace": (180000, None, 0, 1, 12.5),
    "rocket-silo": (250000, None, 0, 1, 20/3),
}
BONUS = {"stock": 0, "melec-plus": .3, "efficiency-module": -.3,
         "speed-module": .5, "restored": 0}


def verify_receivers(record):
    # Effective rate, active consumption bonus and connected towers.
    # All lanes physically own a powered tower (two for the split pair).
    expected = {
        "omit": (.75, 0, 0), "empty": (.75, 0, 0), "disabled": (.75, 0, 0),
        "intrinsic": (.9375, .2, 0), "zero-limit": (.75, 0, 1),
        "only-speed": (.90, .5, 1), "only-energy": (.75, -.3, 1),
        "both-effects": (.90, .2, 1), "category": (.75, -.3, 1),
        "no-category": (.75, 0, 1), "no-speed": (.75, -.3, 1),
        "only-efficiency": (.75, -.3, 1),
        # A connected tower with no eligible module still changes the profile.
        "only-speed-split": (.8625, .375, 2),
        # Both beneficial effects must be accepted for this one module.
        "only-speed-combined": (.75, 0, 1), "both-effects-combined": (.975, -.2, 1),
    }
    nets = set()
    assert record["first"].keys() == record["last"].keys() == expected.keys()
    for name, (speed, bonus, received) in expected.items():
        a, b = record["first"][name], record["last"][name]
        assert a["net"] == b["net"] and b["net"] not in nets
        nets.add(b["net"])
        placed = 2 if name == "only-speed-split" else 1
        for point in (a, b):
            assert (point["received"], point["towers"]) == (received, placed), (name, point)
            assert abs(point["consumption"] - bonus) < 1e-10 and abs(point["speed"] - speed) < 1e-10
        assert abs(b["work"] - a["work"] - 40*speed) < 1e-8, name
        watts = (a["energy"] - b["energy"]) / 20
        assert abs(watts - (5000 + 150000*(1 + bonus) + placed*480000)) < 1e-5, (name, watts)
    print(f"Receivers: {len(nets)} networks, module eligibility, tower profiles, work and energy.")


def verify(run, *, require_receivers=False):
    path = run / "write-data/script-output/readings.json"
    data = json.loads(path.read_bytes())
    assert (data["warm"], data["ticks"]) == (180, 1200)
    mods = {"base": "2.1.28", "me-drain-lab": "1.0.0"}
    groups = BASIC.copy()
    if "quality" in data["mods"]:
        groups.update(EXTRA)
        mods.update(quality="2.1.28", recycler="2.1.28")
    assert mods == data["mods"]
    if require_receivers or "receivers" in data:
        verify_receivers(data["receivers"])
    pending = set(product(BONUS, groups, (False, True)))
    pending.update((phase, "control", False) for phase in BONUS)
    nets = set()
    high = {"W": 0, "J/tick": 0, "units": 0}
    # Rival hypothesis: same active usage but apply consumption to drain as well,
    # and apply quality to default drain. Only compare continuous working lanes.
    rejected = []
    for row in data["records"]:
        phase, name, work = key = row["phase"], row["label"], row["working"]
        pending.remove(key)
        a, b = row["first"], row["last"]
        assert b["tick"] - a["tick"] == data["ticks"]
        assert a["net"] == b["net"] and (phase, a["net"]) not in nets
        nets.add((phase, a["net"]))
        usage, explicit, base, q, units = groups.get(name, (0, 0, 0, 1, 0))
        drain = usage / 30 if explicit is None else explicit
        bonus = base + BONUS[phase]
        active = usage * q * (1 + bonus) if work else 0
        expected = drain + active
        for point in (a, b):
            assert point["generation"] == 0 and point["source"] > 0
            assert abs(point["energy"] - (point["source"] + point["load"])) < 1e-6
            if name != "control":
                assert point["quality"] == ("rare" if name.startswith("melec-rare") else "normal")
                assert abs(point["prototype_drain"]*60 - drain) < 1e-6
                assert abs(point["consumption"] - bonus) < 1e-10
        watts = ((a["source"] - b["source"]) + (a["load"] - b["load"])) * 60 / data["ticks"]
        err = abs(watts - expected)
        assert err < 1e-5 and abs(watts - row["watts"]) < 1e-5, (key, watts, expected)
        high["W"] = max(high["W"], err)
        assert row["step_min"] <= row["step_max"]
        for step in (row["step_min"], row["step_max"]):
            err = abs(step - expected / 60)
            assert err < 1e-6, (key, step, expected/60)
            high["J/tick"] = max(high["J/tick"], err)
        if name != "control":
            delta = b["crafts"] - a["crafts"] + b["progress"] - a["progress"]
            err = abs(delta - (units * (1.2 if phase == "speed-module" else 1) if work else 0))
            assert err < 1e-8 and abs(delta - row["units"]) < 1e-8, (key, delta)
            high["units"] = max(high["units"], err)
        if work:
            rival = active + drain * (q if explicit is None else 1) * (1 + bonus)
            if abs(rival - watts) > 1e-5:
                rejected.append((abs(rival - watts), key))
    assert not pending and rejected, pending
    print(f"{run}: PASS {len(nets)} records. Max absolute errors {high}.")
    print(f"Scaling drain rejected for {len(rejected)}/{len(groups)*len(BONUS)} working lanes."
          f" Worst error (W, lane) {max(rejected)}.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all checks are active")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", type=Path)
    parser.add_argument("--extended", action="store_true", help="also run the quality and recycler fixture")
    parser.add_argument("recordings", type=Path, nargs="*")
    args = parser.parse_args()
    if not args.game and not args.recordings:
        parser.error("Specify a Factorio executable with --game or pass a recording directory")
    if args.game:
        for quality in [False, True] if args.extended else [False]:
            lab = Game(args.game, "power", [HERE / "power"], quality=quality)
            lab.simulate(7000)
            verify(lab.work, require_receivers=quality)
    for run in args.recordings:
        verify(run)
