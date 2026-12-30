"""Exercise all Py AlienLife 3.1.9 TURD choices on a disposable Factorio map.

python tests/factorio/turd.py --headless CLI --factorio GAME --mods MODS [--work NEW] [--cycles]
python tests/factorio/turd.py --headless CLI --existing SCRIPT_OUTPUT [--cycles] [--package DIR] [--derived NEW]

Both modes compare compiled rules with actual per-force observations. Optionally
use --derived in either mode to materialize the 11 supported dumps for Rust tests.
The game, mod ZIPs and headless executable must already be installed or built.
"""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from sandbox import Game, HERE, ROOT

PY = ROOT / "example/extensions/py-turd"
COMPILER = PY / "profile.json"
PROVIDER = "metatorio-py-turd"
PACKAGES = [ROOT / "example/extensions/factorio-bridge/metatorio-export_0.1.0",
            PY / "metatorio-py-turd_0.1.0", HERE / "turd"]
VERSIONS = {
    "cargo-bays-and-unloaders": "1.0.2", "enable-all-feature-flags": "1.1.0",
    "pyalienlife": "3.1.9", "pyalienlifegraphics": "3.1.1",
    "pyalienlifegraphics2": "3.1.0", "pyalienlifegraphics3": "3.1.0",
    "pyalternativeenergy": "3.2.12", "pyalternativeenergygraphics": "3.1.1",
    "pycoalprocessing": "3.1.9", "pycoalprocessinggraphics": "3.1.1",
    "pyfusionenergy": "3.1.6", "pyfusionenergygraphics": "3.1.1",
    "pyhightech": "3.1.5", "pyhightechgraphics": "3.1.1",
    "pyindustry": "3.1.6", "pyindustrygraphics": "3.1.1",
    "pymodpack": "3.1.0", "pypostprocessing": "3.1.8",
    "pypetroleumhandling": "3.1.5", "pypetroleumhandlinggraphics": "3.1.1",
    "pyrawores": "3.1.4", "pyraworesgraphics": "3.1.1",
}
PATHS = ("path1", "path2", "path3", "path4", "extra-drones")
CASES = (*PATHS, "unresearched", "unselected", "latent", "reset",
         "conflict-nc", "conflict-respiratory", "conflict-late")

# One full-load machine per line on path1. Use whole batches so a bonus
# craft and fractional fuel consumption can be measured independently.
LINES = (
    # Speed 2, 15 s recipe, 1 kW from a 1.2 MJ egg.
    dict(recipe="sea-sponge-sprouts", place="bio-reactor-mk01", machine="advanced-bio-reactor-mk01-turd1",
         ingredient="sea-sponge", product="sea-sponge-sprouts", seconds=120, consumed=16, produced=32,
         fuel="xeno-egg", fuel_per_second=1/1200, speed=2),
    dict(recipe="aeroorgan-buffed", machine="slaughterhouse-mk01",
         ingredient="guts-numal", product="aeroorgan", seconds=120, consumed=3, produced=9,
         watts=300_000 + 10_000, speed=1),
    # Booster grants 10% productivity and +2000% active power. Drain is unchanged.
    dict(recipe="format-neuromorphic-chip", machine="data-array", unlock="neuro-electronics-mk02",
         ingredient="empty-neuromorphic-chip", product="neuromorphic-chip", seconds=100, consumed=10, produced=11,
         watts=21 * 1_200_000 + 40_000, speed=1, productivity=.1, consumption=20,
         beacons=[dict(name="hidden-beacon-turd", module="booster-module", count=1)]),
)


def profile(cli, dump, *args, reject=False):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("METATORIO_")}
    run = subprocess.run([cli, "profile", dump, *args], env=env, stdin=subprocess.DEVNULL,
                         capture_output=True, timeout=300)
    if reject:
        assert run.returncode == 1 and not run.stdout, "extra-drones must fail closed"
        error = json.loads(run.stderr.splitlines()[-1])
        assert error["code"] == "profile-error" and "extra-drones" in error["message"], error
        return None
    if run.returncode:
        raise RuntimeError(run.stderr.decode("utf-8", "replace")[-2400:])
    return json.loads(run.stdout)


