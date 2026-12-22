"""Create a self-contained, non-square multi-input test mod and orders."""

import argparse
import json
from pathlib import Path

from fixtures import extend


def build(dest: Path) -> None:
    extend(dest, "corners.lua")

    for shape in ("narrow", "flat", "large"):
        for key, modes, rates in (
            (shape, ("plain", "close", "offset"), (30, 90, 180)),
            ("high-" + shape, ("high",), (30, 90, 180)),
            ("peak-" + shape, ("peak",), (198, 245, 300, 375)),
        ):
            orders = [order(shape, mode, rpm) for mode in modes for rpm in rates]
            matrix = {
                "platform_tile": "lab-dark-1",
                "enable_recipes": True,
                "belt": "express-transport-belt",
                "pole": "medium-electric-pole",
                "inserter": "fast-inserter",
                "auto_plan": {
                    "free_items": [
                        "iron-plate", "copper-plate", "stone", "copper-cable", "coal",
                        "stone-brick", "radar", "concrete", "steel-plate", "sulfur", "battery",
                    ],
                    "machine_preferences": [f"rho-{shape}-mill"],
                    "demands": orders,
                },
            }
            path = dest / f"rho-{key}.json"
            path.write_text(json.dumps(matrix, indent=2) + "\n", encoding="utf-8")


def order(shape: str, mode: str, rpm: int) -> dict:
    job = {
        "id": f"{mode}-{shape}-{rpm}",
        "targets": {f"rho-{shape}-panel": rpm / 60},
    }
    if mode != "plain":
        dense = mode in ("high", "peak")
        job["beacon"] = {
            "name": "beacon" if dense else f"rho-{mode}",
            "module": "speed-module-3",
            "strategy": (
                "dual-column-sandwich" if dense else "sparse-beacons-dense-machines"
            ),
        }
    return job


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dest", type=Path, help="new mod directory")
    build(parser.parse_args().dest)
