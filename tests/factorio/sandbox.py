"""A fresh config, write directory and explicit test mod list for each invocation."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def write(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")


class Game:
    def __init__(self, executable, name, packages, *, quality=False, space_age=False,
                 work=None, archives=(), timeout=180):
        self.game = Path(executable).resolve(strict=True)
        self.timeout = timeout
        data = self.game.parents[2] / "data"
        if not (data / "base/info.json").is_file():
            raise ValueError(f"Cannot locate base prototypes in {data}")
        if work is None:
            parent = ROOT / "target"
            parent.mkdir(exist_ok=True)
            self.work = Path(tempfile.mkdtemp(prefix=f"factorio-{name}-", dir=parent))
        else:
            self.work = Path(work).resolve()
            self.work.mkdir(parents=True, exist_ok=False)
        print(f"Private working directory: {self.work}", flush=True)
        self.mods = self.work / "mods"
        self.output = self.work / "write-data/script-output"
        self.dump = self.output / "data-raw-dump.json"
        self.config = self.work / "config.ini"
        self.output.parent.mkdir()
        self.mods.mkdir()
        self.config.write_text(
            f"[path]\nread-data={data}\nwrite-data={self.output.parent}\n[other]\ncheck-updates=false\n",
            encoding="utf-8",
        )
        quality = quality or space_age
        states = {"base": True, "space-age": space_age, "elevated-rails": space_age,
                  "quality": quality, "recycler": quality}
        # Only explicitly supplied, versioned archives. Never copy a player's
        # mod list, startup settings or unpacked overrides.
        for archive in archives:
            mod, _, version = archive.stem.rpartition("_")
            if archive.suffix != ".zip" or not mod or not version or mod in states:
                raise ValueError(f"Invalid or duplicate test archive: {archive.name}")
            shutil.copyfile(archive, self.mods / archive.name)
            states[mod] = True
        for folder in packages:
            info = json.loads((folder / "info.json").read_bytes())
            mod = info["name"]
            assert mod not in states
            states[mod] = True
            destination = self.mods / f"{mod}_{info['version']}"
            destination.mkdir()
            for script in folder.glob("*.lua"):
                shutil.copyfile(script, destination / script.name)
            if quality:
                info["dependencies"].append("quality >= 2.1.28")
                info["quality_required"] = True
            write(destination / "info.json", info)
        write(self.mods / "mod-list.json", {"mods": [
            {"name": key, "enabled": enabled} for key, enabled in states.items()
        ]})
        self.factorio("--dump-data")
        assert self.dump.is_file()

    def run(self, command, label):
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("METATORIO_")}
        result = subprocess.run(command, cwd=self.work, env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
                                timeout=self.timeout)
        (self.work / f"{label}.out").write_bytes(result.stdout)
        (self.work / f"{label}.err").write_bytes(result.stderr)
        return result

    def factorio(self, *args):
        result = self.run([self.game, "--config", self.config, "--mod-directory", self.mods, *args], args[0][2:])
        if result.returncode:
            raise RuntimeError((result.stdout + result.stderr)[-2500:].decode("utf-8", "replace"))

    def simulate(self, ticks):
        save = self.work / "test.zip"
        settings = self.work / "map.json"
        write(settings, {"width": 50, "height": 50})
        self.factorio("--create", save, "--map-gen-seed", "177", "--map-gen-settings", settings)
        self.factorio("--benchmark", save, "--benchmark-ticks", str(ticks), "--benchmark-runs", "1")
