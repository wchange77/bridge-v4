#!/usr/bin/env python3
"""Read the configured Git snapshot. No plugin code, repository hooks or setup scripts are run."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

KEY = re.compile(r"crush-[a-z0-9][a-z0-9-]{0,62}")
BUILTINS = {"crush-" + name for name in ("history", "vessel", "claude", "codex", "gemini", "deepseek", "agy")}
MAX = 8 * 1024 * 1024
NET_KIT = {
    "id": "crush-net-kit",
    "version": "1.2.1",
    "core": "56dc5cbef20f6d28c8a9846881df0dc3e7532a39",
    "sha256": "e4f93864815711bd1087253ffcad1faf9149359ec45e748bb527dec9b3a463cc",
}

def git(root, *argv, data=b""):
    return subprocess.run(["git", "--no-optional-locks", "-C", str(root), *argv],
                          input=data, capture_output=True, check=True, timeout=18).stdout

def snapshot(root, revision, slug):
    directory = "plugins/" + slug
    entries = git(root, "ls-tree", "-rlz", revision, "--", directory).split(b"\0")
    files = []
    total = 0
    for entry in entries:
        if not entry:
            continue
        metadata, raw = entry.split(b"\t", 1)
        mode, kind, oid, size = metadata.split()
        rel = PurePosixPath(raw.decode()).relative_to(directory)
        if (mode not in (b"100644", b"100755") or kind != b"blob" or
                any(ord(c)<32 for c in str(rel)) or
                any(part.startswith(".") or part in ("node_modules", "dist", "__pycache__") for part in rel.parts)
                or "\\" in str(rel) or ":" in str(rel) or len(str(rel)) > 240 or
                rel.suffix.lower() in {".pem", ".key", ".sqlite", ".db", ".log", ".exe", ".zip", ".crush", ".cindy"}):
            raise ValueError("unsupported file")
        total += int(size)
        if total > MAX or len(files) >= 512:
            raise ValueError("size")
        files.append((str(rel), oid, int(size)))
    objects = io.BytesIO(git(root, "cat-file", "--batch", data=b"".join(oid+b"\n" for _,oid,_ in files)))
    contents = {}
    for name, oid, size in files:
        if objects.readline().strip().split() != [oid, b"blob", str(size).encode()]:
            raise ValueError("object")
        contents[name] = objects.read(size)
        if objects.read(1) != b"\n":
            raise ValueError("missing object")
    return pack_files(contents, slug)


def pack_files(contents, slug):
    manifest = json.loads(contents["ghost.json"])
    if (not isinstance(manifest,dict) or manifest.get("id") != slug or manifest.get("schemaVersion") != 3 or
            manifest.get("entry") not in contents or not re.fullmatch(r"\d+\.\d+\.\d+(?:-[\w.-]+)?", manifest.get("version", ""))):
        raise ValueError("identity")
    tools=manifest.get("tools",[])
    if not isinstance(tools,list) or len(tools)>256:
        raise ValueError("tools")
    names=[tool.get("name") if isinstance(tool,dict) else None for tool in tools]
    if (any(not isinstance(name,str) or not re.fullmatch(r"[a-zA-Z0-9_.:-]{1,128}",name) for name in names)
            or len(set(names))!=len(names)):
        raise ValueError("tool identity")
    # Preserve the registry id, source, attribution and permission declarations.
    labels = {}
    for locale, file in {"default":"ghost.json", **manifest.get("locales", {})}.items():
        item = json.loads(contents[file])
        if not isinstance(item,dict):
            raise ValueError("locale")
        name = item.get("name")
        if not name and file != "ghost.json":
            continue
        if not isinstance(name, str) or re.search(r"cindy|[\x00-\x1f]", name, flags=re.I):
            raise ValueError("name")
        label=re.sub(r"^crush[\s·:—-]*", "", name, flags=re.I).strip()
        if not label:
            raise ValueError("empty name")
        item["name"] = "crush · " + label
        contents[file] = (json.dumps(item,ensure_ascii=False,indent=2)+"\n").encode()
        labels[locale] = item
    zh = labels.get("zh-CN", labels["default"])
    buf = io.BytesIO()
    with ZipFile(buf, "w") as z:
        for path in sorted(contents):
            zi = ZipInfo(path, (2026,1,1,0,0,0))
            zi.create_system = 3
            zi.external_attr = 0o100644 << 16
            z.writestr(zi, contents[path], compress_type=ZIP_DEFLATED)
    content = buf.getvalue()
    if len(content)>MAX:
        raise ValueError("package")
    digest = hashlib.sha256(content).hexdigest()
    if slug == NET_KIT["id"] and manifest["version"] == NET_KIT["version"] and digest != NET_KIT["sha256"]:
        raise ValueError("Net Kit release changed without a new version")
    caps=[label for field,label in [
        ("node","本机进程"), ("network","外部网络"), ("fs","文件"), ("subscribe","事件"),
        ("routineEvents","自动化"), ("skill","技能"), ("library","本机存储")
    ] if manifest.get(field)]
    if manifest.get("launch")=="resident":
        caps.append("常驻")
    desc = str(zh.get("description") or manifest.get("description",""))
    return {
        "id":slug, "name":zh["name"][:100], "version":manifest["version"],
        "summary":desc[:300], "caps":caps, "tools":len(names), "toolNames":names,
        "digest":digest, "bytes":len(content),
    }, content

def catalog(root, pick=None, expected=None, known=None):
    revision=git(root, "rev-parse", "--verify", "refs/heads/main^{commit}").decode().strip()
    if not pick and known==revision:
        return {"revision":revision,"unchanged":True}
    raw=git(root, "show", revision+":.agents/plugins/marketplace.json")
    if len(raw)>1048576:
        raise ValueError("catalog too large")
    rows=json.loads(raw)["plugins"]
    if not isinstance(rows,list) or len(rows)>256:
        raise ValueError("invalid catalog")
    seen=set()
    accepted=[]
    rejected=0
    for row in rows:
        slug=row.get("name","") if isinstance(row,dict) else ""
        if (not isinstance(slug,str) or not KEY.fullmatch(slug) or slug in seen or slug in BUILTINS or
                row.get("source") not in ("./plugins/"+slug,"plugins/"+slug)):
            rejected+=1
            continue
        seen.add(slug)
        if pick and pick!=slug:
            continue
        try:
            item,content=snapshot(root,revision,slug)
        except (ValueError,KeyError,TypeError,OverflowError,RecursionError,subprocess.SubprocessError):
            rejected+=1
            continue
        if pick:
            if item["digest"]!=expected:
                raise ValueError("catalog changed")
            return {"item":item,"base64":base64.b64encode(content).decode()}
        accepted.append(item)
    if pick:
        raise ValueError("not listed")
    return {"revision":revision,"items":accepted,"skipped":rejected}

def main():
    config=Path.home()/".config"/"crush"/"market-source"
    root=Path(config.read_text(encoding="utf8").strip())
    if not root.is_absolute() or not (root/".git").exists():
        raise ValueError("source")
    args=sys.argv[1:]
    if args==["list"]:
        return catalog(root)
    if len(args)==2 and args[0]=="list" and re.fullmatch(r"[a-f0-9]{40}|[a-f0-9]{64}",args[1]):
        return catalog(root,known=args[1])
    if len(args)==3 and args[0]=="fetch" and KEY.fullmatch(args[1]) and re.fullmatch(r"[a-f0-9]{64}",args[2]):
        return catalog(root,args[1],args[2])
    raise ValueError("arguments")

if __name__=="__main__":
    try:
        print(json.dumps(main(),ensure_ascii=True,separators=(",",":")))
    except Exception:
        print('{"error":"catalog unavailable or changed"}')
        sys.exit(1)
