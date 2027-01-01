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


NATIVE = packages("native game-native activity-native factorio-native")
GUI = NATIVE | packages("app game-tauri factorio-tauri dsp-desktop") | {
    "tauri", "egui", "eframe", "webkit2gtk", "gtk", "webview2-com",
}
EDITORS = packages("factorio-host factorio-tauri factorio-native")
MCP = packages("game-mcp factorio-mcp") | {"rmcp"}
STDIO = packages("game-mcp/stdio") | {"rmcp/transport-io"}
SERVER = packages("game-mcp/http") | {"axum", "rmcp/transport-streamable-http-server"}
HTTP = SERVER | {"reqwest", "hyper", "ureq"}
PRODUCT = EDITORS | MCP | packages("headless")
HOST = GUI | PRODUCT | packages("workspace")
LIBRARY = HOST | HTTP | packages("bundle")
PROVIDERS = packages("factorio-browser factorio-insights factorio-network factorio-recommend")
ALGORITHMS = packages("browser insights network recommend")
FACTORIO = EDITORS | PROVIDERS | packages(
    "factorio factorio-mcp factorio-engine factorio-candidates factorio-catalog factorio-model factorio-project data data-codegen core runtime icons factorio-output factorio-lua extensions"
)
# A facade with no selected solver must not pull in a default backend.
# In particular the portable profile works without either native toolchain.
BACKENDS = {"good_lp", "microlp", "clarabel", "highs", "highs-sys", "soplex-rs", "soplex-sys"}
OTHER_BACKENDS = BACKENDS - {"microlp", "good_lp"}
MATH = packages("solver production") | BACKENDS
DSP = packages("dsp dsp-logistics")
FOUNDRY = packages("foundry foundry-layout")
ADAPTERS = packages("activity-io lua") | FOUNDRY | DSP
STANDALONE = PRODUCT | FACTORIO | packages("bundle")
SCRIPTS = packages("lua factorio-lua") | {"mlua", "mlua-sys", "metatorio-extensions/lua"}
# Webview transports may themselves use HTTP. The independent adapter and
# window must not install the product services or its update lifecycle.
PRODUCT_SERVICES = PRODUCT | NATIVE | {
    "tauri-plugin-updater", "tauri-plugin-opener", "tauri-plugin-single-instance",
    "tauri-plugin-process",
}
DESKTOP_EXTRAS = PRODUCT_SERVICES | FACTORIO | SCRIPTS | FOUNDRY | packages("app bundle")
# The main executable may select games from the bundle without installing
# the separate Factorio project editor and product services.
DOCUMENT_APP_EXTRAS = PRODUCT_SERVICES | FACTORIO | SCRIPTS | {
    "metatorio-app/factorio-editor", "metatorio-bundle/factorio-editor", "metatorio-bundle/factorio-extensions",
}
DEFAULTS = DSP | FOUNDRY | packages("bundle factorio") | PROVIDERS
# A document host has no game or LP policy. Its optional activity tools
# may link the generic model reader, never a concrete solver backend.
DOCUMENTS = packages("workspace games tasks/host")
ACTIVITY_TOOLS = packages("activity-io/host")
MCP_EXTRAS = GUI | FACTORIO | FOUNDRY | DSP | BACKENDS | SCRIPTS | packages("headless bundle")
FACTORY_TOOLS = packages("factorio-host factorio-mcp game-mcp/activities") | ACTIVITY_TOOLS
HOST_EXTRAS = GUI | DEFAULTS | SCRIPTS | HTTP | STDIO | packages("headless")

