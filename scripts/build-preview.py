"""Build the Windows preview alongside a stable install. Run after pnpm install."""

import json
import mmap
import os
from pathlib import Path
import shutil
import subprocess
from datetime import datetime


ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "metatorio-app"
BINARIES = ("metatorio-app", "metatorio-headless")
FEATURES = (
    "metatorio-app/product", "metatorio-app/all-lp", "tauri/custom-protocol",
    # Include local files and stdio. No default HTTP server or release updater.
    "metatorio-headless/offline", "metatorio-headless/all-lp",
)


def config(name):
    return json.loads((APP / "src-tauri" / name).read_text("utf-8"))


def build():
    desktop = config("tauri.conf.json")
    preview = config("tauri.preview.conf.json")
    identifier = preview["identifier"]
    if identifier == desktop["identifier"] or not identifier.endswith("-preview"):
        raise ValueError("Expected a separate preview application ID")
    windows = desktop["app"]["windows"]
    windows[0]["title"] = "切向量化 · Metatorio 2.0 预览版"
    preview["app"] = {"windows": windows}
    env = dict(os.environ, METATORIO_PREVIEW_ID=identifier, VITE_METATORIO_PREVIEW="1",
               TAURI_CONFIG=json.dumps(preview, ensure_ascii=False, separators=(",", ":")))
    subprocess.run([shutil.which("pnpm") or "pnpm", "build"], cwd=APP, env=env, check=True)
    packages = [arg for name in BINARIES for arg in ("-p", name)]
    subprocess.run(["cargo", "build", "--release", "--locked", "--bins", *packages,
                    "--no-default-features", "--features", ",".join(FEATURES)],
                   cwd=ROOT, env=env, check=True)
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version=1", "--no-deps"], cwd=ROOT)
    return Path(json.loads(metadata)["target_directory"])


def assemble(target, out):
    desktop = config("tauri.conf.json")
    preview = config("tauri.preview.conf.json")
    forbidden = [desktop["identifier"], *desktop["plugins"]["updater"]["endpoints"]]
    for name in BINARIES:
        source = target / "release" / (name + ".exe")
        with source.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as code:
            if code.find(preview["identifier"].encode()) < 0 or any(
                    code.find(value.encode()) >= 0 for value in forbidden):
                raise RuntimeError(f"{name} lacks the preview ID or refers to the release channel")
        subprocess.run([source, "--help"], stdout=subprocess.DEVNULL, check=True, timeout=30)

    def copy(source, path):
        destination = out / path
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)

    for name in BINARIES:
        copy(target / "release" / (name + ".exe"), name + ".exe")
    copy(ROOT / "LICENSE", "LICENSE")
    for path in ("assets/LICENSE", "vendor/boost/LICENSE_1_0.txt",
                 "vendor/soplex-sys/LICENSE", "vendor/soplex-sys/soplex/LICENSE"):
        copy(ROOT / path, "licenses/" + path)
    for extension in ("sorter", "intakes", "py-turd"):
        for path in (ROOT / "example/extensions" / extension).iterdir():
            if path.is_file() and path.suffix in (".json", ".lua", ".metatorio"):
                copy(path, f"examples/{extension}/{path.name}")
    for name in ("se-exposure.json", "se-exposure.lua", "se-script-inputs.json"):
        copy(ROOT / "example/extensions" / name, f"examples/se-exposure/{name}")
    se = ROOT / "plugins/space-exploration"
    for name in ("sample.metatorio", "dump.json"):
        copy(se / "example" / name, f"examples/space-exploration/{name}")
    copy(se / "known.json", "examples/space-exploration/known.json")
    copy(se / "README.md", "examples/space-exploration/README.md")
    copy(ROOT / "docs/preview.md", "试用说明.md")


if __name__ == "__main__":
    if os.name != "nt":
        raise SystemExit("This portable build targets Windows.")
    target = build()
    folder = target / "previews" / datetime.now().strftime("%Y%m%d-%H%M%S")
    folder.mkdir(parents=True)
    output = folder / "Metatorio-Preview-x64"
    assemble(target, output)
    shutil.make_archive(str(output), "zip", folder, output.name)
    print(output / "metatorio-app.exe")