def capture(args):
    mods = args.mods.resolve(strict=True)
    archives = [mods / f"{name}_{version}.zip" for name, version in VERSIONS.items()]
    for archive in archives:
        if not archive.is_file() or archive.resolve().parent != mods:
            raise ValueError(f"Missing local test archive: {archive}")
    packages = PACKAGES.copy()
    if args.package:
        archives.extend(args.package / "mods" / (p.name + ".zip") for p in packages[:2])
        packages = packages[2:]
    if args.paired_frequencies:
        packages.append(HERE / "turd/paired")
    lab = Game(args.factorio, "turd", packages, work=args.work, archives=archives, timeout=900)
    base = fingerprint(args.headless, lab.dump)
    driver = lab.mods / "metatorio-turd-test_0.1.0/control.lua"
    text = driver.read_text(encoding="utf-8")
    # Send only the experiment setup. Py performs any substitutions and
    # installs its own effects. Expected outcomes stay outside the game.
    lines = [dict(place=line.get("place", line["machine"]), recipe=line["recipe"], seconds=line["seconds"],
                  **{k: line[k] for k in ("fuel", "unlock") if k in line}) for line in LINES]
    setup = json.dumps(lines) if args.cycles else ""
    assert text.count("LOCAL_DUMP_ID") == text.count("LOCAL_CYCLE_LINES") == 1 and "]==]" not in setup
    driver.write_text(text.replace("LOCAL_DUMP_ID", base).replace("LOCAL_CYCLE_LINES", setup), encoding="utf-8")
    lab.simulate(400 + 60 * max(line["seconds"] for line in lines) if args.cycles else 8)
    sample = json.loads((lab.output / "turd/oracle.json").read_bytes())
    assert sample["interference"]["future"] is not args.paired_frequencies
    assert (lab.output / "turd/cycles.json").is_file() == args.cycles
    return lab.output, base


def fingerprint(cli, dump):
    result = profile(cli, dump)
    assert result["profile"] is None, "the matrix requires an unmodified base dump"
    return result["context_id"]


def unique(items):
    result = set(items)
    assert len(result) == len(items), "unexpected duplicate"
    return result


def mapping(pairs):
    result = dict(pairs)
    assert len(result) == len(pairs), "multiple results for a single key"
    return result


def contributions(rules):
    """The same stable ID addresses a selection and its editable field."""
    rows = mapping([(s["source"].removeprefix(PROVIDER + "/"), s) for s in rules["selections"]])
    assert "choices" in rows
    for master, row in rows.items():
        assert row["source"] == f"{PROVIDER}/{master}"
        assert not row["recipe_replacements"] and not row["machine_base_effects"]
        if master != "choices":
            assert row["choice"] == rules["authoring"]["values"][row["source"]] != "@none"
            assert not any(row.get(k) for k in ("disabled_recipes", "reserved_modules", "reserved_beacons",
                                                 "beacon_channels", "disable_beacons"))
        # A target's enablement and every sibling alias belong together.
        enabled = unique(row.get("enabled_recipes", []))
        assert all(x["to"] in enabled for x in row.get("recipe_substitutions", []))
    return rows


def physical(rules):
    """Compare the complete projection, without letting duplicate effects collapse."""
    merged = {}
    for row in contributions(rules).values():
        for key, values in row.items():
            if key == "beacon_channels":
                assert key not in merged
                merged[key] = values
            elif key not in ("source", "choice"):
                merged.setdefault(key, []).extend(values)
    identity = {"recipe_substitutions": "from", "machine_replacements": "from", "scripted_beacons": "machine"}
    for key, values in merged.items():
        if key == "beacon_channels":
            continue
        field = identity.get(key)
        unique([v[field] if field else v for v in values])
        values.sort(key=lambda v: v[field] if field else v)
    unique(merged.get("enabled_recipes", []) + merged.get("disabled_recipes", []) +
           [x["from"] for x in merged.get("recipe_substitutions", [])])
    return merged