# Root, Cargo features (None = default, "*" = all, otherwise explicit only),
# forbidden transitive packages or package/feature pairs. The optional last
# set asserts positive wiring: a disconnected switch must not pass as lean.
CHECKS = [
    ("sparse", "*", LIBRARY | MATH | ADAPTERS | FACTORIO | SCRIPTS | packages("forms games json tasks")),
    ("json", "*", LIBRARY | MATH | FACTORIO | ADAPTERS | packages("forms games tasks")),
    ("tasks", "*", LIBRARY | MATH | FACTORIO | ADAPTERS | packages("forms games json")),
    ("forms", "*", LIBRARY | MATH | FACTORIO | ADAPTERS | SCRIPTS | packages("games")),
    ("data", "*", LIBRARY | MATH | ADAPTERS | packages("forms games")),
    ("icons", "*", LIBRARY | MATH | ADAPTERS | packages("forms games core runtime")),
    ("solver", "*", LIBRARY | FACTORIO | ADAPTERS | packages("forms games production")),
    ("solver", "", BACKENDS),
    ("solver", "microlp", OTHER_BACKENDS),
    ("solver", "highs", BACKENDS - {"highs", "highs-sys"}, {"highs"}),
    ("reachability", "*", LIBRARY | MATH | FACTORIO | ADAPTERS | packages("forms games network browser")),
    ("production", "*", LIBRARY | FACTORIO | ADAPTERS | packages("forms games")),
    ("core", "*", LIBRARY | MATH | ADAPTERS | packages("games")),
    ("games", "*", LIBRARY | MATH | FACTORIO | ADAPTERS | packages("forms tasks workspace")),
    ("workspace", "*", (LIBRARY - packages("workspace")) | MATH | FACTORIO | ADAPTERS |
     SCRIPTS | packages("forms"), packages("games tasks/host")),
    ("activity-io", "*", LIBRARY | FACTORIO | packages("foundry lua")),
    ("lua", "", LIBRARY | FACTORIO | MATH | packages("activity-io foundry")),
    ("lua", "*", LIBRARY | FACTORIO | packages("foundry")),
    ("foundry", "*", LIBRARY | FACTORIO | DSP | packages("foundry-layout")),
    ("foundry-layout", "*", LIBRARY | FACTORIO | DSP),
    ("dsp", "*", LIBRARY | FACTORIO | FOUNDRY | SCRIPTS | packages("activity-io dsp-logistics")),
    ("dsp-logistics", "*", LIBRARY | FACTORIO | FOUNDRY | SCRIPTS | packages("activity-io")),
    ("dsp", "", BACKENDS | packages("network insights browser")),
    # Network analysis can consume solved production without installing any
    # one game. The physical Factorio handoff does not solve or load files.
    ("insights", "*", LIBRARY | ADAPTERS | FACTORIO | BACKENDS | packages("network forms"), packages("production")),
    ("foundry", "", BACKENDS | packages("insights")),
    ("recommend", "*", LIBRARY | ADAPTERS | FACTORIO | MATH | SCRIPTS | packages("games forms network browser insights")),
    ("network", "*", LIBRARY | ADAPTERS | FACTORIO | MATH | packages("forms games"), packages("sparse")),
    ("factorio-model", "*", LIBRARY | BACKENDS | ADAPTERS | PROVIDERS | packages(
        "runtime factorio-candidates factorio-project production network icons extensions"), packages("factorio-catalog")),
    ("factorio-candidates", "*", LIBRARY | BACKENDS | ADAPTERS | PROVIDERS | packages(
        "runtime factorio-project production network icons extensions"), packages("factorio-model factorio-catalog")),
    ("factorio-engine", "*", LIBRARY | ADAPTERS | PROVIDERS | packages(
        "runtime factorio-project network icons extensions"), packages("factorio-candidates factorio-model production")),
    ("factorio-engine", "", LIBRARY | BACKENDS),
    ("factorio-project", "*", LIBRARY | BACKENDS | ADAPTERS | PROVIDERS | packages(
        "runtime factorio-candidates production network icons extensions"), packages("factorio-model factorio-catalog ecs")),
    ("factorio-catalog", "*", LIBRARY | MATH | ADAPTERS | PROVIDERS | packages("runtime network icons extensions")),
    ("factorio-output", "*", LIBRARY | MATH | ADAPTERS | PROVIDERS | packages("runtime network games")),
    ("factorio-network", "*", LIBRARY | MATH | ADAPTERS | (PROVIDERS - packages("factorio-network"))
     | packages("runtime extensions"), packages("network factorio-output")),
    ("runtime", "*", LIBRARY | ADAPTERS | PROVIDERS | packages("extensions network recommend")),
    # Enabling an adapter should install its algorithm but no sibling.
    *((name, "*", LIBRARY | ADAPTERS | (PROVIDERS - packages(name)), packages(algorithm))
      for name, algorithm in (("factorio-insights", "insights"), ("factorio-browser", "browser"))),
    ("factorio-recommend", "*", LIBRARY | MATH | ADAPTERS | (PROVIDERS - packages("factorio-recommend"))
     | packages("runtime factorio-project extensions"), packages("recommend factorio-catalog")),
    ("factorio-browser", None, LIBRARY | BACKENDS),
    ("browser", "*", LIBRARY | MATH | ADAPTERS | FACTORIO | packages("network insights forms")),
    ("factorio", "", LIBRARY | ADAPTERS | BACKENDS | PROVIDERS | SCRIPTS, packages("runtime")),
    # The Lua process compiler uses the bare VM. Catalog adapters, the
    # workspace inspector and the examples of other games must stay out.
    ("factorio", "*", LIBRARY | DSP | FOUNDRY | packages("icons extensions activity-io lua/activities"),
     PROVIDERS | packages("factorio-lua lua")),
    ("bundle", "factorio,browser", HOST | HTTP | ADAPTERS | BACKENDS | (PROVIDERS - packages("factorio-browser")), packages("factorio-browser browser")),
    ("bundle", "factorio,recommend", HOST | HTTP | ADAPTERS | BACKENDS | (PROVIDERS - packages("factorio-recommend")),
     packages("factorio/recommend factorio-recommend recommend")),
    ("bundle", "browser,network,marginals,recommend,insights", HOST | HTTP | ADAPTERS | MATH | FACTORIO | SCRIPTS | ALGORITHMS),
    ("factorio-lua", "*", LIBRARY | DEFAULTS | MATH | packages("forms activity-io extensions icons runtime"),
     packages("factorio-catalog")),
    ("extensions", None, LIBRARY | DEFAULTS | SCRIPTS),
    ("extensions", "*", LIBRARY | DEFAULTS),
    ("bundle", "*", GUI | HTTP | MCP | packages("headless"), DOCUMENTS | packages("factorio-host")),
    ("bundle", "sessions", (HOST - packages("workspace")) | HTTP | FACTORIO | ADAPTERS | MATH, DOCUMENTS),
    ("bundle", "sessions,catalog,microlp", (HOST - packages("workspace")) | HTTP | FACTORIO | DSP | FOUNDRY | SCRIPTS, DOCUMENTS | packages("activity-io/host")),
    ("bundle", "factorio-editor,microlp", GUI | HTTP | MCP | DSP | FOUNDRY | SCRIPTS | PROVIDERS, DOCUMENTS | packages("factorio-host")),
    ("bundle", "", HOST | HTTP | FACTORIO | MATH | ADAPTERS | SCRIPTS),
    ("bundle", "factorio,marginals,highs", HOST | HTTP | ADAPTERS | SCRIPTS | (PROVIDERS - packages("factorio-insights")), packages("factorio-insights insights")),
    ("bundle", "foundry,catalog,dsp,marginals,microlp", HOST | HTTP | FACTORIO | SCRIPTS | OTHER_BACKENDS | packages("network dsp-logistics foundry-layout")),
    ("bundle", "catalog,microlp", HOST | HTTP | FACTORIO | DSP | FOUNDRY | SCRIPTS | OTHER_BACKENDS),
    ("bundle", "lua-adapters,highs", HOST | HTTP | FACTORIO | DSP | FOUNDRY),
    ("bundle", "dsp,microlp", HOST | HTTP | FACTORIO | FOUNDRY | SCRIPTS | OTHER_BACKENDS | packages("dsp-logistics browser network insights dsp/editors")),
    ("bundle", "factorio,highs", HOST | HTTP | ADAPTERS | SCRIPTS | PROVIDERS | packages("icons extensions")),
    ("bundle", "factorio-extensions,microlp", HOST | HTTP | FOUNDRY | DSP | SCRIPTS | PROVIDERS | OTHER_BACKENDS),
    ("game-tauri", "", DESKTOP_EXTRAS | ADAPTERS | MATH, DOCUMENTS),
    ("game-tauri", "*", DESKTOP_EXTRAS | DSP | BACKENDS, DOCUMENTS | ACTIVITY_TOOLS),
    ("dsp-desktop", "", DESKTOP_EXTRAS | packages("activity-io dsp-logistics") | ALGORITHMS,
     packages("dsp/editors dsp/highs game-tauri")),
    ("dsp-desktop", "*", DESKTOP_EXTRAS | packages("activity-io")),
    ("app", "highs", DOCUMENT_APP_EXTRAS | MATH | ADAPTERS),
    ("app", "catalog,highs", DOCUMENT_APP_EXTRAS | DSP | FOUNDRY),
    ("app", "lua-adapters,highs", PRODUCT_SERVICES | FACTORIO | DSP | FOUNDRY),
    ("app", "dsp,highs", DOCUMENT_APP_EXTRAS | FOUNDRY | packages("activity-io dsp-logistics browser network insights"), packages("bundle/dsp-editors dsp/editors dsp/highs")),
    ("app", "dsp,browser,highs", DOCUMENT_APP_EXTRAS | FOUNDRY | packages("network insights activity-io dsp-logistics"), packages("dsp browser")),
    ("app", "dsp-tools,highs", DOCUMENT_APP_EXTRAS | FOUNDRY | packages("activity-io dsp-logistics")),
    ("app", "foundry-layout,microlp", DOCUMENT_APP_EXTRAS | DSP | OTHER_BACKENDS),
    ("app", "factorio,highs", PRODUCT_SERVICES | SCRIPTS | PROVIDERS | ADAPTERS | packages("icons extensions")),
    ("app", "factorio-editor,highs", DSP | FOUNDRY | SCRIPTS | PROVIDERS | MCP | SERVER,
     DOCUMENTS | packages("factorio-tauri factorio-host game-tauri/activities")),
    ("app", "dsp,mcp,highs", FACTORIO | FOUNDRY | STDIO | SCRIPTS | packages("activity-io"),
     DOCUMENTS | SERVER | packages("dsp game-tauri")),
    ("app", "factorio-mcp,highs", DSP | FOUNDRY | SCRIPTS | PROVIDERS | STDIO,
     DOCUMENTS | FACTORY_TOOLS | SERVER | packages("factorio-tauri game-tauri/activities")),
    ("app", "factorio-editor,network,highs", DSP | FOUNDRY | SCRIPTS | (PROVIDERS - packages("factorio-network")),
     packages("factorio-network network factorio-tauri factorio-host")),
    ("app", "factorio,network,highs", PRODUCT_SERVICES | DSP | FOUNDRY | SCRIPTS | (PROVIDERS - packages("factorio-network")),
     packages("factorio-network network")),
    ("app", "browser,network,recommend,insights,factorio-lua,highs", PRODUCT_SERVICES | DSP | FOUNDRY | packages("extensions")),
    # The same game package can be selected through the bundle itself.
    # No alias or game-specific code in each executable is required.
    *((host, flags + "highs,metatorio-bundle/factorio-lua,metatorio-bundle/insights",
       unrelated | EDITORS | MCP | DSP | FOUNDRY |
       (PROVIDERS - packages("factorio-insights")) | packages("extensions activity-io icons"),
       packages("factorio-lua factorio-insights") | {"highs"})
      for host, flags, unrelated in (
          ("native", "desktop,games,", packages("headless")),
          ("app", "", PRODUCT_SERVICES),
          ("headless", "", GUI | HTTP),
      )),

    # Tools, transports and optional activity analysis can be used without
    # any game. Neither transport brings in the other.
    ("game-mcp", "", MCP_EXTRAS | ADAPTERS | MATH | STDIO | HTTP, DOCUMENTS | {"rmcp"}),
    ("game-mcp", "stdio", MCP_EXTRAS | ADAPTERS | MATH | HTTP, DOCUMENTS | STDIO),
    ("game-mcp", "http", MCP_EXTRAS | ADAPTERS | MATH | STDIO, DOCUMENTS | SERVER),
    ("game-mcp", "activities", MCP_EXTRAS | STDIO | HTTP, DOCUMENTS | ACTIVITY_TOOLS),
    ("game-mcp", "*", MCP_EXTRAS, DOCUMENTS | ACTIVITY_TOOLS | SERVER | STDIO),
    # The studio provides tools, not a transport. A native editor need
    # not link an MCP stack simply to work with the same project.
    ("factorio-host", None, HOST_EXTRAS | MCP, DOCUMENTS | packages("runtime")),
    *(("factorio-host", mode, HOST_EXTRAS | MCP | BACKENDS, DOCUMENTS)
      for mode in ("", "specta")),
    ("factorio-host", "microlp", HOST_EXTRAS | MCP | OTHER_BACKENDS, {"microlp"}),
    ("factorio-host", "*", HOST_EXTRAS | MCP, DOCUMENTS),
    ("factorio-mcp", "", HOST_EXTRAS | BACKENDS, DOCUMENTS | MCP | packages("factorio-host")),
    ("factorio-tauri", "*", MCP | DEFAULTS | BACKENDS | SCRIPTS | packages("game-tauri/activities"),
     DOCUMENTS | packages("factorio-host/specta game-tauri")),
    # Test the reusable views on their own as well as in the product. A
    # worksheet needs the documents SDK, but neither a game nor an LP backend.
    ("game-native", "*", STANDALONE | SCRIPTS | MATH | ADAPTERS | packages("activity-native app native game-tauri"),
     DOCUMENTS | {"eframe"}),
    ("activity-native", "desktop,highs", STANDALONE | SCRIPTS | FOUNDRY | DSP |
     packages("game-native native games workspace"), packages("activity-io solver") | {"highs"}),
    ("factorio-native", "desktop,microlp", DEFAULTS | MCP | SERVER | SCRIPTS | OTHER_BACKENDS |
     packages("native app"), DOCUMENTS | packages("game-native activity-native factorio-host")),
    ("native", "desktop,activities,highs", MCP | FACTORIO | DSP | FOUNDRY | SCRIPTS,
     DOCUMENTS | packages("activity-native game-native")),
    ("native", "desktop,factorio-editor,microlp", MCP | SERVER | SCRIPTS | DSP | FOUNDRY | PROVIDERS | OTHER_BACKENDS,
     DOCUMENTS | packages("factorio-host factorio-native game-native activity-native")),
    ("native", "", STANDALONE | MATH | ADAPTERS),
    ("native", "desktop,workshop", STANDALONE | OTHER_BACKENDS | SCRIPTS),
    ("native", "desktop,workshop-highs", STANDALONE | SCRIPTS),
    ("headless", "", GUI | HTTP | MCP | FACTORIO | MATH | ADAPTERS | SCRIPTS | packages("workspace"),
     packages("games/cli bundle")),
    ("headless", "*", GUI, FACTORY_TOOLS | STDIO | SERVER),
    ("headless", None, GUI, FACTORY_TOOLS | STDIO | SERVER),
    ("headless", "product,microlp", GUI | OTHER_BACKENDS, FACTORY_TOOLS | STDIO | SERVER),
    ("headless", "factorio-editor,microlp", GUI | MCP | SERVER | OTHER_BACKENDS, DOCUMENTS | packages("factorio-host")),
    ("headless", "factorio-editor,stdio,microlp", GUI | SERVER | OTHER_BACKENDS | packages("factorio-mcp"), DOCUMENTS | STDIO),
    ("headless", "factorio-mcp,stdio,microlp", GUI | SERVER | OTHER_BACKENDS, FACTORY_TOOLS | STDIO),
    ("headless", "catalog,microlp", GUI | HTTP | MCP | FACTORIO | DSP | FOUNDRY | SCRIPTS | OTHER_BACKENDS),
    *(("headless", "catalog," + mode, GUI | extra | FACTORIO | DSP | FOUNDRY | SCRIPTS | BACKENDS,
       transport | ACTIVITY_TOOLS | packages("game-mcp/activities"))
      for mode, transport, extra in (("http", SERVER, STDIO), ("stdio", STDIO, HTTP))),
    ("headless", "lua-adapters,highs,stdio", GUI | HTTP | FACTORIO | DSP | FOUNDRY,
     STDIO | ACTIVITY_TOOLS | packages("game-mcp/activities")),
    ("headless", "dsp,http,highs", GUI | STDIO | FACTORIO | FOUNDRY | SCRIPTS | packages("activity-io"),
     SERVER | packages("dsp/highs")),
    ("native", "desktop,lua-adapters,highs", MCP | FACTORIO | DSP | FOUNDRY),
    ("headless", "dsp,microlp", GUI | FACTORIO | HTTP | MCP | SCRIPTS | FOUNDRY | OTHER_BACKENDS |
     packages("dsp-logistics dsp/editors") | ALGORITHMS),
    ("headless", "dsp-editors,highs", GUI | FACTORIO | HTTP | MCP | SCRIPTS | FOUNDRY |
     packages("dsp-logistics") | ALGORITHMS, packages("bundle/dsp-editors dsp/editors dsp/highs")),
    ("headless", "dsp,network,highs", GUI | FACTORIO | HTTP | MCP | SCRIPTS | FOUNDRY |
     packages("browser insights activity-io dsp-logistics"), packages("dsp network")),
    ("headless", "dsp-logistics,highs,stdio", GUI | FACTORIO | HTTP | SCRIPTS | FOUNDRY |
     packages("activity-io") | ALGORITHMS, STDIO | packages("dsp-logistics")),
    ("headless", "dsp-logistics,dsp-tools,highs,stdio", GUI | FACTORIO | HTTP | SCRIPTS | FOUNDRY |
     packages("activity-io"), STDIO | packages("dsp-logistics browser network insights")),
    ("headless", "factorio,dsp,browser,network,marginals,highs", GUI | HTTP | MCP | SCRIPTS | FOUNDRY |
     EDITORS | packages("activity-io factorio-recommend recommend"),
     packages("factorio-browser factorio-network factorio-insights dsp/browser dsp/network dsp/marginals")),
    ("headless", "foundry-layout,microlp", GUI | FACTORIO | HTTP | MCP | SCRIPTS | DSP | OTHER_BACKENDS),
    ("headless", "factorio-lua,highs", GUI | HTTP | MCP | DSP | FOUNDRY | PROVIDERS | EDITORS |
     packages("forms icons extensions activity-io")),
    ("headless", "factorio,highs", GUI | HTTP | MCP | ADAPTERS | SCRIPTS | PROVIDERS | EDITORS |
     packages("icons extensions")),
    ("native", "desktop,dsp-logistics,highs", MCP | FACTORIO | FOUNDRY | SCRIPTS | packages("activity-io browser network insights"), packages("dsp-logistics bundle/dsp-editors dsp/editors dsp/highs")),
    ("native", "desktop,dsp,browser,highs", MCP | FACTORIO | FOUNDRY | SCRIPTS | packages("activity-io network insights"), packages("browser dsp")),
]

