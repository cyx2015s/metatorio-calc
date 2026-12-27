"""Assemble only the two companion mods and the local calculator extension.

python example/extensions/py-turd/package.py NEW_DIRECTORY [--bin-dir target/release] [--zip]

A Windows build is optional. No game files, tests, save or exported data enter
the package. The directory and optional adjacent ZIP must not already exist.
"""
import argparse
import json
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
COMPANIONS = (
    (HERE.parent / "factorio-bridge/metatorio-export_0.1.0", ("control.lua", "translations.lua")),
    (HERE / "metatorio-py-turd_0.1.0", ("control.lua", "channels.lua")),
)
BINARIES = ("metatorio-app.exe", "metatorio-headless.exe", "metatorio-native.exe")
START = """@echo off
setlocal
set "METATORIO_LUA_PROFILES=%~dp0profile.json"
start "" "%~dp0metatorio-app.exe"
"""


def archive(path, files):
    # Stable order, timestamps and modes make the ZIPs reproducible with the
    # same Python and zlib. Do not recompress user mod archives or build trees.
    with ZipFile(path, "x") as z:
        for name, data in sorted(files.items()):
            info = ZipInfo(name)
            info.create_system = 3
            info.external_attr = (0o100755 if name.endswith(".exe") else 0o100644) << 16
            z.writestr(info, data, compress_type=ZIP_DEFLATED, compresslevel=6)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--bin-dir", type=Path, help="Include a matching Windows release build")
    parser.add_argument("--zip", action="store_true", help="Also create DESTINATION.zip")
    args = parser.parse_args()
    dst = args.destination
    bundle = dst.with_name(dst.name + ".zip")
    for path in ([dst, bundle] if args.zip else [dst]):
        if path.exists() or path.is_symlink():
            parser.error(f"Choose a fresh destination: {path}")

    files = {name: (HERE / name).read_bytes() for name in
             ("profile.json", "profile.lua", "README.md", "compatibility.md")}
    files["LICENSE"] = (ROOT / "LICENSE").read_bytes()
    if args.bin_dir:
        files.update({name: (args.bin_dir / name).read_bytes() for name in BINARIES})
        files["start-py-turd.cmd"] = START.replace("\n", "\r\n").encode("ascii")

    companions = {}
    for folder, scripts in COMPANIONS:
        metadata = json.loads((folder / "info.json").read_bytes())
        stem = f"{metadata['name']}_{metadata['version']}"
        if stem != folder.name:
            raise ValueError(f"Unexpected companion version: {stem}")
        companions[stem] = {f"{stem}/{f}": (folder / f).read_bytes() for f in ("info.json", *scripts)}

    dst.mkdir(parents=True, exist_ok=False)
    (dst / "mods").mkdir()
    for name, data in files.items():
        (dst / name).write_bytes(data)
    for stem, items in companions.items():
        name = f"mods/{stem}.zip"
        archive(dst / name, items)
        files[name] = (dst / name).read_bytes()
    print(dst.resolve())
    if args.zip:
        archive(bundle, {f"{dst.name}/{name}": data for name, data in files.items()})
        print(bundle.resolve())


if __name__ == "__main__":
    main()