def compare(actual, expected, title):
    if actual != expected:
        for key in sorted(actual.keys() | expected.keys()):
            if key not in actual or key not in expected or actual[key] != expected[key]:
                raise AssertionError(f"{title} {key}: {actual.get(key)} != {expected.get(key)}")


def observe(payload, oracle, recipe_ids):
    """Check the collector against independent force reads, before compiling."""
    masters = payload["masters"]
    assert len(masters) == 60 and all(m["exists"] for m in masters.values())
    assert unique(oracle["researched"]) == {k for k, m in masters.items() if m["researched"]}
    assert all(m["reported"] == m["researched"] for m in masters.values())
    selected = {k: m["selected"] for k, m in masters.items() if m["selected"]}
    compare(selected, oracle["selected"] or {}, "selected")
    enabled = dict(zip(recipe_ids, oracle["enabled"], strict=True))
    assert set(enabled.values()) <= {"0", "1"}
    compare(payload["recipes"], {r: {"exists": True, "enabled": bit == "1"}
                                 for r, bit in enabled.items()}, "force.recipes")
    assert len(payload["machines"]) == 240 and all(payload["machines"].values())
    return {name for name, bit in enabled.items() if bit == "1"}


def check_choices(rules, data, payload):
    assert rules["version"] == 2
    for key in ("save", "force", "revision", "base_context"):
        assert rules[key] == data[key], key
    replay = rules["authoring"]
    assert set(replay["compilers"]) == {PROVIDER}
    assert json.loads(replay["capture"]) == data
    expected = {k: m["selected"] or "@none" for k, m in payload["masters"].items()}
    rows = contributions(rules)
    # Only the full selection paths guarantee an attributable effect per
    # master. Shared unlocks, locked groups and residual mappings need not.
    if data["force"] in PATHS:
        compare({k: r["choice"] for k, r in rows.items() if k != "choices"},
                {k: v for k, v in expected.items() if v != "@none"},
                f'{data["force"]} rule source')
    expected.update({"@scope": "force", "@risk": "strict", "@first/numal": "@observed",
                     "@first/zungror": "@observed"})
    compare(replay["values"], {f"{PROVIDER}/{k}": v for k, v in expected.items()}, "choice")
    assert rows["choices"]["choice"] == "force"
    for master, source in rows.items():
        if master == "choices":
            continue
        effects = payload["masters"][master]["choices"][source["choice"]]
        recipes = {e["new"] for e in effects if e["type"] == "recipe-replacement"}
        unlocks = {e["recipe"] for e in effects if e["type"] == "unlock-recipe"
                   and not e.get("also_unlocked_by_techs")}
        assert {r["to"] for r in source.get("recipe_substitutions", [])} <= recipes
        assert set(source.get("enabled_recipes", [])) <= recipes | unlocks
        assert {r["to"] for r in source.get("machine_replacements", [])} == {
            e["new"] for e in effects if e["type"] == "machine-replacement"}
        assert {b["machine"] for b in source.get("scripted_beacons", [])} == {
            machine for e in effects if e["type"] == "module-effects" for machine in e["modules"]}
    return physical(rules)


