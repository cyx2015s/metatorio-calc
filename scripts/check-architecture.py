#!/usr/bin/env python3
"""Check selected package boundaries without compiling by default.

Run each profile separately. A workspace-wide resolve unifies features and can
make a shell appear to install the very plugins its consumers opt in to.
"""

import argparse
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys


def packages(names):
    return {"metatorio-" + name for name in names.split()}


GUI = packages("app game-tauri factorio-tauri") | {
    "tauri", "egui", "eframe", "webkit2gtk", "gtk", "webview2-com",
}
EDITORS = packages("factorio-host factorio-tauri")
MCP = packages("game-mcp factorio-mcp") | {"rmcp"}
STDIO = packages("game-mcp/stdio") | {"rmcp/transport-io"}
SERVER = packages("game-mcp/http") | {"axum", "rmcp/transport-streamable-http-server"}
HTTP = SERVER | {"reqwest", "hyper", "ureq"}
PRODUCT = EDITORS | MCP | packages("headless")
HOST = GUI | PRODUCT | packages("workspace")
LIBRARY = HOST | HTTP | packages("bundle")
MODS = packages("factorio-se")
PROVIDERS = packages("factorio-browser factorio-insights factorio-network factorio-recommend")
ALGORITHMS = packages("browser insights network recommend")
FACTORIO = EDITORS | PROVIDERS | MODS | packages(
    "factorio factorio-mcp factorio-engine factorio-candidates factorio-catalog factorio-model factorio-project data data-codegen core runtime icons factorio-output factorio-lua extensions"
)
# A facade with no selected solver must not pull in a default backend.
# In particular the portable profile works without either native toolchain.
BACKENDS = {"good_lp", "microlp", "clarabel", "highs", "highs-sys", "soplex-rs", "soplex-sys"}
OTHER_BACKENDS = BACKENDS - {"microlp", "good_lp"}
MATH = packages("solver production") | BACKENDS
SCRIPTS = packages("lua factorio-lua") | {"mlua", "mlua-sys", "metatorio-extensions/lua"}
DEFAULTS = packages("bundle factorio") | PROVIDERS | MODS
DOCUMENTS = packages("workspace games tasks/host")
MCP_EXTRAS = GUI | FACTORIO | BACKENDS | SCRIPTS | packages("headless bundle")
FACTORY_TOOLS = packages("factorio-host factorio-mcp game-mcp")
HOST_EXTRAS = GUI | DEFAULTS | SCRIPTS | HTTP | STDIO | packages("headless")
WINDOW = DOCUMENTS | packages("factorio-host game-tauri factorio-tauri")

