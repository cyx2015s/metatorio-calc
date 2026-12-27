"""Run an opt-in, offline Factorio 2.1 integration test in an isolated directory.

Usage: python tests/factorio/profiles.py --game /path/to/factorio --cli /path/to/metatorio-headless
Requires Python 3.10+. No third-party Python packages or existing saves.
"""
import argparse
import json
from pathlib import Path

from sandbox import Game, HERE, ROOT, write


def fixture(context, recipe):
    def name(id_):
        return {"id": id_, "quality": "normal"}

    def item(id_):
        return {"Item": name(id_)}

    return {"schema_version": 2, "projects": [{
        "id": 1, "context_id": context, "settings": {"all_accessible": True},
        "factories": [{
            "id": 2, "strict_source": True,
            "mechanics": [{"id": 3, "enabled": True, "mechanic": {
                "type": "recipe", "recipe": name(recipe), "machine": name("assembling-machine-2")
            }}],
            "targets": [{"id": 4, "flow": item("iron-gear-wheel"), "amount": 6}],
            "external_inputs": [
                {"id": 5, "flow": item("iron-plate"), "penalty": 1},
                {"id": 6, "flow": "Electricity", "penalty": 0},
            ]
        }]
    }]}


def verify(game, cli):
    lab = Game(game, "profile-lab", [
        ROOT / "example/extensions/factorio-bridge/metatorio-export_0.1.0",
        ROOT / "example/extensions/recipe-permit/metatorio-permit_0.1.0",
        HERE / "metatorio-wire_0.1.0",
        HERE / "metatorio-gears_0.1.0"
    ])
    work, dump = lab.work, lab.dump

    def tool(label, *args, reject=None):
        result = lab.run([cli, *args], label)
        if reject is None:
            if result.returncode:
                raise RuntimeError(result.stderr.decode("utf-8", "replace"))
            return json.loads(result.stdout)
        assert result.returncode and reject in result.stderr.decode("utf-8"), (label, result.stderr)

    original = tool("original", "profile", dump)
    base = original["context_id"]
    assert original["profile"] is None and len(base) == 16
    # The base ID becomes test input in the runtime stage only.
    (lab.mods / "metatorio-gears_0.1.0/fixture.lua").write_text(f'return "{base}"\n', encoding="utf-8")
    lab.simulate(6)
    exports = lab.output / "metatorio"
    permit = ["profile", dump, "--capture", exports / "permit.json",
              "--compiler", ROOT / "example/extensions/recipe-permit/profile.json"]
    original_permit, = tool("permission", *permit)["fields"]
    assert original_permit["captured"] == "no" and original_permit["field"]["label"] == "iron-gear-wheel"
    allowed = work / "permission-dump.json"
    receipt = tool("permission-edit", *permit, "--set", "metatorio-permit/permission=yes", "--output", allowed)
    assert receipt["profile"]["selections"][0]["enabled_recipes"] == ["iron-gear-wheel"]
    assert json.loads(allowed.read_bytes())["recipe"]["iron-gear-wheel"]["enabled"] is True
    errors = json.loads((exports / "rejections.json").read_bytes())
    assert set(errors) == {"missing", "omitted", "duplicate", "wrong_interface", "estimated",
                           "wrong", "gap", "none", "ambiguous", "wire"}
    for name, message in (("conflict", "多个选择"), ("unknown", "unlock")):
        dest = work / f"{name}-invalid.json"
        tool(name, "profile", dump, "--rules", exports / f"{name}.json",
             "--output", dest, reject=message)
        assert not dest.exists()

    request = work / "query.json"
    write(request, {
        "project": 1, "scope": {"factory": 2}, "candidates": False,
        "query": {"frontier": {"x": "machines", "y": "external-cost", "budgets": [],
                               "budget": 12, "tolerance": 1e-6}}
    })
    contexts = set()
    for force, chosen, iron in (("player", "metatorio-dense", 9), ("workshop", "metatorio-coarse", 18)):
        dest = work / f"{force}-dump.json"
        receipt = tool(force, "profile", dump, "--rules", exports / f"{force}.json", "--output", dest)
        assert receipt == tool(f"{force}-reopen", "profile", dest)
        context, rules = receipt["context_id"], receipt["profile"]
        assert context != base and rules["base_context"] == base and rules["force"] == force
        assert rules["selections"][0]["choice"] == chosen
        assert rules["selections"][1]["choice"] == "fine"
        contexts.add(context)
        factory = work / f"{force}.metatorio"
        write(factory, fixture(context, chosen))
        report = tool(f"{force}-solve", "analyze", factory, "--dump", dest, "--request", request)
        points = report["report"]["result"]["frontier"]["points"]
        assert len(points) == 1
        p = points[0]
        assert abs(p["x"] - 4) < 1e-7 and abs(p["y"] - iron) < 1e-7, p
        print(f'{force}  {context}  {chosen}  machines={p["x"]}  iron/s={p["y"]}')
        stale = work / f"{force}-old.metatorio"
        write(stale, fixture(context, "iron-gear-wheel"))
        tool(f"{force}-stale", "analyze", stale, "--dump", dest, "--request", request,
             reject="iron-gear-wheel")
    assert len(contexts) == 2 and original == tool("unchanged", "profile", dump)
    print(f"OK  base={base}  {rules['revision']}  game rejections={len(errors)}")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all checks are active")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", required=True, type=Path)
    parser.add_argument("--cli", required=True, type=Path)
    args = parser.parse_args()
    verify(args.game.resolve(strict=True), args.cli.resolve(strict=True))
