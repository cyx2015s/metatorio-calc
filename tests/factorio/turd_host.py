"""Exercise the installed profile extension over real loopback MCP and CLI.

python -B tests/factorio/turd_host.py --headless CLI --existing SCRIPT_OUTPUT
Optionally pass --package DIR to test an unpacked bundle. No player state
or application cache is read. Use a local build with the profile tools.
"""
import argparse
from contextlib import contextmanager
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from turd import COMPILER, PROVIDER, profile

TOOLS = {"list_contexts", "preview_profile", "publish_profile"}


@contextmanager
def server(cli, home, compiler):
    with socket.socket() as local:
        local.bind(("127.0.0.1", 0))
        port = local.getsockname()[1]
    token = secrets.token_urlsafe(32)
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("METATORIO_")}
    env.update(HOME=str(home), XDG_DATA_HOME=str(home), APPDATA=str(home), LOCALAPPDATA=str(home),
               METATORIO_MCP_TOKEN=token, METATORIO_MCP_BIND="127.0.0.1", METATORIO_MCP_PORT=str(port),
               METATORIO_MCP_TOOLS=",".join(sorted(TOOLS)))
    if compiler:
        env["METATORIO_LUA_PROFILES"] = str(compiler)
    version = "2025-06-18"
    counter = 0

    def rpc(method, params):
        nonlocal counter
        counter += 1
        data = {"jsonrpc": "2.0", "method": method, "params": params}
        headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream",
                   "Authorization": f"Bearer {token}"}
        if not method.startswith("notifications/"):
            data["id"] = counter
        if method != "initialize":
            headers["MCP-Protocol-Version"] = version
        conn = HTTPConnection("127.0.0.1", port, timeout=180)
        try:
            conn.request("POST", "/mcp", json.dumps(data, ensure_ascii=False).encode(), headers)
            with conn.getresponse() as response:
                raw = response.read()
                assert 200 <= response.status < 300, (response.status, raw[:300])
                if "id" in data:
                    answer = json.loads(raw)
                    assert answer["id"] == counter
                    return answer
        finally:
            conn.close()

    def call(name, *, reject="", **args):
        answer = rpc("tools/call", {"name": name, "arguments": args})
        if reject:
            assert "error" in answer or answer["result"].get("isError"), str(answer)[:300]
            assert reject in json.dumps(answer, ensure_ascii=False), str(answer)[:300]
            return
        assert "error" not in answer and not answer["result"].get("isError"), str(answer)[:500]
        return answer["result"]["structuredContent"]

    with (home / "test.log").open("a", encoding="utf-8") as log:
        child = subprocess.Popen([cli], env=env, cwd=home, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                 creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        try:
            deadline = time.monotonic() + 150
            while True:
                if child.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError((home / "test.log").read_text(encoding="utf8", errors="replace")[-900:])
                try:
                    hello = rpc("initialize", {"protocolVersion": version, "capabilities": {},
                                               "clientInfo": {"name": "profile-test", "version": "1"}})
                    version = hello["result"]["protocolVersion"]
                    break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            rpc("notifications/initialized", {})
            assert {t["name"] for t in rpc("tools/list", {})["result"]["tools"]} == TOOLS
            yield call
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=30)


def run(cli, output, compiler, home):
    dump = output / "data-raw-dump.json"
    source = output / "turd/unselected.json"
    capture = source.read_text(encoding="utf-8")
    base = json.loads(capture)["base_context"]
    assert base == profile(cli, dump)["context_id"]
    data = home / "Library/Application Support" if sys.platform == "darwin" else home
    cache = data / "com.mirac.metatorio-app/contexts"
    original = cache / base
    original.mkdir(parents=True)
    shutil.copyfile(dump, original / dump.name)
    (original / "context.json").write_text(json.dumps({"id": base, "name": "test", "created_at": 1}))
    expected = home / "expected.json"
    field = PROVIDER + "/incubator-upgrade"
    saved = profile(cli, dump, "--compiler", compiler, "--capture", source, "--set", field + "=gs",
                    "--output", expected)
    derived = saved["context_id"]
    assert derived != base
    with server(cli, home, compiler) as call:
        registry = call("list_contexts")
        assert [r[0] for r in registry["profile_compilers"]] == [PROVIDER]
        assert [c["id"] for c in registry["contexts"]] == [base]
        # The endpoint can handshake while a large catalog is warming up,
        # but no tool may observe a half-restored default or race activation.
        assert registry["active"] == base and registry["contexts"][0]["loaded"], registry
        request = {"base_context": base, "capture": capture}
        first = call("preview_profile", input=request, query="MANURE-BACTERIA-FISH")
        assert any(o["field"]["id"] == field for o in first["fields"])
        request["changes"] = [{"id": field, "value": "gs"}]
        edited = call("preview_profile", input=request, limit=1)
        assert len(edited["fields"]) == 1 and "rules" not in edited
        assert edited["page"]["totals"]["fields"] == 64 and not edited["blocked"]
        assert edited["rules_revision"] != first["rules_revision"]
        call("publish_profile", input=request, expected_revision=first["rules_revision"], reject="预览")
        assert len(call("list_contexts")["contexts"]) == 1
        copy = call("publish_profile", input=request, expected_revision=edited["rules_revision"])["context"]
        assert copy["id"] == derived and copy["profile"]["replayable"]
        assert dict(copy["profile"]["choices"])[field] == "gs"
        assert call("list_contexts")["active"] == registry["active"]
        assert (cache / derived / dump.name).read_bytes() == expected.read_bytes()
        print(f"MCP and CLI produced identical dumps {derived}, stale revision rejected")

    reopened = {"base_context": base, "source_context": derived}
    with server(cli, home, compiler) as call:
        assert call("preview_profile", input=reopened, limit=1) == edited
    with server(cli, home, None) as call:
        ctx = call("list_contexts")
        assert not ctx["profile_compilers"] and {x["id"] for x in ctx["contexts"]} == {base, derived}
        call("preview_profile", input=reopened, reject="未安装")
    assert profile(cli, cache / derived / dump.name) == saved
    print("Restart replay and inspection without an installed compiler OK")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run this test without -O")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--headless", type=Path, required=True)
    parser.add_argument("--existing", type=Path, required=True)
    parser.add_argument("--package", type=Path)
    args = parser.parse_args()
    manifest = args.package / "profile.json" if args.package else COMPILER
    with TemporaryDirectory(prefix="metatorio-turd-host-") as temp:
        run(args.headless.resolve(strict=True), args.existing.resolve(strict=True),
            manifest.resolve(strict=True), Path(temp))
