#!/usr/bin/env python3
"""公司舰桥（成员模式 + tools/company/ 的模板）在真服务上的测试。只用临时目录：不碰真实的 state、agent-kit、git，不连任何机器。

  python3 tools/test_company.py

用 tools/company/config.company.example.json 起一份服务（里面的路径全换成临时目录、只听 127.0.0.1），公司 git 根下建几个裸仓，成员表登记几个项目：
- 页面文件（用户 11-16：成员模式下发给浏览器的不带个人网络的东西）：static/ 里每个文件、几种页面路径，按没登录 / 成员 / 管理员各取一遍（GET、HEAD），
  回的里查不出 FORBIDDEN（内网和 Tailscale 地址、四台机器名、投屏机、个人路径、个人舰桥端口……）；清单外的 404；越出 static/ 的拿不到；
  发出去的 JS 交给 node --check 还能解析；成员拿到的项目页模块用真接口的数据画一遍。
- 项目页（用户 11-16：成员表 + 公司 git 元数据）：/api/status 不跑 kit-status，管理员看到全部登记的项目（带 git 元数据），成员只看到授权的，
  没授权的名字在成员能开的接口里都不出现；成员能改自己读写项目的状态。
"""
import hashlib, http.client, json, os, re, shutil, socket, subprocess, sys, tempfile, time, unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FRONT = os.environ.get("BRIDGE_FRONT") or str(Path(os.environ.get("CARGO_TARGET_DIR", Path(ROOT) / "rust/target")) / "release/bridge")
TEMPLATE = os.path.join(ROOT, "tools", "company", "config.company.example.json")
PW = "correct horse battery"
FEEDER = "brf_" + "y" * 43
GIT_ENV = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@example.invalid",
               GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@example.invalid")   # 不读这台的 git 配置

# 个人网络的东西：成员模式下发给浏览器的页面文件里一个都不能有（和 members.py 的换字表分开写：那边漏了，这里查得出）
FORBIDDEN = {
    "内网地址 10.x": r"(?<![\d.])10\.\d{1,3}\.\d{1,3}\.\d{1,3}(?![\d.])",
    "内网地址 192.168.x": r"(?<![\d.])192\.168\.\d{1,3}\.\d{1,3}",
    "内网地址 172.16–31.x": r"(?<![\d.])172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}",
    "Tailscale 地址 100.64–127.x": r"(?<![\d.])100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}",
    "机器名 ubuntu": r"(?i)ubuntu",
    "机器名 mac": r"(?i)(?<![a-z0-9_])mac(?![a-z0-9_])",
    "机器名 win-desktop / win-laptop": r"(?i)win-(?:desktop|laptop)",
    "desktop / laptop 的识别色": r"(?i)--h-(?:desktop|laptop)",
    "投屏机": r"投屏机",
    "投屏机的机器名": r"(?i)(?<![a-z0-9_])nuc(?![a-z0-9_])",
    "个人路径": r"/home/|/srv/|~/work|/Volumes/|/Users/|(?<![A-Za-z0-9])[A-Z]:[\\/]|data_[01]|(?<![A-Za-z0-9])T9(?![A-Za-z0-9])",
    "个人账户": r"(?i)operator_personal",
    "个人舰桥、kev 的端口": r"(?<!\d)(?:8790|8009)(?!\d)",
    "MagicDNS 名字": r"\.ts\.net",
}
# 管理员、成员看得到的页（导航只有项目，管理员多成员）用到的文件；别的一律 404
SERVED = re.compile(r"(?:index\.html|login\.html|app\.js|spider\.js|[a-z]+\.css|icon\.(?:svg|ico)|core/[a-z]+\.js|views/(?:projects|members)\.js|vendor/[A-Za-z0-9._-]+\.js)")
PUBLIC = ("app.css", "icon.svg", "icon.ico")   # 没登录也给（登录页要用）

KITVIS_STUB = '''"""测试用的 kitvis（仓库可见性）：谁都一样、什么都不藏——成员的裁剪全靠 members.py。"""
from pathlib import Path
import time
DENIED = {"ok": False, "error": "没有这个仓库或无权访问"}
def canon(x): return None
def wider(who): return False
def redact(obj, who):
    pause = Path(__file__).parents[2] / "pause-member-read"
    if pause.exists() and isinstance(obj, dict) and ("data" in obj or ("projects" in obj and "member" in obj)):
        pause.with_suffix(".ready").touch()
        until = time.monotonic() + 10
        while pause.exists() and time.monotonic() < until:
            time.sleep(0.01)
    return obj
def scrub(text, who): return text
def summary(who, alerts): return {"present": False, "alerts": False}
def read_salt(): return ""
'''


def leaks(text):
    return sorted(name for name, rx in FORBIDDEN.items() if re.search(rx, text))


def git(*a, env=None):
    subprocess.run(["git", *a], check=True, capture_output=True, env=env or GIT_ENV, timeout=60)


