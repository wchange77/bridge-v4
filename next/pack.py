"""Create six separate local Cindy packages from explicit source lists."""
import hashlib
import json
import subprocess
import sys
from pathlib import Path
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parent
PLUGINS = ROOT / "plugins"
OUT = ROOT / "out"
ENGINE = ["node/worker.cjs", "node/resolve.cjs", "node/acp.cjs", "node/engine.cjs", "node/spec.json"]
PANEL = ["panel.css", "panel.html", "panel.js"]
PACKAGES = {
    "agents/bridge-agy": ENGINE,
    "agents/bridge-deepseek": ENGINE,
    "agents/bridge-gemini": ENGINE,
    "agents/bridge-claude": PANEL + ["node/worker.cjs", "node/resolve.cjs"],
    "history/bridge-history": ["ui/history.html"],
    "vessel/bridge-vessel": PANEL + ["node/worker.cjs", "node/vessel.cjs", "manual/workspace/MANUAL.md"],
}


def pack(folder, extras):
    source = PLUGINS / folder
    payload = {}
    for name in sorted(["ghost.json", "main.js", *extras]):
        path = source / name
        if path.resolve() != path or not path.is_file():
            raise ValueError(f"Unexpected source {path}")
        content = path.read_bytes()
        if b"\0" in content or len(content) > 1024 * 1024:
            raise ValueError(f"Unexpected binary or large file {path}")
        payload[name] = content.decode("utf-8").replace("\r\n", "\n").encode("utf-8")
    manifest = json.loads(payload["ghost.json"])
    if (manifest["id"] != source.name or manifest["launch"] != "on-demand"
            or not all(n.isdecimal() for n in manifest["version"].split("."))):
        raise ValueError(f"Invalid manifest {folder}")
    if not manifest["name"].startswith("crush ") or "cindy" in manifest["name"].lower():
        raise ValueError(f"Unexpected product name {folder}")
    package = OUT / ("crush-" + source.name.removeprefix("bridge-") + "-" + manifest["version"] + ".crush")
    with ZipFile(package, "w") as archive:
        for name, data in payload.items():
            entry = ZipInfo(name, (2026, 12, 14, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, data, compress_type=ZIP_DEFLATED)
    with ZipFile(package) as archive:
        if archive.testzip() or {n: archive.read(n) for n in archive.namelist()} != payload:
            raise ValueError(f"Archive verification failed for {package}")
    return hashlib.sha256(package.read_bytes()).hexdigest() + "  " + package.name


if __name__ == "__main__":
    subprocess.run([sys.executable, "-B", str(PLUGINS / "agents/build.py")], check=True)
    OUT.mkdir(exist_ok=True)
    lines = [pack(folder, extras) for folder, extras in PACKAGES.items()]
    (OUT / "SHA256SUMS").write_bytes(("\n".join(lines) + "\n").encode("utf-8"))
    print(f"{len(lines)} plugins in {OUT}")