# Root, features (None = default, "*" = all), forbidden and required edges.
CHECKS = [
    ("sparse", "*", LIBRARY | MATH | FACTORIO | SCRIPTS | packages("forms games json tasks")),
    ("json", "*", LIBRARY | MATH | FACTORIO | SCRIPTS | packages("forms games tasks")),
    ("tasks", "*", LIBRARY | MATH | FACTORIO | SCRIPTS | packages("forms games json")),
    ("forms", "*", LIBRARY | MATH | FACTORIO | SCRIPTS | packages("games")),
    ("data", "*", LIBRARY | MATH | SCRIPTS | packages("forms games")),
    ("icons", "*", LIBRARY | MATH | SCRIPTS | packages("forms games core runtime")),
    ("solver", "*", LIBRARY | FACTORIO | SCRIPTS | packages("forms games production")),
    ("solver", "", BACKENDS),
    ("solver", "microlp", OTHER_BACKENDS),
    ("solver", "highs", BACKENDS - {"highs", "highs-sys"}, {"highs"}),
    ("reachability", "*", LIBRARY | MATH | FACTORIO | SCRIPTS | packages("forms games network browser")),
    ("production", "*", LIBRARY | FACTORIO | SCRIPTS | packages("forms games")),
    ("core", "*", LIBRARY | MATH | SCRIPTS | packages("games")),
    ("games", "*", LIBRARY | MATH | FACTORIO | SCRIPTS | packages("forms tasks workspace")),
    ("workspace", "*", (LIBRARY - packages("workspace")) | MATH | FACTORIO | SCRIPTS | packages("forms"), packages("games tasks/host")),
    ("lua", "*", LIBRARY | FACTORIO | MATH),
    ("insights", "*", LIBRARY | SCRIPTS | FACTORIO | BACKENDS | packages("network forms"), packages("production")),
    ("recommend", "*", LIBRARY | SCRIPTS | FACTORIO | MATH | SCRIPTS | packages("games forms network browser insights")),
    ("network", "*", LIBRARY | SCRIPTS | FACTORIO | MATH | packages("forms games"), packages("sparse")),
    ("factorio-model", "*", LIBRARY | BACKENDS | SCRIPTS | PROVIDERS | packages(
        "runtime factorio-candidates factorio-project production network icons extensions"), packages("factorio-catalog")),
    ("factorio-candidates", "*", LIBRARY | BACKENDS | SCRIPTS | PROVIDERS | packages(
        "runtime factorio-project production network icons extensions"), packages("factorio-model factorio-catalog")),
    ("factorio-engine", "*", LIBRARY | SCRIPTS | PROVIDERS | packages(
        "runtime factorio-project network icons extensions"), packages("factorio-candidates factorio-model production")),
    ("factorio-engine", "", LIBRARY | BACKENDS),
    ("factorio-project", "*", LIBRARY | BACKENDS | SCRIPTS | PROVIDERS | packages(
        "runtime factorio-candidates production network icons extensions"), packages("factorio-model factorio-catalog ecs")),
    ("factorio-se", "*", LIBRARY | MATH | SCRIPTS | PROVIDERS | packages(
        "runtime factorio-engine factorio-project factorio-model factorio-candidates"), packages("factorio-catalog")),
    ("bundle", "space-exploration", HOST | HTTP | BACKENDS | SCRIPTS | PROVIDERS, MODS),
    ("factorio-catalog", "*", LIBRARY | MATH | SCRIPTS | MODS | PROVIDERS | packages("runtime network icons extensions")),
    ("factorio-output", "*", LIBRARY | MATH | SCRIPTS | PROVIDERS | packages("runtime network games")),
    ("factorio-network", "*", LIBRARY | MATH | SCRIPTS | (PROVIDERS - packages("factorio-network"))
     | packages("runtime extensions"), packages("network factorio-output")),
    ("runtime", "*", LIBRARY | SCRIPTS | PROVIDERS | packages("extensions network recommend")),
    # Enabling an adapter should install its algorithm but no sibling.
    *((name, "*", LIBRARY | SCRIPTS | (PROVIDERS - packages(name)), packages(algorithm))
      for name, algorithm in (("factorio-insights", "insights"), ("factorio-browser", "browser"))),
    ("factorio-recommend", "*", LIBRARY | MATH | SCRIPTS | (PROVIDERS - packages("factorio-recommend"))
     | packages("runtime factorio-project extensions"), packages("recommend factorio-catalog")),
    ("factorio-browser", None, LIBRARY | BACKENDS),
    ("browser", "*", LIBRARY | MATH | SCRIPTS | FACTORIO | packages("network insights forms")),
    ("factorio", "", LIBRARY | BACKENDS | PROVIDERS | SCRIPTS, packages("runtime")),
    ("factorio", "*", LIBRARY | packages("icons extensions"), PROVIDERS | packages("factorio-lua lua")),
    ("bundle", "factorio,browser", HOST | HTTP | SCRIPTS | BACKENDS | (PROVIDERS - packages("factorio-browser")), packages("factorio-browser browser")),
    ("bundle", "factorio,recommend", HOST | HTTP | SCRIPTS | BACKENDS | (PROVIDERS - packages("factorio-recommend")),
     packages("factorio/recommend factorio-recommend recommend")),
    ("bundle", "browser,network,marginals,recommend,insights", HOST | HTTP | SCRIPTS | MATH | FACTORIO | SCRIPTS | ALGORITHMS),
    ("factorio-lua", "*", LIBRARY | DEFAULTS | MATH | packages("forms extensions icons runtime"),
     packages("factorio-catalog")),
    ("extensions", None, LIBRARY | DEFAULTS | SCRIPTS),
    ("extensions", "*", LIBRARY | DEFAULTS),
    ("bundle", "*", GUI | HTTP | MCP | packages("headless"), DOCUMENTS | packages("factorio-host")),
    ("bundle", "sessions", (HOST - packages("workspace")) | HTTP | FACTORIO | SCRIPTS | MATH, DOCUMENTS),
    ("bundle", "factorio-editor,microlp", GUI | HTTP | MCP | SCRIPTS | PROVIDERS, DOCUMENTS | packages("factorio-host")),
    ("bundle", "", HOST | HTTP | FACTORIO | MATH | SCRIPTS),
    ("bundle", "factorio,marginals,highs", HOST | HTTP | SCRIPTS | (PROVIDERS - packages("factorio-insights")), packages("factorio-insights insights")),
    ("game-tauri", "*", FACTORIO | MATH | MCP | SCRIPTS | packages("bundle") |
     {"tauri-plugin-updater", "tauri-plugin-single-instance", "tauri-plugin-process"}, DOCUMENTS),
    ("game-mcp", "", MCP_EXTRAS | HTTP | STDIO, DOCUMENTS),
    ("game-mcp", "stdio", MCP_EXTRAS | HTTP, DOCUMENTS | STDIO),
    ("game-mcp", "*", MCP_EXTRAS, DOCUMENTS | SERVER | STDIO),
    ("factorio-host", None, HOST_EXTRAS | MCP, DOCUMENTS | packages("runtime")),
    ("factorio-host", "microlp", HOST_EXTRAS | MCP | OTHER_BACKENDS, {"microlp"}),
    ("factorio-host", "*", HOST_EXTRAS | MCP, DOCUMENTS),
    ("factorio-mcp", "", HOST_EXTRAS | BACKENDS, DOCUMENTS | MCP | packages("factorio-host")),
    ("factorio-tauri", "*", MCP | DEFAULTS | BACKENDS | SCRIPTS, WINDOW - packages("factorio-tauri")),
    ("headless", "", GUI | HTTP | MCP | FACTORIO | MATH | SCRIPTS | packages("workspace"), packages("games")),
    ("headless", "*", GUI, FACTORY_TOOLS | STDIO | SERVER),
    ("headless", None, GUI, FACTORY_TOOLS | STDIO | SERVER),
    ("headless", "product,microlp", GUI | OTHER_BACKENDS, FACTORY_TOOLS | STDIO | SERVER),
    ("headless", "factorio-editor,microlp", GUI | MCP | SERVER | OTHER_BACKENDS, DOCUMENTS | packages("factorio-host")),
    ("headless", "factorio-editor,stdio,microlp", GUI | SERVER | OTHER_BACKENDS | packages("factorio-mcp"), DOCUMENTS | STDIO),
    ("headless", "factorio-mcp,stdio,microlp", GUI | SERVER | OTHER_BACKENDS, FACTORY_TOOLS | STDIO),
    ("headless", "factorio-lua,highs", GUI | HTTP | MCP | PROVIDERS | EDITORS | packages("extensions"), packages("factorio-lua")),
    ("headless", "factorio,highs", GUI | HTTP | MCP | SCRIPTS | PROVIDERS | EDITORS | packages("extensions"), packages("factorio")),
    ("app", "", SCRIPTS | MCP | PROVIDERS | MODS | BACKENDS, WINDOW),
    ("app", "highs", MCP | SCRIPTS | PROVIDERS | OTHER_BACKENDS - {"highs", "highs-sys"}, WINDOW | {"highs"}),
    ("app", "product,highs", STDIO, WINDOW | FACTORY_TOOLS | SERVER | PROVIDERS | MODS | {"highs"}),
    ("app", None, STDIO, WINDOW | FACTORY_TOOLS | SERVER | PROVIDERS | MODS),
]

