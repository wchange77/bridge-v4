# 内核的过滤子进程（计划 4.6、ADR-006：kitvis、kitrestrict 不移植，只有 agent-kit 里的 Python 一份）。
# 编进内核的二进制（include_str!），由内核用 `python3 -c` 起，常驻；标准输入每行一个 JSON 请求，标准输出每行一个 JSON 回答。
# 输出过滤和 server.py 的 Handler.vis / get_status 走同样的几步，所以出来的正文和原版一个字节都不差（ETag 也就一样）。
# 参数：<agent-kit 目录> <受限清单路径> <hidden_projects 的 JSON>
import hashlib, json, mimetypes, os, sys

KIT, RESTRICTED_PATH, HIDE = sys.argv[1], sys.argv[2], {str(x).strip().lower() for x in json.loads(sys.argv[3])}
sys.path.insert(0, os.path.join(KIT, "bin"))
try:
    import kitvis
except ImportError:
    kitvis = None
try:
    import kitrestrict
except ImportError:
    kitrestrict = None
RESTRICT = kitrestrict.Restricted(RESTRICTED_PATH) if kitrestrict else None
RESTRICT_GAP = "受限范围过滤没就绪（agent-kit 里没有 bin/kitrestrict.py）：先更新 agent-kit"
STATUS_LITE_DROP = ("decisions",)
DATA = {"ver": None, "data": None}


def restrict_gap():
    return RESTRICT is None and os.path.exists(RESTRICTED_PATH)


def vis(obj, who):   # server.py Handler.vis（成员模式不经内核，这里没有那一段）
    if restrict_gap():
        return {"ok": False, "error": RESTRICT_GAP}
    if kitvis is None:
        out = obj if who == "ops" else {"ok": False, "error": "agent-kit 里没有 bin/kitvis.py（仓库可见性），先只给 ops 看"}
    else:
        out = kitvis.redact(obj, who)
    return RESTRICT.redact(out) if RESTRICT else out


def project_hidden(r, keys):   # server.py project_hidden
    return isinstance(r, dict) and (any(RESTRICT and RESTRICT.path_hit(r.get(k)) for k in keys)
                                    or any(str(r.get(k) or "").strip().lower() in HIDE for k in ("project", "name")))


def restricted_keep(rows, keys):   # server.py restricted_rows 的判断：每行留不留
    if not RESTRICT or not RESTRICT.active:
        return [True] * len(rows)
    sep = lambda d: "\\" if "\\" in d else "/"
    return [not (RESTRICT.path_hit((r.get("dir") or "") + sep(r.get("dir") or "") + (r.get("name") or ""))
                 if ("dir" in keys and isinstance(r.get("dir"), str))
                 else any(RESTRICT.path_hit(r.get(k)) for k in keys if isinstance(r.get(k), str))) for r in rows]


def restrict_status(data):   # server.py restrict_status
    live = {}
    for host, p in (data.get("projects_live") or {}).items():
        live[host] = {**p, "repos": [r for r in p["repos"] if not project_hidden(r, ("name", "path", "origin", "hub"))]} \
            if isinstance(p, dict) and isinstance(p.get("repos"), list) else p
    return {**data, "projects": [r for r in data.get("projects") or [] if not project_hidden(r, ("project", "path", "remote"))], "projects_live": live}


def status(req):   # server.py get_status，从 CACHE.get 之后
    if req.get("full"):   # 这次带了数据（没有数据时 data 是 null）
        DATA.update(ver=req["ver"], data=json.loads(req["data"]) if req["data"] is not None else None)
    elif DATA["ver"] != req["ver"]:
        return {"need_data": True}
    who, meta = req.get("who"), req["meta"]
    st = {"ok": meta["ok"], "error": meta["error"], "data": DATA["data"], "fetched_at": meta["fetched_at"], "took": meta["took"], "app_version": meta["app_version"]}
    if restrict_gap():
        st = {"ok": False, "error": RESTRICT_GAP}
    else:
        if st.get("data"):
            st = {**st, "data": restrict_status(st["data"])}
            dep = req.get("deploy") or []
            if dep:
                st = {**st, "data": {**st["data"], "alerts": dep + (st["data"].get("alerts") or [])}}
        if kitvis and st.get("data"):
            st = {**st, "data": {**st["data"], "private": kitvis.summary(who, st["data"].get("alerts") or [])}}
        if st.get("data") and req.get("part"):
            st = {"ok": st.get("ok", True), "data": {"decisions": st["data"].get("decisions") or []}, "fetched_at": st.get("fetched_at")}
        elif st.get("data") and req.get("lite"):
            st = {**st, "data": {k: v for k, v in st["data"].items() if k not in STATUS_LITE_DROP}}
    return {"obj": st} if req.get("shape_only") else body(st, who)


def body(obj, who):   # server.py send_json 的前两步：过滤后序列化、算 ETag
    return encode(vis(obj, who))


