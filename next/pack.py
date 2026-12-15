"""Create independent local Crush packages from explicit source lists."""
import hashlib
import argparse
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
NATIVE = ENGINE + ["node/discovery.cjs"]
PACKAGES = {
    "agents/bridge-codex": ENGINE,
    "agents/bridge-agy": NATIVE,
    "agents/bridge-deepseek": NATIVE,
    "agents/bridge-gemini": NATIVE,
    "agents/bridge-claude": PANEL + ["node/worker.cjs", "node/resolve.cjs"],
    "history/bridge-history": ["ui/history.html"],
    "vessel/bridge-vessel": PANEL + ["node/worker.cjs", "node/vessel.cjs", "manual/workspace/MANUAL.md"],
}


def pack(folder, extras, *, optional=False):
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
    output = OUT / "optional" if optional else OUT
    output.mkdir(exist_ok=True)
    slug = source.name if optional else "crush-" + source.name.removeprefix("bridge-")
    package = output / (slug + "-" + manifest["version"] + ".crush")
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


def net_kit(archive, digest):
    """Optionally include the checked package from the owner's local market."""
    payload = archive.read_bytes()
    if len(payload) > 8 * 1024 * 1024 or hashlib.sha256(payload).hexdigest() != digest:
        raise ValueError("Network plugin digest mismatch")
    with ZipFile(archive) as z:
        if len(z.infolist()) > 512 or sum(i.file_size for i in z.infolist()) > 8 * 1024 * 1024:
            raise ValueError("Network plugin exceeds package limit")
        if len(z.namelist()) != len(set(z.namelist())) or z.testzip():
            raise ValueError("Invalid network package")
        manifest = json.loads(z.read("ghost.json"))
        mutations = [t for t in manifest.get("tools", []) if t.get("name") == "net_apply_safe"]
        if (manifest.get("id") != "crush-net-kit" or manifest.get("schemaVersion") != 3
                or manifest.get("version") != "1.2.1" or manifest.get("confirm") is not True
                or len(mutations) != 1 or mutations[0].get("approval") != "each-call"):
            raise ValueError("Unexpected network plugin identity or permissions")
    target = OUT / "crush-net-kit-1.2.1.crush"
    target.write_bytes(payload)
    return digest + "  " + target.name


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--net-kit", type=Path)
    parser.add_argument("--net-kit-sha256")
    parser.add_argument("--net-kit-source", type=Path, help="Local checkout of the pinned workstation-net-kit repository")
    parser.add_argument("--without-net-kit",action="store_true",help="Build the seven core components only")
    args = parser.parse_args()
    if bool(args.net_kit) != bool(args.net_kit_sha256):
        parser.error("Supply both --net-kit and --net-kit-sha256")
    if sum(bool(x) for x in (args.without_net_kit,args.net_kit,args.net_kit_source)) > 1:
        parser.error("Choose one Net Kit input")
    subprocess.run([sys.executable, "-B", str(PLUGINS / "agents/build.py")], check=True)
    OUT.mkdir(exist_ok=True)
    lines = [pack(folder, extras) for folder, extras in PACKAGES.items()]
    optional = pack("pi/crush-pi", ["panel.html"], optional=True)
    (OUT / "optional/SHA256SUMS").write_text(optional + "\n", encoding="utf-8")
    if args.net_kit:
        lines.append(net_kit(args.net_kit, args.net_kit_sha256))
    elif not args.without_net_kit:
        target=OUT / "crush-net-kit-1.2.1.crush"
        cmd=[sys.executable, "-B", str(PLUGINS / "net-kit/build.py"), "--out", str(target)]
        if args.net_kit_source:
            cmd.extend(["--source",str(args.net_kit_source)])
        digest=subprocess.check_output(cmd,text=True).strip()
        lines.append(net_kit(target,digest))
    (OUT / "SHA256SUMS").write_bytes(("\n".join(lines) + "\n").encode("utf-8"))
    print(f"{len(lines)} plugins in {OUT}")
