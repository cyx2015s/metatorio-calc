"""Check Factorio 2.1.28 quality unlocks against completed crafts on a private map."""
import argparse
import json
from math import isclose
from pathlib import Path

from sandbox import Game, HERE


def check_gaps(gaps):
    full = gaps["through_epic"]
    low, high = gaps["without_uncommon"], gaps["without_rare"]
    for state, locked in ((full, None), (low, "uncommon"), (high, "rare")):
        for grade in ("normal", "uncommon", "rare", "epic"):
            assert state[grade]["unlocked"] is (grade != locked), state

    # One locked destination stops the chain. A held, locked starting
    # quality still rolls in either direction towards unlocked neighbours.
    odds = full["normal"]["up"]
    expected = {"uncommon": .9, "rare": .09, "epic": .01}
    assert odds.keys() == expected.keys() and all(isclose(odds[k], v) for k, v in expected.items()), odds
    assert low["normal"]["up"] == {"normal": 1}, low
    assert low["rare"]["down"] == low["epic"]["down"] == {"rare": 1}, low
    assert low["uncommon"]["up"] == full["uncommon"]["up"] == {"rare": .9, "epic": .1}, low
    assert high["normal"]["up"] == high["uncommon"]["up"] == {"uncommon": 1}, high
    assert high["epic"]["down"] == high["rare"]["up"] == {"epic": 1}, high
    assert high["rare"]["down"] == full["rare"]["down"] == {"uncommon": .9, "normal": .1}, high
    print("Rolls stop at a locked destination but can start at a locked quality")


def check(data):
    assert data["mods"] == {"base": "2.1.28", "quality": "2.1.28", "recycler": "2.1.28",
                            "metatorio-quality": "1.0.0"}
    assert data["selectable"] == {
        "parameter-0": True, "sulfur": False, "lab-shift-0": True, "lab-shift-1": False,
        "lab-min": False, "lab-max": False, "lab-bottom": False, "lab-top": False, "lab-range": False,
        "lab-mixed": True,
    }, data["selectable"]
    check_gaps(data["gaps"])
    forces = data["forces"]
    assert forces == {
        "fresh": dict(technology=False, uncommon=False, rare=False, roll={"normal": 1}),
        "studied": dict(technology=True, uncommon=True, rare=True, roll={"uncommon": .9, "rare": .1}),
        "revoked": dict(technology=True, uncommon=True, rare=False, roll={"uncommon": 1}),
    }, forces
    trials = {(row["force"], row["id"], row["kind"]): row for row in data["results"]}
    assert len(trials) == len(data["results"])

    def pair(force, case, grade, ore, plate, *, selectable=True):
        for kind in ("assembling-machine", "furnace"):
            row = trials.pop((force, case, kind))
            assert row["machine"] == ("rare" if case == "device" else "normal"), row
            assert row["can_set"] is selectable and row["feed"] == ore, row
            if kind == "assembling-machine":
                assert row["requested"] == grade, row
            elif case == "forced":
                # The furnace refuses the rare ore for a normal-only recipe.
                assert row["inserted"] == row["finished"] == 0, row
                assert "selected" not in row and not row["outputs"], row
                continue
            assert row["selected"] == row["recipe"] and row["grade"] == grade, row
            assert row["inserted"] == row["finished"] == 1, row
            assert row["nominal_input"] == ore and row["nominal_output"] == grade, row
            # Lua can set a rare recipe even when the prototype disallows
            # selection. Neither get_recipe nor get_product_quality then
            # describes the actual plate. Check the machine AND inventory.
            actual = row["chosen"]
            if case == "roll":
                assert actual in forces[force]["roll"], row
            else:
                assert actual == plate, row
            assert row["outputs"] == [dict(name="iron-plate", quality=actual, count=1)], row

    for force, progress in forces.items():
        pair(force, "rare", "rare", "rare", "rare")
        pair(force, "roll", "normal", "normal", None)
        if force == "revoked":
            pair(force, "retained", "rare", "rare", "rare")
        else:
            pair(force, "plain", "normal", "normal", "normal")
            pair(force, "device", "normal", "normal", "normal")
            pair(force, "normal-only", "normal", "normal", "normal", selectable=False)
            pair(force, "forced", "rare", "rare", "normal", selectable=False)
            pair(force, "fixed", "normal", "rare", "normal", selectable=False)
            pair(force, "override", "rare", "rare", "rare")
        print(f"{force} produced rare plate in both machines, normal +100% roll {progress['roll']}")
    assert not trials, trials.keys()


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--factorio", type=Path)
    mode.add_argument("--existing", type=Path, help="Recheck a previous recording without starting Factorio")
    parser.add_argument("--work", type=Path, help="New private directory for the game")
    args = parser.parse_args()
    if bool(args.factorio) != bool(args.work):
        parser.error("Use --factorio with --work, or --existing alone")
    root = (args.work or args.existing).resolve()
    if args.factorio:
        if root.is_relative_to(args.factorio.resolve(strict=True).parents[2]) or root.is_relative_to(HERE):
            parser.error("Choose a new working directory outside the game and test sources")
        lab = Game(args.factorio, "quality", [HERE / "quality"], quality=True, work=root)
        lab.simulate(110)
    check(json.loads((root / "write-data/script-output/quality.json").read_bytes()))
