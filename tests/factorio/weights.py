"""Compare the Rust item weight calculation with a live, isolated Factorio 2.1 installation."""
import argparse
import json
import os
from pathlib import Path
import subprocess

from sandbox import Game, HERE, ROOT


def check(game, name, *, quality=False, space_age=False):
    lab = Game(game, "weight-" + name, [HERE / "weights"], quality=quality, space_age=space_age)
    lab.simulate(3)
    mods = json.loads((lab.output / "weight-mods.json").read_bytes())
    if mods["quality"] != (quality or space_age) or mods["space_age"] != space_age:
        raise RuntimeError(f"Unexpected official mods for {name}: {mods}")
    path = lab.output / "weights.json"
    weights = json.loads(path.read_bytes())
    if not isinstance(weights, dict) or "iron-plate" not in weights:
        raise RuntimeError("Missing item weights")
    result = subprocess.run(
        ["cargo", "test", "--locked", "-p", "metatorio-data", "--test", "item_weight",
         "game_export_matches_all_item_weights", "--", "--ignored", "--exact", "--nocapture"],
        env=dict(os.environ, METATORIO_WEIGHT_REFERENCE_DUMP=str(lab.dump),
                 METATORIO_WEIGHT_REFERENCE_WEIGHTS=str(path)),
        cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600,
    )
    if result.returncode or f"Compared {len(weights)} game item weights".encode() not in result.stdout:
        raise RuntimeError(result.stdout.decode("utf-8", "replace"))
    print(f"{name} {mods['base']} matched {len(weights)} items", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", type=Path, required=True)
    parser.add_argument("--extended", action="store_true", help="also check Quality and Space Age")
    args = parser.parse_args()
    check(args.game, "base")
    if args.extended:
        check(args.game, "quality", quality=True)
        check(args.game, "space-age", space_age=True)