def make_repo(root, work_root, repo, commits):
    bare = os.path.join(root, repo + ".git")
    git("init", "-q", "--bare", bare)
    git("--git-dir", bare, "symbolic-ref", "HEAD", "refs/heads/main")
    work = os.path.join(work_root, repo)
    git("init", "-q", work)
    for i, (branch, t) in enumerate(commits):
        with open(os.path.join(work, "f.txt"), "w", encoding="utf-8") as f:
            f.write(f"FILE-CONTENT-{repo}-{i}")
        git("-C", work, "add", "-A")
        git("-C", work, "commit", "-q", "-m", f"COMMIT-MESSAGE-{repo}-{i}", env=dict(GIT_ENV, GIT_AUTHOR_DATE=f"{t} +0000", GIT_COMMITTER_DATE=f"{t} +0000"))
        git("-C", work, "push", "-q", bare, f"HEAD:refs/heads/{branch}")


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@unittest.skipUnless(shutil.which("git"), "没有 git")
class CompanyBridge(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tmp = tempfile.mkdtemp(prefix="bridge-company-")
        cls.proc = None
        try:
            cls.start(tmp)
        except BaseException:
            cls.tearDownClass()
            raise

    @classmethod
    def start(cls, tmp):
        app, kit, state, gitco = (os.path.join(tmp, x) for x in ("app", "kit", "state", "git-co"))
        os.makedirs(app)
        for f in os.listdir(ROOT):   # 舰桥的代码（顶层的 .py、config.example.json）和 static/：照真的拷
            if f.endswith(".py") or f == "config.example.json":
                shutil.copy(os.path.join(ROOT, f), app)
        shutil.copytree(os.path.join(ROOT, "static"), os.path.join(app, "static"))
        cls.static = os.path.join(app, "static")
        os.makedirs(os.path.join(kit, "bin"))
        os.makedirs(os.path.join(kit, "inventory"))
        with open(os.path.join(kit, "bin", "kitvis.py"), "w", encoding="utf-8") as f:
            f.write(KITVIS_STUB)
        cls.kit_status_ran = os.path.join(tmp, "kit-status-ran")
        with open(os.path.join(kit, "bin", "kit-status"), "w", encoding="utf-8") as f:   # 设了 members_git_root 就不该跑它
            f.write(f"open({cls.kit_status_ran!r}, 'a').write('ran\\n')\nraise SystemExit(1)\n")
        git("init", "-q", kit)   # 项目状态写进这里（KitCommitter 提交也只在这里，没有 origin）
        cls.ssh_log = os.path.join(tmp, "ssh-called")
        if os.name == "nt":
            ssh = os.path.join(tmp, "ssh.cmd")
            with open(ssh, "w") as f:
                f.write(f'@echo %* >> "{cls.ssh_log}"\n@exit /b 1\n')
        else:
            ssh = os.path.join(tmp, "ssh")
            with open(ssh, "w") as f:
                f.write(f"#!/bin/sh\necho \"$@\" >> '{cls.ssh_log}'\nexit 1\n")
            os.chmod(ssh, 0o755)
        work = os.path.join(tmp, "work")
        os.makedirs(gitco)
        make_repo(gitco, work, "alpha", [("main", 1700000000), ("feature", 1700003600)])
        make_repo(gitco, work, "core-api", [("main", 1690000000)])
        make_repo(gitco, work, "gamma", [("main", 1700007200)])
        make_repo(gitco, work, "beta-core", [("main", 1695000000)])
        make_repo(gitco, work, "stray", [("main", 1700000000)])   # 有仓、没登记：哪儿都不出现

        with open(TEMPLATE, encoding="utf-8") as f:
            conf = json.load(f)
        cls.template = json.loads(json.dumps(conf))   # 原样的模板（下面改的是服务用的那份）
        cls.port = free_port()
        cls.shared = Path(tmp) / "vessel-shared"
        (cls.shared / "core-api").mkdir(parents=True)
        conf.update({"port": cls.port, "bind": "127.0.0.1", "ssh": ssh, "kit_dir": kit, "hub": {"local": True, "kit": kit}, "members_git_root": gitco,
                     "vessel_shared_root": str(cls.shared), "vessel_host_health": False,   # 这里数的是成员的设备；舰艇自己那台由自检验
                     "members_enabled": True, "room_roster": [], "machine": "company-hub",
                     "hosts_conf": os.path.join(tmp, "hosts.conf"), "restricted_roots": os.path.join(tmp, "restricted-roots.txt"),
                     "kit_cache": os.path.join(tmp, "cache"), "history_dir": os.path.join(tmp, "cache", "history"), "files_db": os.path.join(tmp, "cache", "files.db"),
                     "dups_tsv": os.path.join(tmp, "cache", "dups.tsv"), "records": {"git_root": gitco}})
        cls.conf = conf
        if FRONT:
            conf["vessel_radar_token_sha256"] = hashlib.sha256(FEEDER.encode()).hexdigest()
        if FRONT:
            wrapper = Path(tmp) / "git-fixture"
            pause = Path(tmp) / "pause-member-read"
            wrapper.write_text(
                f"#!{sys.executable}\nfrom pathlib import Path\nimport os, sys, time\n"
                f"pause = Path({str(pause)!r})\n"
                "if 'for-each-ref' in sys.argv and any(arg.endswith('race-scope.git') for arg in sys.argv):\n"
                "    if pause.exists():\n"
                "        pause.with_suffix('.ready').touch()\n"
                "        deadline = time.monotonic() + 10\n"
                "        while pause.exists() and time.monotonic() < deadline:\n"
                "            time.sleep(0.01)\n"
                f"os.execv({shutil.which('git')!r}, ['git', *sys.argv[1:]])\n",
                encoding="utf-8",
            )
            wrapper.chmod(0o700)
            conf["git"] = str(wrapper)
        cls.state, cls.gitco = state, gitco

        def paths(x):
            if isinstance(x, dict):
                return [p for k, v in x.items() if not k.startswith("_") for p in paths(v)]
            if isinstance(x, list):
                return [p for v in x for p in paths(v)]
            return [x] if isinstance(x, str) and (x.startswith(("/", "~")) or re.match(r"[A-Za-z]:[\\/]", x)) else []
        cls.outside = [p for p in paths(conf) if not os.path.abspath(p).startswith(os.path.abspath(tmp))]   # 模板加了新路径、这里没换：测试先停（不让服务碰真实目录）
        if cls.outside:
            return
        with open(os.path.join(app, "config.json"), "w", encoding="utf-8") as f:
            json.dump(conf, f, ensure_ascii=False)
        env = dict(GIT_ENV, PYTHONIOENCODING="utf-8")   # 服务里跑的 git（公司 git 的元数据、项目状态的提交）也不读这台的 git 配置
        r = subprocess.run([FRONT, "members", "--state", state, "add-owner", "boss", "老板"], input=PW + "\n",
                           capture_output=True, text=True, encoding="utf-8", timeout=60, env=env)
        assert r.returncode == 0, r.stderr
        command = [FRONT, "--app", ".", "--python", sys.executable]
        cls.proc = subprocess.Popen([*command, "--state", state], cwd=app, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env)
        for _ in range(300):
            try:
                if cls.req("GET", "/api/health")[0] == 200:
                    break
            except OSError:
                if cls.proc.poll() is not None:
                    raise RuntimeError("舰桥没起来：" + cls.proc.stdout.read().decode("utf-8", "replace")[-2000:])
                time.sleep(0.1)
        cls.boss = cls.login("boss")
        for mid in ("alice", "bob"):
            assert cls.req("POST", "/api/members/add", {"id": mid, "name": mid, "role": "member", "password": PW}, cls.boss)[0] == 200
        assert cls.req("POST", "/api/members/project", {"name": "beta", "repo": "beta-core"}, cls.boss)[0] == 200   # 项目 beta 的仓名是 beta-core
        for name in ("gamma", "delta"):   # delta：登记了、仓不在
            assert cls.req("POST", "/api/members/project", {"name": name}, cls.boss)[0] == 200
        for p, lv in (("alpha", "ro"), ("core-api", "rw"), ("beta", "ro")):
            assert cls.req("POST", "/api/members/grant", {"member": "alice", "project": p, "level": lv}, cls.boss)[0] == 200
        cls.alice, cls.bob = cls.login("alice"), cls.login("bob")

    @classmethod
    def tearDownClass(cls):
        if cls.proc:
            cls.proc.kill()
            cls.proc.wait(10)
        shutil.rmtree(cls.tmp, ignore_errors=True)

    @classmethod
    def req(cls, method, path, body=None, cookie=None, headers=None):
        c = http.client.HTTPConnection("127.0.0.1", cls.port, timeout=30)
        try:
            c.request(method, path, json.dumps(body).encode() if body is not None else None,
                      {"Content-Type": "application/json", "X-Bridge": "1", **({"Cookie": cookie} if cookie else {}), **(headers or {})})
            r = c.getresponse()
            return r.status, r.headers, r.read()
        finally:
            c.close()

    @classmethod
    def login(cls, mid):
        code, hdr, _ = cls.req("POST", "/api/login", {"member": mid, "password": PW})
        assert code == 200, (mid, code)
        return hdr["Set-Cookie"].split(";")[0]

    def jget(self, path, cookie):
        code, _, body = self.req("GET", path, cookie=cookie)
        return code, json.loads(body)

    def setUp(self):
        self.assertEqual(self.outside, [], "模板里有路径没换成临时目录：先在 test_company.py 的 conf.update 里加上")

    # ---------- 模板 ----------

    def test_template(self):
        t = self.template
        self.assertEqual(t["profile"], "vessel")
        self.assertNotIn("kit_dir", t)
        self.assertNotIn("restricted_roots", t)
        self.assertEqual(t["members_git_root"], "/var/lib/bridge-vessel/git")
        code, j = self.jget("/api/rooms", self.boss)
        self.assertEqual((code, j.get("roster")), (404, None))

    @unittest.skipUnless(FRONT, "需要原生舰艇")
    def test_vessel_profiles_and_token_scopes(self):
        for actor in (None, self.alice, self.boss):
            for path in ("/api/rooms", "/api/live/stream", "/api/files/search", "/api/nodes",
                         "/v1/nodes/connect", "/api/cells", "/v1/cells/connect", "/api/office",
                         "/api/spider", "/spider.js", "/rooms", "/api/seat", "/api/duty", "/api/fix",
                         "/api/proxy", "/api/tailscale", "/api/tailscale/netcheck",
                         "/api/tailscale/ping", "/api/tailscale/clear-exit", "/api/tailscale/up"):
                for method in ("GET", "HEAD", "POST"):
                    with self.subTest(method=method, path=path):
                        self.assertEqual(self.req(method, path, cookie=actor)[0], 404)
        code, _, body = self.req("POST", "/api/members/link-token", {"member": "alice", "device": "desk-a"}, self.boss)
        self.assertEqual(code, 200)
        link = json.loads(body)
        code, _, body = self.req("POST", "/api/members/token", {"member": "alice"}, self.boss)
        self.assertEqual(code, 200)
        member = json.loads(body)
        try:
            link_url = "/api/vessel/link/whoami"
            auth = lambda t: {"Authorization": "Bearer " + t}
            self.assertEqual(self.req("GET", "/api/whoami", cookie=self.boss, headers=auth(link["token"]))[0], 403)
            self.assertEqual(self.req("GET", link_url, cookie=self.boss, headers=auth(member["token"]))[0], 403)
            for t in ("nodes_", "cells_"):
                for path in (link_url, "/api/whoami"):
                    self.assertEqual(self.req("GET", path, cookie=self.boss, headers=auth(t + "x" * 43))[0], 403)
            code, _, body = self.req("GET", link_url, headers=auth(link["token"]))
            self.assertEqual((code, json.loads(body)["who"], json.loads(body)["device"]), (200, "node", "desk-a"))
            code, _, body = self.req("GET", "/api/whoami", headers=auth(member["token"]))
            self.assertEqual((code, json.loads(body)["who"]), (200, "member"))
        finally:
            for token in (link, member):
                self.req("POST", "/api/members/token/revoke", {"id": token["id"]}, self.boss)
        self.assertEqual(self.req("GET", link_url, headers=auth(link["token"]))[0], 401)
        for name in ("secret", "seat", "rooms", "nodes.json", "plugins.json", "live.json"):
            self.assertFalse((Path(self.state) / name).exists(), name)
        self.assertTrue((Path(self.state) / "vessel.db").is_file())

    @unittest.skipUnless(FRONT, "需要原生舰艇")
    def test_vessel_intel_uses_live_member_acl_and_token_domains(self):
        def issued(path, body):
            code, _, payload = self.req("POST", "/api/members/" + path, body, self.boss)
            self.assertEqual(code, 200)
            token = json.loads(payload)
            self.addCleanup(self.req, "POST", "/api/members/token/revoke", {"id": token["id"]}, self.boss)
            return token

        member = issued("token", {"member": "alice"})
        link = issued("link-token", {"member": "alice", "device": "intel-desk"})
        auth = lambda token: {"Authorization": "Bearer " + token}
        rpc = lambda method, **params: {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
        threads = "/v1/projects/core-api/threads"
        inbox = "/v1/radar/inbox"
        poll = "/v1/projects/core-api/link?wait=0"
        for cookie, token in ((self.alice, None), (None, member["token"]), (None, link["token"])):
            code, _, payload = self.req("POST", "/mcp", rpc("resources/list"), cookie, auth(token) if token else None)
            self.assertEqual(code, 200)
            result = json.loads(payload)["result"]["resources"]
            self.assertTrue(any(item["uri"] == "vessel://kb/core-api" for item in result))
            self.assertFalse(any(item["uri"] == "vessel://kb/gamma" for item in result))
        self.assertEqual(self.req("POST", "/mcp", rpc("resources/read", uri="vessel://kb/gamma"), self.alice)[0], 403)
        self.assertEqual(self.req("GET", "/v1/projects/gamma/threads", cookie=self.alice)[0], 403)
        self.assertEqual(self.req("GET", threads, cookie=self.bob)[0], 403)
        self.assertEqual(self.req("GET", poll, headers=auth(link["token"]))[0], 200)
        for path, method, argument, wrong in (
            (threads, "GET", None, link["token"]),
            (poll, "GET", None, member["token"]),
            (inbox, "POST", {}, member["token"]),
            (inbox, "POST", {}, link["token"]),
            ("/mcp", "POST", rpc("ping"), FEEDER),
            (threads, "GET", None, FEEDER),
            ("/api/whoami", "GET", None, FEEDER),
        ):
            with self.subTest(path=path):
                self.assertEqual(self.req(method, path, argument, self.boss, auth(wrong))[0], 403)
        self.assertEqual(self.req("GET", poll, cookie=self.alice)[0], 403)
        self.assertEqual(self.req("POST", "/mcp", rpc("ping"), self.alice, {"Origin": "https://unapproved.example"})[0], 403)
        self.assertEqual(self.req("POST", "/mcp", rpc("ping"), self.alice, {"Origin": f"http://127.0.0.1:{self.port}"})[0], 200)
        item = {"source": "trendradar", "id": "wire-fixture", "title": "Library release",
                "summary": "A public engineering release.", "url": "https://example.com/release", "published_at": "2026-12-01T00:00:00Z"}
        self.assertEqual(self.req("POST", inbox, {"items": [item]}, headers=auth(FEEDER))[0], 202)
        with ThreadPoolExecutor(max_workers=1) as waiting:
            call = waiting.submit(self.req, "GET", poll.replace("wait=0", "wait=5"), None, None, auth(link["token"]))
            code, _, payload = self.req("POST", threads, {"title": "Shared Harbour", "request_id": "thread-wire"}, self.alice)
            self.assertEqual(code, 201)
            thread = json.loads(payload)["id"]
            code, _, payload = call.result(timeout=10)
        self.assertEqual(code, 200)
        first = json.loads(payload)[-1]["seq"]
        self.assertEqual(self.req("POST", f"{threads}/{thread}/messages",
                                  {"text": "A public update.", "request_id": "post-wire"}, self.alice)[0], 201)
        client = http.client.HTTPConnection("127.0.0.1", self.port, timeout=8)
        try:
            client.request("GET", "/v1/projects/core-api/link/events",
                           headers={**auth(link["token"]), "Last-Event-ID": str(first)})
            events = client.getresponse()
            self.assertEqual(events.status, 200)
            self.assertTrue(events.headers["Content-Type"].startswith("text/event-stream"))
            lines = {}
            while "data" not in lines:
                line = events.readline().decode().strip()
                self.assertTrue(line)
                name, _, value = line.partition(":")
                lines[name] = value.strip()
            self.assertEqual(int(lines["id"]), first + 1)
            self.assertEqual([entry["seq"] for entry in json.loads(lines["data"])], [first + 1])
        finally:
            client.close()
        self.assertEqual(self.req("POST", "/api/members/token/revoke", {"id": link["id"]}, self.boss)[0], 200)
        self.assertEqual(self.req("GET", poll, headers=auth(link["token"]))[0], 401)

    @unittest.skipUnless(FRONT, "需要原生舰桥")
    def test_bridge_profile_has_no_intel_handlers(self):
        with tempfile.TemporaryDirectory(prefix="bridge-wire-personal-") as tmp:
            app = Path(tmp)
            shutil.copytree(self.static, app / "static")
            port = free_port()
            (app / "config.json").write_text(json.dumps({"profile": "bridge", "port": port, "bind": "127.0.0.1", "allow_all": True}))
            proc = subprocess.Popen([FRONT, "--app", tmp, "--profile", "bridge", "--state", str(app / "state")],
                                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=GIT_ENV)

            def call(method, path):
                client = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                try:
                    client.request(method, path, b"{}" if method == "POST" else None,
                                   {"Content-Type": "application/json", "X-Bridge": "1"})
                    response = client.getresponse()
                    return response.status, response.headers.get("Content-Type", ""), response.read()
                finally:
                    client.close()

            try:
                for _ in range(100):
                    try:
                        if call("GET", "/api/health")[0] == 200:
                            break
                    except OSError:
                        if proc.poll() is not None:
                            self.fail("个人舰桥启动失败")
                        time.sleep(0.05)
                else:
                    self.fail("个人舰桥没有启动")
                for path in ("/mcp", "/v1/radar/inbox", "/v1/projects/core-api/threads"):
                    with self.subTest(path=path):
                        self.assertEqual(call("POST", path)[0], 404)
                for ending in ("link", "link/events", "threads", "help", "radar"):
                    with self.subTest(route=ending):
                        status, mime, payload = call("GET", f"/v1/projects/core-api/{ending}")
                        # The personal SPA currently handles unrecognised GET paths.
                        if status != 404:
                            self.assertEqual((status, mime.split(";")[0]), (200, "text/html"))
                            self.assertIn(b"<!doctype html>", payload[:100].lower())
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)

    @unittest.skipUnless(FRONT, "需要原生舰艇")
    def test_fleet_reads_only_published_health(self):
        self.assertEqual(self.jget("/api/fleet", self.boss)[1]["devices"], [])
        p = Path(self.state) / "fleet.json"
        try:
            p.write_text(json.dumps({"machines": [{"name": "dev-a", "reachable": True, "ip": "private"}],
                                      "env": {"dev-a": {"disks": [{"mount": "/Volumes/store", "used_pct": -53.7, "used": -537}]}}}))
            disk = {"mount": "disk-1", "used_pct": None, "status": "unknown", "used": -537, "total": None, "free": None}
            for actor in (self.boss, self.alice):
                code, data = self.jget("/api/fleet", actor)
                self.assertEqual((code, data["devices"][0]["disks"]), (200, [disk]))
                self.assertNotIn("private", json.dumps(data))
        finally:
            p.unlink(missing_ok=True)

    @unittest.skipUnless(FRONT, "需要原生舰艇")
    def test_vessel_health_privacy_warning_and_idempotent_ack(self):
        path = "/api/vessel/fleet/report"
        alerts = "/api/vessel/alerts"
        code, _, body = self.req("POST", "/api/members/link-token", {"member": "alice", "device": "health-desk"}, self.boss)
        self.assertEqual(code, 200)
        link = json.loads(body)
        auth = {"Authorization": "Bearer " + link["token"]}
        self.addCleanup(self.req, "POST", "/api/members/token/revoke", {"id": link["id"]}, self.boss)
        state_file = Path(self.state) / "fleet.json"
        self.addCleanup(state_file.unlink, missing_ok=True)
        disk = {"mount": "/Volumes/store", "used_pct": -53.7, "used": 537, "total": 1000, "free": 463}
        health = {"status": "online", "ip": "192.0.2.12", "path": "/home/example", "disks": [disk]}
        self.assertEqual(self.req("POST", path, health, self.boss)[0], 403)
        self.assertEqual(self.req("POST", path, health, headers={"Authorization": "Bearer bvl_" + "x" * 43})[0], 403)
        self.assertEqual(self.req("POST", path, health, headers={**auth, "X-Bridge": "0"})[0], 403)
        self.assertEqual(self.req("POST", path, {**health, "cookie": "fixture-secret"}, headers=auth)[0], 403)
        self.assertEqual(self.req("POST", path, {**health, "note": "personal_session transcript"}, headers=auth)[0], 403)
        self.assertFalse(state_file.exists())
        self.assertEqual(self.req("POST", path, health, headers=auth)[0], 200)
        code, obj = self.jget("/api/fleet", self.alice)
        self.assertEqual(code, 200)
        device, = obj["devices"]
        self.assertEqual(device["name"], "alice:health-desk")
        self.assertEqual(device["disks"], [{"mount": "disk-1", "status": "unknown", "used_pct": None,
                                          "used": 537, "total": 1000, "free": 463}])
        self.assertEqual(self.jget(alerts, self.alice), (200, {"ok": True, "alerts": []}))
        saved = state_file.read_text()
        for value in ("/Volumes/store", "/home/example", "192.0.2.12"):
            self.assertNotIn(value, saved)
        disk["used_pct"] = 96.0
        health["services"] = [{"id": "sync", "status": "down"}]
        self.assertEqual(self.req("POST", path, health, headers=auth)[0], 200)
        _, result = self.jget(alerts, self.boss)
        cards = {card["kind"]: card for card in result["alerts"]}
        self.assertEqual(set(cards), {"disk", "service"})
        self.assertEqual((cards["disk"]["level"], cards["disk"]["used_pct"]), ("critical", 96.0))
        self.assertEqual(self.jget(alerts, self.bob), (200, {"ok": True, "alerts": []}))
        ack = {"id": cards["disk"]["id"]}
        self.assertEqual(self.req("POST", alerts + "/ack", ack, self.bob)[0], 403)
        self.assertEqual(self.req("POST", alerts + "/ack", ack, self.alice, {"X-Bridge": "0"})[0], 403)
        first = self.req("POST", alerts + "/ack", ack, self.alice)
        repeated = self.req("POST", alerts + "/ack", ack, self.boss)
        self.assertEqual((first[0], repeated[0], json.loads(first[2])), (200, 200, json.loads(repeated[2])))
        self.assertEqual(json.loads(first[2])["state"], "acknowledged")
        self.assertEqual(self.req("POST", "/api/members/token/revoke", {"id": link["id"]}, self.boss)[0], 200)
        self.assertEqual(self.req("POST", path, health, headers=auth)[0], 403)

    @unittest.skipUnless(FRONT, "需要原生舰艇")
    def test_shared_files_stream_confine_and_retain(self):
        from urllib.parse import quote
        base = "/api/vessel/files?project=core-api"
        project_dir = self.shared / "core-api"
        path = base + "&path=shared.bin"
        self.assertEqual(self.req("GET", base, cookie=self.bob)[0], 403)
        self.assertEqual(self.req("GET", base + "&path=..%2Fescape", cookie=self.alice)[0], 400)
        if os.name == "posix":
            escape = project_dir / "escape"
            escape.symlink_to(self.tmp, target_is_directory=True)
            self.assertEqual(self.req("GET", base + "&path=escape%2Fdata", cookie=self.alice)[0], 404)
            self.assertEqual(self.req("GET", base + "&path=escape&download=1", cookie=self.alice)[0], 404)
        for name in (".env", "oauth_creds.json", "ID_RSA", "dummy.pem", "dummy.key"):
            self.assertEqual(self.req("PUT", base + "&path=" + quote(name), cookie=self.alice)[0], 400)
            self.assertFalse((project_dir / name).exists())
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            c.request("PUT", path, iter((b"chunk-1", b"-chunk-2")),
                      {"X-Bridge": "1", "Cookie": self.alice}, encode_chunked=True)
            self.assertEqual(c.getresponse().status, 201)
        finally:
            c.close()
        self.assertEqual(self.req("GET", path + "&download=1", cookie=self.alice)[2], b"chunk-1-chunk-2")
        self.assertEqual(self.req("PUT", path, cookie=self.alice)[0], 409)
        big = project_dir / "size-boundary"
        big.touch()
        for n, want in ((2**31, 200), (2**31 + 1, 413)):
            os.truncate(big, n)  # sparse fixture, no file data is written
            code, headers, body = self.req("HEAD", base + "&path=size-boundary&download=1", cookie=self.alice)
            self.assertEqual((code, body), (want, b""))
            if want == 200:
                self.assertEqual(int(headers["Content-Length"]), n)
        big.unlink()
        code, _, body = self.req("DELETE", path, cookie=self.alice)
        self.assertEqual(code, 200)
        manifest = json.loads(body)["trash"]
        saved = project_dir / manifest["payload"]
        self.assertEqual(saved.read_bytes(), b"chunk-1-chunk-2")
        self.assertEqual(json.loads(saved.with_name("manifest.json").read_text()), manifest)
        self.assertEqual(manifest["recover_until"] - manifest["created_at"], 30 * 86400)
        self.assertEqual(self.req("GET", path + "&download=1", cookie=self.alice)[0], 404)

    @unittest.skipUnless(FRONT, "需要原生舰艇")
    def test_project_pod_isolated_work_and_pow(self):
        import hashlib
        project = "pod-case"
        make_repo(self.gitco, os.path.join(self.tmp, "work"), project, [("main", 1700000000)])
        self.assertEqual(self.req("POST", "/api/members/project", {"name": project}, self.boss)[0], 200)
        for mid in ("runner", "review-a", "review-b"):
            self.assertEqual(self.req("POST", "/api/members/add", {"id": mid, "password": PW}, self.boss)[0], 200)
        try:
            runner, review_a, review_b = (self.login(mid) for mid in ("runner", "review-a", "review-b"))
            for mid, lv in (("alice", "handback"), ("runner", "ro"), ("review-a", "ro"), ("review-b", "ro")):
                self.assertEqual(self.req("POST", "/api/members/grant", {"member": mid, "project": project, "level": lv}, self.boss)[0], 200)
            pod = "/api/vessel/pod"
            api = lambda name="": pod + name + "?project=" + project
            self.assertEqual(self.jget(api(), self.bob)[0], 403)
            self.assertNotIn(project, json.dumps(self.jget(pod, self.bob)[1]))
            self.assertIn(b'id="pod-picker"', self.req("GET", "/", cookie=self.alice)[2])
            self.assertIn(b"projectFromHash", self.req("GET", "/views/pod.js", cookie=self.alice)[2])
            draft = {"title": "Fixture", "worker": "alice", "tester": "runner", "command": ["check", "f.txt"],
                     "paths": ["f.txt"], "max_files": 1, "reviewers": [
                         {"member": "review-a", "provider": "openai"}, {"member": "review-b", "provider": "anthropic"}]}
            self.assertEqual(self.req("POST", api("/task"), draft, self.bob)[0], 403)
            code, _, body = self.req("POST", api("/task"), draft, self.boss)
            self.assertEqual(code, 201)
            task = json.loads(body)
            self.assertRegex(task["work_id"], r"^wk-[0-9]{8}-[0-9]{4}-[a-f0-9]{4}$")
            work = Path(self.tmp) / "work" / project
            bare = Path(self.gitco) / (project + ".git")
            def oid(directory, ref):
                return subprocess.check_output(["git", "-C", str(directory), "rev-parse", ref], env=GIT_ENV, text=True).strip()
            (work / "f.txt").write_text("work proof")
            git("-C", str(work), "commit", "-am", "vessel handback")
            head = oid(work, "HEAD")
            git("-C", str(work), "push", str(bare), "HEAD:" + task["source_ref"])
            work_id = task["work_id"]
            evidence = lambda cookie, typ, **fields: self.req("POST", api("/evidence"),
                {"type": typ, "work_id": work_id, "head_sha": head, **fields}, cookie)[0]
            merge = lambda: self.req("POST", api("/merge"), {"work_id": work_id, "head_sha": head}, self.boss)[0]
            view = lambda: self.jget(api(), self.alice)[1]
            self.assertEqual(evidence(self.alice, "handback"), 200)
            self.assertEqual(merge(), 409)
            sha = hashlib.sha256(json.dumps(draft["command"], separators=(",", ":")).encode()).hexdigest()
            proof = {"command_sha256": sha, "exit_code": 0, "output_sha256": "a" * 64}
            self.assertEqual(evidence(self.alice, "test", **proof), 403)
            self.assertEqual(evidence(runner, "test", **{**proof, "command_sha256": "0" * 64}), 409)
            self.assertEqual(evidence(runner, "test", **proof), 200)
            self.assertEqual(evidence(review_a, "review", verdict="pass", report_sha256="a" * 64), 200)
            self.assertFalse(view()["tasks"][0]["pow"]["ready"])
            self.assertEqual(evidence(review_b, "review", verdict="pass", report_sha256="b" * 64), 200)
            result = view()
            self.assertTrue(result["tasks"][0]["pow"]["ready"])
            self.assertEqual(result["handbacks"][0]["work_id"], work_id)
            self.assertNotIn("review-a", json.dumps(result))
            self.assertNotIn("review-b", json.dumps(result))
            git("-C", str(work), "commit", "--allow-empty", "-m", "later head")
            git("-C", str(work), "push", str(bare), "HEAD:" + task["source_ref"])
            self.assertFalse(view()["tasks"][0]["pow"]["ready"])
            self.assertEqual(merge(), 409)
            self.assertEqual(oid(bare, "HEAD"), task["base_sha"])
            git("-C", str(bare), "update-ref", task["source_ref"], head)
            self.assertEqual(merge(), 200)
            self.assertEqual(oid(bare, "HEAD"), head)
        finally:
            self.req("POST", "/api/members/project", {"name": project, "remove": True}, self.boss)

    @unittest.skipUnless(FRONT and shutil.which("openssl"), "需要原生舰艇和测试签名工具")
    def test_cleanup_requires_grant_and_signed_host_receipt(self):
        import hashlib
        device = "clean-fixture"
        api = "/api/vessel/clean"
        q = "?device=" + device
        code, _, payload = self.req("POST", "/api/members/link-token", {"member": "alice", "device": device}, self.boss)
        self.assertEqual(code, 200)
        token = json.loads(payload)
        headers = {"Authorization": "Bearer " + token["token"]}
        node = lambda method, path, body=None: self.req(method, api + path, body, headers=headers)
        human = lambda method, path, body=None: self.req(method, api + path, body, self.alice)
        root = Path(self.tmp) / "desktop-fixture"
        root.mkdir()
        for name in ("a.txt", "b.txt"):
            (root / name).write_bytes(b"fixture")
        source = str(root / "a.txt")
        plan = {"action": "trash", "items": [{"path": source}]}
        key_path = str(Path(self.tmp) / "generated-clean-fixture.der")
        def openssl(*args):
            return subprocess.check_output(["openssl", *args], stderr=subprocess.PIPE, timeout=15)
        openssl("genpkey", "-algorithm", "ED25519", "-outform", "DER", "-out", key_path)
        public = openssl("pkey", "-inform", "DER", "-in", key_path, "-pubout", "-outform", "DER")[-32:].hex()
        msg_path = Path(self.tmp) / "clean-fixture-message"
        def sign(message):
            msg_path.write_bytes(message.encode())
            return openssl("pkeyutl", "-sign", "-rawin", "-keyform", "DER", "-inkey", key_path, "-in", str(msg_path)).hex()
        try:
            self.assertEqual(human("POST", "/request" + q, plan)[0], 403)
            self.assertEqual(human("GET", "/files" + q)[0], 403)
            self.assertFalse(json.loads(node("GET", "/grant")[2])["enabled"])
            self.assertEqual(node("POST", "/grant", {"roots": ["/fixture/.gemini"]})[0], 403)
            encoded = json.dumps(["alice", device, 0, [str(root)]], ensure_ascii=False, separators=(",", ":"))
            grant = {"roots": [str(root)], "version": 0, "public_key": public,
                     "signature": sign("vessel-clean-grant-v1\n" + encoded)}
            code, _, payload = node("POST", "/grant", grant)
            self.assertEqual(code, 200)
            gen = json.loads(payload)["generation"]
            digest = hashlib.blake2b(b"fixture").hexdigest()
            rows = [{"path": str(root / name), "size": 7, "mtime": 1, "blake2b": digest} for name in ("a.txt", "b.txt")]
            self.assertEqual(node("POST", "/index", {"generation": gen, "rows": rows})[0], 200)
            self.assertEqual(json.loads(human("GET", "/files" + q)[2])["total"], 2)
            self.assertEqual(self.req("GET", api + "/files" + q, cookie=self.bob)[0], 403)
            self.assertEqual(human("POST", "/request" + q, {"action": "move", "items": [{"path": source, "to": str(root) + "-escape/a"}]})[0], 403)
            code, _, payload = human("POST", "/request" + q, plan)
            self.assertEqual(code, 201)
            card = json.loads(payload)
            self.assertEqual(card["state"], "pending_host_confirm")
            self.assertEqual(card["manifest"]["files"][0]["blake2b"], digest)
            listing = json.loads(node("GET", "/cards")[2])["cards"]
            self.assertEqual(len(listing), 1)
            self.assertEqual(hashlib.blake2b(listing[0]["manifest_json"].encode()).hexdigest(), card["blake2b"])
            def signed(c, action, decision=None):
                cid, h = c["id"], c["blake2b"]
                msg = f"vessel-clean-{action}-v1\nalice\n{device}\n{cid}\n{gen}\n{h}\n"
                if decision:
                    msg += decision + "\n"
                value = {"id": cid, "blake2b": h, "generation": gen, "signature": sign(msg)}
                return dict(value, decision=decision) if decision else value
            receipt = signed(card, "receipt", "applied")
            self.assertEqual(node("POST", "/receipt", {**receipt, "signature": "0" * 128})[0], 403)
            state = lambda c: json.loads(human("GET", "/card" + q + "&id=" + c["id"])[2])["state"]
            self.assertEqual(state(card), "pending_host_confirm")
            self.assertEqual(node("POST", "/receipt", receipt)[0], 409)
            claim = signed(card, "claim")
            self.assertEqual(node("POST", "/claim", {**claim, "signature": "0" * 128})[0], 403)
            self.assertEqual(node("POST", "/claim", claim)[0], 200)
            self.assertEqual(node("POST", "/claim", claim)[0], 409)
            accepted = node("POST", "/receipt", receipt)
            self.assertEqual(accepted[0], 200)
            self.assertEqual(state(card), "applied")
            retried = node("POST", "/receipt", receipt)
            self.assertEqual((retried[0], json.loads(retried[2])), (200, json.loads(accepted[2])))
            self.assertEqual(json.loads(human("GET", "/files" + q)[2])["total"], 1)
            code, _, payload = human("POST", "/request" + q, {"action": "trash", "items": [{"path": str(root / "b.txt")}]})
            self.assertEqual(code, 201)
            next_card = json.loads(payload)
            self.assertEqual(node("POST", "/claim", signed(next_card, "claim"))[0], 200)
            code, _, payload = human("DELETE", "/grant" + q)
            self.assertEqual(code, 200)
            self.assertEqual(json.loads(payload)["state"], "revoking_after_inflight")
            self.assertEqual(json.loads(node("GET", "/grant")[2])["state"], "revoking_after_inflight")
            self.assertEqual(state(next_card), "inflight")
            self.assertEqual(node("POST", "/claim", signed(next_card, "claim"))[0], 403)
            self.assertEqual(node("POST", "/receipt", signed(next_card, "receipt", "applied"))[0], 200)
            self.assertEqual(state(next_card), "applied")
            self.assertEqual(json.loads(node("GET", "/grant")[2])["state"], "revoked")
            self.assertEqual(node("POST", "/grant", grant)[0], 409)
            self.assertEqual(human("POST", "/request" + q, plan)[0], 403)
            self.assertEqual((root / "a.txt").read_bytes(), b"fixture")
            self.assertEqual((root / "b.txt").read_bytes(), b"fixture")
            self.assertFalse((root / "_dup_待删除").exists())
        finally:
            self.req("POST", "/api/members/token/revoke", {"id": token["id"]}, self.boss)

    # ---------- 页面文件 ----------

    def test_static_files_carry_no_personal_network_info(self):
        files = sorted(os.path.relpath(os.path.join(dp, f), self.static).replace("\\", "/") for dp, _, fs in os.walk(self.static) for f in fs)
        self.assertGreater(len(files), 40)
        extra = ["", "index.html", "projects", "views/", "nope", "views/nope.js", "../server.py", "core/../../config.json", "core%2F..%2F..%2Fconfig.json",
                 "%2e%2e/members.py", "views/..%5c..%5cserver.py", "state/members/members.json"]
        whos = {"没登录": None, "成员": self.alice, "管理员": self.boss}
        bad, wrong, served = [], [], {}
        for who, ck in whos.items():
            for rel in files + extra:
                code, hdr, body = self.req("GET", "/" + rel, cookie=ck)
                text = body.decode("utf-8", "replace")
                found = leaks(text)
                if found:
                    bad.append((who, rel, found))
                pod_asset = FRONT and rel in ("vessel.html", "fleet.html", "views/pod.js", "views/pod_shell.js", "views/pod_chat.js", "views/pod_fleet.js", "views/pod_weekly.js", "views/pod_plugins.js")
                ok_rel = rel if SERVED.fullmatch(rel) or pod_asset else ("index.html" if rel in ("", "projects", "views/", "nope") else None)
                if FRONT and rel == "spider.js":
                    want = 404
                elif ck is None:
                    want = 200   # 没登录：PUBLIC 给文件，别的给登录页
                    if rel in PUBLIC and body != self.served_bytes(rel):
                        wrong.append((who, rel, "不是那个文件"))
                    if rel not in PUBLIC and 'data-login="member"' not in text:
                        wrong.append((who, rel, "不是登录页"))
                else:
                    want = 200 if ok_rel else 404
                    if ok_rel and ok_rel != "index.html":
                        served[ok_rel] = body
                        if hdr.get("Content-Type", "").split(";")[0] not in ("text/html", "text/javascript", "text/css", "image/svg+xml", "image/x-icon"):
                            wrong.append((who, rel, hdr.get("Content-Type")))
                if code != want:
                    wrong.append((who, rel, code))
                if ck and rel.startswith(("../", "core/../", "%2e", "core%2F", "views/..", "state/")) and (b"import " in body or b"members" in body):
                    wrong.append((who, rel, "越出 static/ 拿到了东西"))
            h_code, h_hdr, h_body = self.req("HEAD", "/app.js", cookie=ck)
            if ck and (h_code != 200 or h_body or int(h_hdr.get("Content-Length", -1)) != len(served["app.js"])):
                wrong.append((who, "HEAD /app.js", h_code, h_hdr.get("Content-Length")))
            if ck and self.req("HEAD", "/views/live.js", cookie=ck)[0] != 404:
                wrong.append((who, "HEAD /views/live.js"))
        self.assertEqual(bad, [], "成员模式下发给浏览器的页面文件里还有个人网络的东西")
        self.assertEqual(wrong, [])
        self.assertIn(b"BridgeShell", served["app.js"])   # 真的发了（不是登录页、不是空的）
        self.assertIn(b"projects_from", served["views/projects.js"])
        for rel in ("views/live.js", "views/backup.js", "views/monitor.js", "views/nodes.js", "views/net.js", "views/proxy.js", "core/package.json"):
            self.assertEqual(self.req("GET", "/" + rel, cookie=self.alice)[0], 404, rel)
        node = shutil.which("node")
        if node:   # 去过个人网络信息的 JS 还能解析（换的字是合法的名字）
            out = os.path.join(self.tmp, "served-js")
            os.makedirs(out, exist_ok=True)
            broken = []
            for rel, body in served.items():
                if rel.endswith(".js"):
                    p = os.path.join(out, rel.replace("/", "__") + (".mjs" if rel.startswith(("core/", "views/")) else ".cjs"))
                    with open(p, "wb") as f:
                        f.write(body)
                    r = subprocess.run([node, "--check", p], capture_output=True, text=True, encoding="utf-8", timeout=60)
                    if r.returncode:
                        broken.append((rel, r.stderr[:300]))
            self.assertEqual(broken, [])

    def served_bytes(self, rel):
        return self.req("GET", "/" + rel, cookie=self.boss)[2]

    def test_owner_and_member_nav_only_projects(self):
        for ck in (self.boss, self.alice):
            code, j = self.jget("/api/ui", ck)
            self.assertEqual((code, j["members"]["pages"]), (200, ["projects"]))

    # ---------- 项目页 ----------

    def repos(self, cookie):
        code, j = self.jget("/api/status", cookie)
        self.assertEqual(code, 200)
        self.assertTrue(j["ok"], j)
        self.assertEqual(j["data"]["projects_from"], "git")
        self.assertEqual(list(j["data"]["projects_live"]), ["git"])
        return j, {r["name"]: r for r in j["data"]["projects_live"]["git"]["repos"]}

    def test_projects_from_member_table_and_git(self):
        j, rs = self.repos(self.boss)
        self.assertEqual(sorted(rs), ["alpha", "beta", "core-api", "delta", "gamma"])
        a = rs["alpha"]
        self.assertEqual((a["path"], a["branch"], a["head_time"], a["gitmeta"]["branches"], a["gitmeta"]["missing"]), ("alpha.git", "main", 1700003600, 2, False))
        self.assertGreater(a["gitmeta"]["size"], 0)
        self.assertEqual(rs["beta"]["path"], "beta-core.git")
        self.assertTrue(rs["delta"]["gitmeta"]["missing"])
        text = json.dumps(j, ensure_ascii=False)
        for bad in ("stray", "FILE-CONTENT", "COMMIT-MESSAGE"):
            self.assertNotIn(bad, text)
        j, rs = self.repos(self.alice)
        self.assertEqual(sorted(rs), ["alpha", "beta", "core-api"])
        j, rs = self.repos(self.bob)
        self.assertEqual(rs, {})
        self.assertFalse(os.path.exists(self.kit_status_ran), "设了 members_git_root 还跑了 kit-status")
        self.assertFalse(os.path.exists(self.ssh_log), "公司舰桥连了别的机器")

    def test_unauthorized_names_never_show_up(self):
        for path in ("/api/status", "/api/status?force=1", "/api/decisions", "/api/rooms", "/api/ui", "/api/whoami", "/api/members/me", "/api/health", "/"):
            for ck, deny in ((self.alice, ("gamma", "delta", "stray")), (self.bob, ("alpha", "beta", "core-api", "gamma", "delta", "stray"))):
                code, _, body = self.req("GET", path, cookie=ck)
                text = body.decode("utf-8", "replace").lower()
                self.assertEqual(code, 404 if FRONT and path == "/api/rooms" else 200, path)
                for name in deny:
                    self.assertIsNone(re.search(r"(?<![a-z0-9_])" + re.escape(name) + r"(?![a-z0-9_])", text), (path, name))

    def test_in_flight_member_read_rechecks_project_grant(self):
        pause = Path(self.tmp) / "pause-member-read"
        ready = pause.with_suffix(".ready")
        if FRONT:
            make_repo(self.gitco, os.path.join(self.tmp, "work"), "race-scope", [("main", 1700000000)])
            add = self.req("POST", "/api/members/project", {"name": "race-scope"}, self.boss)
            self.assertEqual(add[0], 200)
            self.assertEqual(self.req("POST", "/api/members/grant", {"member": "alice", "project": "race-scope", "level": "ro"}, self.boss)[0], 200)
            pause.touch()
            try:
                with ThreadPoolExecutor(max_workers=1) as pool:
                    result = pool.submit(self.req, "GET", "/api/status", cookie=self.alice)
                    deadline = time.monotonic() + 5
                    while not ready.exists() and time.monotonic() < deadline:
                        time.sleep(0.01)
                    self.assertTrue(ready.exists())
                    # The request owns the filter while paused; publish a complete temporary registry.
                    path = Path(self.state) / "members/members.json"
                    data = json.loads(path.read_text())
                    del data["grants"]["alice"]["race-scope"]
                    replacement = path.with_suffix(".test")
                    replacement.write_text(json.dumps(data))
                    replacement.chmod(0o600)
                    os.replace(replacement, path)
                    pause.unlink()
                    code, _, body = result.result(10)
                    self.assertIn(code, (200, 403))
                    self.assertNotIn(b"race-scope", body)
            finally:
                pause.unlink(missing_ok=True)
                ready.unlink(missing_ok=True)
                self.req("POST", "/api/members/project", {"name": "race-scope", "remove": True}, self.boss)

    def test_member_sets_status_of_own_rw_project(self):
        post = lambda key, name: self.req("POST", "/api/decisions", {"items": [{"key": key, "name": name, "status": "active"}]}, self.alice)[0]
        self.assertEqual(post("name:core-api", "core-api"), 200)   # 读写
        self.assertEqual(post("name:alpha", "alpha"), 403)   # 只读
        self.assertEqual(post("name:gamma", "gamma"), 403)   # 没授权
        code, j = self.jget("/api/decisions", self.alice)
        self.assertEqual(list(j["decisions"]["projects"]), ["name:core-api"])
        # beta 的仓名等于另一个项目名。仓名不能代替项目授权。
        other = {"items": [{"name": "beta-core", "key": "name:beta-core", "status": "active"}]}
        self.assertEqual(self.req("POST", "/api/decisions", other, self.boss)[0], 200)
        self.assertIn("name:beta-core", self.jget("/api/decisions", self.boss)[1]["decisions"]["projects"])
        self.assertNotIn("name:beta-core", self.jget("/api/decisions", self.alice)[1]["decisions"]["projects"])

    def test_git_gate_reads_http_grants_and_key_revocation(self):
        key = "ssh-ed25519 " + "A" * 68 + " fixture"
        code, _, body = self.req("POST", "/api/members/key", {"member": "alice", "key": key, "project": "core-api"}, self.boss)
        self.assertEqual(code, 200)
        kid = json.loads(body)["id"]
        gate = [FRONT, "git-gate"]
        common = ["--state", self.state, "--git-root", self.gitco]
        out = os.path.join(self.tmp, "authorized_keys")
        show = subprocess.run([*gate, "keys", *common, "--out", out], env=GIT_ENV, capture_output=True, timeout=30)
        self.assertEqual(show.returncode, 0, show.stderr)
        if os.name == "posix":
            self.assertEqual(os.stat(out).st_mode & 0o777, 0o600)
        with open(out, encoding="utf-8") as f:
            self.assertIn(f"serve --member alice --key {kid}", f.read())
        call = lambda original, *args: subprocess.run(
            [*gate, "serve", *common, "--member", "alice", "--key", kid, *args],
            env=dict(GIT_ENV, SSH_ORIGINAL_COMMAND=original), input=b"0000", capture_output=True, timeout=30)
        sent = call("git-upload-pack core-api.git")
        self.assertEqual(sent.returncode, 0, sent.stderr)
        self.assertIn(b"refs/heads/main", sent.stdout)
        self.assertEqual(subprocess.run([*gate, "serve", *common, "--member", "alice"],
                                        env=dict(GIT_ENV, SSH_ORIGINAL_COMMAND="git-upload-pack core-api.git"),
                                        input=b"0000", capture_output=True, timeout=30).returncode, 1)
        self.assertEqual(call("git-receive-pack core-api.git", "--dry-run").returncode, 0)
        self.assertEqual(call("git-upload-pack alpha.git", "--dry-run").returncode, 1)
        self.assertEqual(self.req("POST", "/api/members/key/remove", {"member": "alice", "id": kid}, self.boss)[0], 200)
        self.assertEqual(call("git-upload-pack core-api.git", "--dry-run").returncode, 1)

    def test_projects_page_renders_git_rows(self):
        """成员拿到的（去过个人网络信息的）项目页模块，用真接口给 alice 的数据画一遍：一行一个授权的项目，展开是 git 仓的元数据；
        没有机器筛选、「我在」、VS Code、「在 … 跑」。"""
        node = shutil.which("node")
        if not node:
            self.skipTest("没有 node")
        out = os.path.join(self.tmp, "served-tree")
        for rel in [r for r in (os.path.relpath(os.path.join(dp, f), self.static).replace("\\", "/") for dp, _, fs in os.walk(self.static) for f in fs)
                    if re.fullmatch(r"core/[a-z]+\.js|views/projects\.js", r)]:
            os.makedirs(os.path.dirname(os.path.join(out, rel)), exist_ok=True)
            with open(os.path.join(out, rel), "wb") as f:
                f.write(self.req("GET", "/" + rel, cookie=self.alice)[2])
        for d in ("core", "views"):
            with open(os.path.join(out, d, "package.json"), "w") as f:
                f.write('{"type": "module"}')
        data = {"/api/status": self.jget("/api/status", self.alice)[1], "/api/decisions": self.jget("/api/decisions", self.alice)[1],
                "/api/whoami": self.jget("/api/whoami", self.alice)[1]}
        with open(os.path.join(out, "data.json"), "w", encoding="utf-8") as f:
            json.dump(data, f, ensure_ascii=False)
        script = r"""
import { pathToFileURL } from "node:url";
import { readFileSync } from "node:fs";
const root = process.argv[1];
const DATA = JSON.parse(readFileSync(root + "/data.json", "utf8"));
globalThis.fetch = async (url) => ({ status: 200, json: async () => DATA[url.split("?")[0]] });
globalThis.location = { reload() {} };
const mod = (await import(pathToFileURL(root + "/views/projects.js").href)).default;
const c = { active: () => true, rerender: () => {} };
await mod.load(c, true);
const on = {}; mod.mount({ addEventListener: (t, f) => { on[t] = f; } }, c);
const d = DATA["/api/status"].data;
for (const r of d.projects_live.git.repos) on.click({ target: { closest: () => ({ dataset: { pjOpen: "name:" + r.name.toLowerCase() } }) } });
process.stdout.write(String(mod.render(c, d)));
"""
        r = subprocess.run([node, "--input-type=module", "-e", script, out], capture_output=True, text=True, encoding="utf-8", timeout=60)
        self.assertEqual(r.returncode, 0, r.stderr)
        html = r.stdout
        for want in ("alpha", "beta", "core-api", "alpha.git", "beta-core.git", "默认分支 main", "2 个分支", "公司 git 上的仓"):
            self.assertIn(want, html, want)
        for bad in ("VS Code", "data-pj-run", 'id="pj-host"', 'id="pj-me"', "gamma", "delta", "stray"):
            self.assertNotIn(bad, html, bad)
        self.assertEqual(leaks(html), [])

    @unittest.skipUnless(FRONT, "需要原生舰艇")
    def test_vessel_components_weekly_and_plugins_api(self):
        self.assertEqual(self.req("POST", "/api/members/add", {"id": "wkuser", "name": "周报测试", "role": "member", "password": PW}, self.boss)[0], 200)
        self.assertEqual(self.req("POST", "/api/members/grant", {"member": "wkuser", "project": "core-api", "level": "rw"}, self.boss)[0], 200)
        self.assertEqual(self.req("POST", "/api/members/grant", {"member": "wkuser", "project": "alpha", "level": "ro"}, self.boss)[0], 200)
        wk = self.login("wkuser")

        def raw_req(method, path, payload, cookie):
            c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
            try:
                c.request(method, path, payload, {"X-Bridge": "1", "Cookie": cookie})
                r = c.getresponse()
                return r.status, r.headers, r.read()
            finally:
                c.close()

        try:
            # 1. 内置组件开关
            code, comps_a = self.jget("/api/vessel/components", wk)
            self.assertEqual((code, comps_a["ok"], comps_a["can_manage"]), (200, True, False))
            code, comps_b = self.jget("/api/vessel/components", self.boss)
            self.assertEqual((code, comps_b["ok"], comps_b["can_manage"]), (200, True, True))
            self.assertEqual(self.req("POST", "/api/vessel/components", {"id": "weekly", "enabled": False}, wk)[0], 403)
            self.assertEqual(self.req("POST", "/api/vessel/components", {"id": "weekly", "enabled": False}, self.boss)[0], 200)
            try:
                self.assertEqual(self.jget("/v1/projects/core-api/weekly", wk)[0], 404)
                self.assertEqual(raw_req("POST", "/api/vessel/weekly/upload?project=core-api&period=2026-W49&filename=a.png", b"png", wk)[0], 404)
            finally:
                self.assertEqual(self.req("POST", "/api/vessel/components", {"id": "weekly", "enabled": True}, self.boss)[0], 200)

            # 2. 周报附件上传（白名单/权限/空文件）+ 周报读写
            self.assertEqual(raw_req("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=a.png", b"png", wk)[0], 403)
            self.assertEqual(raw_req("POST", "/api/vessel/weekly/upload?project=core-api&period=2026-W49&filename=bad.svg", b"<svg/>", wk)[0], 400)
            self.assertEqual(raw_req("POST", "/api/vessel/weekly/upload?project=core-api&period=2026-W49&filename=empty.txt", b"", wk)[0], 400)
            up_code, _, up_body = raw_req("POST", "/api/vessel/weekly/upload?project=core-api&period=2026-W49&filename=shot.png", b"png-payload", wk)
            self.assertEqual(up_code, 201, up_body)
            up = json.loads(up_body)
            self.assertTrue(up["ok"] and up["path"].startswith("weekly/wkuser/2026-W49/") and up["name"] == "shot.png" and up["size"] == 11)
            dl_code, dl_hdr, dl_body = self.req("GET", f"/api/vessel/files?project=core-api&path={up['path']}&download=1", cookie=wk)
            self.assertEqual((dl_code, dl_body, dl_hdr.get("X-Content-Type-Options")), (200, b"png-payload", "nosniff"))

            w_code, _, w_body = self.req("POST", "/v1/projects/core-api/weekly", {
                "period": "2026-W49", "title": "联调周报", "body": "已完成组件与附件上传联调",
                "attachments": [{"path": up["path"], "name": up["name"], "size": up["size"]}],
                "request_id": "company-weekly-1",
            }, wk)
            self.assertEqual(w_code, 201, w_body)
            g_code, weekly = self.jget("/v1/projects/core-api/weekly", wk)
            self.assertEqual(g_code, 200)
            self.assertTrue(any(it["title"] == "联调周报" and len(it["attachments"]) == 1 for it in weekly["items"]))

            # 3. 插件注册与管理员审批门禁
            p_code, plist = self.jget("/api/vessel/plugins", wk)
            self.assertEqual((p_code, plist["ok"], plist["can_manage"]), (200, True, False))
            sub_code, _, sub_body = self.req("POST", "/api/vessel/plugins/submit", {
                "id": "smoke-plugin", "name": "冒烟插件", "version": "0.1.0", "description": "仅测注册审批门禁",
                "entrypoint": "bin/plugin", "sha256": "a" * 64,
                "capabilities": ["ui_panel"], "projects": ["core-api"], "resident": False,
            }, wk)
            self.assertEqual(sub_code, 201, sub_body)
            self.assertEqual(json.loads(sub_body)["plugin"]["status"], "pending")
            self.assertEqual(self.req("POST", "/api/vessel/plugins/smoke-plugin/reject", {}, wk)[0], 403)
            rej_code, _, rej_body = self.req("POST", "/api/vessel/plugins/smoke-plugin/reject", {}, self.boss)
            self.assertEqual((rej_code, json.loads(rej_body)["plugin"]["status"]), (200, "rejected"))
        finally:
            self.req("POST", "/api/members/status", {"member": "wkuser", "active": False}, self.boss)


if __name__ == "__main__":
    unittest.main(verbosity=1)