def check_effects(selection, payload, active):
    # Derive expected membership from the entire definition table. Neither a
    # disabled sibling nor a locked recipe may acquire a producer by accident.
    families, modules, machines = {}, {}, {}
    for master in payload["masters"].values():
        for choice, effects in master["choices"].items():
            for effect in effects:
                kind = effect["type"]
                if kind == "recipe-replacement":
                    old = effect["old"]
                    families.setdefault(old, {old}).add(effect["new"])
                elif choice == master["selected"]:
                    if kind == "machine-replacement":
                        assert effect["old"] not in machines
                        machines[effect["old"]] = effect["new"]
                    elif kind == "module-effects":
                        assert effect["modules"].keys() == master["entities"].keys()
                        for machine, item in effect["modules"].items():
                            assert machine not in modules
                            assert payload["unlocked_modules"][machine] == choice + "-module"
                            assert item["name"] in payload["turd_modules"]
                            modules[machine] = item

    # A substitution is only valid with one enabled member. In particular the
    # real unresearched zipir group has TWO, and some dormant groups have none.
    replaced = {}
    for family in families.values():
        live = family & active
        if len(live) == 1:
            target, = live
            replaced.update({name: target for name in family - live})
    actual = mapping([(x["from"], x["to"]) for x in selection.get("recipe_substitutions", [])])
    compare(actual, replaced, "recipe substitutions")
    enabled = unique(selection.get("enabled_recipes", []))
    disabled = unique(selection.get("disabled_recipes", []))
    assert enabled == active, sorted(enabled ^ active)[:10]
    unavailable = payload["recipes"].keys() - active - replaced.keys()
    assert disabled == unavailable, sorted(disabled ^ unavailable)[:10]

    fp = payload["fp"]
    compare(machines, payload["machine_replacements"] or {}, "active machines")
    actual = mapping([(x["from"], x["to"]) for x in selection["machine_replacements"]])
    compare(actual, fp["machine_substitutions"]["substitutions"], "machine substitutions")
    assert len(actual) == 25 and all(actual[k] == v for k, v in machines.items())
    assert payload["hidden_beacon"] == "hidden-beacon-turd"
    assert selection["reserved_beacons"] == ["hidden-beacon-turd"]
    assert len(payload["turd_modules"]) == 131
    assert unique(selection["reserved_modules"]) == payload["turd_modules"].keys()
    assert modules.keys() == set(payload["unlocked_modules"])
    compare({k: v["effects"] for k, v in modules.items()}, fp["machine_effects"]["effects"] or {}, "effects")
    beacons = mapping([(b["machine"], b) for b in selection.get("scripted_beacons", [])])
    assert beacons.keys() == modules.keys()
    for name, b in beacons.items():
        assert b["beacon"] == "hidden-beacon-turd" and b["module"] == modules[name]["name"], name
        assert {k: v for k, v in b["observed"].items() if v} == modules[name]["effects"], name


def check_interference(test):
    future = test["future"]
    assert type(future) is bool
    # Py 3.1.9 uses shared AM *or* FM in the default mode, and only an
    # identical frequency pair in the alternative startup mode.
    expected = {
        "same": ("beacon-AM1-FM1", True),
        "am": ("beacon-AM1-FM2", future),
        "fm": ("beacon-AM2-FM1", future),
        "different": ("beacon-AM2-FM2", False),
        "exempt": ("beacon-AM1-FM1", False),
        "reverse": ("beacon-AM1-FM1", True),
    }
    single = {"beacons": ["beacon-AM1-FM1"], "disabled": False}
    special = {"no-effects": ("assembling-machine-1", 0),
               "empty-effects": ("assembling-machine-2", "nil"),
               "default-effects": ("electric-furnace", "nil"),
               "no-slots": ("ground-borer", None)}
    assert test["cases"].keys() == expected.keys() | special.keys()
    for key, (second, disabled) in expected.items():
        state = test["cases"][key]
        receiver = "fawogae-plantation-mk01" if key == "exempt" else "compost-plant-mk01"
        assert state["receiver"] == receiver, (key, state)
        if key != "reverse":
            assert state["first"] == single, (key, state)
        both = state["both"]
        assert both["beacons"] == ["beacon-AM1-FM1", second], (key, state)
        assert both["disabled"] is disabled, (key, state)
        assert state["after"] == single, (key, state)

    for key, (machine, count) in special.items():
        observation = test["cases"][key]
        assert observation["receiver"] == machine
        assert observation.get("slots", 0) == 0
        assert observation["receives"] == (key != "no-effects")
        assert any(observation["effects"].values()) == (key in ("no-slots", "no-effects"))
        for stage, placed in (("first", 1), ("both", 2), ("after", 1)):
            assert observation[stage] == {
                "placed": placed, "received": placed if count is None else count,
                "disabled": count is None and placed == 2,
            }, observation