def encode(obj):
    b = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    return {"body": b.decode("utf-8"), "etag": 'W/"' + hashlib.sha1(b).hexdigest()[:20] + '"'}


def handle(req):
    op = req.get("op")
    if op == "status":
        return status(req)
    if op == "vis":
        return body(json.loads(req["obj"]), req.get("who"))
    if op == "encode":
        return encode(req["obj"])
    if op == "who":   # 身份：kitvis.canon(X-Agent)；比未知身份看得多不多（要不要记审计）
        who = kitvis.canon(req.get("agent")) if kitvis and req.get("agent") is not None else None
        return {"who": who}
    if op == "wider":
        return {"wider": bool(kitvis and kitvis.wider(req.get("who")))}
    if op == "scrub":
        return {"text": kitvis.scrub(req["text"], None) if kitvis else req["text"]}
    if op == "salt":
        return {"salt": kitvis.read_salt() if kitvis else ""}
    if op == "mime":   # 静态文件的 Content-Type：和原版一样用本机 Python 的 mimetypes（会读 /etc/mime.types）
        return {"types": {e: mimetypes.guess_type("x" + e)[0] or "application/octet-stream" for e in req["exts"]}}
    if op == "rows":   # 数据面（阶段 4）：受限范围（restricted_rows）、受限 / 藏起来的项目（project_hidden）——每行留不留
        rows, keys = req["rows"], tuple(req["keys"])
        if req["how"] == "project":
            return {"keep": [not project_hidden(r, keys) for r in rows]}
        return {"keep": restricted_keep(rows, keys)}
    if op == "query":   # 搜索词（server.py api_locate / api_search 开头）：受限范围没就绪（gap）、哪个词碰到受限的（hit）
        return {"gap": restrict_gap(), "hit": bool(RESTRICT and any(RESTRICT.query_hit(w) for w in req["words"])), "active": bool(RESTRICT and RESTRICT.active)}
    if op == "text":   # 远端的报错（live.py text）：UTF-8，不是就当 GBK
        b = bytes.fromhex(req["hex"])
        try:
            return {"text": b.decode("utf-8")}
        except UnicodeDecodeError:
            return {"text": b.decode("gb18030", "replace")}
    if op == "ready":
        return {"kitvis": kitvis is not None, "kitrestrict": kitrestrict is not None, "gap": restrict_gap()}
    # 协作室、值班员要的（阶段 6 整簇切换，rust/CUTOVER-PLAN.md）：和 rooms.py / llm.py 里用 VIS、RESTRICT 的那几处一样
    if op == "vscrub":   # VIS.scrub(text, VIS.canon(cli))；cli 是 null 时是未知身份
        if kitvis is None:
            return {"text": req["text"], "none": True}
        return {"text": kitvis.scrub(req["text"], kitvis.canon(req["cli"]) if req.get("cli") is not None else req.get("viewer"))}
    if op == "visible":   # VIS.visible(repo, VIS.canon(cli))；带 who 的是已经认好的身份（h.who()）
        who = req["who"] if "who" in req else (kitvis.canon(req["cli"]) if kitvis else None)
        return {"ok": bool(kitvis and kitvis.visible(req["repo"], who))}
    if op == "vredact":   # ask.py 的工具结果先按发问者裁剪，再交给 llm
        return {"obj": kitvis.redact(req["obj"], req.get("who")) if kitvis else req["obj"]}
    if op == "restricted":   # rooms.restricted(text)
        t = req["text"]
        return {"hit": RESTRICT is not None and isinstance(t, str) and bool(t) and bool(RESTRICT.text_hit(t) or RESTRICT.path_hit(t))}
    if op == "mask":   # rooms.masked / llm 的 RESTRICT.mask
        return {"text": RESTRICT.mask(req["text"]) if RESTRICT is not None else req["text"], "none": RESTRICT is None}
    if op == "rready":   # RESTRICT is not None
        return {"ok": RESTRICT is not None}
    if op == "policy":   # Rooms._export_policy 的前一半：VIS.policy() 就绪了没有、公开名单
        try:
            p = kitvis.policy() if kitvis is not None else None
            return {"ok": bool(p is not None and p.ready), "public": sorted(p.public) if p is not None and p.ready else []}
        except (OSError, ValueError):
            return {"ok": False, "public": []}
    if op == "pol_hit":   # policy.hit(text, policy.hidden(None))
        try:
            p = kitvis.policy() if kitvis is not None else None
            return {"hit": bool(p is None or p.hit(req["text"], p.hidden(None)))}
        except (OSError, ValueError):
            return {"hit": True}
    return {"error": f"不认识的 op {op}"}


for line in sys.stdin:
    try:
        out = handle(json.loads(line))
    except Exception as e:   # 过滤出错：内核按 3.1 的规矩拒绝输出
        out = {"error": f"{type(e).__name__}: {e}"}
    sys.stdout.write(json.dumps(out, ensure_ascii=False) + "\n")
    sys.stdout.flush()
