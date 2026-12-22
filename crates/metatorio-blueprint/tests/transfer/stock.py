"""Test imports that can hatch, with one or two simultaneous consumers."""

import argparse
import json
from pathlib import Path

from fixtures import extend


def build(dest: Path) -> None:
    extend(dest, "stock.lua")
    for shape in ("short", "wide"):
        tag = f"kappa-{shape}"
        orders = []
        for rpm in (30, 90, 180):
            for kind in ("film", "roll", "two"):
                outputs = ("film", "roll") if kind == "two" else (kind,)
                orders.append({
                    "id": f"{tag}-{kind}-{rpm}",
                    "targets": {f"{tag}-{p}": rpm / (60 * len(outputs)) for p in outputs},
                })
        matrix = {
            "platform_tile": "lab-dark-1",
            "enable_recipes": True,
            "belt": "express-transport-belt",
            "pole": "medium-electric-pole",
            "inserter": "fast-inserter",
            "auto_plan": {
                "free_items": [
                    "iron-plate", "copper-plate", "stone", "coal", "steel-plate", f"{tag}-capsule",
                ],
                "machine_preferences": [f"{tag}-mill"],
                "demands": orders,
            },
        }
        (dest / f"{tag}.json").write_text(json.dumps(matrix, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dest", type=Path, help="new mod directory")
    build(parser.parse_args().dest)