# A weak or disabled feature can still hide a direct game dependency.
SDK = packages("json games tasks workspace") | {"ecs-app"}
EXECUTABLE = SDK | packages("game-mcp bundle factorio-host factorio-mcp")
LOCAL_DEPS = {
    "workspace": SDK,
    "game-tauri": SDK,
    "game-mcp": SDK,
    "headless": EXECUTABLE | packages("extensions forms"),
    "app": (EXECUTABLE - packages("factorio-host")) | packages("game-tauri factorio-tauri"),
}


def declared_edges(root):
    command = ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
    metadata = json.loads(subprocess.check_output(command, cwd=root))
    members = {p["name"]: p for p in metadata["packages"]}
    failed = 0
    for short, allowed in LOCAL_DEPS.items():
        package = members["metatorio-" + short]
        for dep in package["dependencies"]:
            if dep["kind"] == "dev" or not dep.get("path") or dep["name"] in allowed:
                continue
            failed += 1
            print(f"  forbidden declaration: {package['name']} -> {dep['name']}", file=sys.stderr)
    return failed


def command(package, features):
    args = ["cargo", "tree", "--locked", "--color", "never", "-p", package,
            "--edges", "normal,build", "--prefix", "depth", "--format", "|{f}|{p}"]
    if features == "*":
        return args + ["--all-features"]
    if features is not None:
        args.append("--no-default-features")
        if features:
            args.extend(["--features", features])
    return args


