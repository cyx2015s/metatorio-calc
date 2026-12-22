"""Build an isolated mod and six matrices for non-square beacon layouts."""

import argparse
import json
import shutil
from pathlib import Path

SOURCE = Path(__file__).resolve().parent
MOD = "metatorio-pack-test_0.1.0"


def build(dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=False)
    shutil.copyfile(SOURCE / "mod-list.json", dest / "mod-list.json")
    shutil.copytree(SOURCE / MOD, dest / MOD)
    with (dest / MOD / "data-final-fixes.lua").open("a", encoding="utf-8") as script:
        script.write("\n" + (SOURCE / "towers.lua").read_text(encoding="utf-8"))

    for beacon in ("thin", "wide", "low"):
        for size, rates in (("small", (2, 5, 9)), ("large", (16, 29, 60))):
            orders = []
            for product in ("joint", "dial", "plate"):
                strategy = "single-column-dense" if product == "plate" else "dual-column-sandwich"
                for rate in rates:
                    orders.append({
                        "id": f"{beacon}-{product}-{rate}",
                        "targets": {f"theta-{product}": rate},
                        "beacon": {
                            "name": f"theta-{beacon}",
                            "module": "speed-module-3",
                            "strategy": strategy,
                        },
                    })
            matrix = {
                "platform_tile": "lab-dark-1",
                "enable_recipes": True,
                "belt": "turbo-transport-belt",
                "pole": "medium-electric-pole",
                "inserter": "fast-inserter",
                "auto_plan": {
                    "free_items": ["iron-plate", "copper-plate", "steel-plate"],
                    "machine_preferences": ["theta-press"],
                    "demands": orders,
                },
            }
            path = dest / f"tower-{beacon}-{size}.json"
            path.write_text(json.dumps(matrix, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dest", type=Path, help="new mod directory")
    build(parser.parse_args().dest)
