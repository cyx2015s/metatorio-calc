"""Compare the foundry CLI with exact vertex enumeration (Python standard library)."""

import argparse
import copy
import itertools
import json
import math
import os
from fractions import Fraction
from pathlib import Path
import random
import subprocess
import tempfile


def sample(base, rng, index):
    project = copy.deepcopy(base)
    recipe = project["recipe"]
    project["ticks_per_second"] = rng.choice([20, 60])
    project["target_per_second"] = rng.choice([7, 21, 57, 100, 101])
    recipe["ticks"] = rng.choice([60, 120, 300, 900])
    recipe["output"]["count"] = rng.choice([1, 2, 3])
    project["fuel"]["burn_ticks"] = rng.choice([1000, 1600, 6400])
    if index % 9 == 0:
        recipe["inputs"][0]["item"] = project["fuel"]["item"]
    for network in project["networks"]:
        network["capacity"] = rng.randrange(75, 1201)
    for supply in project["supplies"]:
        supply["cost_per_unit"] = rng.randrange(6)
    if index % 11 == 1:
        project["supplies"][2]["item"]["variant"] = "stale"

    machines = project["machines"][:3]
    machines += [copy.deepcopy(rng.choice(machines)) for _ in range(rng.randrange(4))]
    for i, machine in enumerate(machines):
        machine.update(
            id=f"混料器@{i}",
            network=rng.choice(["mill", "aux"]),
            speed=rng.randrange(1, 11),
            stress=rng.randrange(24),
            cost=rng.randrange(1, 18),
        )
    if index % 8 == 0:
        project["selected_machine"] = rng.choice(machines)["id"]
    project["machines"] = machines + [project["machines"][-1]]  # keep the cold mixer
    rng.shuffle(project["machines"])
    rng.shuffle(project["supplies"])
    return project


def intersection(rows, rhs):
    """Solve an at-most-three-dimensional system. Skip dependent constraints."""
    matrix = [[Fraction(x) for x in row] + [b] for row, b in zip(rows, rhs)]
    for col in range(len(rows)):
        pivot = next((i for i in range(col, len(rows)) if matrix[i][col]), None)
        if pivot is None:
            return None
        matrix[col], matrix[pivot] = matrix[pivot], matrix[col]
        unit = [x / matrix[col][col] for x in matrix[col]]
        matrix[col] = unit
        for i, row in enumerate(matrix):
            if i != col:
                matrix[i] = [x - row[col] * y for x, y in zip(row, unit)]
    return [row[-1] for row in matrix]


def item(key):
    return key["id"], key["variant"]


def optimum(project):
    # Eliminate external input variables analytically. Different machine speeds
    # do not affect the number of crafts or average fuel per craft.
    recipe = project["recipe"]
    fuel = project["fuel"]
    rate = Fraction(project["target_per_second"], recipe["output"]["count"])
    imports = {item(fuel["item"]): rate * Fraction(recipe["ticks"], fuel["burn_ticks"])}
    for stack in recipe["inputs"]:
        key = item(stack["item"])
        imports[key] = imports.get(key, 0) + rate * stack["count"]
    prices = {item(s["item"]): s["cost_per_unit"] for s in project["supplies"]}
    if not imports.keys() <= prices.keys():
        return None
    import_cost = sum(prices[key] * x for key, x in imports.items())

    eligible = [
        m for m in project["machines"]
        if recipe["heat"] in m["heat_modes"] and project["selected_machine"] in (None, m["id"])
    ]
    limits = {n["id"]: n["capacity"] for n in project["networks"]}
    service = rate * Fraction(recipe["ticks"], project["ticks_per_second"])
    # One production equality plus at most two active stress bounds. Each
    # vertex has at most three positive machine variables. Try every support
    # and every choice of tight networks, including degenerate intersections.
    costs = []
    for size in range(1, len(limits) + 2):
        for machines in itertools.combinations(eligible, size):
            loads = {
                net: [m["stress"] if m["network"] == net else 0 for m in machines]
                for net in limits
            }
            for active in itertools.combinations(limits, size - 1):
                rows = [[m["speed"] for m in machines]] + [loads[n] for n in active]
                amounts = intersection(rows, [service] + [limits[n] for n in active])
                if amounts is None or min(amounts) < 0:
                    continue
                usage = {n: sum(a * x for a, x in zip(row, amounts)) for n, row in loads.items()}
                if all(usage[n] <= limits[n] for n in limits):
                    costs.append(sum(m["cost"] * x for m, x in zip(machines, amounts)))
    return (min(costs) + import_cost, imports) if costs else None


