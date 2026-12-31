"""Measure isolated Space Age universe plans, with an auditable JSONL log.

  python scripts/measure-plans.py --output plans.jsonl
  python scripts/measure-plans.py --case sparse --repeats 1 --output smoke.jsonl
  python scripts/measure-plans.py --project save.metatorio --dump raw.json --provider optimize
  python scripts/measure-plans.py --check plans.jsonl

Each repetition swaps provider order. Allocation trials run separately, never
in the timing medians. The first solve's Rust net after dropping the answer
includes caches as well as any retained template. RSS includes Rust, HiGHS
and the rest of the process. High-water marks are cumulative, not additive.
Rows report the observed absolute turnover as a lower bound on gross flow.
Private routes may be missing. Older logs without terms keep their original
checks. The log includes resource names and prices. Keep private trials local.
"""
import argparse
import hashlib
import json
import math
import os
import platform
import statistics
import subprocess
import sys
import tempfile
from collections import defaultdict
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CASES = ("sparse", "dense", "rare", "legendary", "processor")
PROVIDERS = ("optimize", "physical")
BUILD = ("cargo test --release --offline --locked -p metatorio-runtime --no-default-features "
         "--features highs --test plan_cost --no-run --message-format=json-render-diagnostics").split()
PIPELINE = ("snapshot", "search", "publish", "replay")
REPLAYS = ("replay", "repeat", "fresh_replay")
MIB = 1024**2


def fixture(case):
    """Same six sites, machine cap, modules and transport as column_gen_bench.rs."""
    sites = [{"kind": "planet", "name": p} for p in ("nauvis", "vulcanus", "fulgora", "gleba", "aquilo")]
    sites.append({"kind": "space"})
    quality = case if case in ("rare", "legendary") else "normal"
    item, rate = ("quantum-processor", 0.5) if case == "processor" else ("electromagnetic-science-pack", 1)
    modules = [] if case == "sparse" else ["productivity-module-3", "quality-module-3", "speed-module-3"]
    target = {"location": sites[0], "flow": {"Item": {"id": item, "quality": quality}}}
    project = {
        "id": 1, "name": "Space Age",
        "settings": {"all_accessible": True, "solver": "highs",
                     "quality_limit": quality, "major_quality": quality},
        "planning": {"alternative_count": 1, "enumerate_modules": [
            {"id": name, "quality": quality} for name in modules]},
        "scopes": [{"universe": {
            "id": 10, "name": "six-site", "strict_source": True, "strict_sink": False,
            "targets": [{"id": 11, "flow": target, "amount": rate}],
            "external_inputs": [
                {"id": 12 + i, "flow": {"location": site, "flow": "Electricity"}, "penalty": 1e-6}
                for i, site in enumerate(sites)],
        }}],
    }
    header = {"game": "factorio", "requires": ["ordered-scopes"]}
    return json.dumps({"schema_version": header, "projects": [project]}, sort_keys=True).encode()


def fingerprint(data):
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def command(*args):
    return subprocess.check_output(args, cwd=ROOT).decode().strip()


def build():
    env = dict(os.environ, CARGO_BUILD_JOBS="2", CMAKE_GENERATOR="Ninja", CMAKE_BUILD_PARALLEL_LEVEL="2")
    artifacts = subprocess.check_output(BUILD, cwd=ROOT, env=env)
    for line in artifacts.splitlines():
        event = json.loads(line)
        if (event["reason"] == "compiler-artifact" and event["target"]["name"] == "plan_cost"
                and event["executable"] and event["profile"]["test"]):
            return Path(event["executable"])
    raise RuntimeError("cargo did not report the plan_cost test executable")


def trial(exe, args, provider, track, dump, doc):
    env = dict(os.environ, PLAN_DUMP=str(dump), PLAN_FILE=str(doc),
               PLAN_PROVIDER=provider, PLAN_ALLOC=str(int(track)),
               PLAN_LIMIT=str(args.limit_mib * MIB), RAYON_NUM_THREADS=str(args.threads))
    # Profiling traces and a nondefault search deadline change the workload.
    for key in ("METATORIO_CG_TRACE", "METATORIO_PLAN_PROFILE", "METATORIO_LP_SEARCH_SECONDS"):
        env.pop(key, None)
    proc = subprocess.run([str(exe), "--ignored", "--nocapture", "--exact", "plan_cost", "--test-threads=1"],
                          cwd=ROOT, env=env, capture_output=True, timeout=args.timeout)
    marker = b"PLAN_COST_JSON "
    if proc.returncode or marker not in proc.stdout:
        raise RuntimeError((proc.stdout + proc.stderr).decode("utf-8", "replace")[-4000:])
    return json.loads(proc.stdout.split(marker, 1)[1].splitlines()[0])


