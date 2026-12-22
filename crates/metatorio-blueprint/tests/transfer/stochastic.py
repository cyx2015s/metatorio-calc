"""Build isolated random variants of the transfer test mod and its orders."""

import argparse
import json
import shutil
from pathlib import Path

SOURCE = Path(__file__).resolve().parent
MOD = "metatorio-pack-test_0.1.0"

# Use the same nine outlets. Four pairs share one roll across the entire
# craft. The ninth product is certain, hence exactly five items per craft.
EXCLUSIVE = """
for i = 1, 8 do
  local lo = (i - 1) % 2 / 2
  screen.results[i].shared_probability = {min = lo, max = lo + 0.5}
end
"""
INDEPENDENT = """
for _, output in ipairs(screen.results) do
  output.independent_probability = 0.5
end
"""


def build(dest: Path, exclusive: bool) -> None:
    dest.mkdir(parents=True, exist_ok=False)
    shutil.copyfile(SOURCE / "mod-list.json", dest / "mod-list.json")
    shutil.copytree(SOURCE / MOD, dest / MOD)
    with (dest / MOD / "data-final-fixes.lua").open("a", encoding="utf-8") as script:
        script.write('\nlocal screen = data.raw.recipe["delta-screen"]\n')
        script.write("screen.energy_required = 0.25\n")
        script.write(EXCLUSIVE if exclusive else INDEPENDENT)

    for matrix, rates in (
        ("sieve-wet-plain", range(1, 8)),
        ("sieve-wet", (1, 2, 3, 4, 6, 8, 12, 16)),
    ):
        file = matrix + ".json"
        case = json.loads((SOURCE / file).read_text(encoding="utf-8"))
        plan = case["auto_plan"]
        patterns = plan["demands"][:2]
        plan["demands"] = [
            dict(row, id=f"{row['id'].split('-')[0]}-{rate}", targets={"delta-salt": rate})
            for rate in rates
            for row in patterns
        ]
        (dest / file).write_text(json.dumps(case, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dest", type=Path, help="new mod directory")
    parser.add_argument("--exclusive", action="store_true", help="paired, mutually exclusive outcomes")
    args = parser.parse_args()
    build(args.dest, args.exclusive)