def check_channels(sample, captured, policy):
    channels = policy["channels"]
    exempt = unique(policy["exempt"])
    assert channels.keys() == captured["towers"].keys() and len(channels) == 50
    assert exempt == captured["exempt"].keys()
    for name, ids in channels.items():
        am, fm = name.split("-")[-2:]
        assert unique(ids) == ({am, fm} if sample["future"] else {f"{am}-{fm}"}), name
    # Replay the exported restriction against the physical towers seen by the
    # receiver. Neither installation order nor absent receivers are LP inputs.
    for key in ("same", "am", "fm", "different", "exempt", "reverse"):
        case = sample["cases"][key]
        left, right = case["both"]["beacons"]
        overlap = set(channels[left]).intersection(channels[right])
        stop = case["receiver"] not in exempt and bool(overlap)
        assert stop is case["both"]["disabled"], (key, case, overlap)


def check_oracle(oracle):
    assert "interference" in oracle and "blueprint_ghosts" in oracle, "Regenerate the game capture"
    assert oracle["translations"] == 60 + 2 * 182
    check_interference(oracle["interference"])
    assert oracle["blueprint_ghosts"] == {
        "unselected": ["generator-1"], "path1": ["generator-1-turd"]
    }, oracle["blueprint_ghosts"]
    cases = oracle["cases"]
    assert set(cases) == set(CASES) and len(unique(oracle["recipes"])) == 1241
    assert not cases["unresearched"]["researched"] and not cases["unselected"]["selected"]
    assert all(len(cases[k]["researched"]) == 60 for k in CASES if k != "unresearched")
    assert cases["reset"]["before_reset"] == "gs" and not cases["reset"]["selected"]
    assert cases["reset"]["enabled"] == cases["unselected"]["enabled"]
    assert cases["extra-drones"]["selected"] == {"bhoddos-upgrade": "extra-drones"}
    assert [len(cases[k]["selected"]) for k in PATHS] == [60, 59, 60, 2, 1]
    enabled = {k: {r for r, b in zip(oracle["recipes"], v["enabled"], strict=True) if b == "1"}
               for k, v in cases.items()}
    assert enabled["latent"] == {"full-render-vrauks-lard"}
    assert {"zipir1-pyvoid", "zipir1-pyvoid-hatchery"} <= enabled["unresearched"]
    for case in ("conflict-nc", "conflict-respiratory", "conflict-late"):
        assert cases[case]["selected"] == {"numal-upgrade": "nc", "creature-chamber-upgrade": "respiratory"}
        winner = "numal-neutron" if case == "conflict-nc" else "numal-earth-sample-turd"
        assert enabled[case] & {"numal", "numal-neutron", "numal-earth-sample-turd"} == {winner}
    p = oracle["placement"]
    assert p["generator"] == "generator-1-turd"
    assert p["baseline"]["speed"] == 0.05 and not p["baseline"]["beacons"]
    assert p["acidosis"]["speed"] == 0.25
    assert p["acidosis"]["beacons"] == [
        {"name": "hidden-beacon-turd", "module": "acidosis-module-mk02", "count": 1}]