# Inspect declared dependencies too. A feature graph only sees one target,
# and a weak or never-enabled feature can hide a direct game dependency.
SDK = packages("json games tasks workspace") | {"ecs-app"}
ADAPTER = SDK | packages("activity-io")
EXECUTABLE = ADAPTER | packages("game-mcp bundle factorio-host factorio-mcp")
LOCAL_DEPS = {
    "workspace": SDK,
    "game-native": SDK,
    "activity-native": packages("activity-io tasks solver"),
    "native": SDK | packages("game-native activity-native factorio-native bundle foundry"),
    "game-tauri": ADAPTER,
    "game-mcp": ADAPTER,
    "headless": EXECUTABLE | packages("extensions"),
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

    # Transport adapters are checked in the host matrix. Even with tools
    # disabled, Cargo resolves their optional activity-io path dependency.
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
    games = ["factorio", "foundry", "catalog", "dsp", "highs"]
    extra = ["metatorio-factorio/" + f for f in
             ("lua", "browser", "network", "marginals", "recommend", "insights")]
    extra += ["metatorio-dsp/tools", "metatorio-foundry/marginals",
              "metatorio-activity-io/marginals"]
    # HiGHS can be linked for another consumer without selecting the
    # games' pricing services in this distribution.
    priced_games = ["factorio", "foundry", "dsp"]
    linked = priced_games + ["microlp"] + [f"metatorio-{g}/highs" for g in priced_games]
    for features in (games + extra, linked, ["product", "highs"],
                     ["dsp-editors", "highs", "metatorio-dsp/tools"],
                     ["factorio-extensions", "highs", "dsp", "marginals", "browser", "network",
                      "metatorio-extensions/lua"]):
        subprocess.run(["cargo", "test", "--locked", "-p", "metatorio-bundle",
                        "--no-default-features", "--features", ",".join(features),
                        "--test", "selection", "--test", "configured_processes",
                        "--test", "configured_readers", "--test", "workspace_scripts"], cwd=root, check=True)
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
