"""Test imports that can hatch, with one or two simultaneous consumers."""

import argparse
import json
from pathlib import Path

from fixtures import SOURCE, stage


def orders_for(tag: str) -> list[dict]:
    if tag.startswith("kappa-"):
        orders = []
        for rpm in (30, 90, 180):
            for kind in ("film", "roll", "two"):
                outputs = ("film", "roll") if kind == "two" else (kind,)
                orders.append({
                    "id": f"{tag}-{kind}-{rpm}",
                    "targets": {f"{tag}-{p}": rpm / (60 * len(outputs)) for p in outputs},
                })
        return orders
    # Different crafting times and unequal demand on the two legs.
    return [
        {"id": f"{tag}-{label}", "targets": {
            f"{tag}-{k}": v for k, v in (("film", film), ("roll", roll)) if v
        }}
        for label, film, roll in (
            ("solo", 0.5, 0), ("skew", 0.25, 0.5), ("heavy", 0.5, 1),
            ("bulk", 1.5, 0), ("more", 1, 0.375),
        )
    ]


def build(dest: Path, variants: bool = False) -> None:
    script = (SOURCE / "stock.lua").read_text(encoding="utf-8")
    belts = dict.fromkeys(("kappa-short", "kappa-wide"), "express-transport-belt")
    if variants:
        script += (SOURCE / "stock_variants.lua").read_text(encoding="utf-8")
        belts = {"delta-cold": "fast-transport-belt", "xi-tall": "turbo-transport-belt"}
    stage(dest, script)
    for tag, belt in belts.items():
        matrix = {
            "platform_tile": "lab-dark-1",
            "enable_recipes": True,
            "belt": belt,
            "pole": "medium-electric-pole",
            "inserter": "fast-inserter",
            "auto_plan": {
                "free_items": [
                    "iron-plate", "copper-plate", "stone", "coal", "steel-plate", f"{tag}-capsule",
                ],
                "machine_preferences": [f"{tag}-mill"],
                "demands": orders_for(tag),
            },
        }
        (dest / f"{tag}.json").write_text(json.dumps(matrix, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dest", type=Path, help="new mod directory")
    parser.add_argument("--variants", action="store_true", help="use asymmetric stress orders")
    args = parser.parse_args()
    build(args.dest, args.variants)