def run(command, data=None, *, providers=""):
    return subprocess.run(
        command, input=data, capture_output=True, timeout=30,
        env={**os.environ, "METATORIO_PROVIDERS": providers},
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )


def equal(actual, wanted, label):
    if not math.isclose(actual, float(wanted), rel_tol=1e-7, abs_tol=1e-7):
        raise ValueError(f"{label} expected {wanted}, received {actual}")


def check(result, expected, project, backend, pricer=None):
    if expected is None:
        if result.returncode and b"infeasible LP" in result.stderr and not result.stdout.strip():
            if pricer is not None and json.loads(result.stderr)["code"] != "game-error":
                raise ValueError("expected a game diagnostic from the standalone host")
            return
        raise ValueError("expected an explicit infeasibility result")
    if result.returncode:
        raise ValueError(result.stderr.decode(errors="replace"))
    report = json.loads(result.stdout)
    if pricer is not None:
        if (report["game"], report["capability"], report["provider"]) != ("foundry", "pricing", pricer):
            raise ValueError("wrong game, operation or pricing provider")
        report = report["result"]["answer"]
    generated = backend == "generated"
    solver = "highs" if generated else backend
    if report["solver"] != solver or report["column_generation"] != generated:
        raise ValueError("wrong solver or solve mode")
    for field in ("recipe", "fuel", "selected_machine", "ticks_per_second", "target_per_second"):
        if report[field] != project[field]:
            raise ValueError(f"stale {field} in report")

    cost, imports = expected
    equal(report["cost"], cost, "objective")
    supplied = {item(i["supply"]["item"]): i["per_second"] for i in report["imports"]}
    if len(supplied) != len(report["imports"]):
        raise ValueError("duplicate import in report")
    for key in imports.keys() | supplied.keys():
        equal(supplied.get(key, 0), imports.get(key, 0), key)
    machines = {m["id"]: m for m in project["machines"]}
    load = {n["id"]: 0 for n in project["networks"]}
    total = sum(supplied.get(item(s["item"]), 0) * s["cost_per_unit"] for s in project["supplies"])
    service = 0
    for entry in report["equipment"]:
        key = entry["machine"]["id"]
        machine = machines[key]
        amount = entry["equivalents"]
        if entry["machine"] != machine:
            raise ValueError(f"stale machine definition for {key}")
        if (project["recipe"]["heat"] not in machine["heat_modes"]
                or project["selected_machine"] not in (None, key) or amount < 0):
            raise ValueError(f"illegal equipment {key} at {amount}")
        total += amount * machine["cost"]
        service += amount * machine["speed"]
        load[machine["network"]] += machine["stress"] * amount
    recipe = project["recipe"]
    output = service * project["ticks_per_second"] * recipe["output"]["count"] / recipe["ticks"]
    equal(output, project["target_per_second"], "output")
    equal(total, cost, "actual equipment and supply cost")
    if [entry["network"] for entry in report["stress"]] != project["networks"]:
        raise ValueError("stale stress networks in report")
    for entry in report["stress"]:
        network = entry["network"]
        used = load[network["id"]]
        equal(entry["used"], used, network["id"])
        if used > network["capacity"]:
            equal(used, network["capacity"], network["id"])
    return report


