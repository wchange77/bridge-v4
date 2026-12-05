use std::{fs, path::PathBuf};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use rusqlite::{Connection, TransactionBehavior, params};

use super::*;
use crate::{config::Config, sign, vessel::clean_auth};

const PASSWORD: &str = "fixture password only";

struct Fixture {
    root: PathBuf,
    members: Members,
    fleet: alerts::Fleet,
    owner: String,
    member: String,
}

impl Fixture {
    fn new() -> Self {
        let root = crate::platform::preferred_tmp_dir().join(format!("member-reads-{}", sign::hex(&sign::random(8))));
        fs::create_dir(&root).unwrap();
        let cfg = Config { raw: Default::default(), app: root.clone() };
        let db = root.join("vessel.db");
        decisions::initialize(&db).unwrap();
        let members = Members::new(&cfg, &root, db.clone(), clean_auth::ManifestSigner::initialize(&root).unwrap());
        let registry = &members.registry;
        registry.add_member("boss", "Boss", "owner", PASSWORD, WriteBy::Local).unwrap();
        registry.add_member("alice", "Alice", "member", PASSWORD, WriteBy::Local).unwrap();
        let (_, owner) = registry.new_token("boss", "", WriteBy::Local).unwrap();
        let (_, member) = registry.new_token("alice", "", WriteBy::Local).unwrap();
        let fleet = alerts::Fleet::new(&db, &root, vec![]).unwrap();
        Self { root, members, fleet, owner, member }
    }

    async fn request(&self, method: &str, path: &str, token: &str, body: Option<Value>,
        migration: Option<&intel_bridge::Migration>) -> Response<Body> {
        let mut req = Request::builder().method(method).uri(path).header("x-bridge", "1");
        if !token.is_empty() {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let body = body.map_or_else(String::new, |v| v.to_string());
        let req = req.header("content-length", body.len()).body(Body::from(body)).unwrap();
        let ctx = VesselCtx { fleet: &self.fleet, migration, intel: None, plugins: None, privacy: None };
        self.members.vessel_request("127.0.0.1".into(), req, ctx).await
    }

    async fn get(&self, path: &str, actor: &str) -> Response<Body> {
        self.request("GET", path, actor, None, None).await
    }
}

impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.root); }
}