def require(ok, message):
    if not ok:
        raise ValueError(message)


def close(x, y, source, tolerance=1e-7):
    require(math.isfinite(x) and math.isfinite(y)
            and abs(x - y) <= tolerance * max(1, abs(x), abs(y)), f"{source}: {x} vs {y}")


def row_check(source, goal, residual, volume, surplus=False):
    """Row::accepts in metatorio-solver/src/activities.rs, in native units."""
    violation = max(0, -residual) if surplus else abs(residual)
    scale = min(1.0, volume if goal == 0 else abs(goal))
    allowance = 1e-7 * scale + 32 * sys.float_info.epsilon * volume
    require(all(map(math.isfinite, (residual, goal, volume))) and violation <= allowance,
            f"{source}: violation {violation} exceeds {allowance}, gross lower bound {volume}")
    return {"row": source, "residual": residual, "violation": violation,
            "gross_lower_bound": volume, "allowance": allowance}


def audit(point):
    """Recompute every public row, not just the goal, with independent sums."""
    require(all(q >= -1e-9 for q, _ in point["machines"]), "negative activity")
    machine = math.fsum(q * price for q, price in point["machines"])
    trades = math.fsum(point["purchases"] + point["disposals"])
    penalties = []
    for low, high, price, value, charge in point["budgets"]:
        excess = max(0, low - value if low is not None else 0, value - high if high is not None else 0)
        if price is None:
            close(excess, 0, "hard budget")
        penalties.append(excess * (price or 0))
        close(charge, penalties[-1], "soft budget charge")
    cost = math.fsum([machine, trades, *penalties])
    close(point["objective"], cost, "reconstructed cost")
    observed = point.get("observed_terms")
    balances = point["balances"]
    if observed is not None:
        require(len(observed) == len(balances), "missing volume evidence")
    net, violations, checks = [], [], []
    for i, (key, kind, physical, bought, sold, orders) in enumerate(balances):
        balance = math.fsum((physical, bought, -sold))
        require(math.isfinite(balance) and min(bought, sold) >= 0, f"invalid trade at row {i}")
        net.append(balance)
        if kind in ("indicator", "expression"):
            continue
        require(kind in ("target", "equal", "surplus"), f"unknown balance {kind}")
        goal = math.fsum(orders)
        residual = balance - goal
        if observed is None:
            # Old logs contain no evidence of internal turnover. Recheck
            # their original criterion, including any previous rejection.
            violations.append(max(0, -residual) if kind == "surplus" else abs(residual))
            scale = max(1, abs(goal), abs(physical), bought, sold)
            require(violations[-1] <= 1e-7 * scale, f"{kind} row {i}: {residual}")
            continue
        # Only disjoint, directly observed activity contributions earn
        # roundoff. Private routing and multi-column rows can make this a
        # lower bound. Keep the unexplained signed remainder visible.
        terms = observed[i]
        volume = max(abs(physical), math.fsum(map(abs, terms))) + bought + sold
        check = row_check(i, goal, residual, volume, kind == "surplus")
        check["unobserved_net"] = physical - math.fsum(terms)
        checks.append(check)
        violations.append(check["violation"])
    for j, (terms, rhs) in enumerate(point["equations"]):
        require(all(0 <= i < len(net) for i, _ in terms), "unknown expression row")
        actual = math.fsum(weight * net[i] for i, weight in terms)
        violations.append(abs(actual - rhs))
        if observed is None:
            close(actual, rhs, "target expression")
            continue
        # Two materials can cancel *within one activity*. Do not add their
        # separate volumes. Trades are distinct single-material columns.
        total = math.fsum(weight * balances[i][2] for i, weight in terms)
        trades = math.fsum(abs(w) * (balances[i][3] + balances[i][4]) for i, w in terms)
        checks.append(row_check(f"expression-{j}", rhs, actual - rhs, abs(total) + trades))
    result = {"cost": cost, "checked": len(violations), "max_violation": max(violations, default=0)}
    if observed is not None:
        result["rows"] = checks
    return result


