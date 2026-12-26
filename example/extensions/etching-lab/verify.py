"""Run the documented offline CLI in a fresh process for each request."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--cli", type=Path,
                    default=HERE.parents[2] / "target/release" /
                    ("metatorio-headless.exe" if os.name == "nt" else "metatorio-headless"))
if not __debug__:
    parser.error("Run without -O so that assertions are checked.")
EXE = parser.parse_args().cli.resolve(strict=True)
LOADER = "etching-lab"
BASE = (HERE / "order.json").read_bytes()
manifest = str(HERE / "adapter.json")
calls = 0


def call(data, *args, plugin=manifest, native=True, error=None, raw=False):
    global calls
    env = os.environ.copy()
    for key in ["METATORIO_LUA_ADAPTERS", "METATORIO_LUA_INSPECTORS"]:
        env.pop(key, None)
    if plugin:
        env["METATORIO_LUA_ADAPTERS"] = plugin
    cmd = [EXE, "activities", "-"]
    if native:
        cmd += ["--loader", LOADER]
    result = subprocess.run([*cmd, *args], input=data, capture_output=True,
                            cwd=HERE, env=env, timeout=30,
                            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    calls += 1
    if error:
        assert result.returncode and not result.stdout, (args, result.stdout)
        failure = json.loads(result.stderr)
        assert failure["code"] == error, (args, failure)
        return failure
    assert not result.returncode, (args, result.stderr.decode())
    return result.stdout if raw else json.loads(result.stdout)


def replay(data, *args, **opts):
    return call(data, *args, native=False, plugin=None, **opts)


def edit(*values, **opts):
    args = [a for v in values for a in ("--set", v)]
    return call(BASE, *args, raw=True, **opts)


FULL = ("--solver", "highs")
CG = ("--column-generation",)


def verify(label, data, expected, *, approximate=False):
    preview = call(data, "--preview")
    assert preview["status"] == "preview"
    assert preview["model"]["fidelity"] == ("approximate" if approximate else "exact")
    guard = ("--expect-revision", preview["revision"])
    auth = ("--allow-approximate",) if approximate else ()
    if approximate:
        call(data, *CG, error="approximation-not-authorized")
    frozen = call(data, "--freeze", *guard, raw=True)
    assert replay(frozen, "--preview") == preview
    if approximate:
        replay(frozen, *FULL, error="approximation-not-authorized")
    cost, wet, dry, bought, regen, neutral, chloride = expected
    expected_totals = {"boards": wet + dry, "chloride": chloride,
                       "Fe3+/fresh": 0, "Fe2+/spent": 0, "regen/capacity": regen}
    for method in [FULL, CG]:
        live = call(data, *method, *auth, *guard, "--export=attached")
        exported = json.loads(live.pop("export")["json"])
        assert live == replay(frozen, *method, *auth, *guard)
        assert live["status"] == "solved" and live["max_violation"] == 0
        assert live["cost"] == exported["cost"] == cost
        assert {i["id"]: i["total"] for i in live["rows"]} == expected_totals
        assert (exported["wet"], exported["dry"], exported["bought"],
                exported["neutralized"], exported["discharge"]) == (wet, dry, bought, neutral, chloride)
        assert exported["recycled"] == wet - bought
        assert exported["remaining"] == json.loads(data)["chloride"] - chloride
    print(label, "cost", cost, "CG submitted", live["submitted"], "/", len(preview["activities"]),
          "pricing passes", live["pricing_passes"])
    return preview


fields = call(BASE, "--fields")
assert len(fields) == 6 and fields[2]["id"] == "/Fe~1Cl/throughput"
first = verify("default", BASE, (57, 7, 5, 4, 4, 3, 13))
edited = edit("/Fe~1Cl/throughput=7", "/chloride=19")
call(edited, "--expect-revision", first["revision"], error="stale-preview")
verify("edited", edited, (40.5, 11, 1, 5.75, 7, 4, 19))
verify("sealed", edit("/Fe~1Cl/supply=sealed"), (84, 0, 12, 0, 0, 0, 0))
verify("ideal sealed", edit("/Fe~1Cl/supply=sealed", "/Fe~1Cl/assay=ideal"),
       (64, 4, 8, 0, 4, 0, 4), approximate=True)
for method in [FULL, CG]:
    call(edit("/route=etch"), *method, error="infeasible")
edit("/boards=10", "/boards=11", error="invalid-change")
edit("/boards=10", "/Fe~1Cl/assay=batch", error="unsupported-model")
batch = BASE.replace(b"measured", b"batch")
assert call(batch, "--fields")[-1]["value"] == "batch"
assert call(batch, "--set", "/Fe~1Cl/assay=measured") == json.loads(BASE)
retired = BASE.replace(b"hybrid", b"retired")
field = call(retired, "--fields")[3]
assert field["value"] == "retired" and field["kind"] == fields[3]["kind"]
assert "retired" not in {o["value"] for o in field["kind"]["choice"]["options"]}
call(retired, "--preview", error="invalid-model")
call(retired, "--set", "/route=retired", error="invalid-change")
call(retired, "--set", "/chloride=14", error="invalid-model")
repaired = call(retired, "--set", "/route=dry", raw=True)
assert json.loads(repaired) == {**json.loads(BASE), "route": "dry"}
assert call(repaired, *CG)["cost"] == 84

# Dynamic bids test late pricing and stable naming independent of JSON key order.
order = json.loads(BASE)
bids = {f"vendor-{n}": 100 + n for n in range(128)}
bids["特供 #1"] = 0.5
order["Fe/Cl"]["offers"] = bids
source = json.dumps(order, ensure_ascii=False).encode()
quoted = call(source, "--fields")
assert quoted[:5] + quoted[-1:] == fields
assert len(quoted) == 135
assert [f["id"] for f in quoted[5:-1]] == ["/Fe~1Cl/offers/" + k for k in sorted(bids)]
assert quoted[-2]["value"] == "0.5"
better = call(source, "--set", "/Fe~1Cl/offers/特供 #1=0.25", raw=True)
assert call(better, *CG)["cost"] == 50 and call(better, *FULL)["cost"] == 50
call(source, "--set", "/Fe~1Cl/offers/nonexistent=0", error="invalid-change")
escaped = json.loads(source)
escaped["Fe/Cl"]["offers"] = {"a/b~c": 1, "a~1b~0c": 2}
tuned = call(json.dumps(escaped).encode(), "--set", "/Fe~1Cl/offers/a~1b~0c=0.5")
assert tuned["Fe/Cl"]["offers"] == {"a/b~c": 0.5, "a~1b~0c": 2}
changed = call(source, "--set", "/chloride=16")
assert changed["Fe/Cl"]["offers"] == bids
preview = verify("contract", source, (51, 7, 5, 4, 4, 3, 13))
assert len(preview["activities"]) == 134
order["Fe/Cl"]["offers"] = dict(reversed(list(bids.items())))
assert call(json.dumps(order).encode(), "--preview") == preview
assert call(json.dumps(order).encode(), "--fields") == quoted
rev = preview["revision"]
order["Fe/Cl"]["offers"]["vendor-50"] = 800
call(json.dumps(order).encode(), "--freeze", "--expect-revision", rev, error="stale-preview")

package = call(source, "--pack", "--expect-revision", rev, raw=True)
assert call(package, "--unpack", "recovery", native=False)["state"] == "matching"
assert call(package, "--from-project", "native", "--export", native=False)["cost"] == 51
assert replay(package, "--unpack", "recovery")["state"] == "missing"
replay(package, "--from-project", "native", error="adapter-mismatch")
assert replay(package, "--unpack", "source", raw=True) == source
assert replay(package, "--from-project", "frozen", *CG)["cost"] == 51
assert call(package, "--from-project", "frozen", *FULL, native=False,
            plugin=str(HERE / "absent.json"))["cost"] == 51

# Retaining the value as a legacy choice leaves rejection to the Lua compiler.
# A changed manifest still requires explicit migration of any previous package.
with tempfile.TemporaryDirectory() as tmp:
    tmp = Path(tmp)
    compat = json.loads((HERE / "adapter.json").read_bytes())
    choices = next(f for f in compat["parameters"] if f["path"] == "/route")
    choices["options"].append({"value": "retired", "label": "Retired (choose another)"})
    for name in ["etch.lua", "order.json"]:
        (tmp / name).write_bytes((HERE / name).read_bytes())
    # Static-only forms still accept dynamically generated activities.
    static = json.loads((HERE / "adapter.json").read_bytes())
    static["parameters"] = [p for p in static["parameters"] if not p.get("per_key")]
    path = tmp / "static.json"
    path.write_text(json.dumps(static), encoding="utf8")
    assert call(source, "--fields", plugin=str(path)) == fields
    assert call(source, "--preview", plugin=str(path)) == preview
    assert call(package, "--unpack", "recovery", native=False, plugin=str(path))["state"] == "changed"
    path = tmp / "compat.json"
    path.write_text(json.dumps(compat), encoding="utf8")
    opts = {"plugin": str(path)}
    assert call(retired, "--fields", **opts)[3]["value"] == "retired"
    call(retired, "--preview", error="unsupported-model", **opts)
    assert call(retired, "--set", "/route=dry", **opts)["route"] == "dry"
    assert call(package, "--unpack", "recovery", native=False, **opts)["state"] == "changed"
    call(package, "--from-project", "native", native=False, error="adapter-mismatch", **opts)
assert (HERE / "order.json").read_bytes() == BASE
print("passed", calls, "independent CLI requests")
