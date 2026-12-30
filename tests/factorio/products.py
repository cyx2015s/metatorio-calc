"""Measure quality chains, spoil times and productivity yields in two isolated games.

python -B tests/factorio/products.py --factorio GAME --work NEW
python -B tests/factorio/products.py --existing NEW
"""
import argparse
import json
from pathlib import Path
import shutil
from statistics import mean
from tempfile import TemporaryDirectory

from sandbox import Game, HERE

# The first quality step is certain. Opposite chain probabilities at the
# start and middle distinguish which level decides whether to continue.
TRIALS = {
    "continue": dict(start=0, middle=1, ignored=10, up="rare", down="normal"),
    "stop": dict(start=1, middle=0, ignored=0, up="uncommon", down="uncommon"),
}


def capture(executable, folder, trial):
    with TemporaryDirectory(dir=folder.parent) as tmp:
        source = shutil.copytree(HERE / "products", Path(tmp) / "products")
        (source / "conditions.lua").write_text(
            "return {{start={start}, middle={middle}, ignored={ignored}}}\n".format(**trial), encoding="utf-8")
        lab = Game(executable, "products", [source], quality=True, work=folder)
    lab.simulate(260)


def check_quality(data, trial):
    q = data["qualities"]
    assert q["normal"]["next"] == "uncommon" and q["uncommon"]["next"] == "rare"
    assert all(level["unlocked"] for level in q.values())
    for direction, start, effect, first, chain in (
        ("up", "normal", 1, "next_probability", "chain_probability"),
        ("down", "rare", -1, "previous_probability", "previous_chain_probability"),
    ):
        assert q[start][first] == 1 and q[start][chain] == trial["start"]
        assert q["uncommon"][chain] == trial["middle"]
        row = data["gears"]["lab-" + direction]
        assert row["recipe"] == "lab-gear" and row["quality"] == start, row
        assert row["effects"]["quality"] == effect and row["products_finished"] == 8, row
        assert row["results"] == [dict(name="iron-gear-wheel", count=8, quality=trial[direction])], row
        print(f"  {start} {effect:+.0%} -> {row['results'][0]['quality']} x 8")

    # Drills retain the roll even where the corresponding recipe opts
    # out. Both still shift and clamp the resulting product quality.
    mined = {"iron-ore": trial["up"], "copper-ore": trial["up"], "stone": "rare",
             "coal": "rare", "uranium-ore": "rare", "iron-plate": "normal"}
    for pair, plain, shifted in (("a", "copper-ore", "coal"), ("b", "iron-ore", "stone")):
        crafted = mined | {plain: "normal", shifted: "uncommon"}
        for source, expected in (("mined", mined), ("crafted", crafted)):
            items = data["pairs"][pair][source]
            assert len(items) == len(expected) and all(item["count"] == 8 for item in items), items
            assert {item["name"]: item["quality"] for item in items} == expected, (pair, source, items)
    print("  matched two pairs of recipe and drill inventories with swapped quality flags")


def check_spoilage(data):
    assert data["qualities"]["rare"]["spoil_ticks_multiplier"] == 2
    # Both default uncommon and explicit 1.3 use a single-precision
    # multiplier just below 1.3. A 60-tick stack expires after 77 ticks.
    scaled = {"normal": 60, "uncommon": 77, "rare": 120, "legendary": 77}
    expected = {("lab-scaled", q): ticks for q, ticks in scaled.items()}
    expected.update({("lab-fixed", q): 60 for q in scaled})
    for row in data["decay"]:
        key = row["name"], row["quality"]
        assert row["affects"] == (row["name"] == "lab-scaled")
        assert row["ticks"] == row["due"] - data["start"] == expected.pop(key), row
        # The event handler may see the inventory change on the next tick.
        assert row["due"] <= row["changed"] <= row["due"] + 1, row
        assert row["into"] == "copper-plate" and row["result_quality"] == row["quality"], row
    assert not expected, expected
    print("  spoil ticks " + ", ".join(f"{r['name']}/{r['quality']}={r['ticks']}" for r in data["decay"]))


def check_fluid(data, ignored):
    product = data["product"]
    assert product["name"] == "water" and (product["amount_min"], product["amount_max"]) == (90, 100)
    assert product.get("ignored_by_productivity", 0) == ignored and data["productivity"] == 1
    # Assign each reading by the progress counter that wrapped. No tick
    # offsets, exact random draws or sample means enter the acceptance test.
    samples = dict(base=[], bonus=[])
    for a, b in zip(data["water"], data["water"][1:]):
        assert b["tick"] == a["tick"] + 1
        phases = [key for key in samples if b[key] < a[key]]
        assert b["finished"] - a["finished"] == len(phases) <= 1, (a, b)
        if phases:
            samples[phases[0]].append(b["amount"])
        else:
            assert b["amount"] == 0, b
    for key, amounts in samples.items():
        deduction = ignored if key == "bonus" else 0
        assert len(amounts) >= 32 and all(90-deduction <= x <= 100-deduction for x in amounts), (key, amounts)
        assert len(set(amounts)) > 1 and any(not float(x).is_integer() for x in amounts), (key, amounts)
        print(f"  water {key} x {len(amounts)}, range {min(amounts):.4f}..{max(amounts):.4f}, mean {mean(amounts):.4f}")


def main():
    if not __debug__:
        raise SystemExit("Run without -O so all assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--factorio", type=Path)
    mode.add_argument("--existing", type=Path, help="Recheck the two recordings offline")
    parser.add_argument("--work", type=Path, help="New private directory for both games")
    args = parser.parse_args()
    if bool(args.factorio) != bool(args.work):
        parser.error("Use --factorio with --work, or --existing alone")
    root = (args.work or args.existing).resolve()
    if args.factorio:
        if root.is_relative_to(args.factorio.resolve(strict=True).parents[2]) or root.is_relative_to(HERE / "products"):
            parser.error("Choose a new working directory outside the game and test sources")
        root.mkdir(parents=True, exist_ok=False)
    for label, trial in TRIALS.items():
        folder = root / label
        if args.factorio:
            capture(args.factorio, folder, trial)
        data = json.loads((folder / "write-data/script-output/products.json").read_bytes())
        assert set(data["mods"]) == {"base", "recycler", "quality", "metatorio-products"}
        print(f"{label}, Factorio {data['mods']['base']}")
        check_quality(data, trial)
        check_spoilage(data)
        check_fluid(data, trial["ignored"])


if __name__ == "__main__":
    main()