def check_optional_provider(cli, dump, compiler, unselected, baseline, folder):
    """A second compiler can leave all Py rules intact and still offer controls."""
    addon, target = "community-unlock", "automation-science-pack"
    key = addon + "/permission"
    assert target not in unselected["providers"][0]["payload"]["recipes"]
    extra = folder / "profile.json"
    extra.write_text(json.dumps(dict(api=1, kind="factorio-profile", id=addon,
                                     title="Optional permission", script="grant.lua")), encoding="utf-8")
    (folder / "grant.lua").write_text("""
local input,a = ...
local choices = a.array{{value="no",label="Keep original"},{value="yes",label="Grant"}}
return a.array{{id="permission",label=input.payload.recipe,value="no",options=choices}},
function(v)
  if v.permission=="no" then return {inactive=true,selections=a.array()} end
  return {selections=a.array{{source="grant",choice="yes",enabled_recipes=a.array{input.payload.recipe}}}}
end
""", encoding="utf-8")
    capture = folder / "capture.json"
    other = dict(id=addon, version="0.1.0", payload=dict(recipe=target))
    combined = dict(unselected, providers=[*unselected["providers"], other])
    capture.write_text(json.dumps(combined, ensure_ascii=False), encoding="utf-8")

    def compile_profile(path, *args):
        return profile(cli, dump, "--capture", path, "--compiler", compiler, "--compiler", extra, *args)

    preview = compile_profile(capture)
    assert not preview["blocked"], preview["blocked"]
    off = json.loads(preview["rules"])
    assert off["selections"] == baseline["selections"]
    assert off["authoring"]["values"][key] == "no"
    first = folder / "off.json"
    first.write_text(preview["rules"], encoding="utf-8")
    on = compile_profile(first, "--set", key + "=yes", "--rules-only")
    assert on["authoring"]["values"][key] == "yes"
    assert [s for s in on["selections"] if s["source"] != addon + "/grant"] == baseline["selections"]
    second = folder / "on.json"
    second.write_text(json.dumps(on, ensure_ascii=False), encoding="utf-8")
    assert compile_profile(second, "--set", key + "=no", "--rules-only") == off
    ids = set()
    for path, rules, expected in [(first, off, False), (second, on, True)]:
        out = folder / (path.stem + ".dump.json")
        result = compile_profile(path, "--output", out)
        assert result["profile"] == rules
        ids.add(result["context_id"])
        assert json.loads(out.read_bytes())["recipe"][target]["enabled"] is expected
    assert len(ids) == 2


def check_cycles(data):
    assert data.get("force") == "path1", "Regenerate the path1 measurements with --factorio and --cycles"
    assert set(data["cases"]) == {line["recipe"] for line in LINES}
    for line in LINES:
        name, seconds = line["recipe"], line["seconds"]
        case = data["cases"][name]
        for key in ("machine", "ingredient", "product"):
            assert case[key] == line[key], (name, key, case)
        a, b = case["before"], case["after"]
        ticks = b["tick"] - a["tick"]
        assert ticks == seconds * 60, (name, ticks)
        for point in (a, b):
            assert point["beacons"] == line.get("beacons", {}), (name, point)
            for effect in ("speed", "productivity", "consumption"):
                assert math.isclose(point[effect], line.get(effect, 0)), (name, effect, point)
        assert b["consumed"] - a["consumed"] == line["consumed"], (name, case)
        assert b["produced"] - a["produced"] == b["collected"] - a["collected"] == line["produced"], (name, case)
        # Allow two simulation ticks of phase and meter rounding.
        tolerance = 2 / ticks
        for progress in ("progress", "bonus"):
            assert abs(b[progress] - a[progress]) <= tolerance * line["consumed"], (name, progress, case)
        if "fuel" in line:
            assert a["fuel"] == b["fuel"] == line["fuel"], (name, case)
            rate = (a["remaining"] - b["remaining"]) / case["fuel_value"] / seconds
            key = "fuel_per_second"
        else:
            rate = (b["joules"] - a["joules"] + a["buffer"] - b["buffer"]) / seconds
            key = "watts"
        assert abs(rate / line[key] - 1) <= tolerance, (name, key, rate, line[key])
        print(f"{name} produced {b['collected'] - a['collected']} in {ticks} ticks, {key}={rate:.8g}")


