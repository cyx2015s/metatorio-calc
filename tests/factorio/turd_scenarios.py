"""Offline counterfactuals against the *independent* forces in turd.py.

Run after turd.py with --headless CLI --existing PATH/TO/script-output [--package DIR].
Never modifies the captured game state or requires existing player data.
"""
import argparse
import copy
import json
import tempfile
from pathlib import Path

from turd import COMPILER, PROVIDER, contributions, physical, profile


def read(path):
    return json.loads(path.read_bytes())


def check_ordinary_unlocks(cli, base, captures, tmp, rules):
    # Use the real technology effects as an independent reference. The test
    # mod's controlled "unselected" baseline and Py's reversal flag both
    # miss two of these routes. Do not infer a permit from either of them.
    payload = read(captures / "unresearched.json")["providers"][0]["payload"]
    grants = {e["recipe"] for t in payload["masters"].values() for choice in t["choices"].values()
              for e in choice if e["type"] == "unlock-recipe"}
    raw = read(base)
    ordinary = {e["recipe"] for t in raw["technology"].values()
                if t.get("enabled", True) and not t.get("hidden", False)
                for e in t.get("effects", []) if e["type"] == "unlock-recipe" and e["recipe"] in grants}
    xeno, unit, only = "xeno-codex", "desulfurizator-unit", "acid-gas-fawogae"
    assert len(grants) == 123 and len(ordinary) == 8 and {xeno, unit} <= ordinary and only not in ordinary
    assert all(raw["recipe"][r]["enabled"] is False and not payload["recipes"][r]["enabled"] for r in grants)
    assert "production-science-pack" in raw["technology"]["xeno"]["prerequisites"]
    del raw

    def applied(saved):
        # Inspect the frozen catalog, including --rules without any Lua VM.
        # Absent and present-but-requiring-research are different outcomes.
        with tempfile.TemporaryDirectory(dir=tmp) as work:
            source, target = Path(work) / "rules.json", Path(work) / "derived.json"
            source.write_text(json.dumps(saved, ensure_ascii=False), encoding="utf-8")
            profile(cli, base, "--rules", source, "--output", target)
            recipes = read(target)["recipe"]
            return {r: recipes[r]["enabled"] for r in grants & recipes.keys()}

    research = {"@scope": "research"}
    cold = rules("unresearched")
    assert not applied(cold)
    future = rules(cold, **research)
    assert applied(future) == dict.fromkeys(ordinary, False)
    assert rules(future, **{"@scope": "force"}) == cold

    # A chosen grant bypasses the technology gate even for an exclusive
    # recipe. An unselected sibling still needs its usual technology.
    chosen = rules(future, **{"fawogae-upgrade": "acidosis"})
    expected = dict.fromkeys(ordinary, False)
    expected.update({xeno: True, unit: True, only: True})
    assert applied(chosen) == expected
    assert rules(chosen, **{"fawogae-upgrade": "@none"}) == future

    # In a real force the reversal flag tells Py to keep xeno, but not
    # desulfurizator-unit. A later planning assumption may open its ordinary
    # route without downgrading an already captured grant or restoring "only".
    reset = rules("path1", **{"fawogae-upgrade": "@none"})
    live = applied(reset)
    assert live[xeno] is True and unit not in live and only not in live
    assert applied(rules(reset, **research)) == {**dict.fromkeys(ordinary, False), **live}
    print("Ordinary technology gates, exclusive grants and reversal checked in frozen catalogs")


