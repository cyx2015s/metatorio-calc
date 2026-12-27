"""Opt-in check of power, input fuel and emissions at full load on two grids."""
import json
import math
from pathlib import Path
import sys

from sandbox import Game, HERE


def main(executable):
    game = Game(executable, "burner", [HERE / "burner"], quality=True)
    game.simulate(3965)
    records = json.loads((game.output / "burner.json").read_bytes())
    for quality, factor in [("normal", 1.0), ("rare", 1.6), ("limited", 0.5), ("limited_rare", 0.8)]:
        start, end = (records[quality][field] for field in ("start", "finish"))
        fuel = (start["pieces"] - end["pieces"]) * 1.2e6 + start["remaining"] - end["remaining"]
        output = end["output"] - start["output"]
        pollution = end["pollution"] - start["pollution"]
        # Quality multipliers are single precision in the simulation.
        for actual, normal in zip((output, fuel, pollution), (7.2e6, 3.6e6, 60)):
            assert math.isclose(actual, normal * factor, rel_tol=1e-7), (quality, actual, normal)
        print(f"{quality:7}  {output/60:.3f} W output  {fuel/60:.3f} W input  {pollution:.6f} pollution/min")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