def verify(cli, output, base, derived, compiler=COMPILER):
    dump, captures = output / "data-raw-dump.json", output / "turd"
    oracle = json.loads((captures / "oracle.json").read_bytes())
    check_oracle(oracle)
    matrix = unique([(m, c) for k in PATHS for m, c in oracle["cases"][k]["selected"].items()])
    assert len(matrix) == 182
    print(f"Base {base} / 12 forces / 182 choices / 1241 recipes", flush=True)
    for case in CASES:
        print(f"  {case}: ", end="", flush=True)
        path = captures / f"{case}.json"
        data = json.loads(path.read_bytes())
        assert data["base_context"] == base and data["force"] == case and data["save"] == "integration"
        provider, = data["providers"]
        assert provider["id"] == PROVIDER
        p = provider["payload"]
        assert VERSIONS.items() <= p["mods"].items()
        radio = p["interference"]
        assert radio["separate"] is oracle["interference"]["future"]
        assert len(radio["towers"]) == 50 and all(radio["towers"].values())
        assert radio["exempt"]["fawogae-plantation-mk01"] is True
        assert "compost-plant-mk01" not in radio["exempt"]
        assert matrix == {(m, c) for m, t in p["masters"].items() for c in t["choices"]}
        active = observe(p, oracle["cases"][case], oracle["recipes"])
        args = ("--compiler", compiler, "--capture", path)
        blocked = case == "extra-drones"
        rules = profile(cli, dump, *args, "--rules-only", reject=blocked)
        if not blocked:
            selection = check_choices(rules, data, p)
            check_effects(selection, p, active)
            check_channels(oracle["interference"], radio, selection["beacon_channels"])
            assert unique(selection["disable_beacons"]) == radio["ignored"].keys()
            assert {"assembling-machine-1", "assembling-machine-2", "electric-furnace"} <= radio["ignored"].keys()
            assert "ground-borer" not in radio["ignored"]
        if case == "unselected":
            with TemporaryDirectory(prefix="metatorio-py-addon-") as tmp:
                check_optional_provider(cli, dump, compiler, data, rules, Path(tmp))
            print("optional provider off/on/off, ", end="", flush=True)
        if derived is not None:
            destination = derived / path.name
            result = profile(cli, dump, *args, "--output", destination, reject=blocked)
            if blocked:
                assert not destination.exists()
            else:
                assert destination.is_file() and result["profile"] == rules
                assert result["context_id"] != base
        print(f"{len(active)} active, {'rejected as required' if blocked else 'ok'}", flush=True)


def main():
    if not __debug__:
        raise SystemExit("Run this test without -O so that all assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--factorio", type=Path, help="Factorio 2.1 executable for an isolated new save")
    mode.add_argument("--existing", type=Path, help="Read-only script-output containing the dump and turd/")
    parser.add_argument("--mods", type=Path, help="Read only the listed versioned ZIPs from this directory")
    parser.add_argument("--package", type=Path, help="Use the installed compiler and both companion ZIPs from package.py")
    parser.add_argument("--cycles", action="store_true", help="Measure or replay three powered path1 production lines")
    parser.add_argument("--work", type=Path, help="New game sandbox directory (default: unique under target/)")
    parser.add_argument("--paired-frequencies", action="store_true",
                        help="Test future-beacons=false with an isolated settings fixture")
    parser.add_argument("--headless", type=Path, required=True, help="metatorio-headless executable")
    parser.add_argument("--derived", type=Path, help="Optional new directory for 11 derived contexts")
    args = parser.parse_args()
    if args.factorio and not args.mods:
        parser.error("--factorio requires --mods")
    if args.existing and (args.mods or args.work or args.paired_frequencies):
        parser.error("--mods, --work and --paired-frequencies are only for a new game")
    if args.work and args.derived and args.work.resolve().is_relative_to(args.derived.resolve()):
        parser.error("--derived must not be the game sandbox or one of its parents")
    args.headless = args.headless.resolve(strict=True)
    protected = ([args.existing.resolve(strict=True)] if args.existing else
                 [args.mods.resolve(strict=True), args.factorio.resolve(strict=True).parents[2]])
    if args.package:
        protected.append(args.package.resolve(strict=True))
    for path in (args.work, args.derived):
        if path and (path.exists() or path.is_symlink() or
                     any(path.resolve().is_relative_to(p) for p in protected)):
            parser.error(f"Choose a fresh path outside the source directories: {path}")
    if args.existing:
        output = args.existing.resolve(strict=True)
        if args.cycles and not (output / "turd/cycles.json").is_file():
            parser.error("No cycle measurements in this capture. Run --factorio with --cycles first.")
        base = fingerprint(args.headless, output / "data-raw-dump.json")
    else:
        output, base = capture(args)
    if args.cycles:
        check_cycles(json.loads((output / "turd/cycles.json").read_bytes()))
    if args.derived:
        args.derived.mkdir(parents=True, exist_ok=False)
    verify(args.headless, output, base, args.derived, args.package / "profile.json" if args.package else COMPILER)


if __name__ == "__main__":
    main()
