"""Run the guide's independent host without any Metatorio game data or app code.

A normal cargo tree cannot detect include_str! paths outside the crate.
The native example asserts both costs and archive replay without the plugin.
"""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]
MEMBERS = (
    "vendor/ecs-app",
    "crates/metatorio-tasks",
    "crates/metatorio-forms",
    "crates/metatorio-solver",
    "crates/metatorio-json",
    # Cargo resolves even the optional local SDK path without the game feature.
    "crates/metatorio-games",
    "crates/metatorio-activity-io",
)


def prepare(folder):
    libraries = folder / "metatorio"
    for member in MEMBERS:
        source = ROOT / member
        for path in [source / "Cargo.toml", *(source / "src").rglob("*.rs")]:
            destination = libraries / path.relative_to(ROOT)
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, destination)

    # Inherit the project's actual dependency specifications. The trimmed
    # workspace contains no other members, build patches or profile overrides.
    manifest = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    section = manifest.split("[workspace.dependencies]", 1)[1].split("\n[", 1)[0]
    members = ", ".join(f'"{m}"' for m in MEMBERS)
    (libraries / "Cargo.toml").write_text(
        f'[workspace]\nresolver = "2"\nmembers = [{members}]\n\n[workspace.dependencies]{section}',
        encoding="utf-8",
    )

    guide = (ROOT / "docs/extension-development.md").read_text(encoding="utf-8")
    example, = [
        text for text in re.findall(r"^```toml\n(.*?)^```", guide, re.M | re.S)
        if 'name = "independent-host"' in text
    ]
    host = folder / "independent-host"
    (host / "src").mkdir(parents=True)
    (host / "Cargo.toml").write_text(example, encoding="utf-8")
    shutil.copyfile(Path(__file__).with_name("examples") / "weaving.rs", host / "src/main.rs")
    return host


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="use cached dependencies only")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="metatorio-weaving-") as temp:
        host = prepare(Path(temp))
        env = dict(os.environ, CARGO_TARGET_DIR=str(host / "target"))
        env.pop("CARGO_BUILD_BUILD_DIR", None)
        cmd = ["cargo", "run", "--quiet"]
        if args.offline:
            cmd.append("--offline")
        subprocess.run(cmd, cwd=host, env=env, check=True)


if __name__ == "__main__":
    main()