def dependency_paths(tree, root, tracked, requested=()):
    # Cargo elides repeated subtrees with (*). Keep just one witness per tracked dependency.
    stack, paths = [], {}
    for line in tree.splitlines():
        if not line.strip() or re.fullmatch(r"\d*\s*\[build-dependencies\]", line):
            continue
        match = re.match(r"^(\d+)\s*\|([^|]*)\|(\S+)", line)
        if not match:
            raise ValueError(f"unexpected cargo tree output: {line!r}")
        depth, features, name = match.groups()
        depth = int(depth)
        if depth > len(stack) or (depth == 0 and (stack or name != root)):
            raise ValueError(f"invalid depth or root for {root}: {line!r}")
        enabled = {feature.strip() for feature in features.split(",")}
        if depth == 0 and not enabled.issuperset(requested):
            raise ValueError(f"expected {requested} in root features: {line!r}")
        stack[depth:] = [name]
        if name in tracked:
            paths.setdefault(name, " -> ".join(stack))
        for feature in sorted(enabled):
            key = name + "/" + feature
            if key in tracked:
                paths.setdefault(key, " -> ".join(stack) + "/" + feature)
    if not stack:
        raise ValueError(f"empty cargo tree for {root}")
    return paths


def self_test():
    tree = """0|desktop,workshop|root v1.0
1||first v1.0
2|a,details|plugin v2.0 (C:\\src\\plugin)
1||second v1.0
2||plugin v2.0 (*)
[build-dependencies]
2||build v1.0"""
    actual = dependency_paths(tree, "root", {"other", "plugin/details", "build"}, ["workshop"])
    expected = {"plugin/details": "root -> first -> plugin/details",
                "build": "root -> second -> build"}
    if actual != expected:
        raise AssertionError(actual)
    for invalid in ("", "0||wrong", "0||root\n2||child", "0||root\nunknown"):
        try:
            dependency_paths(invalid, "root", set())
        except ValueError:
            continue
        raise AssertionError(invalid)
    print("Architecture parser self-test passed")