def check_mixed_unlocks(cli, compiler, captures, tmp):
    # Synthetic compatibility mod. The real capture is unchanged. Only the
    # recipe catalog and its unlock sources vary, so a hard-coded list of
    # Py names or a best-effort guess based on reversal flags cannot pass.
    capture = read(captures / "unresearched.json")
    observed = capture["providers"][0]["payload"]["recipes"]
    base, source = tmp / "compatibility.json", tmp / "capture.json"
    grant, old, alt = "xeno-codex", "manure-bacteria", "manure-bacteria-fish"

    def preview(name, *, other=None, fixed=False, active=False, research=True, pick=False):
        recipes = {n: {"enabled": False} for n in observed}
        recipes[name]["enabled"] = active
        route = {"effects": [{"type": "unlock-recipe", "recipe": name}]}
        data = {"recipe": recipes, "technology": {"plain": route}}
        if other:
            data["technology"]["second"] = {**route, **other}
        if fixed:
            data["assembling-machine"] = {"only": {"fixed_recipe": name, "crafting_speed": 1,
                                                    "crafting_categories": ["crafting"]}}
        base.write_text(json.dumps(data), encoding="utf-8")
        key = profile(cli, base)["context_id"]
        source.write_text(json.dumps({**capture, "base_context": key}), encoding="utf-8")
        args = ["--set", f"{PROVIDER}/@scope=research"] if research else []
        if pick:
            action = "fawogae-upgrade=acidosis" if name == grant else "incubator-upgrade=gs"
            args.extend(["--set", f"{PROVIDER}/{action}"])
        return profile(cli, base, "--capture", source, "--compiler", compiler, *args)

    def rules(result):
        assert not result["blocked"] and result["rules"], result["blocked"]
        return physical(json.loads(result["rules"]))

    for name in (grant, alt):
        for extra in ({"other": {"hidden": True}}, {"other": {"enabled": False}},
                      {"fixed": True}, {"active": True}):
            result = preview(name, **extra)
            assert result["rules"] is None and name in str(result["blocked"]), (name, extra, result["blocked"])
        # A known force bit needs no inferred research path. The positive
        # choice itself also grants this particular recipe unconditionally.
        captured = rules(preview(name, fixed=True, research=False))
        assert name not in captured["enabled_recipes"]
        assert name in rules(preview(name, fixed=True, pick=True))["enabled_recipes"]
        result = preview(name)
        projection = rules(result)
        assert name in str(result["notes"])
        assert name not in projection["enabled_recipes"] + projection["disabled_recipes"]
        assert name not in {edge["from"] for edge in projection["recipe_substitutions"]}
        assert old in projection["enabled_recipes"]
    print("Independent replacement grants and uncertain mixed unlock sources OK")