def verify(sample, objectives):
    data = sample["data"]
    plan = data["plan"]["plan"]
    key = sample["case"]
    require(plan["model"]["solver"] == "highs", "expected HiGHS")
    require(all((s["rust"] is not None) == (sample["mode"] == "allocation")
                for s in data["stages"]), "wrong instrumentation mode")
    checks = {}
    for name in REPLAYS:
        checks[name] = audit(data[name])
        close(data["replay"]["objective"], data[name]["objective"], name)
    actual = data["replay"]["objective"]
    close(actual, plan["objective"], "plan vs replay", 1e-5)
    close(actual, objectives.setdefault(key, actual), f"paired trials {key}", 1e-5)
    return checks


def summarize(groups):
    for (case, provider), group in groups.items():
        timed = [p for p in group if p["mode"] == "time"]
        tracked = [p for p in group if p["mode"] == "allocation"]
        def median(trials, fn):
            if not trials:
                return None
            rows = ({s["name"]: s for s in p["data"]["stages"]} for p in trials)
            return round(statistics.median(fn(row) for row in rows), 3)
        plans = [s["data"]["plan"]["plan"] for s in group]
        first_models = [next((event["variables"] for _, event in s["data"]["progress"]
                              if event["stage"] == "solving" and event["variables"] is not None), None)
                        for s in group]
        rows = [row for sample in group for check in sample["audit"].values() for row in check.get("rows", ())]
        summary = {
            "case": case, "provider": provider, "runs": len(timed),
            "method": sorted({p["method"]["kind"] for p in plans}),
            "first_solve_columns": sorted({n for n in first_models if n is not None}),
            "model_columns": sorted({p["model"]["columns"]["total"] for p in plans}),
            "candidates": sorted({p["candidates"] for p in plans}),
            "candidates_used": sorted({p["candidates_used"] for p in plans}),
            "planning_notices": max(len(s["data"]["plan"]["planning_notices"]) for s in group),
            "max_fraction_of_allowance": max((r["violation"] / r["allowance"] if r["allowance"] else 0
                                              for r in rows), default=None),
            "max_violation": max(check["max_violation"] for s in group for check in s["audit"].values()),
            "replay_columns": sorted({s["data"]["replay"]["columns"]["total"] for s in group}),
            "cost": group[0]["data"]["replay"]["objective"],
            "ms": {stage: median(timed, lambda row: row[stage]["ns"] / 1e6)
                   for stage in ("catalog", "import", *PIPELINE, "repeat", "save", "reopen", "fresh_replay")},
            "pipeline_ms": median(timed, lambda row: sum(row[k]["ns"] for k in PIPELINE) / 1e6),
            "peak_rss_mib": {k: median(timed, lambda r: r[k]["process"]["peak_rss_bytes"] / MIB)
                             for k in ("catalog", "search", "replay", "fresh_replay")},
            "pipeline_allocs": median(tracked, lambda r: sum(r[k]["rust"]["allocations"] for k in PIPELINE)),
            "pipeline_requested_mib": median(tracked, lambda r: sum(
                r[k]["rust"]["requested_bytes"] for k in PIPELINE) / MIB),
            "replay_retained_bytes": median(tracked, lambda r: sum(
                r[k]["rust"]["net_bytes"] for k in ("replay", "drop_answer"))),
        }
        print(json.dumps(summary, ensure_ascii=False), file=sys.stderr)


def schedule(args, names):
    for tracked, repeats in [(False, args.repeats), (True, args.allocations)]:
        for i in range(repeats):
            for j, name in enumerate(names):
                order = args.provider[::-1] if (i + j) % 2 else args.provider
                for provider in order:
                    yield {"case": name, "provider": provider, "round": i + 1,
                           "mode": "allocation" if tracked else "time"}