async fn payload(response: Response<Body>) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_pod_input_returns_a_structured_bad_request() {
    let f = Fixture::new();
    for (query, length, data) in [
        ("", "2", &b"{}"[..]),
        ("?project=demo", "3", &b"{}"[..]),
        ("?project=demo", "1", &b"{"[..]),
        ("?project=demo", "3", &b"\"\xff\""[..]),
        ("?project=demo", "2", &b"[]"[..]),
        ("?project=demo", "18446744073709551616", &b"{}"[..]),
    ] {
        let req = Request::builder().method("POST").uri(format!("/api/vessel/pod/evidence{query}"))
            .header("x-bridge", "1").header("authorization", format!("Bearer {}", f.owner))
            .header("content-length", length).body(Body::from(data)).unwrap();
        let ctx = VesselCtx { fleet: &f.fleet, migration: None, intel: None, plugins: None, privacy: None };
        let response = f.members.vessel_request("127.0.0.1".into(), req, ctx).await;
        assert_eq!(response.status(), 400, "{query} length={length}");
        assert_eq!(payload(response).await["ok"], false);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fleet_shares_published_health_but_alerts_are_member_scoped() {
    let f = Fixture::new();
    let now = sign::now() as i64;
    for (member, device) in [("alice", "desk"), ("boss", "rack"), ("boss", "sealed-team")] {
        f.fleet.report(member, device, json!({
            "status":"online", "ip":"192.0.2.7",
            "disks":[{"mount":"/fixture/raw-mount", "used_pct":97.0}]
        }), &[], now).unwrap();
    }
    f.members.registry.register("sealed-team", "sealed-repo", WriteBy::Local, false).unwrap();
    let read = f.get("/api/fleet", &f.member).await;
    assert_eq!(read.status(), 200);
    let fleet = payload(read).await;
    assert_eq!(fleet["devices"].as_array().unwrap().iter().map(|row| &row["name"]).collect::<Vec<_>>(),
        [&json!("alice:desk"), &json!("boss:rack")]);
    assert_eq!(fleet["devices"][1]["disks"][0]["mount"], "disk-1");
    for hidden in ["sealed-team", "sealed-repo", "192.0.2.7", "/fixture/raw-mount"] {
        assert!(!fleet.to_string().contains(hidden), "{hidden}");
    }
    assert_eq!(payload(f.get("/api/fleet", &f.owner).await).await["devices"].as_array().unwrap().len(), 3);
    let alerts = payload(f.get("/api/vessel/alerts", &f.member).await).await;
    assert_eq!(alerts["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(alerts["alerts"][0]["device"], "alice:desk");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn vessel_reads_do_not_serialize_login_card_and_revocation() {
    let f = Arc::new(Fixture::new());
    let db = &f.members.decisions;
    clean_auth::initialize(db).unwrap();
    Connection::open(db).unwrap().execute(
        "INSERT INTO vessel_clean_devices VALUES ('alice','desk','fixture',1,?1,?2)",
        params![json!({"generation":"fixture", "roots":["/fixture/media"]}).to_string(),
            json!([{"path":"/fixture/media/one", "mtime":0, "size":1, "blake2b":"0".repeat(128)}]).to_string()],
    ).unwrap();
    let (_, link) = f.members.registry.new_link_token("alice", "desk", WriteBy::Local).unwrap();
    f.members.registry.grant("alice", "8092-7", "ro", WriteBy::Local).unwrap();
    let migration_db = f.root.join("archive.db");
    let mut archive = Connection::open(&migration_db).unwrap();
    archive.execute_batch("
        CREATE VIEW vessel_pods AS SELECT '7' project_id, 'Published fixtures' name;
        CREATE TABLE kb_sections(project_id TEXT);
        CREATE TABLE vessel_pow_archive(project_id TEXT);
        CREATE TABLE vessel_task_board(id INTEGER, title TEXT, status TEXT);
    ").unwrap();
    let migration = Arc::new(intel_bridge::Migration::open(&migration_db, vec![]).unwrap().unwrap());
    let mut reads = tokio::task::JoinSet::new();
    let held = f.members.registry.authorized_write(WriteBy::Local).unwrap();
    for _ in 0..8 {
        for (path, token) in [
            ("/api/vessel/pod", &f.member),
            ("/api/vessel/alerts", &f.member),
            ("/api/vessel/clean/files?device=desk", &f.member),
            ("/api/vessel/clean/grant", &link),
            ("/api/vessel/clean/cards", &link),
            ("/api/vessel/clean/public-key", &link),
        ] {
            let (f, token, migration) = (f.clone(), token.clone(), migration.clone());
            reads.spawn(async move { f.request("GET", path, &token, None, Some(&migration)).await.status() });
        }
    }
    let batch = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(result) = reads.join_next().await { assert_eq!(result.unwrap(), 200); }
    }).await;
    drop(held);
    assert!(batch.is_ok(), "48 reads waited on the member write lock");

    let held = archive.transaction_with_behavior(TransactionBehavior::Exclusive).unwrap();
    let (reader, source) = (f.clone(), migration.clone());
    let pending = tokio::spawn(async move {
        reader.request("GET", "/api/vessel/pod", &reader.member, None, Some(&source)).await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while f.members.file_slots.available_permits() == 8 { tokio::task::yield_now().await; }
    }).await.expect("migrated pod must start reading");

    let writer = f.clone();
    let mut writes = tokio::spawn(async move {
        let login = writer.request("POST", "/api/login", "",
            Some(json!({"member":"boss", "password":PASSWORD})), None).await;
        let card = writer.request("POST", "/api/vessel/clean/request?device=desk", &writer.member,
            Some(json!({"action":"trash", "items":[{"path":"/fixture/media/one"}]})), None).await;
        let revoke = writer.request("POST", "/api/members/grant", &writer.owner,
            Some(json!({"member":"alice", "project":"8092-7", "level":""})), None).await;
        (login.status().as_u16(), card.status().as_u16(), revoke.status().as_u16())
    });
    let result = tokio::time::timeout(Duration::from_secs(4), &mut writes).await;
    let still_reading = !pending.is_finished();
    drop(held);
    assert_eq!(result.expect("writes waited behind the migrated read").unwrap(), (200, 201, 200));
    assert!(still_reading, "writes must finish before the stalled read resumes");
    let response = pending.await.unwrap();
    assert_eq!(response.status(), 403);
    assert!(payload(response).await.get("migration").is_none());
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn components_weekly_upload_and_plugins_http_e2e() {
    use std::{pin::Pin, task::{Context, Poll}};
    use bytes::Bytes;
    use http_body::{Body as HttpBody, Frame};
    use crate::{git_gate::receive::server_git, platform, proc, vessel::{files::WEEKLY_UPLOAD_MAX_BYTES, plugins::PluginManager, pod}};
    let root = platform::preferred_tmp_dir().join(format!("vessel-http-e2e-{}", sign::hex(&sign::random(6))));
    fs::create_dir_all(root.join("shared")).unwrap();
    platform::set_mode(&root, 0o700).unwrap();
    let git_root = root.join("git");
    let repo_dir = git_root.join("alpha.git");
    fs::create_dir_all(&repo_dir).unwrap();
    struct Temp(PathBuf);
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    let _cleanup = Temp(root.clone());

    let git = |args: &[&str], data: &[u8]| {
        let res = proc::run_input(server_git().current_dir(&repo_dir)
            .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"]).args(args), data, 8)
            .unwrap().unwrap();
        assert!(res.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&res.err));
        String::from_utf8(res.out).unwrap().trim().to_owned()
    };
    git(&["init", "--bare", "-b", "main"], b"");
    let b0 = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
    let t0 = git(&["mktree"], format!("100644 blob {b0}\tCargo.toml\n").as_bytes());
    let base = git(&["commit-tree", &t0, "-m", "base"], b"");
    git(&["update-ref", "refs/heads/main", &base], b"");

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    pod::initialize(&db).unwrap();
    vessel_intel::guard::initialize(&db).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert("members_git_root".into(), json!(git_root.to_str().unwrap()));
    raw.insert("vessel_shared_root".into(), json!(root.join("shared").to_str().unwrap()));
    raw.insert("vessel_disabled_components".into(), json!(["radar"]));
    let cfg = Config { raw, app: root.clone() };
    let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
    members.registry.add_member("boss", "Boss", "owner", PASSWORD, WriteBy::Local).unwrap();
    members.registry.add_member("alice", "Alice", "member", PASSWORD, WriteBy::Local).unwrap();
    members.registry.add_member("reader", "Reader", "member", PASSWORD, WriteBy::Local).unwrap();
    members.registry.add_member("outsider", "Outsider", "member", PASSWORD, WriteBy::Local).unwrap();
    members.registry.add_member("guest1", "Guest", "guest", PASSWORD, WriteBy::Local).unwrap();
    members.registry.register("alpha", "alpha", WriteBy::Local, false).unwrap();
    members.registry.register("other-secret", "other-secret", WriteBy::Local, false).unwrap();
    members.registry.grant("alice", "alpha", "handback", WriteBy::Local).unwrap();
    members.registry.grant("reader", "alpha", "ro", WriteBy::Local).unwrap();
    members.registry.grant("outsider", "other-secret", "ro", WriteBy::Local).unwrap();
    members.registry.grant("guest1", "alpha", "ro", WriteBy::Local).unwrap();
    let (_, owner_tok) = members.registry.new_token("boss", "", WriteBy::Local).unwrap();
    let (_, alice_tok) = members.registry.new_token("alice", "", WriteBy::Local).unwrap();
    let (_, reader_tok) = members.registry.new_token("reader", "", WriteBy::Local).unwrap();
    let (_, outsider_tok) = members.registry.new_token("outsider", "", WriteBy::Local).unwrap();
    let guest_cookie = members.registry.login("guest1", PASSWORD, "127.0.0.1").unwrap().unwrap();
    let fleet = alerts::Fleet::new(&db, &root, vec![]).unwrap();
    let addr: std::net::SocketAddr = "127.0.0.1:8791".parse().unwrap();
    let privacy = vessel_intel::Privacy::new(vec![]);
    let (_intel_router, intel_app) = intel_bridge::router(&cfg, &db, addr, None, members.clone(), None).unwrap();
    let mgr = PluginManager::new(db.clone(), root.clone(), format!("http://{addr}"), addr.ip(), vessel_intel::Privacy::new(vec![])).unwrap();

    let send_from = |ip: &str, method: &str, uri: &str, token: &str, cookie: Option<&str>, raw_bytes: Vec<u8>, x_bridge: bool| {
        let (members, fleet, intel_app, mgr, privacy) = (members.clone(), &fleet, &intel_app, &mgr, &privacy);
        let (ip, method, uri, token, cookie) = (ip.to_owned(), method.to_owned(), uri.to_owned(), token.to_owned(), cookie.map(str::to_owned));
        async move {
            let mut req = Request::builder().method(method.as_str()).uri(uri.as_str());
            if x_bridge { req = req.header("x-bridge", "1"); }
            if !token.is_empty() { req = req.header("authorization", format!("Bearer {token}")); }
            if let Some(ck) = cookie { req = req.header("cookie", format!("bridge_member={ck}")); }
            let req = req.header("content-length", raw_bytes.len()).body(Body::from(raw_bytes)).unwrap();
            let ctx = VesselCtx { fleet, migration: None, intel: Some(intel_app), plugins: Some(mgr), privacy: Some(privacy) };
            members.vessel_request(ip, req, ctx).await
        }
    };
    let send_raw = |method: &str, uri: &str, token: &str, raw_bytes: Vec<u8>, x_bridge: bool| {
        send_from("127.0.0.1", method, uri, token, None, raw_bytes, x_bridge)
    };
    let send_json = |method: &str, uri: &str, token: &str, body: Option<Value>| {
        let bytes = body.map_or_else(Vec::new, |v| v.to_string().into_bytes());
        send_raw(method, uri, token, bytes, true)
    };

    // --- 1. Components API ---
    let resp = send_json("GET", "/api/vessel/components", &alice_tok, None).await;
    assert_eq!(resp.status(), 200);
    let body = payload(resp).await;
    assert_eq!(body["can_manage"], false);
    assert!(body["components"].as_array().unwrap().iter().any(|c| c["id"] == "radar" && c["locked_off"] == true && c["enabled"] == false));

    // Non-owner toggle denied
    assert_eq!(send_json("POST", "/api/vessel/components", &alice_tok, Some(json!({"id":"weekly","enabled":false}))).await.status(), 403);
    // Locked-off component cannot be re-enabled
    assert_eq!(send_json("POST", "/api/vessel/components", &owner_tok, Some(json!({"id":"radar","enabled":true}))).await.status(), 409);
    // Owner disables weekly -> weekly upload returns 404
    assert_eq!(send_json("POST", "/api/vessel/components", &owner_tok, Some(json!({"id":"weekly","enabled":false}))).await.status(), 200);
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=a.png", &alice_tok, b"png".to_vec(), true).await.status(), 404);
    // Owner re-enables weekly
    assert_eq!(send_json("POST", "/api/vessel/components", &owner_tok, Some(json!({"id":"weekly","enabled":true}))).await.status(), 200);

    // --- 2. Weekly Upload API ---
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=a.png", &reader_tok, b"png".to_vec(), true).await.status(), 403);
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=xss.svg", &alice_tok, b"<svg/>".to_vec(), true).await.status(), 400);
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=secret.key.txt", &alice_tok, b"k".to_vec(), true).await.status(), 400);
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2025-W53&filename=demo.png", &alice_tok, b"p".to_vec(), true).await.status(), 400);
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=other-secret.png", &alice_tok, b"p".to_vec(), true).await.status(), 403);
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=auth.json", &alice_tok, b"{}".to_vec(), true).await.status(), 400);
    assert_eq!(send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=empty.txt", &alice_tok, vec![], true).await.status(), 400);
    // privacy == None 必须 fail-closed 回 503
    let no_priv_req = Request::builder()
        .method("POST")
        .uri("/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=demo.png")
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-length", 3)
        .body(Body::from("png"))
        .unwrap();
    let no_priv_resp = members.vessel_request(
        "127.0.0.1".into(),
        no_priv_req,
        VesselCtx { fleet: &fleet, migration: None, intel: Some(&intel_app), plugins: Some(&mgr), privacy: None },
    ).await;
    assert_eq!(no_priv_resp.status(), 503);

    // 50 MiB + 1（有 Content-Length 与无 Content-Length 流式均回 413）
    let over_decl_req = Request::builder()
        .method("POST")
        .uri("/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=over-decl.zip")
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-length", WEEKLY_UPLOAD_MAX_BYTES + 1)
        .body(Body::from("x"))
        .unwrap();
    let over_decl_resp = members.vessel_request(
        "127.0.0.1".into(),
        over_decl_req,
        VesselCtx { fleet: &fleet, migration: None, intel: Some(&intel_app), plugins: Some(&mgr), privacy: Some(&privacy) },
    ).await;
    assert_eq!(over_decl_resp.status(), 413);

    static STREAM_SLICE: [u8; 256 * 1024] = [b'z'; 256 * 1024];
    struct OverLimitStream(u64);
    impl HttpBody for OverLimitStream {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<std::io::Result<Frame<Bytes>>>> {
            if self.0 == 0 { return Poll::Ready(None); }
            let n = self.0.min(STREAM_SLICE.len() as u64) as usize;
            self.0 -= n as u64;
            Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(&STREAM_SLICE[..n])))))
        }
    }
    let over_stream_req = Request::builder()
        .method("POST")
        .uri("/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=over-stream.zip")
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .body(Body::new(OverLimitStream(WEEKLY_UPLOAD_MAX_BYTES + 1)))
        .unwrap();
    let over_stream_resp = members.vessel_request(
        "127.0.0.1".into(),
        over_stream_req,
        VesselCtx { fleet: &fleet, migration: None, intel: Some(&intel_app), plugins: Some(&mgr), privacy: Some(&privacy) },
    ).await;
    assert_eq!(over_stream_resp.status(), 413);

    let up = send_raw("POST", "/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=demo.png", &alice_tok, b"fake-png-bytes".to_vec(), true).await;
    assert_eq!(up.status(), 201);
    let up_json = payload(up).await;
    assert_eq!(up_json["ok"], true);
    assert_eq!(up_json["name"], "demo.png");
    assert_eq!(up_json["size"], 14);
    let rel = up_json["path"].as_str().unwrap();
    assert!(rel.starts_with("weekly/alice/2026-W49/"));

    // Read-only member can download the uploaded attachment via /api/vessel/files
    let dl = send_json("GET", &format!("/api/vessel/files?project=alpha&path={rel}&download=1"), &reader_tok, None).await;
    assert_eq!(dl.status(), 200);
    assert_eq!(dl.headers().get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(to_bytes(dl.into_body(), 1 << 16).await.unwrap(), b"fake-png-bytes".as_slice());

    // --- 3. Plugins HTTP Lifecycle, Proxy & Subtask Dispatch ---
    let plugins_root = root.join("plugins");
    let pdir = plugins_root.join("http-bot");
    fs::create_dir_all(&pdir).unwrap();
    platform::set_mode(&plugins_root, 0o700).unwrap();
    platform::set_mode(&pdir, 0o700).unwrap();
    let script = r#"#!/usr/bin/python3
import http.server, json, os, socketserver

port = int(os.environ["BRIDGE_PLUGIN_PORT"])
state_dir = os.environ["BRIDGE_PLUGIN_STATE_DIR"]
with open(os.path.join(state_dir, "tok.txt"), "w", encoding="utf-8") as f:
    f.write(os.environ.get("BRIDGE_PLUGIN_TOKEN", ""))

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        if self.path == "/health":
            self.wfile.write(b'{"ok":true}')
        else:
            self.wfile.write(json.dumps({
                "ok": True,
                "path": self.path,
                "member": self.headers.get("X-Bridge-Member", ""),
                "project": self.headers.get("X-Bridge-Project", ""),
            }).encode("utf-8"))
    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(n)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"posted":true}')

with socketserver.TCPServer(("127.0.0.1", port), Handler) as httpd:
    httpd.serve_forever()
"#;
    let bin = pdir.join("bot.py");
    fs::write(&bin, script.as_bytes()).unwrap();
    platform::set_mode(&bin, 0o700).unwrap();
    let sha = sign::hex(&Sha256::digest(script.as_bytes()));

    // Non-owner empty projects / ro / guest / foreign label submit all rejected (#19 P1-2)
    let bad_empty = send_json("POST", "/api/vessel/plugins/submit", &alice_tok, Some(json!({
        "id": "bad-empty", "name": "空项目", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel"], "projects": [], "resident": false
    }))).await;
    assert_eq!(bad_empty.status(), 403);
    assert_eq!(bad_empty.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(bad_empty.headers().get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(send_json("POST", "/api/vessel/plugins/submit", &reader_tok, Some(json!({
        "id": "bad-ro", "name": "只读提交", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel"], "projects": ["alpha"], "resident": false
    }))).await.status(), 403);
    assert_eq!(send_from("127.0.0.1", "POST", "/api/vessel/plugins/submit", "", Some(&guest_cookie), json!({
        "id": "bad-guest", "name": "访客提交", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel"], "projects": ["alpha"], "resident": false
    }).to_string().into_bytes(), true).await.status(), 403);
    assert_eq!(send_json("POST", "/api/vessel/plugins/submit", &alice_tok, Some(json!({
        "id": "bad-leak", "name": "偷窥 other-secret", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel"], "projects": ["alpha"], "resident": false
    }))).await.status(), 403);

    let sub = send_json("POST", "/api/vessel/plugins/submit", &alice_tok, Some(json!({
        "id": "http-bot", "name": "HTTP 测试插件", "version": "1.0.0", "description": "面板与派发",
        "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel", "dispatch_subtasks"],
        "projects": ["alpha"], "resident": true
    }))).await;
    assert_eq!(sub.status(), 201);
    assert_eq!(payload(sub).await["plugin"]["status"], "pending");

    // Non-owner cannot approve; wrong sha rejected
    assert_eq!(send_json("POST", "/api/vessel/plugins/http-bot/approve", &alice_tok, Some(json!({"sha256": sha, "start_now": true}))).await.status(), 403);
    assert_eq!(send_json("POST", "/api/vessel/plugins/http-bot/approve", &owner_tok, Some(json!({"sha256": "0".repeat(64), "start_now": true}))).await.status(), 409);

    // Owner approves -> running
    let app = send_json("POST", "/api/vessel/plugins/http-bot/approve", &owner_tok, Some(json!({"sha256": sha, "start_now": true}))).await;
    assert_eq!(app.status(), 200);
    let app_json = payload(app).await;
    assert_eq!(app_json["plugin"]["status"], "running");
    assert!(app_json["plugin"]["pid"].is_number());

    // Reverse proxy works, rejects ro POST & percent-encoded traversal, enforces nosniff/no-store/CSP
    let ext = send_json("GET", "/api/vessel/ext/http-bot/panel?project=alpha", &alice_tok, None).await;
    assert_eq!(ext.status(), 200);
    assert_eq!(ext.headers().get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(ext.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(ext.headers().get("content-security-policy").unwrap(), "default-src 'none'; sandbox; frame-ancestors 'none'");
    let ext_json = payload(ext).await;
    assert_eq!((&ext_json["member"], &ext_json["project"]), (&json!("alice"), &json!("alpha")));

    // 单项目插件省略 ?project= 时：有权限成员强制绑定 X-Bridge-Project 为唯一项目，无权限成员拒 403
    let ext_auto = send_json("GET", "/api/vessel/ext/http-bot/panel", &alice_tok, None).await;
    assert_eq!(ext_auto.status(), 200);
    assert_eq!(payload(ext_auto).await["project"], json!("alpha"));
    assert_eq!(send_json("GET", "/api/vessel/ext/http-bot/panel", &outsider_tok, None).await.status(), 403);

    // 多项目插件省略 ?project= 时：非管理员一律拒 403（防越权）；显式指定已授权项目才放行
    let multi_dir = plugins_root.join("multi-bot");
    fs::create_dir_all(&multi_dir).unwrap();
    platform::set_mode(&multi_dir, 0o700).unwrap();
    let multi_bin = multi_dir.join("bot.py");
    fs::write(&multi_bin, script.as_bytes()).unwrap();
    platform::set_mode(&multi_bin, 0o700).unwrap();
    assert_eq!(send_json("POST", "/api/vessel/plugins/submit", &owner_tok, Some(json!({
        "id": "multi-bot", "name": "多项目插件", "version": "1.0.0", "description": "多项目代理防越权",
        "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel", "dispatch_subtasks"],
        "projects": ["alpha", "other-secret"], "resident": false
    }))).await.status(), 201);
    assert_eq!(send_json("POST", "/api/vessel/plugins/multi-bot/approve", &owner_tok, Some(json!({
        "sha256": sha, "start_now": true
    }))).await.status(), 200);

    let multi_no_proj = send_json("GET", "/api/vessel/ext/multi-bot/panel", &alice_tok, None).await;
    assert_eq!(multi_no_proj.status(), 403);
    assert!(payload(multi_no_proj).await["error"].as_str().unwrap_or("").contains("project"));
    assert_eq!(send_json("GET", "/api/vessel/ext/multi-bot/panel?project=other-secret", &alice_tok, None).await.status(), 403);
    let multi_ok = send_json("GET", "/api/vessel/ext/multi-bot/panel?project=alpha", &alice_tok, None).await;
    assert_eq!(multi_ok.status(), 200);
    assert_eq!(payload(multi_ok).await["project"], json!("alpha"));
    assert_eq!(send_json("GET", "/api/vessel/ext/multi-bot/panel", &owner_tok, None).await.status(), 200);

    assert_eq!(send_json("POST", "/api/vessel/ext/http-bot/panel?project=alpha", &reader_tok, Some(json!({}))).await.status(), 403);
    assert_eq!(send_json("POST", "/api/vessel/ext/http-bot/panel?project=alpha", &alice_tok, Some(json!({}))).await.status(), 200);
    let trav = send_json("GET", "/api/vessel/ext/http-bot/%2e%2e/secret?project=alpha", &alice_tok, None).await;
    assert_eq!(trav.status(), 400);
    assert_eq!(trav.headers().get("cache-control").unwrap(), "no-store");

    // Dispatch via plugin bvp_ runtime token: non-loopback rejected, omitted to_member rejected, valid succeeds
    let bvp = fs::read_to_string(root.join("plugin-data/http-bot/tok.txt")).unwrap();
    assert!(bvp.starts_with("bvp_"));
    assert_eq!(send_from("192.0.2.99", "POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, None, json!({
        "project": "alpha", "goal": "外网来源拒绝", "to_member": "alice"
    }).to_string().into_bytes(), true).await.status(), 403);
    assert_eq!(send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, Some(json!({
        "project": "alpha", "goal": "缺目标成员拒绝"
    }))).await.status(), 400);
    // bvp_ 不可把任务派发给审批人自己（防退化为轻档免审），且 IntelError 分支仍带 no-store/nosniff
    let self_disp = send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, Some(json!({
        "project": "alpha", "goal": "禁止给审批人自派轻档", "to_member": "boss"
    }))).await;
    assert_eq!(self_disp.status(), 400);
    assert_eq!(self_disp.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(self_disp.headers().get("x-content-type-options").unwrap(), "nosniff");
    let d1 = send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, Some(json!({
        "project": "alpha", "goal": "插件自动派发回归测试", "to_member": "alice", "request_id": "plg-req-1"
    }))).await;
    assert_eq!(d1.status(), 201);
    let d1_json = payload(d1).await;
    assert_eq!(d1_json["ok"], true);
    assert_eq!(d1_json["replayed"], false);
    assert!(d1_json["work_id"].as_str().unwrap().starts_with("wk-"));
    assert_eq!(d1_json["dispatch"]["plugin_id"], "http-bot");
    // 幂等重放回 200 且 replayed=true
    let d1_replay = send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, Some(json!({
        "project": "alpha", "goal": "插件自动派发回归测试", "to_member": "alice", "request_id": "plg-req-1"
    }))).await;
    assert_eq!(d1_replay.status(), 200);
    assert_eq!(payload(d1_replay).await["replayed"], true);

    // Dispatch via logged-in member with write access; also verify 409 needs_confirm + X-Bridge-Confirm: 1 loop
    let d2 = send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &alice_tok, Some(json!({
        "project": "alpha", "goal": "成员手动触发插件派发", "request_id": "plg-req-2"
    }))).await;
    assert_eq!(d2.status(), 201);

    // 模拟 alice 在另一项目触发过审计，再经成员派发应收到 409 needs_confirm，带 X-Bridge-Confirm: 1 后放行
    let conn = Connection::open(&db).unwrap();
    conn.execute(
        "INSERT INTO call_audit(ts, project_id, actor, surface, action, target, risk_flags, verdict, detail)
         VALUES (?1, 'other-secret', 'alice', 'pod', 'read', 'x', '[]', 'allow', 'ok')",
        params![sign::now() as i64],
    ).unwrap();
    drop(conn);
    let need_confirm = send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &alice_tok, Some(json!({
        "project": "alpha", "goal": "触发跨项目确认的派发", "request_id": "plg-req-3"
    }))).await;
    assert_eq!(need_confirm.status(), 409);
    assert_eq!(need_confirm.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(need_confirm.headers().get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(payload(need_confirm).await["needs_confirm"], true);

    let confirm_body = json!({
        "project": "alpha", "goal": "触发跨项目确认的派发", "request_id": "plg-req-3"
    }).to_string().into_bytes();
    let confirm_req = Request::builder()
        .method("POST")
        .uri("/api/vessel/plugins/http-bot/dispatch")
        .header("x-bridge", "1")
        .header("x-bridge-confirm", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-length", confirm_body.len())
        .body(Body::from(confirm_body))
        .unwrap();
    let confirmed = members.vessel_request(
        "127.0.0.1".into(),
        confirm_req,
        VesselCtx { fleet: &fleet, migration: None, intel: Some(&intel_app), plugins: Some(&mgr), privacy: Some(&privacy) },
    ).await;
    assert_eq!(confirmed.status(), 201);

    // Listing shows all 3 dispatches and never leaks bvp_ token
    let listed = send_json("GET", "/api/vessel/plugins", &owner_tok, None).await;
    assert_eq!(listed.status(), 200);
    let listed_json = payload(listed).await;
    assert_eq!(listed_json["dispatches"].as_array().unwrap().len(), 3);
    assert!(!listed_json.to_string().contains(&bvp));

    // bvp_ 滑动窗口限流：前面已过鉴权进入派发 3 次（含自派被拒 + 首次 + 重放），再发 17 次后第 21 次必回 429 + no-store + nosniff
    for _ in 0..17 {
        let r = send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, Some(json!({
            "project": "alpha", "goal": "插件自动派发回归测试", "to_member": "alice", "request_id": "plg-req-1"
        }))).await;
        assert_eq!(r.status(), 200);
    }
    let rl = send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, Some(json!({
        "project": "alpha", "goal": "触发限流", "to_member": "alice", "request_id": "plg-req-rl"
    }))).await;
    assert_eq!(rl.status(), 429);
    assert_eq!(rl.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(rl.headers().get("x-content-type-options").unwrap(), "nosniff");

    // bvp_ 读 body 期间被 revoke 后，read_body 后的二次验签必须拦截回 401 且零落盘任务
    let multi_bvp = fs::read_to_string(root.join("plugin-data/multi-bot/tok.txt")).unwrap();
    assert!(multi_bvp.starts_with("bvp_"));
    struct GatedBody {
        polled: Option<tokio::sync::oneshot::Sender<()>>,
        rx: tokio::sync::oneshot::Receiver<Bytes>,
        done: bool,
    }
    impl HttpBody for GatedBody {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<std::io::Result<Frame<Bytes>>>> {
            if self.done { return Poll::Ready(None); }
            if let Some(tx) = self.polled.take() {
                let _ = tx.send(());
            }
            match Pin::new(&mut self.rx).poll(cx) {
                Poll::Ready(Ok(bytes)) => {
                    self.done = true;
                    Poll::Ready(Some(Ok(Frame::data(bytes))))
                }
                Poll::Ready(Err(_)) => {
                    self.done = true;
                    Poll::Ready(None)
                }
                Poll::Pending => Poll::Pending,
            }
        }
    }
    let slow_payload = json!({
        "project": "alpha", "goal": "撤销竞态绝不能落盘", "to_member": "alice", "request_id": "multi-race-1"
    }).to_string().into_bytes();
    let (polled_tx, polled_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let race_req = Request::builder()
        .method("POST")
        .uri("/api/vessel/plugins/multi-bot/dispatch")
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {multi_bvp}"))
        .header("content-length", slow_payload.len())
        .body(Body::new(GatedBody { polled: Some(polled_tx), rx: release_rx, done: false }))
        .unwrap();
    let (race_resp, ()) = tokio::join!(
        members.vessel_request(
            "127.0.0.1".into(),
            race_req,
            VesselCtx { fleet: &fleet, migration: None, intel: Some(&intel_app), plugins: Some(&mgr), privacy: Some(&privacy) },
        ),
        async {
            polled_rx.await.unwrap();
            let rev_multi = send_json("POST", "/api/vessel/plugins/multi-bot/revoke", &owner_tok, Some(json!({}))).await;
            assert_eq!(rev_multi.status(), 200);
            release_tx.send(Bytes::from(slow_payload)).unwrap();
        }
    );
    assert_eq!(race_resp.status(), 401);
    assert_eq!(race_resp.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(race_resp.headers().get("x-content-type-options").unwrap(), "nosniff");
    let multi_count: i64 = Connection::open(&db).unwrap()
        .query_row("SELECT count(*) FROM vessel_plugin_dispatches WHERE plugin_id = 'multi-bot'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(multi_count, 0);

    // 验证 P1：在途 HTTP bvp_ 派发落盘期间发起 revoke，revoke 必须等待在途派发完成后才返回，返回后绝无新任务落盘
    let inflight_dir = plugins_root.join("inflight-bot");
    fs::create_dir_all(&inflight_dir).unwrap();
    platform::set_mode(&inflight_dir, 0o700).unwrap();
    let inflight_bin = inflight_dir.join("bot.py");
    fs::write(&inflight_bin, script.as_bytes()).unwrap();
    platform::set_mode(&inflight_bin, 0o700).unwrap();
    assert_eq!(send_json("POST", "/api/vessel/plugins/submit", &owner_tok, Some(json!({
        "id": "inflight-bot", "name": "在途互斥插件", "version": "1.0.0", "description": "验证 revoke 写屏障",
        "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["dispatch_subtasks"],
        "projects": ["alpha"], "resident": false
    }))).await.status(), 201);
    assert_eq!(send_json("POST", "/api/vessel/plugins/inflight-bot/approve", &owner_tok, Some(json!({
        "sha256": sha, "start_now": true
    }))).await.status(), 200);
    let inflight_bvp = fs::read_to_string(root.join("plugin-data/inflight-bot/tok.txt")).unwrap();
    assert!(inflight_bvp.starts_with("bvp_"));

    let held_reg = members.registry.authorized_write(WriteBy::Local).unwrap();
    let mgr_bg = mgr.clone();
    let bvp_bg = inflight_bvp.clone();
    let db_bg = db.clone();
    let rev_coord = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !mgr_bg.dispatch_gate_busy() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.expect("in-flight HTTP dispatch must acquire dispatch_gate");
        let mgr_rev = mgr_bg.clone();
        let mut rev_task = tokio::spawn(async move { mgr_rev.revoke("inflight-bot", "boss").await });
        tokio::time::timeout(Duration::from_secs(10), async {
            while mgr_bg.authenticate_plugin_token(&bvp_bg).is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.expect("revoke must invalidate runtime token before waiting on dispatch_gate");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!rev_task.is_finished(), "revoke must wait until in-flight HTTP dispatch completes");
        drop(held_reg);
        let view = tokio::time::timeout(Duration::from_secs(10), &mut rev_task)
            .await
            .expect("revoke must finish after in-flight HTTP dispatch releases dispatch_gate")
            .unwrap()
            .unwrap();
        assert_eq!(view.status, crate::vessel::plugins::PluginStatus::Revoked);
        let count_at_revoke_return: i64 = Connection::open(&db_bg).unwrap()
            .query_row("SELECT count(*) FROM vessel_plugin_dispatches WHERE plugin_id = 'inflight-bot'", [], |r| r.get(0))
            .unwrap();
        count_at_revoke_return
    });
    let inflight_resp = send_json("POST", "/api/vessel/plugins/inflight-bot/dispatch", &inflight_bvp, Some(json!({
        "project": "alpha", "goal": "在途派发必须在 revoke 返回前落盘", "to_member": "alice", "request_id": "inflight-1"
    }))).await;
    assert_eq!(inflight_resp.status(), 201);
    let count_at_revoke_return = rev_coord.await.unwrap();
    assert_eq!(count_at_revoke_return, 1);
    // revoke 返回后再次携带旧令牌派发必拒 401 且零新增落盘
    assert_eq!(send_json("POST", "/api/vessel/plugins/inflight-bot/dispatch", &inflight_bvp, Some(json!({
        "project": "alpha", "goal": "revoke 后绝不再落盘", "to_member": "alice", "request_id": "inflight-2"
    }))).await.status(), 401);
    let final_inflight_count: i64 = Connection::open(&db).unwrap()
        .query_row("SELECT count(*) FROM vessel_plugin_dispatches WHERE plugin_id = 'inflight-bot'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(final_inflight_count, 1);

    // Revoke stops process, invalidates bvp_ token, and closes proxy
    let rev = send_json("POST", "/api/vessel/plugins/http-bot/revoke", &owner_tok, Some(json!({}))).await;
    assert_eq!(rev.status(), 200);
    assert_eq!(payload(rev).await["plugin"]["status"], "revoked");
    assert_eq!(send_json("POST", "/api/vessel/plugins/http-bot/dispatch", &bvp, Some(json!({
        "project": "alpha", "goal": "撤销后不得派发", "to_member": "alice"
    }))).await.status(), 401);
    assert_eq!(send_json("GET", "/api/vessel/ext/http-bot/panel?project=alpha", &alice_tok, None).await.status(), 503);

    mgr.shutdown_all().await;
}
