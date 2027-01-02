"""Check SE exports on a new map. Supply only trusted, versioned mod archives."""
import argparse
import json
import shutil
from sandbox import Game, HERE, ROOT
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--factorio", type=Path, required=True)
    parser.add_argument("archives", nargs="+", type=Path)
    args = parser.parse_args()
    exporter = ROOT / "plugins/space-exploration/metatorio-se_0.1.0"
    lab = Game(args.factorio, "se", [exporter], archives=args.archives)
    scenario = lab.output.parent / "scenarios/metatorio-se-check"
    scenario.mkdir(parents=True)
    shutil.copyfile(HERE / "se/control.lua", scenario / "control.lua")
    lab.factorio("--test-scenario", scenario.name, "--map-gen-seed", "177")
    known, all_zones = [json.loads((lab.output / name).read_bytes())
                        for name in ("known.json", "all.json")]
    assert all(z["discovered"] for z in known["zones"])
    visible = {z["id"] for z in known["zones"]}
    def restrict(z):
        row = z.copy()
        jumps = [i for i in row.pop("jumps", []) if i in visible]
        if jumps:
            row["jumps"] = jumps
        return row
    assert known["zones"] == [restrict(z) for z in all_zones["zones"] if z["discovered"]]
    assert any(z.get("jumps") for z in known["zones"])
    assert any(z["kind"] == "planet" and z.get("home") for z in known["zones"])
    assert any(z.get("parent") for z in known["zones"] if z["kind"] == "orbit")
    assert len({z["id"] for z in all_zones["zones"]}) == len(all_zones["zones"])
    linked = json.loads((lab.output / "linked.json").read_bytes())
    stops = [z for z in linked["zones"] if 263 in z.get("links", [])]
    assert len(stops) == 2 and any(z.get("surface")==1 for z in stops)
    beam = json.loads((lab.output / "beam.json").read_bytes())
    assert len(beam) == 2 and all(v > 0 for v in beam.values())
    print("Measured one-second draw in J", beam)
    print("SE", known["se"], "known", len(known["zones"]), "total", len(all_zones["zones"]))


if __name__ == "__main__":
    main()
