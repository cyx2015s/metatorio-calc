"""Independent Factorio 2.1.28 boiler probes. Run from the repository root."""
import argparse
import json
import math
import shutil
from pathlib import Path

from sandbox import Game

HERE = Path(__file__).resolve().parent
MOD = HERE / "boiler"
POWER = 3_701_250
CAPACITY = {"cold": 2100, "hot": 2100, "low": 2100, "dilute": 1050}
MULTIPLIER = {"normal": 1, "rare": 1.6, "legendary": 2.5}


def check(c):
    name, fluid, t = c["name"], c["fluid"], c["start"]
    power = POWER * MULTIPLIER[c["quality"]]
    steps = c["steps"]
    assert [s["tick"] for s in steps] == [2, 3, 31, 201], c

    def close(actual, expected):
        # Individual fluid calls and temperatures have single precision.
        assert math.isclose(actual, expected, rel_tol=2e-6, abs_tol=0.001), (
            name, fluid, c["quality"], t, actual, expected
        )

    if name.startswith("inside"):
        lo, hi = {"inside": (15, 500), "inside-limited": (15, 30),
                  "inside-window": (100, 200)}[name]
        for s in steps:
            close(s["amount"], 10)
            rise = (s["tick"] - 1) * power / (60 * CAPACITY[fluid] * 10)
            close(s["tin"], min(t + rise, hi) if lo <= t <= hi else t)
        return

    target = 150 if name == "open" and fluid == "low" else 250
    out = {"open": fluid, "ratio": "dilute", "unfiltered-dilute": "dilute"}.get(name, "hot")
    working = t < target and (name != "separate-limited" or 100 <= t <= 200)
    for s in steps:
        close(s["tin"], t)
        incoming = (100 - s["amount"]) * 60
        outgoing = s["produced"] * 60
        if working:
            close(incoming, power / (CAPACITY[fluid] * (target - t)))
            close(outgoing, power / (CAPACITY[out] * (target - t)))
            assert s["product"] == "lab-" + out, c
            close(s["tout"], target)
        else:
            close(incoming, 0)
            close(outgoing, 0)
    if name == "burner":
        # No reload between these two ticks. Ignore initial priming.
        close((steps[0]["energy"] - steps[1]["energy"]) * 60, power)


def verify(raw):
    rows = json.loads(raw.read_bytes())
    assert len(rows) == 37
    assert len({(c["name"], c["fluid"], c["quality"], c["start"]) for c in rows}) == len(rows)
    for row in rows:
        check(row)
    print(f"Verified {len(rows)} cases in {raw}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--factorio", type=Path)
    parser.add_argument("--work", type=Path, help="New private directory")
    parser.add_argument("--existing", type=Path, help="Recheck a previous work directory offline")
    args = parser.parse_args()
    if args.existing:
        if args.factorio or args.work:
            parser.error("Use --existing alone")
        root = args.existing
    else:
        if not args.factorio or not args.work:
            parser.error("Provide --factorio and --work")
        root = args.work.resolve()
        root.mkdir(parents=True, exist_ok=False)
        game = Game(args.factorio, "boiler", [MOD], quality=True, work=root / "main")
        game.simulate(202)
    verify(root / "main/write-data/script-output/boiler.json")

    # Loading fails before a save can be created if the output fluid
    # (specified directly or implied by a fixed input) cannot reach 250.
    for label, variant in {
        "fixed": 'boiler("overhot",false,"low")',
        "open-in": 'boiler("overhot",false,"low",true)',
        "fixed-in": 'boiler("overhot",false,nil)\n'
                    'data.raw.boiler["lab-overhot"].fluid_box.filter="lab-low"',
    }.items():
        work = root / label
        if not args.existing:
            source = shutil.copytree(MOD, root / ("src-" + label))
            with (source / "data.lua").open("a", encoding="utf-8") as f:
                f.write("\n" + variant + "\n")
            try:
                Game(args.factorio, "boiler", [source], quality=True, work=work)
            except RuntimeError:
                pass
            else:
                raise AssertionError(f"{label} unexpectedly loaded")
        diagnostic = (work / "dump-data.out").read_bytes() + (work / "dump-data.err").read_bytes()
        assert all(term in diagnostic for term in
                   (b"lab-overhot", b"target_temperature", b"lab-low")), diagnostic[-1400:]
        assert not (work / "write-data/script-output/data-raw-dump.json").exists()
    print("Verified 3 rejected target-temperature prototypes")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all checks are active")
    main()
