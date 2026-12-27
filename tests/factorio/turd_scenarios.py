"""Offline counterfactuals against the *independent* forces in turd.py.

Run after turd.py with --headless CLI --existing PATH/TO/script-output.
Never modifies the captured game state or requires existing player data.
"""
import argparse
import copy
import json
import tempfile
from pathlib import Path

from turd import COMPILER, PROVIDER, profile


def read(path):
    return json.loads(path.read_bytes())


def run(cli, output, tmp):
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
        return profile(cli, base, "--capture", path, "--compiler", COMPILER, *args)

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

    def selection(doc):
        s, = doc["selections"]
        return s

    def physical(doc):
        return {k: v for k, v in selection(doc).items() if k not in ("source", "choice")}

    # The adapter sees only a baseline with no selections and the 60 master
    # values. No machine, coefficient, flag or FP map is copied from the target.
    reference = rules("unselected")
    for name in ("path1", "path2", "path3", "path4", "reset"):
        chosen = oracle["cases"][name]["selected"] or {}
        edited = rules("unselected", **chosen)
        fresh = rules(name)
        for field in physical(fresh).keys() | physical(edited).keys():
            expected, actual = physical(fresh).get(field), physical(edited).get(field)
            if expected != actual:
                left = {json.dumps(e, sort_keys=True) for e in (expected or [])}
                right = {json.dumps(e, sort_keys=True) for e in (actual or [])}
                raise AssertionError((name, field, sorted(left - right)[:4], sorted(right - left)[:4]))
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
        assert physical(projected) == physical(rules(name))
        assert selection(rules("conflict-nc", **pick))["choice"] == "scenario"
    dormant = rules("latent", **contenders)
    assert {"numal", "numal-neutron", "numal-earth-sample-turd"} <= set(selection(dormant)["disabled_recipes"])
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
        by_name = {r["from"]: r["to"] for r in selection(saved)["machine_replacements"]}
        assert by_name.get(default, default) == built
        assert ("path-1-advanced-recipe" in selection(saved)["enabled_recipes"]) is state["recipe"]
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

    # Independently enabled siblings survive changing an unrelated option
    # of the same master. One unlock can also be supplied by two masters.
    siblings = {"zipir1-pyvoid", "zipir1-pyvoid-hatchery"}
    a = read(captures / "unresearched.json")
    assert siblings <= set(selection(rules(a, **{"@scope": "research"}))["enabled_recipes"])
    blocked(a, "zipir-upgrade", **{"zipir-upgrade": "sr"})
    a["providers"][0]["payload"]["masters"]["zipir-upgrade"].update(researched=True, reported=True)
    assert siblings <= set(selection(rules(a, **{"zipir-upgrade": "sr"}))["enabled_recipes"])
    both = rules("unselected", **{"guar-upgrade": "guarpulse", "tuuphra-upgrade": "fungicide"})
    for master in ("guar-upgrade", "tuuphra-upgrade"):
        remaining = rules(both, **{master: "@none"})
        assert {"alcl3", "fungicide"} <= set(selection(remaining)["enabled_recipes"])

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
    selection(corrupt)["enabled_recipes"].pop()
    for edit in ({}, {"@scope": "force"}, {"@scope": "research"}):
        invalid(corrupt, "重新编译", **edit)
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
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="metatorio-turd-") as scratch:
        run(args.headless.resolve(strict=True), args.existing.resolve(strict=True), Path(scratch))
