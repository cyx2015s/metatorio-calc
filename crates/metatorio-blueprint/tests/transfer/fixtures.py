"""Stage a separate, never-overwritten copy of the transfer test mod."""

import shutil
from pathlib import Path

SOURCE = Path(__file__).resolve().parent
MOD = "metatorio-pack-test_0.1.0"


def stage(dest: Path, additions: str) -> None:
    dest.mkdir(parents=True, exist_ok=False)
    shutil.copyfile(SOURCE / "mod-list.json", dest / "mod-list.json")
    shutil.copytree(SOURCE / MOD, dest / MOD)
    with (dest / MOD / "data-final-fixes.lua").open("a", encoding="utf-8") as script:
        script.write("\n" + additions)


def extend(dest: Path, file: str) -> None:
    stage(dest, (SOURCE / file).read_text(encoding="utf-8"))