def run(cli, output, tmp, compiler=COMPILER):
    base = output / "data-raw-dump.json"
    captures = output / "turd"
    oracle = read(captures / "oracle.json")
    unselected = read(captures / "unselected.json")
    file = tmp / "source.json"

    def view(source, **edits):
        if isinstance(source, str):
            path = captures / f"{source}.json"
        else:
            file.write_text(json.dumps(source, ensure_ascii=False), encoding="utf-8")
            path = file
        args = [arg for key, value in edits.items() for arg in ("--set", f"{PROVIDER}/{key}={value}")]
        return profile(cli, base, "--capture", path, "--compiler", compiler, *args)

    def rules(source, **edits):
        result = view(source, **edits)
        assert not result["blocked"] and result["rules"], result["blocked"]
        return json.loads(result["rules"])

    def blocked(source, message, **edits):
        result = view(source, **edits)
        assert result["rules"] is None and message in str(result["blocked"]), result["blocked"]

    def invalid(source, message, **edits):
        try:
            view(source, **edits)
        except RuntimeError as error:
            assert message in str(error), error
        else:
            raise AssertionError(f"expected refusal: {message}")

    # Synthetic variation. Py 3.1.9 unselect_recipes_for_subtech honours
    # this flag for both unlocks and replacements. The stock dump exercises
    # it only for unlocks. Changing one effect must not change its siblings.
    shared = read(captures / "path1.json")
    payload = shared["providers"][0]["payload"]
    cold = payload["masters"]["arqad-upgrade"]["choices"]["air-conditioner"]
    effect, = [e for e in cold if e.get("old") == "arqad-egg-1"]
    clear = {"arqad-upgrade": "@none"}
    effect["also_unlocked_by_techs"] = False
    ordinary = physical(rules(shared, **clear))
    assert ordinary == physical(rules("path1", **clear))
    assert "arqad-egg-1" in ordinary["enabled_recipes"]
    effect["also_unlocked_by_techs"] = True
    captured_shared = rules(shared)
    assert "arqad-egg-1-cold" in contributions(captured_shared)["choices"]["enabled_recipes"]
    kept = rules(captured_shared, **clear)
    values = physical(kept)
    assert "arqad-egg-1-cold" in values["enabled_recipes"]
    assert "arqad-egg-1" not in values["enabled_recipes"]
    assert "arqad-egg-2" in values["enabled_recipes"]
    assert {"from": "arqad-egg-1", "to": "arqad-egg-1-cold"} in values["recipe_substitutions"]
    assert physical(rules(kept)) == values
    effect["also_unlocked_by_techs"] = 1
    invalid(shared, "未知解锁条件")
    # A guessed winner cannot revoke a technology-granted alternative.
    ambiguous = read(captures / "conflict-nc.json")
    group = ambiguous["providers"][0]["payload"]["masters"]["numal-upgrade"]
    neutron, = [e for e in group["choices"]["nc"] if e.get("old") == "numal"]
    neutron["also_unlocked_by_techs"] = True
    blocked(ambiguous, "停用条件", **{"@first/numal": "numal-earth-sample-turd"})
    assert physical(rules(ambiguous)) == physical(rules("conflict-nc"))
    print("Synthetic shared and exclusive replacement resets and replay OK")

    # The adapter sees only a baseline with no selections and the 60 master
    # values. No machine, coefficient, flag or FP map is copied from the target.
    reference = rules("unselected")
    assert contributions(reference).keys() == {"choices"}
    for name in ("path1", "path2", "path3", "path4", "reset"):
        chosen = oracle["cases"][name]["selected"] or {}
        edited = rules("unselected", **chosen)
        fresh = rules(name)
        original, proposed = physical(fresh), physical(edited)
        for field in original.keys() | proposed.keys():
            expected, actual = original.get(field), proposed.get(field)
            if expected != actual:
                left = {json.dumps(e, sort_keys=True) for e in (expected or [])}
                right = {json.dumps(e, sort_keys=True) for e in (actual or [])}
                raise AssertionError((name, field, sorted(left - right)[:4], sorted(right - left)[:4]))
        live, replay = contributions(fresh), contributions(edited)
        assert live.keys() == replay.keys() == chosen.keys() | {"choices"}, (
            f"{name}: unexpected rule sources from {compiler}")
        assert all(live[master] == replay[master] for master in chosen)
        if name == "path1":
            assert "abacus" in live["arthurian-upgrade"]["enabled_recipes"]
            assert "xeno-codex" in live["choices"]["enabled_recipes"]  # also unlocked by technology
            assert {"from": "generator-1", "to": "generator-1-turd"} in live["auog-upgrade"]["machine_replacements"]
            assert any(b["machine"] == "arthurian-pen-mk01" for b in live["arthurian-upgrade"]["scripted_beacons"])
            assert {"from": "guar-1-guarpulse", "to": "guar-1-aquaguar"} in live["guar-upgrade"]["recipe_substitutions"]
        assert rules(edited) == edited
        assert rules(edited, **{key: "@none" for key in chosen}) == reference
        print(f"{name}: {len(chosen)} edits, identical projection, saved and reversed")

    contenders = oracle["cases"]["conflict-nc"]["selected"]
    blocked("unselected", "numal", **contenders)
    for name, winner in (("conflict-nc", "numal-neutron"),
                         ("conflict-respiratory", "numal-earth-sample-turd"),
                         ("conflict-late", "numal-earth-sample-turd")):
        pick = {"@first/numal": winner}
        projected = rules("unselected", **contenders, **pick)
        captured = rules(name)
        assert physical(projected) == physical(captured)
        # The force bit alone does not prove the order. Only an explicit
        # assumption identifies the master whose substitution took precedence.
        assert winner in contributions(captured)["choices"]["enabled_recipes"]
        master = "numal-upgrade" if winner == "numal-neutron" else "creature-chamber-upgrade"
        assert winner in contributions(projected)[master]["enabled_recipes"]
        assert contributions(rules("conflict-nc", **pick))["choices"]["choice"] == "scenario"
    dormant = rules("latent", **contenders)
    assert {"numal", "numal-neutron", "numal-earth-sample-turd"} <= set(physical(dormant)["disabled_recipes"])
    blocked("latent", "numal", **contenders, **{"@scope": "research"})

    # The test mod simulates a migration with LuaTechnology.researched.
    # This is distinct from Py's own reset action and from editor undo.
    reversal = read(captures / "reversal/oracle.json")
    key, option = reversal["master"], reversal["option"]
    default, alternate = "bio-reactor-mk01", "advanced-bio-reactor-mk01-turd1"
    observed = {}
    for stage in ("selected", "reversed", "after-click", "researched", "reselected", "reset"):
        state = reversal["stages"][stage]
        assert state["researched"] is (stage not in ("reversed", "after-click"))
        empty = stage in ("researched", "reset")
        assert state["selected"] == (reversal["none"] if empty else option)
        built = default if stage == "reset" else alternate
        assert state["placed"] == built and state["recipe"] is (stage != "reset")
        assert (state["machines"] or {}).get(default, default) == built
        assert state["fp"]["substitutions"].get(default, default) == built
        saved = rules("reversal/" + stage)
        observed[stage] = physical(saved)
        assert saved["authoring"]["values"][f"{PROVIDER}/{key}"] == ("@none" if empty else option)
        by_name = {r["from"]: r["to"] for r in observed[stage]["machine_replacements"]}
        assert by_name.get(default, default) == built
        assert ("path-1-advanced-recipe" in observed[stage]["enabled_recipes"]) is state["recipe"]
        rows = contributions(saved)
        assert (key in rows) == (not empty)
        if stage != "reset":
            owner = rows["choices" if empty else key]
            assert "path-1-advanced-recipe" in owner["enabled_recipes"]
            assert {"from": default, "to": alternate} in owner["machine_replacements"]
        assert physical(rules(saved)) == observed[stage]
    assert all(observed[s] == observed["selected"] for s in observed if s != "reset")
    assert observed["reset"] == physical(rules("unresearched"))
    blocked("reversal/reversed", "尚未研究", **{key: "@none"})
    blocked("reversal/researched", "残留设备替换", **{key: "baffles"})
    assert "未选" in str(rules("reversal/researched")["authoring"]["notes"])
    partial = read(captures / "reversal/researched.json")
    del partial["providers"][0]["payload"]["machine_replacements"][default]
    invalid(partial, "在用设备")
    print("Scripted research reversal, residual placement and actual Py reset OK")

    check_ordinary_unlocks(cli, base, captures, tmp, rules)
    check_mixed_unlocks(cli, compiler, captures, tmp)

    # Independently enabled siblings survive changing an unrelated option
    # of the same master. One unlock can also be supplied by two masters.
    siblings = {"zipir1-pyvoid", "zipir1-pyvoid-hatchery"}
    a = read(captures / "unresearched.json")
    plan = contributions(rules(a, **{"@scope": "research", "incubator-upgrade": "gs"}))
    assert plan["choices"]["choice"] == "research"
    assert "manure-bacteria-fish" in plan["incubator-upgrade"]["enabled_recipes"]
    assert siblings <= set(contributions(rules(a, **{"@scope": "research"}))["choices"]["enabled_recipes"])
    blocked(a, "zipir-upgrade", **{"zipir-upgrade": "sr"})
    a["providers"][0]["payload"]["masters"]["zipir-upgrade"].update(researched=True, reported=True)
    assert siblings <= set(contributions(rules(a, **{"zipir-upgrade": "sr"}))["choices"]["enabled_recipes"])
    both = rules("unselected", **{"guar-upgrade": "guarpulse", "tuuphra-upgrade": "fungicide"})
    assert {"alcl3", "fungicide"} <= set(contributions(both)["choices"]["enabled_recipes"])
    for removed, kept in (("guar-upgrade", "tuuphra-upgrade"), ("tuuphra-upgrade", "guar-upgrade")):
        remaining = rules(both, **{removed: "@none"})
        assert {"alcl3", "fungicide"} <= set(physical(remaining)["enabled_recipes"])
        assert {"alcl3", "fungicide"} <= set(contributions(remaining)[kept]["enabled_recipes"])

    # Independent force unlocks must not be attributed to a later edit.
    independent = copy.deepcopy(unselected)
    independent["providers"][0]["payload"]["recipes"]["abacus"]["enabled"] = True
    abacus = contributions(rules(independent, **{"arthurian-upgrade": "abacus"}))
    assert "abacus" in abacus["choices"]["enabled_recipes"] and abacus["arthurian-upgrade"]["scripted_beacons"]
    # The same applies when an unrelated script has already made the full
    # substitution that an edit would normally perform.
    force = independent["providers"][0]["payload"]
    old, target = "manure-bacteria", "manure-bacteria-fish"
    force["recipes"][old]["enabled"], force["recipes"][target]["enabled"] = False, True
    fp = force["fp"]["recipe_substitutions"]["substitutions"]
    assert fp.pop(target) == old
    fp[old] = target
    preexisting = contributions(rules(independent, **{"incubator-upgrade": "gs"}))
    assert "incubator-upgrade" not in preexisting and target in preexisting["choices"]["enabled_recipes"]

    blocked("extra-drones", "extra-drones")
    approx = rules("extra-drones", **{"@risk": "survival"})
    assert "近似" in str(approx["authoring"]["notes"])
    blocked(approx, "extra-drones", **{"@risk": "strict"})
    expected = rules("unselected", **{"bhoddos-upgrade": "extra-drones", "@risk": "survival"})
    assert physical(approx) == physical(expected)

    # Localisation must never participate in physics. The provider owns these
    # labels, and all IDs, field choices and executable selections must survive.
    localized = copy.deepcopy(unselected)
    localized["providers"][0]["labels"] = {"name/gs": "本地化测试", "detail/gs": "[color=red]说明[/color]"}
    translated = view(localized)
    field, = [f for f in translated["fields"] if "gs" in f["details"]]
    assert any("本地化测试" in o["label"] and o["value"] == "gs"
               for o in field["field"]["kind"]["choice"]["options"])
    assert "说明" in field["details"]["gs"] and "[color" not in field["details"]["gs"]
    assert physical(json.loads(translated["rules"])) == physical(reference)

    corrupt = copy.deepcopy(reference)
    contributions(corrupt)["choices"]["enabled_recipes"].pop()
    for edit in ({}, {"@scope": "force"}, {"@scope": "research"}):
        invalid(corrupt, "重新编译", **edit)
    mislabeled = rules("unselected", **{"incubator-upgrade": "gs"})
    contributions(mislabeled)["incubator-upgrade"]["choice"] = "zero"
    invalid(mislabeled, "重新编译")
    broken = copy.deepcopy(unselected)
    next(iter(broken["providers"][0]["payload"]["masters"].values()))["selected"] = "typo"
    invalid(broken, "未知的存档选择")
    broken = copy.deepcopy(unselected)
    broken["providers"][0]["payload"]["fp"]["recipe_substitutions"]["version"] = 2
    invalid(broken, "未知 FP")
    broken = copy.deepcopy(unselected)
    broken["providers"][0]["payload"]["interference"]["towers"].popitem()
    invalid(broken, "AM/FM")
    print("Precedence, locked groups, independent unlocks, risk, localisation and replay guards OK")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so all assertions are enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--headless", type=Path, required=True)
    parser.add_argument("--existing", type=Path, required=True)
    parser.add_argument("--package", type=Path, help="Use the installed compiler from package.py")
    args = parser.parse_args()
    manifest = args.package / "profile.json" if args.package else COMPILER
    with tempfile.TemporaryDirectory(prefix="metatorio-turd-") as scratch:
        run(args.headless.resolve(strict=True), args.existing.resolve(strict=True),
            Path(scratch), manifest.resolve(strict=True))