def execute(args, out, workspace):
    tmp = Path(workspace)
    dump = tmp / "catalog.json"
    dump.write_bytes(args.dump.read_bytes())
    cases = {case: fixture(case) for case in args.case}
    if args.project:
        cases["file"] = args.project.read_bytes()
    for case, content in cases.items():
        (tmp / case).write_bytes(content)
    head = command("git", "rev-parse", "HEAD")
    exclude = []
    if args.output and args.output.resolve().is_relative_to(ROOT):
        exclude = [":(exclude)" + args.output.resolve().relative_to(ROOT).as_posix()]
    state = ("git", "status", "--porcelain", "--untracked-files=all", "--", ".", *exclude)
    status = command(*state)
    exe = args.reuse.resolve(strict=True) if args.reuse else build()
    built_head = command("git", "rev-parse", "HEAD")
    built_status = command(*state)
    if (head, status) != (built_head, built_status):
        print("Warning: HEAD or worktree status changed during build", file=sys.stderr)
    manifest = {
        "format": "metatorio-plan-cost-v1", "utc": datetime.now(timezone.utc).isoformat(),
        "revision": head, "dirty": bool(status), "python": platform.python_version(),
        "status": fingerprint(status.encode()), "built_revision": built_head, "built_dirty": bool(built_status),
        "built_status": fingerprint(built_status.encode()), "build": None if args.reuse else BUILD,
        "reused_binary": bool(args.reuse), "rustc": command("rustc", "-Vv"),
        "binary": fingerprint(exe.read_bytes()), "driver": fingerprint(Path(__file__).read_bytes()),
        "platform": platform.platform(), "cpu": platform.processor(), "logical_cpus": os.cpu_count(),
        "rayon_threads": args.threads, "limit_mib": args.limit_mib,
        "dump": fingerprint(dump.read_bytes()), "inputs": {k: fingerprint(v) for k, v in cases.items()},
        "schedule": list(schedule(args, list(cases))),
    }
    print(json.dumps(manifest), file=out, flush=True)
    for job in manifest["schedule"]:
        print(*job.values(), file=sys.stderr, flush=True)
        data = trial(exe, args, job["provider"], job["mode"] == "allocation", dump, tmp / job["case"])
        yield {**job, "data": data}


def samples(args, out):
    if args.check:
        with args.check.open(encoding="utf-8") as f:
            header = json.loads(next(f))
            require(header["format"] == "metatorio-plan-cost-v1", "unknown format")
            for expected, line in zip(header["schedule"], f, strict=True):
                sample = json.loads(line)
                require(all(sample[k] == v for k, v in expected.items()), "unexpected trial order")
                yield sample
    else:
        with tempfile.TemporaryDirectory(prefix="metatorio-plans-") as tmp:
            yield from execute(args, out, tmp)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    io = parser.add_mutually_exclusive_group()
    io.add_argument("--check", type=Path, help="recompute from an existing log without building or solving")
    io.add_argument("--output", type=Path, help="new JSONL file; defaults to stdout")
    parser.add_argument("--reuse", type=Path, help="trusted plan_cost test executable, skips Cargo; "
                        "revision and status then describe the trial workspace, not the build")
    parser.add_argument("--dump", type=Path, default=ROOT / "assets/data-raw-dump.json")
    parser.add_argument("--project", type=Path, help="file with one universe across all projects, unchanged settings")
    parser.add_argument("--case", choices=CASES, action="append", help="repeatable; default sparse and dense")
    parser.add_argument("--provider", choices=PROVIDERS, action="append", help="repeatable; default optimize for files, both for built-in cases")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--allocations", type=int, default=1)
    parser.add_argument("--threads", type=int, default=2, help="Rayon worker count")
    parser.add_argument("--limit-mib", type=int, default=3072, help="sampled process memory guard")
    parser.add_argument("--timeout", type=int, default=300, help="per trial in seconds")
    args = parser.parse_args()
    args.case = args.case or ([] if args.project else ["sparse", "dense"])
    args.provider = args.provider or (["optimize"] if args.project else list(PROVIDERS))
    if not args.check and (sys.platform not in ("linux", "win32") or sys.maxsize < 2**32):
        parser.error("measurement requires 64-bit Linux or Windows")
    if min(args.threads, args.limit_mib, args.timeout, args.repeats) < 1 or args.allocations < 0:
        parser.error("positive limits and timing runs required, allocations can be zero")
    if len(set(args.case)) != len(args.case) or len(set(args.provider)) != len(args.provider):
        parser.error("duplicate case or provider")
    groups = defaultdict(list)
    objectives = {}
    out = args.output.open("x", encoding="utf-8") if args.output else sys.stdout
    try:
        for sample in samples(args, out):
            try:
                checks = verify(sample, objectives)
                if args.check:
                    require(sample["audit"] == checks, "stored audit disagrees with ledger")
                sample["audit"] = checks
            finally:
                if not args.check:
                    print(json.dumps(sample, allow_nan=False, separators=(",", ":")), file=out, flush=True)
            groups[(sample["case"], sample["provider"])].append(sample)
    finally:
        if args.output:
            out.close()
    require(groups, "empty measurement log")
    summarize(groups)


if __name__ == "__main__":
    main()
