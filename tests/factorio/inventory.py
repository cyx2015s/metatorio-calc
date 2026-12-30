"""Compare recipe selection and expansion to completed crafts in a private map."""
import argparse
import os
from pathlib import Path
import subprocess
from sandbox import Game, HERE, ROOT


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--factorio", type=Path)
    mode.add_argument("--existing", type=Path, help="recording folder from a previous run")
    args = parser.parse_args()
    if args.factorio:
        lab = Game(args.factorio, "inventory", [HERE / "inventory"])
        lab.simulate(160)
        work = lab.work
    else:
        work = args.existing.resolve(strict=True)
    subprocess.run([
        "cargo", "test", "--locked", "-p", "metatorio-runtime",
        "--no-default-features", "--features", "highs", "--test", "machine_categories",
        "inventory::completed_crafts", "--", "--ignored", "--exact", "--nocapture",
    ], env=dict(os.environ, METATORIO_INVENTORY=str(work / "write-data/script-output")),
       cwd=ROOT, check=True)