def standalone(root):
    """Build the game SDK without any of the product's files. Python 3.11+."""
    import shutil
    import tempfile
    import tomllib

    members = ["vendor/ecs-app"] + [
        "crates/metatorio-" + name for name in ("json", "tasks", "forms", "games", "workspace", "recommend")
    ]
    # Preserve the actual inherited versions and features. Unused path
    # entries stay unresolved. Using one would require an absent directory.
    cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
    inherited = cargo[cargo.index("[workspace.dependencies]"):].split("\n[", 1)[0]
    workspace = '[workspace]\nresolver = "2"\nmembers = ' + json.dumps(members) + "\n\n" + inherited

    def locked(directory):
        with (directory / "Cargo.lock").open("rb") as f:
            return {(p["name"], p["version"], p.get("source"), p.get("checksum"))
                    for p in tomllib.load(f)["package"]}

    with tempfile.TemporaryDirectory(prefix="metatorio-sdk-") as folder:
        target = Path(folder)
        for member in members:
            source, dest = root / member, target / member
            dest.mkdir(parents=True)
            shutil.copyfile(source / "Cargo.toml", dest / "Cargo.toml")
            for child in ("src", "tests", "examples"):
                if (source / child).is_dir():
                    shutil.copytree(source / child, dest / child)
            if (source / "build.rs").exists():
                shutil.copyfile(source / "build.rs", dest / "build.rs")
        (target / "Cargo.toml").write_text(workspace, encoding="utf-8")
        shutil.copyfile(root / "Cargo.lock", target / "Cargo.lock")
        # Cargo prunes missing workspace roots. Reject any version it did
        # not obtain from the full workspace lock before compiling the SDK.
        options = ["--workspace", "--all-features"]
        subprocess.run(["cargo", "tree", *options, "--depth", "0"], cwd=target, check=True)
        added = locked(target) - locked(root)
        if added:
            raise ValueError(f"isolated resolution left the workspace lock: {added}")
        subprocess.run(["cargo", "test", *options, "--locked"], cwd=target, check=True)
    print(f"Standalone game SDK passed with {len(members)} workspace packages")


def installations(root):
    """Compilation can add code to SDKs without selecting it in the host."""
    # Force the same SDK capabilities a second dependency could enable,
    # including the ability to read executable Factorio manifests. They
    # must be absent in discovery and invocation until selected by bundle.
    extra = ["metatorio-factorio/" + f for f in
             ("lua", "browser", "network", "marginals", "recommend", "insights")]
    for features in (["factorio", "highs"] + extra,
                     ["factorio", "microlp", "metatorio-factorio/highs"],
                     ["product", "factorio-editor", "highs"],
                     ["factorio-extensions", "highs", "marginals", "browser", "network",
                      "metatorio-extensions/lua"]):
        subprocess.run(["cargo", "test", "--locked", "-p", "metatorio-bundle",
                        "--no-default-features", "--features", ",".join(features),
                        "--test", "selection", "--test", "configured_processes",
                        "--test", "workspace_scripts"], cwd=root, check=True)
    print("Host opt-in passed under unified, product and selective builds")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="test parsing without Cargo")
    parser.add_argument("--installations", action="store_true",
                        help="exercise actual host registration under Cargo feature unification")
    parser.add_argument("--standalone", action="store_true",
                        help="test a detached SDK copy, without a solver or game (Python 3.11+)")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0

    root = next(p for p in Path(__file__).resolve().parents if (p / "Cargo.toml").is_file())
    if args.standalone:
        standalone(root)
    if args.installations:
        installations(root)
    if args.standalone or args.installations:
        return 0
    violations = declared_edges(root)
    failed = 0
    for short, features, forbidden, *positive in CHECKS:
        required = positive[0] if positive else set()
        name = "metatorio-" + short
        args = command(name, features)
        try:
            tree = subprocess.check_output(args, cwd=root, encoding="utf-8", errors="replace")
            requested = set(features.split(",")) if features and features != "*" else set()
            # Cargo reports dependency features on that package, not on
            # the root. Require their presence in addition to any effects.
            dependencies = {item for item in requested if "/" in item}
            required = required | dependencies
            paths = dependency_paths(tree, name, forbidden | required, requested - dependencies)
            missing = required - paths.keys()
            unexpected = forbidden & paths.keys()
        except (OSError, subprocess.CalledProcessError, ValueError) as error:
            print(f"{shlex.join(args)}\n{error}", file=sys.stderr)
            return 2
        if missing or unexpected:
            failed += 1
            print(shlex.join(args), file=sys.stderr)
            for key in sorted(unexpected):
                print(f"  forbidden: {paths[key]}", file=sys.stderr)
            for key in sorted(missing):
                print(f"  missing: {key}", file=sys.stderr)
    print(f"Architecture: {len(CHECKS)} profiles, {failed} failed, {violations} invalid direct dependencies")
    return int(bool(failed or violations))


if __name__ == "__main__":
    sys.exit(main())