def replay(host, catalog, native, backend, project=None):
    # Compare identical methods, including the selected nonzero activities.
    # Different methods can select different vertices on an optimal face.
    mode = ["--column-generation"] if backend == "generated" else ["--solver", backend]
    selector = [] if project is None else ["--loader", "foundry"]
    result = run([host, "activities", "-", *selector, "--allow-approximate", *mode],
                 catalog if project is None else project)
    if native is None:
        if (result.returncode and result.stderr
                and json.loads(result.stderr.splitlines()[-1])["code"] == "infeasible"):
            return
        raise ValueError("expected explicit infeasibility on replay")
    if result.returncode:
        raise ValueError(result.stderr.decode(errors="replace"))
    report = json.loads(result.stdout)
    declared = json.loads(catalog)
    if report["model"] != declared["model"]:
        raise ValueError("model, assumptions or cost units changed on replay")
    method = "column-generation" if native["column_generation"] else "full"
    if report["solver"] != native["solver"] or report["method"] != method:
        raise ValueError("wrong solver or solve mode on replay")
    equal(report["cost"], native["cost"], "replayed cost")
    amounts = {tuple(json.loads(e["id"])): e["amount"] for e in report["activities"]}
    rows = {tuple(json.loads(e["id"])): e["total"] for e in report["rows"]}
    if len(amounts) != len(report["activities"]) or len(rows) != len(report["rows"]):
        raise ValueError("duplicate key on replay")
    if {e["id"] for e in report["rows"]} != {e["id"] for e in declared["rows"]}:
        raise ValueError("missing or unexpected row on replay")
    for e in native["equipment"]:
        equal(amounts.pop(("mix", e["machine"]["id"])), e["equivalents"], "mixers")
    for e in native["imports"]:
        equal(amounts.pop(("import", *item(e["supply"]["item"]))), e["per_second"], "import")
    for e in native["stress"]:
        equal(rows.pop(("stress", e["network"]["id"])), e["used"], "network")
    output = item(native["recipe"]["output"]["item"])
    equal(rows.pop(("material", *output)), native["target_per_second"], "product")
    if amounts or any(key[0] != "material" for key in rows):
        raise ValueError("unexpected activity or row on replay")
    for key, balance in rows.items():
        equal(balance, 0, key)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--seed", type=int, default=37719)
    parser.add_argument("--cases", type=int, default=64)
    parser.add_argument("--backends", nargs="+", default=["microlp", "highs", "generated"])
    parser.add_argument("--headless", type=Path, help="also replay exported catalogs with this host")
    parser.add_argument("--workshop", type=Path,
                        help="exercise both candidate generators with both HiGHS pricing strategies")
    parser.add_argument("--native-loader", action="store_true",
                        help="also send the original project to the host's foundry loader")
    args = parser.parse_args()
    if args.native_loader and not args.headless:
        parser.error("--native-loader requires --headless")
    if args.cases < 1:
        parser.error("--cases must be positive")
    binary = args.binary.resolve(strict=True)
    host = args.headless.resolve(strict=True) if args.headless else None
    workshop = args.workshop.resolve(strict=True) if args.workshop else None
    base = json.loads((Path(__file__).parent / "fixtures/brass.json").read_text(encoding="utf-8"))
    rng = random.Random(args.seed)
    feasible = 0
    with tempfile.TemporaryDirectory() as work:
        path = Path(work) / "brass.json"
        for i in range(args.cases):
            project = sample(base, rng, i)
            if workshop:
                # Include a dominated option before the original. The independent
                # vertex oracle enumerates both, without applying any reduction.
                m = next(m for m in project["machines"] if m["heat_modes"])
                project["machines"].insert(0, {
                    **m, "id": "legacy", "cost": m["cost"] + 1, "stress": m["stress"] + 1,
                })
            data = json.dumps(project, ensure_ascii=False)
            path.write_text(data, encoding="utf-8-sig" if i % 3 == 0 else "utf-8")
            expected = optimum(project)
            feasible += expected is not None
            if host:
                catalog = run([binary, path, "catalog"])
                if catalog.returncode:
                    raise SystemExit(f"case {i}: {catalog.stderr!r}\n{data}")
            for backend in args.backends:
                try:
                    native = check(run([binary, path, backend]), expected, project, backend)
                    if host:
                        replay(host, catalog.stdout, native, backend)
                        if args.native_loader:
                            replay(host, catalog.stdout, native, backend, path.read_bytes())
                except (ValueError, KeyError, subprocess.TimeoutExpired) as error:
                    raise SystemExit(f"seed {args.seed}, case {i}, {backend}: {error}\n{data}") from error
            if workshop:
                for candidates, pricer in itertools.product(("all", "frontier"), ("scan", "best")):
                    try:
                        reply = run([workshop, "game", "foundry", "-", "--capability", "pricing",
                                     "--provider", pricer, "--input", '{"allow_approximate":true}'],
                                    data.encode("utf-8"), providers=f"foundry/candidates={candidates}")
                        check(reply, expected, project, "generated", pricer)
                    except (ValueError, KeyError, subprocess.TimeoutExpired) as error:
                        raise SystemExit(f"seed {args.seed}, case {i}, {candidates}/{pricer}: "
                                         f"{error}\n{data}") from error
    print(f"Passed {args.cases} cases x {len(args.backends)} backends "
          f"({feasible} feasible, {args.cases - feasible} infeasible, seed {args.seed})"
          f"{' including headless replay' if host else ''}"
          f"{' and 4 native candidate/pricing pairs' if workshop else ''}"
          f"{' and native loader' if args.native_loader else ''}.")


if __name__ == "__main__":
    main()
