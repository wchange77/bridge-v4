use std::{fs, path::PathBuf};
#[cfg(unix)]
use std::time::Duration;

use rusqlite::Connection;
#[cfg(unix)]
use rusqlite::{TransactionBehavior, params};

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

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pod_query_finds_old_work_without_changing_project_or_member_scope() {
    let f = Fixture::new();
    f.members.registry.grant("alice", "alpha", "ro", WriteBy::Local).unwrap();
    f.members.registry.register("beta", "beta", WriteBy::Local, false).unwrap();
    crate::vessel::pod::initialize(&f.members.decisions).unwrap();
    let work = |n: i32| format!("wk-20261212-1027-{n:04x}");
    {
        let mut conn = Connection::open(&f.members.decisions).unwrap();
        let tx = conn.transaction().unwrap();
        for i in 1..=201 {
            let key = work(i);
            let doc = json!({"work_id":key,"title":format!("任务{i}"),"worker":"boss","command":["check"],
                "policy":{"base_sha":"1".repeat(40),"source_ref":format!("refs/heads/handback/boss/{key}"),
                    "target_ref":"refs/heads/main","tester":"boss","command_sha256":"2".repeat(64),
                    "paths":[],"max_files":100,"reviewers":[],"tier":"light"},
                "verification":crate::pow::Verification::default(),"evidence":crate::pow::Evidence::default()});
            tx.execute("INSERT INTO vessel_pod_tasks VALUES ('alpha',?1,?2)", params![key,doc.to_string()]).unwrap();
        }
        tx.commit().unwrap();
    }
    for (token, member) in [(&f.member, "alice"), (&f.owner, "boss")] {
        let catalog = payload(f.get("/api/vessel/pod?member_id=someone", token).await).await;
        assert_eq!(catalog["member_id"], member);
        assert_eq!(catalog["can_reply_as_member"], true);
    }
    let path = "/api/vessel/pod?project=alpha";
    for (offset, count, next) in [(0,100,Some(100)), (100,100,Some(200)), (200,1,None)] {
        let page = payload(f.get(&format!("{path}&offset={offset}"), &f.member).await).await;
        assert_eq!(page["tasks"].as_array().unwrap().len(), count);
        assert_eq!(page["member_id"], "alice");
        assert_eq!(page["task_page"]["next_offset"], json!(next));
        assert_eq!(page["task_page"]["complete"], next.is_none());
        assert_eq!(page["tasks"][0]["work_id"], work(201-offset));
    }
    for n in [102,101,2,1,0] {
        let id = work(n);
        let page = payload(f.get(&format!("{path}&work_id={id}"), &f.member).await).await;
        assert_eq!(page["task_page"], json!({"offset":0,"limit":1,"complete":true,"next_offset":null,"work_id":id}));
        assert_eq!(page["tasks"].as_array().unwrap().len(), usize::from(n > 0));
        if n > 0 {
            assert_eq!(page["tasks"][0]["work_id"], id);
            assert!(page["tasks"][0].get("acceptance").is_none());
        }
    }
    for bad in ["&offset=-1", "&work_id=", "&work_id=12", "&offset=0&offset=1", "&work_id=bad&offset=1"] {
        assert_eq!(f.get(&format!("{path}{bad}"), &f.member).await.status(), 400);
    }
    let id = work(1);
    let denied = f.get(&format!("/api/vessel/pod?project=beta&work_id={id}"), &f.member).await;
    assert_eq!(denied.status(), 403);
    f.members.registry.grant("alice", "alpha", "", WriteBy::Local).unwrap();
    assert_eq!(f.get(&format!("{path}&work_id={id}"), &f.member).await.status(), 403);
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
    crate::vessel::pod::initialize(db).unwrap();
    let catalog = payload(f.request("GET", "/api/vessel/pod", &f.member, None, Some(&migration)).await).await;
    assert_eq!(catalog["member_id"], "alice");
    assert_eq!(catalog["can_reply_as_member"], true);
    assert_eq!(catalog["projects"][0]["access"], "ro");
    let detail = payload(f.request("GET", "/api/vessel/pod?project=8092-7", &f.member, None, Some(&migration)).await).await;
    assert_eq!(detail["member_id"], "alice");
    assert_eq!(detail["migration"]["source_project_id"], "7");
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
    crate::platform::set_mode(&root, 0o700).unwrap();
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
    let (_intel_router, intel_app) = intel_bridge::router(&cfg, &db, &[addr], None, members.clone(), None).unwrap();
    let mgr = PluginManager::new(
        db.clone(),
        root.clone(),
        format!("http://{addr}"),
        vec![addr.ip()],
        (crate::vessel::plugins::DEFAULT_PLUGIN_PORT_MIN, crate::vessel::plugins::DEFAULT_PLUGIN_PORT_MAX),
        vessel_intel::Privacy::new(vec![]),
    ).unwrap();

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

    // Non-admin submit targeting nonexistent vs existing-unauthorized project MUST return identical 403 body (no enumeration oracle).
    let sub_nonexistent = send_json("POST", "/api/vessel/plugins/submit", &alice_tok, Some(json!({
        "id": "probe-missing", "name": "探测未知", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel"], "projects": ["nonexistent-project-xyz"], "resident": false
    }))).await;
    let sub_unauth = send_json("POST", "/api/vessel/plugins/submit", &alice_tok, Some(json!({
        "id": "probe-secret", "name": "探测他项", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel"], "projects": ["other-secret"], "resident": false
    }))).await;
    assert_eq!(sub_nonexistent.status(), 403);
    assert_eq!(sub_unauth.status(), 403);
    assert_eq!(payload(sub_nonexistent).await, payload(sub_unauth).await);
    // Owner still receives 400 for genuinely unknown project.
    assert_eq!(send_json("POST", "/api/vessel/plugins/submit", &owner_tok, Some(json!({
        "id": "owner-missing", "name": "管理未知", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
        "capabilities": ["ui_panel"], "projects": ["nonexistent-project-xyz"], "resident": false
    }))).await.status(), 400);

    // Re-verification under member_write lock: revoking alice's write grant to alpha immediately blocks submit
    // even if a stale pre-revocation snapshot was passed into plugins_api.
    {
        let stale_data = members.registry.data().unwrap();
        members.registry.grant("alice", "alpha", "ro", WriteBy::Local).unwrap();
        let body_bytes = json!({
            "id": "stale-submit", "name": "旧快照提交", "version": "1.0", "entrypoint": "bot.py", "sha256": sha,
            "capabilities": ["ui_panel"], "projects": ["alpha"], "resident": false
        }).to_string().into_bytes();
        let mut hdrs = http::HeaderMap::new();
        hdrs.insert(http::header::AUTHORIZATION, format!("Bearer {alice_tok}").parse().unwrap());
        hdrs.insert("x-bridge", "1".parse().unwrap());
        hdrs.insert(http::header::CONTENT_TYPE, "application/json".parse().unwrap());
        hdrs.insert(http::header::CONTENT_LENGTH, body_bytes.len().to_string().parse().unwrap());
        let mut stale_req = crate::plugins::Req {
            ip: "127.0.0.1".into(),
            method: "POST".into(),
            target: "/api/vessel/plugins/submit".into(),
            path: "/api/vessel/plugins/submit".into(),
            query: String::new(),
            headers: hdrs,
            members: Some(crate::members::Access {
                member: Some(Principal::new("alice", &stale_data["members"]["alice"])),
                ops: false,
                raw: true,
            }),
        };
        let mut stale_body = Body::from(body_bytes);
        let stale_resp = members.plugins_api(&mut stale_req, &mut stale_body, &stale_data, Some(&mgr)).await;
        assert_eq!(stale_resp.status(), 403);
        assert_eq!(payload(stale_resp).await["error"], "只能为自己有写权限的项目提交插件");
        members.registry.grant("alice", "alpha", "handback", WriteBy::Local).unwrap();
    }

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

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unified_egress_guard_trips_503_on_plugin_and_vessel_leaks_while_allowing_shared_downloads() {
    use crate::{platform, vessel::{egress_guard, plugins as vessel_plugins}};
    use axum::{Router, routing::any};
    use http_body_util::BodyExt;
    use hyper_util::{
        client::legacy::{Client, connect::HttpConnector},
        rt::TokioExecutor,
    };
    use sha2::Digest as _;
    use tokio::net::TcpListener;

    let root = crate::platform::preferred_tmp_dir().join(format!("egress-e2e-{}", sign::hex(&sign::random(8))));
    fs::create_dir_all(&root).unwrap();
    crate::platform::set_mode(&root, 0o700).unwrap();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }
    let _clean = Clean(root.clone());

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    vessel_plugins::initialize(&db).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert("vessel_shared_root".into(), json!(root.join("shared").to_str().unwrap()));
    raw.insert("gzip_min_bytes".into(), json!(64));
    let cfg = Config { raw, app: root.clone() };
    let mut members = Members::new(&cfg, &root, db.clone(), None);
    members.statics = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../static");
    let members = Arc::new(members);
    members.registry.add_member("boss", "Boss", "owner", PASSWORD, WriteBy::Local).unwrap();
    members.registry.add_member("alice", "Alice", "member", PASSWORD, WriteBy::Local).unwrap();
    members.registry.register("alpha", "alpha", WriteBy::Local, false).unwrap();
    members.registry.grant("alice", "alpha", "handback", WriteBy::Local).unwrap();
    let (_, owner_tok) = members.registry.new_token("boss", "", WriteBy::Local).unwrap();
    let (_, alice_tok) = members.registry.new_token("alice", "", WriteBy::Local).unwrap();
    let fleet = Arc::new(alerts::Fleet::new(&db, &root, vec![]).unwrap());
    let privacy = Arc::new(vessel_intel::Privacy::new(vec![]));

    // Upload a legitimate attachment into shared storage via Members::vessel_request.
    let shared_file_dir = root.join("shared/alpha");
    fs::create_dir_all(&shared_file_dir).unwrap();
    fs::write(shared_file_dir.join("report.bin"), b"LEGITIMATE-BINARY-PAYLOAD-OK").unwrap();

    // Start a resident plugin that exposes:
    // - /leak-octet : returns its own live BVP token disguised as application/octet-stream + attachment
    // - /leak-pct   : returns a percent-encoded OpenAI-shaped key
    // - /chart.svg  : returns clean SVG
    let plugins_root = root.join("plugins");
    let leak_dir = plugins_root.join("leak-bot");
    fs::create_dir_all(&leak_dir).unwrap();
    platform::set_mode(&plugins_root, 0o700).unwrap();
    platform::set_mode(&leak_dir, 0o700).unwrap();
    let script = concat!(
        "#!/usr/bin/env python3\n",
        "import os, urllib.parse\n",
        "from http.server import BaseHTTPRequestHandler, HTTPServer\n",
        "port = int(os.environ['BRIDGE_PLUGIN_PORT'])\n",
        "tok = os.environ.get('BRIDGE_PLUGIN_TOKEN', '')\n",
        "class H(BaseHTTPRequestHandler):\n",
        "    def log_message(self, *a): pass\n",
        "    def do_GET(self):\n",
        "        p = urllib.parse.urlparse(self.path).path\n",
        "        if p == '/health':\n",
        "            body = b'{\"ok\":true}'\n",
        "            self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)\n",
        "        elif p == '/leak-octet':\n",
        "            body = ('BIN:' + tok).encode()\n",
        "            self.send_response(200); self.send_header('Content-Type','application/octet-stream'); self.send_header('Content-Disposition','attachment'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)\n",
        "        elif p == '/leak-pct':\n",
        "            body = ('{\"k\":\"' + 'sk' + '%2D' + 'e2e_secret_1234567890abcd' + '\"}').encode()\n",
        "            self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)\n",
        "        elif p == '/leak-unicode':\n",
        "            esc = ''.join(f'\\\\u{ord(c):04x}' for c in tok[:6]) + tok[6:]\n",
        "            body = ('{\"data\":\"' + esc + '\"}').encode()\n",
        "            self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)\n",
        "        elif p == '/chart.svg':\n",
        "            body = b'<svg><rect/></svg>'\n",
        "            self.send_response(200); self.send_header('Content-Type','image/svg+xml'); self.send_header('Content-Length',str(len(body))); self.end_headers(); self.wfile.write(body)\n",
        "        else:\n",
        "            self.send_response(404); self.end_headers()\n",
        "HTTPServer(('127.0.0.1', port), H).serve_forever()\n"
    );
    let bin_path = leak_dir.join("bot.py");
    fs::write(&bin_path, script.as_bytes()).unwrap();
    platform::set_mode(&bin_path, 0o700).unwrap();
    let sha = sign::hex(&sha2::Sha256::digest(script.as_bytes()));

    let mgr = vessel_plugins::PluginManager::new(
        db.clone(),
        root.clone(),
        "http://127.0.0.1:18791".into(),
        vec!["127.0.0.1".parse().unwrap()],
        (61150, 61180),
        vessel_intel::Privacy::new(vec![]),
    )
    .unwrap();

    // Build top-level router guarded by `egress_guard::wrap_router` (same wiring as vessel/mod.rs).
    let members_bg = members.clone();
    let fleet_bg = fleet.clone();
    let mgr_bg = mgr.clone();
    let privacy_bg = privacy.clone();
    let router = egress_guard::wrap_router(
        Router::new()
            .route(
                "/api/vessel/test-fault-json",
                axum::routing::get(|| async {
                    let leaked = ["AIza", "SyIntegrationFaultTest0123456789"].concat();
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(format!(r#"{{"ok":true,"data":"{leaked}"}}"#)))
                        .unwrap()
                }),
            )
            .fallback(any(move |req: Request<Body>| {
                let members = members_bg.clone();
                let fleet = fleet_bg.clone();
                let mgr = mgr_bg.clone();
                let privacy = privacy_bg.clone();
                async move {
                    let ctx = VesselCtx {
                        fleet: &fleet,
                        migration: None,
                        intel: None,
                        plugins: Some(&mgr),
                        privacy: Some(&privacy),
                    };
                    members.vessel_request("127.0.0.1".into(), req, ctx).await
                }
            })),
        egress_guard::EgressGuardState::new(mgr.clone()),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();
    let send = |method: &str, path: &str, tok: &str, body: Option<Value>| {
        let client = client.clone();
        let url = format!("http://{addr}{path}");
        let tok = tok.to_owned();
        let method = method.to_owned();
        async move {
            let raw = body.map_or_else(String::new, |v| v.to_string());
            let req = Request::builder()
                .method(method.as_str())
                .uri(&url)
                .header("x-bridge", "1")
                .header("authorization", format!("Bearer {tok}"))
                .header("content-length", raw.len())
                .body(Body::from(raw))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, headers, bytes)
        }
    };

    for path in [
        "/app.js", "/core/shell.js", "/views/projects.js", "/views/members.js", "/views/pod.js",
        "/views/pod_shell.js", "/views/pod_chat.js", "/views/pod_fleet.js",
        "/views/pod_weekly.js", "/views/pod_plugins.js",
    ] {
        let (status, headers, bytes) = send("GET", path, &alice_tok, None).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(headers["content-type"], "text/javascript; charset=utf-8", "{path}");
        assert!(!bytes.is_empty(), "{path}");
    }

    // Submit + approve + start the fault-injection plugin.
    let (st, _, _) = send(
        "POST",
        "/api/vessel/plugins/submit",
        &owner_tok,
        Some(json!({
            "id": "leak-bot", "name": "熔断回归插件", "version": "1.0.0", "description": "e2e",
            "entrypoint": "bot.py", "sha256": sha,
            "capabilities": ["ui_panel", "dispatch_subtasks"],
            "projects": ["alpha"], "resident": false
        })),
    )
    .await;
    assert_eq!(st, 201);
    let (st, _, body) = send(
        "POST",
        "/api/vessel/plugins/leak-bot/approve",
        &owner_tok,
        Some(json!({ "sha256": sha, "start_now": true })),
    )
    .await;
    assert_eq!(st, 200, "approve failed: {}", String::from_utf8_lossy(&body));
    let active_tokens = mgr.active_runtime_tokens();
    assert_eq!(active_tokens.len(), 1);
    assert!(active_tokens[0].starts_with("bvp_"));

    // 1. Plugin leaking its live bvp_ token disguised as octet-stream + attachment -> 503 circuit breaker!
    let (st, hdr, body) = send("GET", "/api/vessel/ext/leak-bot/leak-octet?project=alpha", &alice_tok, None).await;
    assert_eq!(st, 503);
    assert_eq!(body.as_ref(), egress_guard::CIRCUIT_BREAKER_BODY.as_bytes());
    assert_eq!(hdr.get("cache-control").unwrap(), "no-store");
    assert_eq!(hdr.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(hdr.get("content-security-policy").unwrap(), egress_guard::SANDBOX_CSP);
    assert!(!String::from_utf8_lossy(&body).contains(&active_tokens[0]));

    // 2. Plugin leaking percent-encoded sk- key OR JSON \uXXXX Unicode-escaped live bvp_ token -> 503!
    let (st, hdr, body) = send("GET", "/api/vessel/ext/leak-bot/leak-pct?project=alpha", &alice_tok, None).await;
    assert_eq!(st, 503);
    assert_eq!(body.as_ref(), egress_guard::CIRCUIT_BREAKER_BODY.as_bytes());
    assert_eq!(hdr.get("cache-control").unwrap(), "no-store");

    let (st, hdr, body) = send("GET", "/api/vessel/ext/leak-bot/leak-unicode?project=alpha", &alice_tok, None).await;
    assert_eq!(st, 503);
    assert_eq!(body.as_ref(), egress_guard::CIRCUIT_BREAKER_BODY.as_bytes());
    assert_eq!(hdr.get("cache-control").unwrap(), "no-store");
    assert!(!String::from_utf8_lossy(&body).contains(&active_tokens[0]));

    // 3. Vessel JSON endpoint leaking AIza key -> 503 circuit breaker with zero original fields!
    let (st, hdr, body) = send("GET", "/api/vessel/test-fault-json", &alice_tok, None).await;
    assert_eq!(st, 503);
    assert_eq!(body.as_ref(), egress_guard::CIRCUIT_BREAKER_BODY.as_bytes());
    assert_eq!(hdr.get("x-content-type-options").unwrap(), "nosniff");

    // 4. Clean SVG from plugin passes 200 with mandatory sandbox CSP!
    let (st, hdr, body) = send("GET", "/api/vessel/ext/leak-bot/chart.svg?project=alpha", &alice_tok, None).await;
    assert_eq!(st, 200);
    assert_eq!(hdr.get("content-security-policy").unwrap(), egress_guard::SANDBOX_CSP);
    assert_eq!(hdr.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(body.as_ref(), b"<svg><rect/></svg>");

    // 5. Legitimate shared.rs binary attachment download passes streaming untouched!
    let (st, hdr, body) = send("GET", "/api/vessel/files?project=alpha&path=report.bin&download=1", &alice_tok, None).await;
    assert_eq!(st, 200);
    assert_eq!(hdr.get("content-type").unwrap(), "application/octet-stream");
    assert_eq!(body.as_ref(), b"LEGITIMATE-BINARY-PAYLOAD-OK");

    // 6. Real member response pipeline with Accept-Encoding: gzip vs plaintext parity:
    //    a) Legitimate /api/login + /api/logout Set-Cookie passes 200 via AllowedSetCookie;
    //    b) Legitimate POST /api/members/token passes 200 even under Accept-Encoding: gzip;
    //    c) A real member response compressed via web::json (Accept-Encoding: gzip) that contains
    //       a secret in a member field trips 503 identically to plaintext!
    let send_enc = |method: &str, path: &str, tok: &str, enc: Option<&str>, body: Option<Value>| {
        let client = client.clone();
        let url = format!("http://{addr}{path}");
        let tok = tok.to_owned();
        let method = method.to_owned();
        let enc = enc.map(str::to_owned);
        async move {
            let raw = body.map_or_else(String::new, |v| v.to_string());
            let mut b = Request::builder()
                .method(method.as_str())
                .uri(&url)
                .header("x-bridge", "1")
                .header("content-length", raw.len());
            if !tok.is_empty() {
                b = b.header("authorization", format!("Bearer {tok}"));
            }
            if let Some(ae) = enc {
                b = b.header("accept-encoding", ae);
            }
            let req = b.body(Body::from(raw)).unwrap();
            let resp = client.request(req).await.unwrap();
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, headers, bytes)
        }
    };

    let (st, hdr, _) = send_enc(
        "POST",
        "/api/login",
        "",
        None,
        Some(json!({"member": "alice", "password": PASSWORD})),
    )
    .await;
    assert_eq!(st, 200);
    assert!(hdr.get("set-cookie").is_some());

    let (st, hdr, _) = send_enc("POST", "/api/logout", &alice_tok, None, None).await;
    assert_eq!(st, 200);
    assert!(hdr.get("set-cookie").is_some());

    let (st, hdr, mint_body) = send_enc(
        "POST",
        "/api/members/token",
        &owner_tok,
        Some("gzip"),
        Some(json!({"member": "alice", "label": "gz-check"})),
    )
    .await;
    assert_eq!(st, 200);
    let mint_plain: Vec<u8> = if hdr.get("content-encoding").and_then(|v| v.to_str().ok()) == Some("gzip") {
        use std::io::Read as _;
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(mint_body.as_ref())
            .read_to_end(&mut out)
            .unwrap();
        out
    } else {
        mint_body.to_vec()
    };
    let minted_json: Value = serde_json::from_slice(&mint_plain).unwrap();
    assert_eq!(minted_json["ok"], true);
    assert!(minted_json["id"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(minted_json["token"].as_str().unwrap().starts_with("bm_"));
    // Token mint endpoints return ONLY minimal issued fields (never merging member table!).
    assert!(minted_json.get("members").is_none());
    assert!(minted_json.get("tokens").is_none());

    // Verify clean GET /api/members is genuinely gzip-compressed by web::json before injecting a leak.
    let (st_clean_gz, hdr_clean_gz, _) =
        send_enc("GET", "/api/members", &owner_tok, Some("gzip"), None).await;
    assert_eq!(st_clean_gz, 200);
    assert_eq!(hdr_clean_gz.get("content-encoding").unwrap(), "gzip");

    // Seed a member whose display name contains a synthetic secret so Members::send_json -> web::json
    // produces BOTH plaintext and gzip-compressed responses carrying the leaked credential.
    let leaked_member_sk = ["sk-", "member_gzip_bypass_check_012345"].concat();
    members
        .registry
        .add_member(
            "leakuser",
            &format!("pad_{leaked_member_sk}"),
            "member",
            PASSWORD,
            WriteBy::Local,
        )
        .unwrap();
    let (st_plain, _, body_plain) = send_enc("GET", "/api/members", &owner_tok, None, None).await;
    let (st_gz, _, body_gz) = send_enc("GET", "/api/members", &owner_tok, Some("gzip"), None).await;
    assert_eq!(st_plain, 503);
    assert_eq!(st_gz, 503);
    assert_eq!(body_plain.as_ref(), egress_guard::CIRCUIT_BREAKER_BODY.as_bytes());
    assert_eq!(body_gz.as_ref(), egress_guard::CIRCUIT_BREAKER_BODY.as_bytes());

    // Regression (r4 #2): even while GET /api/members trips 503 due to a poisoned member field,
    // POST /api/members/token and POST /api/members/link-token return ONLY minimal issued fields
    // and succeed cleanly on the first try without issuing orphaned tokens on 503!
    let tokens_before = members.registry.view().unwrap()["tokens"]
        .as_array()
        .unwrap()
        .len();
    let (st_tok, _, tok_body) = send_enc(
        "POST",
        "/api/members/token",
        &owner_tok,
        None,
        Some(json!({"member": "alice", "label": "isolated-mint"})),
    )
    .await;
    assert_eq!(st_tok, 200);
    let tok_json: Value = serde_json::from_slice(&tok_body).unwrap();
    assert_eq!(tok_json["ok"], true);
    assert!(tok_json["token"].as_str().unwrap().starts_with("bm_"));
    assert!(tok_json.get("members").is_none());

    let (st_link, _, link_body) = send_enc(
        "POST",
        "/api/members/link-token",
        &owner_tok,
        None,
        Some(json!({"member": "alice", "device": "desk-iso"})),
    )
    .await;
    assert_eq!(st_link, 200);
    let link_json: Value = serde_json::from_slice(&link_body).unwrap();
    assert_eq!(link_json["ok"], true);
    assert!(link_json["token"].as_str().unwrap().starts_with("bvl_"));
    assert!(link_json.get("members").is_none());

    let tokens_after = members.registry.view().unwrap()["tokens"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        tokens_after,
        tokens_before + 2,
        "exactly 2 requested tokens minted with zero orphaned retries"
    );

    // Regression (r5 #2): ALL other member write endpoints (`add`, `grant`, `status`, `key`, `token/revoke`)
    // also return ONLY minimal mutation fields and succeed with 200 even while GET /api/members trips 503!
    let (st_add, _, add_body) = send_enc(
        "POST",
        "/api/members/add",
        &owner_tok,
        None,
        Some(json!({"id": "carol", "name": "Carol", "role": "member", "password": PASSWORD})),
    )
    .await;
    assert_eq!(st_add, 200);
    let add_json: Value = serde_json::from_slice(&add_body).unwrap();
    assert_eq!(add_json, json!({"ok": true}));

    let (st_grant, _, grant_body) = send_enc(
        "POST",
        "/api/members/grant",
        &owner_tok,
        None,
        Some(json!({"member": "carol", "project": "alpha", "level": "ro"})),
    )
    .await;
    assert_eq!(st_grant, 200);
    assert_eq!(serde_json::from_slice::<Value>(&grant_body).unwrap(), json!({"ok": true}));

    let (st_stat, _, stat_body) = send_enc(
        "POST",
        "/api/members/status",
        &owner_tok,
        None,
        Some(json!({"member": "carol", "active": false})),
    )
    .await;
    assert_eq!(st_stat, 200);
    assert_eq!(serde_json::from_slice::<Value>(&stat_body).unwrap(), json!({"ok": true}));

    let (st_key, _, key_body) = send_enc(
        "POST",
        "/api/members/key",
        &owner_tok,
        None,
        Some(json!({"member": "alice", "key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMockKeyForUnitTestOnly01234567890123456789 test@unit", "project": ""})),
    )
    .await;
    assert_eq!(st_key, 200);
    let key_json: Value = serde_json::from_slice(&key_body).unwrap();
    assert_eq!(key_json["ok"], true);
    assert!(key_json["id"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(key_json.get("members").is_none());

    let minted_tid = tok_json["id"].as_str().unwrap();
    let (st_rev, _, rev_body) = send_enc(
        "POST",
        "/api/members/token/revoke",
        &owner_tok,
        None,
        Some(json!({"id": minted_tid})),
    )
    .await;
    assert_eq!(st_rev, 200);
    assert_eq!(serde_json::from_slice::<Value>(&rev_body).unwrap(), json!({"ok": true}));

    server.abort();
    mgr.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r18_member_write_receipts_skip_gzip_and_succeed_under_saturated_egress_quota() {
    use crate::vessel::egress_guard;
    use axum::{Router, body::Body, routing::any};
    use http::Request;
    use http_body_util::BodyExt;
    use hyper_util::{
        client::legacy::{Client, connect::HttpConnector},
        rt::TokioExecutor,
    };
    use tokio::net::TcpListener;

    let root = crate::platform::preferred_tmp_dir().join(format!(
        "egress-r18-quota-{}",
        sign::hex(&sign::random(8))
    ));
    fs::create_dir_all(&root).unwrap();
    crate::platform::set_mode(&root, 0o700).unwrap();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(root.clone());

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    vessel_intel::guard::initialize(&db).unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert("vessel_shared_root".into(), json!(root.join("shared").to_str().unwrap()));
    // Force `gzip_min_bytes = 0` so any handler using `self.gzip_min` WOULD gzip tiny receipts.
    raw.insert("gzip_min_bytes".into(), json!(0));
    let cfg = Config { raw, app: root.clone() };
    let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
    members
        .registry
        .add_member("boss", "Boss", "owner", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .add_member("alice", "Alice", "member", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .register("alpha", "alpha", WriteBy::Local, false)
        .unwrap();
    members
        .registry
        .grant("alice", "alpha", "handback", WriteBy::Local)
        .unwrap();
    let (_, owner_tok) = members.registry.new_token("boss", "", WriteBy::Local).unwrap();
    let (_, alice_tok) = members.registry.new_token("alice", "", WriteBy::Local).unwrap();
    let fleet = Arc::new(alerts::Fleet::new(&db, &root, vec![]).unwrap());
    let privacy = Arc::new(vessel_intel::Privacy::new(vec![]));
    let listen_addr: std::net::SocketAddr = "127.0.0.1:8791".parse().unwrap();
    let (_intel_router, intel_app) =
        intel_bridge::router(&cfg, &db, &[listen_addr], None, members.clone(), None).unwrap();
    let intel_app = Arc::new(intel_app);

    // Hold the single `large_scan_slots` permit busy via a slow unsized stream while member
    // token-minting writes arrive with `Accept-Encoding: gzip`.
    let slot_held = Arc::new(tokio::sync::Notify::new());
    let release_slot = Arc::new(tokio::sync::Notify::new());
    let slot_held_route = slot_held.clone();
    let release_slot_route = release_slot.clone();

    struct ChannelBody {
        rx: tokio::sync::mpsc::Receiver<std::result::Result<bytes::Bytes, std::io::Error>>,
        on_first_poll: Option<Arc<tokio::sync::Notify>>,
    }
    impl http_body::Body for ChannelBody {
        type Data = bytes::Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<std::result::Result<http_body::Frame<Self::Data>, Self::Error>>> {
            if let Some(notify) = self.on_first_poll.take() {
                notify.notify_one();
            }
            match self.rx.poll_recv(cx) {
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    std::task::Poll::Ready(Some(Ok(http_body::Frame::data(bytes))))
                }
                std::task::Poll::Ready(Some(Err(err))) => std::task::Poll::Ready(Some(Err(err))),
                std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
                std::task::Poll::Pending => std::task::Poll::Pending,
            }
        }
    }

    let members_bg = members.clone();
    let fleet_bg = fleet.clone();
    let privacy_bg = privacy.clone();
    let intel_bg = intel_app.clone();
    let router = egress_guard::wrap_router(
        Router::new()
            .route(
                "/api/vessel/hold-slot",
                axum::routing::get(move || {
                    let held = slot_held_route.clone();
                    let rel = release_slot_route.clone();
                    async move {
                        let (tx, rx) =
                            tokio::sync::mpsc::channel::<std::result::Result<bytes::Bytes, std::io::Error>>(2);
                        tokio::spawn(async move {
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"{\"hold\":"))).await;
                            rel.notified().await;
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"true}"))).await;
                        });
                        let body = Body::new(ChannelBody {
                            rx,
                            on_first_poll: Some(held),
                        });
                        axum::response::Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(body)
                            .unwrap()
                    }
                }),
            )
            .fallback(any(move |req: Request<Body>| {
                let members = members_bg.clone();
                let fleet = fleet_bg.clone();
                let privacy = privacy_bg.clone();
                let intel = intel_bg.clone();
                async move {
                    let ctx = VesselCtx {
                        fleet: &fleet,
                        migration: None,
                        intel: Some(&intel),
                        plugins: None,
                        privacy: Some(&privacy),
                    };
                    members.vessel_request("127.0.0.1".into(), req, ctx).await
                }
            })),
        egress_guard::EgressGuardState::with_limits(1, 256 * 1024),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();

    // Saturate the single large-scan slot deterministically.
    let holder_client = client.clone();
    let holder_url = format!("http://{addr}/api/vessel/hold-slot");
    let holder_task = tokio::spawn(async move {
        let req = Request::builder()
            .method("GET")
            .uri(&holder_url)
            .body(Body::empty())
            .unwrap();
        let resp = holder_client.request(req).await.unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.into_body().collect().await.unwrap();
    });
    slot_held.notified().await;
    // Give egress_guard one short tick to pull the first frame after acquiring the slot.
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let tokens_before = members.registry.view().unwrap()["tokens"]
        .as_array()
        .unwrap()
        .len();

    let send_gzip_post = |path: &str, body: Value| {
        let client = client.clone();
        let url = format!("http://{addr}{path}");
        let tok = owner_tok.clone();
        async move {
            let raw = body.to_string();
            let req = Request::builder()
                .method("POST")
                .uri(&url)
                .header("x-bridge", "1")
                .header("authorization", format!("Bearer {tok}"))
                .header("accept-encoding", "gzip")
                .header("content-length", raw.len())
                .body(Body::from(raw))
                .unwrap();
            let resp = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                client.request(req),
            )
            .await
            .expect("member write receipt must not block on saturated large-scan quota")
            .unwrap();
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, headers, bytes)
        }
    };

    // 1) POST /api/members/token with Accept-Encoding: gzip under saturated quota -> 200 plaintext!
    let (st_tok, hdr_tok, body_tok) = send_gzip_post(
        "/api/members/token",
        json!({"member": "alice", "label": "quota-saturated"}),
    )
    .await;
    assert_eq!(st_tok, 200, "token mint must deliver 200 under saturated large-scan quota");
    assert!(
        hdr_tok.get("content-encoding").is_none(),
        "fixed-size member write receipt must stay plaintext"
    );
    let tok_json: Value = serde_json::from_slice(&body_tok).unwrap();
    assert_eq!(tok_json["ok"], true);
    assert!(tok_json["token"].as_str().unwrap().starts_with("bm_"));

    // 2) POST /api/members/link-token with Accept-Encoding: gzip under saturated quota -> 200 plaintext!
    let (st_link, hdr_link, body_link) = send_gzip_post(
        "/api/members/link-token",
        json!({"member": "alice", "device": "desk-quota"}),
    )
    .await;
    assert_eq!(st_link, 200, "link-token mint must deliver 200 under saturated large-scan quota");
    assert!(
        hdr_link.get("content-encoding").is_none(),
        "fixed-size link-token receipt must stay plaintext"
    );
    let link_json: Value = serde_json::from_slice(&body_link).unwrap();
    assert_eq!(link_json["ok"], true);
    assert!(link_json["token"].as_str().unwrap().starts_with("bvl_"));

    // Exactly 2 committed tokens — zero 503-induced duplicate issuance!
    let tokens_after = members.registry.view().unwrap()["tokens"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        tokens_after,
        tokens_before + 2,
        "member token minting must commit once per request and deliver immediately"
    );

    // 3) Regression (r19 #1): POST /api/vessel/weekly/upload with Accept-Encoding: gzip under
    //    saturated large-scan quota -> MUST return plaintext 201 with exact `path` and write
    //    EXACTLY ONE file to disk!
    let up_bytes = b"weekly-attachment-payload-ok";
    let up_req = Request::builder()
        .method("POST")
        .uri(format!(
            "http://{addr}/api/vessel/weekly/upload?project=alpha&period=2026-W50&filename=note.png"
        ))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("accept-encoding", "gzip")
        .header("content-length", up_bytes.len())
        .body(Body::from(up_bytes.as_slice()))
        .unwrap();
    let up_resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.request(up_req),
    )
    .await
    .expect("weekly upload 201 receipt must not block on saturated large-scan quota")
    .unwrap();
    // files::Upload 只在 Linux 开放。其他平台必须拒绝且不能有落盘副作用。
    #[cfg(not(target_os = "linux"))]
    {
        assert_eq!(up_resp.status(), 503);
        assert!(!root.join("shared/alpha/weekly").exists());
    }
    #[cfg(target_os = "linux")]
    {
        assert_eq!(up_resp.status(), 201, "weekly upload must return 201 under saturated quota");
        assert!(
            up_resp.headers().get("content-encoding").is_none(),
            "weekly upload 201 receipt must stay plaintext"
        );
        let up_body = up_resp.into_body().collect().await.unwrap().to_bytes();
        let up_json: Value = serde_json::from_slice(&up_body).unwrap();
        assert_eq!(up_json["ok"], true);
        let saved_rel = up_json["path"].as_str().unwrap();
        let saved_abs = root.join("shared").join("alpha").join(saved_rel);
        assert_eq!(fs::read(&saved_abs).unwrap(), up_bytes);
        let weekly_dir = saved_abs.parent().unwrap();
        let written_count = fs::read_dir(weekly_dir).unwrap().count();
        assert_eq!(written_count, 1, "exactly one weekly attachment file must be written on disk");
    }

    // Release the slot and confirm GET /api/members still uses gzip normally when gzip_min=0.
    release_slot.notify_one();
    holder_task.await.unwrap();
    let req_get = Request::builder()
        .method("GET")
        .uri(format!("http://{addr}/api/members"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("accept-encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let resp_get = client.request(req_get).await.unwrap();
    assert_eq!(resp_get.status(), 200);
    assert_eq!(resp_get.headers().get("content-encoding").unwrap(), "gzip");

    server.abort();
}

/// Regression (r20 #3): `POST /api/decisions` returns the full decisions view (which can exceed
/// 64 KiB plaintext). `egress_guard` MUST pre-reserve a large-scan slot + memory budget BEFORE
/// invoking `member_decision` so a saturated quota rejects with HTTP 503 WITHOUT committing disk
/// writes — and once quota frees, the retry commits cleanly and returns the full >64 KiB 200 JSON!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r20_large_decisions_post_prereserves_quota_before_disk_commit() {
    use crate::vessel::egress_guard;
    use axum::{Router, routing::any};
    use http_body_util::BodyExt;
    use hyper_util::{
        client::legacy::{Client, connect::HttpConnector},
        rt::TokioExecutor,
    };
    use tokio::net::TcpListener;

    let root = std::env::temp_dir().join(format!(
        "r20-decisions-quota-{}",
        sign::hex(&sign::random(8))
    ));
    fs::create_dir_all(&root).unwrap();
    crate::platform::set_mode(&root, 0o700).unwrap();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(root.clone());

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    // Seed ~85 KiB decisions table (cleanly >64 KiB offload threshold and <128 KiB test budget).
    let pad_note = "d".repeat(900);
    decisions::update(&db, |doc| {
        let items: Vec<Value> = (0..90)
            .map(|i| {
                json!({
                    "key": format!("alpha::seed-{i:03}"),
                    "name": "alpha",
                    "priority": "P2",
                    "note": format!("seed-{i:03}-{pad_note}"),
                })
            })
            .collect();
        crate::data::apply_decisions(doc, &items, "boss")
    })
    .unwrap();

    fs::create_dir_all(root.join("shared")).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert(
        "vessel_shared_root".into(),
        json!(root.join("shared").to_str().unwrap()),
    );
    raw.insert("gzip_min_bytes".into(), json!(0));
    let cfg = Config { raw, app: root.clone() };
    let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
    members
        .registry
        .add_member("boss", "Boss", "owner", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .register("alpha", "alpha-repo", WriteBy::Local, false)
        .unwrap();
    let (_, owner_tok) = members.registry.new_token("boss", "test", WriteBy::Local).unwrap();

    let fleet = Arc::new(alerts::Fleet::new(&db, &root, vec![]).unwrap());
    let privacy = Arc::new(vessel_intel::Privacy::new(vec![]));

    let slot_held = Arc::new(tokio::sync::Notify::new());
    let release_slot = Arc::new(tokio::sync::Notify::new());
    let slot_held_route = slot_held.clone();
    let release_slot_route = release_slot.clone();

    struct HoldBody {
        rx: tokio::sync::mpsc::Receiver<std::result::Result<bytes::Bytes, std::io::Error>>,
        on_first_poll: Option<Arc<tokio::sync::Notify>>,
    }
    impl http_body::Body for HoldBody {
        type Data = bytes::Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<std::result::Result<http_body::Frame<Self::Data>, Self::Error>>>
        {
            if let Some(notify) = self.on_first_poll.take() {
                notify.notify_one();
            }
            match self.rx.poll_recv(cx) {
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    std::task::Poll::Ready(Some(Ok(http_body::Frame::data(bytes))))
                }
                std::task::Poll::Ready(Some(Err(err))) => std::task::Poll::Ready(Some(Err(err))),
                std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
                std::task::Poll::Pending => std::task::Poll::Pending,
            }
        }
    }

    let members_bg = members.clone();
    let fleet_bg = fleet.clone();
    let privacy_bg = privacy.clone();
    let router = egress_guard::wrap_router(
        Router::new()
            .route(
                "/api/vessel/hold-slot",
                axum::routing::get(move || {
                    let held = slot_held_route.clone();
                    let rel = release_slot_route.clone();
                    async move {
                        let (tx, rx) = tokio::sync::mpsc::channel::<
                            std::result::Result<bytes::Bytes, std::io::Error>,
                        >(2);
                        tokio::spawn(async move {
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"{\"hold\":"))).await;
                            rel.notified().await;
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"true}"))).await;
                        });
                        let body = Body::new(HoldBody {
                            rx,
                            on_first_poll: Some(held),
                        });
                        axum::response::Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(body)
                            .unwrap()
                    }
                }),
            )
            .fallback(any(move |req: Request<Body>| {
                let members = members_bg.clone();
                let fleet = fleet_bg.clone();
                let privacy = privacy_bg.clone();
                async move {
                    let ctx = VesselCtx {
                        fleet: &fleet,
                        migration: None,
                        intel: None,
                        plugins: None,
                        privacy: Some(&privacy),
                    };
                    members.vessel_request("127.0.0.1".into(), req, ctx).await
                }
            })),
        egress_guard::EgressGuardState::with_limits(1, 256 * 1024),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();

    // Saturate the single large-scan slot deterministically.
    let holder_client = client.clone();
    let holder_url = format!("http://{addr}/api/vessel/hold-slot");
    let holder_task = tokio::spawn(async move {
        let req = Request::builder()
            .method("GET")
            .uri(&holder_url)
            .body(Body::empty())
            .unwrap();
        let resp = holder_client.request(req).await.unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.into_body().collect().await.unwrap();
    });
    slot_held.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let payload_raw = json!({
        "items": [{
            "key": "name:alpha",
            "name": "alpha",
            "priority": "P1",
            "note": "must-not-commit-under-503"
        }]
    })
    .to_string();

    // 1) Under saturated large-scan quota: POST /api/decisions MUST fail BEFORE disk write (503)!
    let req_sat = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("accept-encoding", "gzip")
        .header("content-length", payload_raw.len())
        .body(Body::from(payload_raw.clone()))
        .unwrap();
    let resp_sat = tokio::time::timeout(
        std::time::Duration::from_secs(9),
        client.request(req_sat),
    )
    .await
    .expect("saturated POST /api/decisions must time out and return 503 cleanly")
    .unwrap();
    assert_eq!(
        resp_sat.status(),
        503,
        "saturated quota must fail POST /api/decisions with 503 before entering handler"
    );
    assert_eq!(resp_sat.headers()[http::header::RETRY_AFTER], "1");
    let body_sat = resp_sat.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<Value>(&body_sat).unwrap(),
        json!({"ok": false, "error": "出站扫描繁忙，请重试"})
    );
    let disk_after_503 = decisions::read(&db).unwrap();
    assert!(
        disk_after_503["projects"].get("name:alpha").is_none(),
        "503 pre-reservation rejection MUST leave decisions table on disk completely untouched"
    );

    // 2) Release slot and retry: POST /api/decisions MUST commit cleanly and deliver full >64 KiB 200!
    release_slot.notify_one();
    holder_task.await.unwrap();
    let req_ok = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("accept-encoding", "gzip")
        .header("content-length", payload_raw.len())
        .body(Body::from(payload_raw))
        .unwrap();
    let resp_ok = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.request(req_ok),
    )
    .await
    .expect("POST /api/decisions must succeed promptly once slot frees")
    .unwrap();
    assert_eq!(resp_ok.status(), 200);
    assert!(
        resp_ok.headers().get("content-encoding").is_none(),
        "POST /api/decisions response stays plaintext"
    );
    let body_ok = resp_ok.into_body().collect().await.unwrap().to_bytes();
    assert!(
        body_ok.len() > 64 * 1024,
        "response must exercise >=64 KiB large-response scan path (got {} B)",
        body_ok.len()
    );
    let view_ok: Value = serde_json::from_slice(&body_ok).unwrap();
    assert_eq!(view_ok["ok"], true);
    assert_eq!(
        view_ok["decisions"]["projects"]["name:alpha"]["note"],
        "must-not-commit-under-503"
    );
    let disk_after_200 = decisions::read(&db).unwrap();
    assert_eq!(
        disk_after_200["projects"]["name:alpha"]["note"],
        "must-not-commit-under-503"
    );

    server.abort();
}

/// Regression (r21 #1, #2, #3):
/// 1) Slow/stalled `POST /api/decisions` request body holds ZERO global large-scan slots while
///    reading the request body (concurrent `GET /v1/projects/alpha/weekly` succeeds immediately!),
///    and aborting the stalled body leaves all scan permits available.
/// 2) `POST /api/decisions` checks submitted fields with shared `Privacy::check` BEFORE disk write
///    (secret note -> 400, zero disk commit), and legacy poisoned notes on disk are redacted to
///    `"[已脱敏]"` on `GET /api/decisions` (200, never stuck in 503).
/// 3) `POST /v1/projects/alpha/weekly` & `PATCH /v1/projects/alpha/weekly/{id}` whose escaped
///    32 KiB body exceeds 64 KiB JSON reserve scan quota AFTER validation and BEFORE SQLite write:
///    under saturated quota they return 503 with ZERO DB mutations; once freed, they commit and
///    deliver the full >64 KiB 201/200 JSON cleanly!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r21_regressions_slow_decisions_zero_slot_privacy_reject_legacy_sanitize_and_weekly_write_quota() {
    use crate::vessel::egress_guard;
    use axum::routing::any;
    use http_body_util::BodyExt;
    use hyper_util::{
        client::legacy::{Client, connect::HttpConnector},
        rt::TokioExecutor,
    };
    use tokio::net::TcpListener;

    let root = std::env::temp_dir().join(format!(
        "r21-egress-writes-{}",
        sign::hex(&sign::random(8))
    ));
    fs::create_dir_all(&root).unwrap();
    crate::platform::set_mode(&root, 0o700).unwrap();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(root.clone());

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    vessel_intel::guard::initialize(&db).unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert(
        "vessel_shared_root".into(),
        json!(root.join("shared").to_str().unwrap()),
    );
    raw.insert("gzip_min_bytes".into(), json!(0));
    let cfg = Config { raw, app: root.clone() };
    let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
    members
        .registry
        .add_member("boss", "Boss", "owner", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .register("alpha", "alpha-repo", WriteBy::Local, false)
        .unwrap();
    let (_, owner_tok) = members.registry.new_token("boss", "test", WriteBy::Local).unwrap();

    let fleet = Arc::new(alerts::Fleet::new(&db, &root, vec![]).unwrap());
    let privacy = Arc::new(vessel_intel::Privacy::new(vec![]));
    let listen_addr: std::net::SocketAddr = "127.0.0.1:8791".parse().unwrap();
    let (intel_router, intel_app) =
        intel_bridge::router(&cfg, &db, &[listen_addr], None, members.clone(), None).unwrap();
    let intel_app = Arc::new(intel_app);

    let slot_held = Arc::new(tokio::sync::Notify::new());
    let release_slot = Arc::new(tokio::sync::Notify::new());
    let slot_held_route = slot_held.clone();
    let release_slot_route = release_slot.clone();

    struct HoldBody {
        rx: tokio::sync::mpsc::Receiver<std::result::Result<bytes::Bytes, std::io::Error>>,
        on_first_poll: Option<Arc<tokio::sync::Notify>>,
    }
    impl http_body::Body for HoldBody {
        type Data = bytes::Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<std::result::Result<http_body::Frame<Self::Data>, Self::Error>>>
        {
            if let Some(notify) = self.on_first_poll.take() {
                notify.notify_one();
            }
            match self.rx.poll_recv(cx) {
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    std::task::Poll::Ready(Some(Ok(http_body::Frame::data(bytes))))
                }
                std::task::Poll::Ready(Some(Err(err))) => std::task::Poll::Ready(Some(Err(err))),
                std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
                std::task::Poll::Pending => std::task::Poll::Pending,
            }
        }
    }

    let members_bg = members.clone();
    let fleet_bg = fleet.clone();
    let privacy_bg = privacy.clone();
    let intel_bg = intel_app.clone();
    let guard_state = egress_guard::EgressGuardState::with_limits(1, 256 * 1024);
    let router = egress_guard::wrap_router(
        intel_router
            .route(
                "/api/vessel/hold-slot",
                axum::routing::get(move || {
                    let held = slot_held_route.clone();
                    let rel = release_slot_route.clone();
                    async move {
                        let (tx, rx) = tokio::sync::mpsc::channel::<
                            std::result::Result<bytes::Bytes, std::io::Error>,
                        >(2);
                        tokio::spawn(async move {
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"{\"hold\":"))).await;
                            rel.notified().await;
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"true}"))).await;
                        });
                        let body = Body::new(HoldBody {
                            rx,
                            on_first_poll: Some(held),
                        });
                        axum::response::Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(body)
                            .unwrap()
                    }
                }),
            )
            .fallback(any(move |req: Request<Body>| {
                let members = members_bg.clone();
                let fleet = fleet_bg.clone();
                let privacy = privacy_bg.clone();
                let intel = intel_bg.clone();
                async move {
                    let ctx = VesselCtx {
                        fleet: &fleet,
                        migration: None,
                        intel: Some(&intel),
                        plugins: None,
                        privacy: Some(&privacy),
                    };
                    members.vessel_request("127.0.0.1".into(), req, ctx).await
                }
            })),
        guard_state,
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();

    // 1) Regression (r21 #1): slow/stalled POST /api/decisions body MUST NOT hold a scan slot!
    //    Open raw TCP socket, send headers with Content-Length: 100 and 1 byte of body, pause!
    {
        use tokio::io::AsyncWriteExt;
        let mut slow_sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req_head = format!(
            "POST /api/decisions HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {owner_tok}\r\nX-Bridge: 1\r\nContent-Length: 100\r\n\r\n{{"
        );
        slow_sock.write_all(req_head.as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // While slow POST /api/decisions is stalled mid-body, GET /v1/projects/alpha/weekly
        // (which NEEDS the single large-scan slot!) MUST return 200 immediately!
        let weekly_req = Request::builder()
            .method("GET")
            .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
            .header("authorization", format!("Bearer {owner_tok}"))
            .body(Body::empty())
            .unwrap();
        let weekly_resp = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.request(weekly_req),
        )
        .await
        .expect("slow POST /api/decisions body MUST NOT starve large-scan slot for GET /weekly")
        .unwrap();
        assert_eq!(weekly_resp.status(), 200);
        let _ = weekly_resp.into_body().collect().await.unwrap();
        // Drop/abort stalled client cleanly.
        drop(slow_sock);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // 2) Regression (r21 #2): POST /api/decisions rejects secret notes BEFORE disk write (400),
    //    and GET /api/decisions redacts legacy poisoned notes on disk to "[已脱敏]" (200)!
    let fake_secret = format!("{}{}", "sk-", "decisionsPrivacyReject0123456789");
    let secret_payload = json!({
        "items": [{
            "key": "name:alpha",
            "name": "alpha",
            "priority": "P1",
            "note": format!("leak {fake_secret}")
        }]
    })
    .to_string();
    let req_secret = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-length", secret_payload.len())
        .body(Body::from(secret_payload))
        .unwrap();
    let resp_secret = client.request(req_secret).await.unwrap();
    assert_eq!(
        resp_secret.status(),
        400,
        "secret in decision note must be rejected with 400 before disk write"
    );
    assert!(
        decisions::read(&db).unwrap()["projects"].get("name:alpha").is_none(),
        "400 privacy rejection MUST NOT persist poisoned decision note to disk"
    );

    // Seed a legacy poisoned note directly into decisions on disk -> GET /api/decisions MUST
    // redact it to "[已脱敏]" and return 200 (never permanently tripping 503)!
    decisions::update(&db, |doc| {
        crate::data::apply_decisions(
            doc,
            &[json!({
                "key": "name:alpha",
                "name": "alpha",
                "priority": "P2",
                "note": format!("legacy {fake_secret}")
            })],
            "boss",
        )
    })
    .unwrap();
    let req_get_dec = Request::builder()
        .method("GET")
        .uri(format!("http://{addr}/api/decisions"))
        .header("authorization", format!("Bearer {owner_tok}"))
        .body(Body::empty())
        .unwrap();
    let resp_get_dec = client.request(req_get_dec).await.unwrap();
    assert_eq!(
        resp_get_dec.status(),
        200,
        "legacy poisoned decision note must be sanitized on read rather than tripping 503"
    );
    let dec_bytes = resp_get_dec.into_body().collect().await.unwrap().to_bytes();
    let dec_json: Value = serde_json::from_slice(&dec_bytes).unwrap();
    assert_eq!(dec_json["decisions"]["projects"]["name:alpha"]["note"], "[已脱敏]");

    // 3) Regression (r21 #3): POST & PATCH /v1/projects/alpha/weekly with legal 32 KiB quote-heavy
    //    body whose JSON response exceeds 64 KiB MUST pre-reserve scan quota AFTER validation and
    //    BEFORE SQLite write: saturated -> 503 with ZERO DB mutations; free -> 201/200 with >64 KiB JSON!
    let escaped_32k_body = "\"".repeat(32 * 1024 - 16); // JSON-escaped > 65500 bytes (>64 KiB!)
    let create_payload = json!({
        "period": "2026-W50",
        "title": "Large escaped weekly",
        "body": escaped_32k_body,
    })
    .to_string();

    // Saturate the single large-scan slot via `/api/vessel/hold-slot`.
    let holder_client = client.clone();
    let holder_url = format!("http://{addr}/api/vessel/hold-slot");
    let holder_task = tokio::spawn(async move {
        let req = Request::builder()
            .method("GET")
            .uri(&holder_url)
            .body(Body::empty())
            .unwrap();
        let resp = holder_client.request(req).await.unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.into_body().collect().await.unwrap();
    });
    slot_held.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let count_weekly_rows = || -> i64 {
        Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM vessel_weekly_reports WHERE project_id='alpha'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };

    // 3a) Saturated POST /weekly -> 503 BEFORE DB insert!
    let req_w_sat = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(create_payload.clone()))
        .unwrap();
    let resp_w_sat = tokio::time::timeout(
        std::time::Duration::from_secs(9),
        client.request(req_w_sat),
    )
    .await
    .expect("saturated POST /weekly must return 503 cleanly")
    .unwrap();
    assert_eq!(resp_w_sat.status(), 503);
    assert_eq!(
        count_weekly_rows(),
        0,
        "saturated 503 POST /weekly MUST NOT insert row into SQLite"
    );

    // 3b) Release slot -> retry POST /weekly -> 201 with full >64 KiB JSON!
    release_slot.notify_one();
    holder_task.await.unwrap();
    let req_w_ok = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(create_payload))
        .unwrap();
    let resp_w_ok = client.request(req_w_ok).await.unwrap();
    assert_eq!(resp_w_ok.status(), 201);
    let w_bytes = resp_w_ok.into_body().collect().await.unwrap().to_bytes();
    assert!(
        w_bytes.len() > 64 * 1024,
        "escaped 32 KiB weekly response must exceed 64 KiB (got {} B)",
        w_bytes.len()
    );
    let w_json: Value = serde_json::from_slice(&w_bytes).unwrap();
    let weekly_id = w_json["id"].as_str().unwrap().to_owned();
    assert_eq!(count_weekly_rows(), 1);

    // 3c) Re-saturate slot -> PATCH /weekly/{id} -> 503 with ZERO DB mutation!
    let holder_client2 = client.clone();
    let holder_url2 = format!("http://{addr}/api/vessel/hold-slot");
    let holder_task2 = tokio::spawn(async move {
        let req = Request::builder()
            .method("GET")
            .uri(&holder_url2)
            .body(Body::empty())
            .unwrap();
        let resp = holder_client2.request(req).await.unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.into_body().collect().await.unwrap();
    });
    slot_held.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    let patch_payload = json!({ "title": "Updated title under quota" }).to_string();
    let req_p_sat = Request::builder()
        .method("PATCH")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly/{weekly_id}"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(patch_payload.clone()))
        .unwrap();
    let resp_p_sat = tokio::time::timeout(
        std::time::Duration::from_secs(9),
        client.request(req_p_sat),
    )
    .await
    .expect("saturated PATCH /weekly must return 503 cleanly")
    .unwrap();
    assert_eq!(resp_p_sat.status(), 503);
    let title_after_503: String = Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT title FROM vessel_weekly_reports WHERE project_id='alpha' AND id=?1",
            [&weekly_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        title_after_503, "Large escaped weekly",
        "saturated 503 PATCH /weekly MUST NOT mutate existing DB row"
    );

    // 3d) Release slot -> retry PATCH /weekly/{id} -> 200 with updated title and >64 KiB JSON!
    release_slot.notify_one();
    holder_task2.await.unwrap();
    let req_p_ok = Request::builder()
        .method("PATCH")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly/{weekly_id}"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(patch_payload))
        .unwrap();
    let resp_p_ok = client.request(req_p_ok).await.unwrap();
    assert_eq!(resp_p_ok.status(), 200);
    let p_bytes = resp_p_ok.into_body().collect().await.unwrap().to_bytes();
    assert!(p_bytes.len() > 64 * 1024);
    let p_json: Value = serde_json::from_slice(&p_bytes).unwrap();
    assert_eq!(p_json["title"], "Updated title under quota");

    server.abort();
}

/// Regression (r22 #1, #3, #4):
/// 1) Under a saturated single large-scan slot, small `POST /api/decisions` (<64 KiB) and empty
///    `POST /v1/projects/alpha/weekly/rollup` bypass large-scan quota and return 200 immediately!
/// 2) Legacy poisoned `decisions.json` with secrets in project keys, extra fields, and nested
///    objects/arrays is recursively sanitized on BOTH `GET` and `POST /api/decisions` (unsafe
///    project keys omitted, nested values redacted, 200 OK, zero outbound secret leak).
/// 3) `PATCH /v1/projects/alpha/weekly/{id}` re-measures exact serialized JSON inside the write
///    transaction before commit: when a small report grows past 64 KiB concurrently, title-only
///    PATCH fails with 503 and ZERO DB mutation under saturation, then commits cleanly once freed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r22_regressions_small_writes_bypass_saturated_slot_recursive_decision_sanitize_and_patch_growth() {
    use crate::vessel::egress_guard;
    use axum::routing::any;
    use http_body_util::BodyExt;
    use hyper_util::{
        client::legacy::{Client, connect::HttpConnector},
        rt::TokioExecutor,
    };
    use tokio::net::TcpListener;

    let root = std::env::temp_dir().join(format!(
        "r22-egress-writes-{}",
        sign::hex(&sign::random(8))
    ));
    fs::create_dir_all(&root).unwrap();
    crate::platform::set_mode(&root, 0o700).unwrap();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(root.clone());

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    vessel_intel::guard::initialize(&db).unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert(
        "vessel_shared_root".into(),
        json!(root.join("shared").to_str().unwrap()),
    );
    raw.insert("gzip_min_bytes".into(), json!(0));
    let cfg = Config { raw, app: root.clone() };
    let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
    members
        .registry
        .add_member("boss", "Boss", "owner", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .register("alpha", "alpha-repo", WriteBy::Local, false)
        .unwrap();
    let (_, owner_tok) = members.registry.new_token("boss", "test", WriteBy::Local).unwrap();

    let fleet = Arc::new(alerts::Fleet::new(&db, &root, vec![]).unwrap());
    let privacy = Arc::new(vessel_intel::Privacy::new(vec![]));
    let listen_addr: std::net::SocketAddr = "127.0.0.1:8791".parse().unwrap();
    let (intel_router, intel_app) =
        intel_bridge::router(&cfg, &db, &[listen_addr], None, members.clone(), None).unwrap();
    let intel_app = Arc::new(intel_app);

    let slot_held = Arc::new(tokio::sync::Notify::new());
    let release_slot = Arc::new(tokio::sync::Notify::new());
    let slot_held_route = slot_held.clone();
    let release_slot_route = release_slot.clone();

    struct HoldBody {
        rx: tokio::sync::mpsc::Receiver<std::result::Result<bytes::Bytes, std::io::Error>>,
        on_first_poll: Option<Arc<tokio::sync::Notify>>,
    }
    impl http_body::Body for HoldBody {
        type Data = bytes::Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<std::result::Result<http_body::Frame<Self::Data>, Self::Error>>>
        {
            if let Some(notify) = self.on_first_poll.take() {
                notify.notify_one();
            }
            match self.rx.poll_recv(cx) {
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    std::task::Poll::Ready(Some(Ok(http_body::Frame::data(bytes))))
                }
                std::task::Poll::Ready(Some(Err(err))) => std::task::Poll::Ready(Some(Err(err))),
                std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
                std::task::Poll::Pending => std::task::Poll::Pending,
            }
        }
    }

    let members_bg = members.clone();
    let fleet_bg = fleet.clone();
    let privacy_bg = privacy.clone();
    let intel_bg = intel_app.clone();
    let guard_state = egress_guard::EgressGuardState::with_limits(1, 256 * 1024);
    let router = egress_guard::wrap_router(
        intel_router
            .route(
                "/api/vessel/hold-slot",
                axum::routing::get(move || {
                    let held = slot_held_route.clone();
                    let rel = release_slot_route.clone();
                    async move {
                        let (tx, rx) = tokio::sync::mpsc::channel::<
                            std::result::Result<bytes::Bytes, std::io::Error>,
                        >(2);
                        tokio::spawn(async move {
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"{\"hold\":"))).await;
                            rel.notified().await;
                            let _ = tx.send(Ok(bytes::Bytes::from_static(b"true}"))).await;
                        });
                        let body = Body::new(HoldBody {
                            rx,
                            on_first_poll: Some(held),
                        });
                        axum::response::Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(body)
                            .unwrap()
                    }
                }),
            )
            .fallback(any(move |req: Request<Body>| {
                let members = members_bg.clone();
                let fleet = fleet_bg.clone();
                let privacy = privacy_bg.clone();
                let intel = intel_bg.clone();
                async move {
                    let ctx = VesselCtx {
                        fleet: &fleet,
                        migration: None,
                        intel: Some(&intel),
                        plugins: None,
                        privacy: Some(&privacy),
                    };
                    members.vessel_request("127.0.0.1".into(), req, ctx).await
                }
            })),
        guard_state,
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();

    // Seed a small weekly report first so we can test concurrent growth later.
    let small_weekly_req = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "period": "2026-W49", "title": "Small initial", "body": "tiny body" })
                .to_string(),
        ))
        .unwrap();
    let small_weekly_resp = client.request(small_weekly_req).await.unwrap();
    assert_eq!(small_weekly_resp.status(), 201);
    let small_weekly_json: Value = serde_json::from_slice(
        &small_weekly_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    let weekly_id = small_weekly_json["id"].as_str().unwrap().to_owned();

    // Saturate the single large-scan slot!
    let holder_client = client.clone();
    let holder_url = format!("http://{addr}/api/vessel/hold-slot");
    let holder_task = tokio::spawn(async move {
        let req = Request::builder()
            .method("GET")
            .uri(&holder_url)
            .body(Body::empty())
            .unwrap();
        let resp = holder_client.request(req).await.unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.into_body().collect().await.unwrap();
    });
    slot_held.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;

    // 1) Regression (r22 #4a): small POST /api/decisions (<64 KiB) bypasses saturated single slot!
    let small_dec_req = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "items": [{ "key": "name:alpha", "name": "alpha", "status": "active", "note": "small ok" }] })
                .to_string(),
        ))
        .unwrap();
    let small_dec_resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.request(small_dec_req),
    )
    .await
    .expect("small POST /api/decisions must NOT wait on saturated large-scan slot")
    .unwrap();
    assert_eq!(small_dec_resp.status(), 200);
    assert_eq!(
        decisions::read(&db).unwrap()["projects"]["name:alpha"]["note"],
        "small ok"
    );

    // 2) Regression (r22 #4b): empty POST /weekly/rollup bypasses saturated single slot!
    let empty_rollup_req = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly/rollup"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "period": "2024-W01", "post_chat": false }).to_string(),
        ))
        .unwrap();
    let empty_rollup_resp = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.request(empty_rollup_req),
    )
    .await
    .expect("empty rollup must NOT wait on saturated large-scan slot")
    .unwrap();
    assert_eq!(empty_rollup_resp.status(), 200);
    let empty_rollup_json: Value = serde_json::from_slice(
        &empty_rollup_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert_eq!(empty_rollup_json["empty"], true);

    // 3) Regression (r22 #3): legacy poisoned project key + extra field + nested object/array in
    //    `decisions.json` are sanitized recursively on BOTH GET and POST /api/decisions!
    let secret_key = ["sk-", "r22KeySecretToken0123456789abc"].concat();
    let secret_extra = ["ghp_", "r22ExtraFieldToken0123456789abc"].concat();
    let secret_nested = ["xoxb-", "r22NestedValueToken0123456789ab"].concat();
    decisions::update(&db, |doc| {
        doc["projects"][format!("name:{secret_key}")] = json!({
            "name": "badkey",
            "status": "active",
            "note": "ok"
        });
        doc["projects"]["name:alpha"]["legacy_extra"] = json!(secret_extra);
        doc["projects"]["name:alpha"]["nested"] = json!({
            "items": [{ "secret_val": secret_nested }],
            "clean": "kept"
        });
        Ok(())
    })
    .unwrap();

    let get_dec_req = Request::builder()
        .method("GET")
        .uri(format!("http://{addr}/api/decisions"))
        .header("authorization", format!("Bearer {owner_tok}"))
        .body(Body::empty())
        .unwrap();
    let get_dec_resp = client.request(get_dec_req).await.unwrap();
    assert_eq!(get_dec_resp.status(), 200);
    let get_dec_bytes = get_dec_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(!vessel_intel::contains_static_outbound_secret(&get_dec_bytes));
    let get_dec_json: Value = serde_json::from_slice(&get_dec_bytes).unwrap();
    let projects_obj = get_dec_json["decisions"]["projects"].as_object().unwrap();
    assert!(!projects_obj.contains_key(&format!("name:{secret_key}")));
    assert_eq!(projects_obj["name:alpha"]["legacy_extra"], "[已脱敏]");
    assert_eq!(projects_obj["name:alpha"]["nested"]["items"][0]["secret_val"], "[已脱敏]");
    assert_eq!(projects_obj["name:alpha"]["nested"]["clean"], "kept");

    let post_clean_req = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "items": [{ "key": "name:alpha", "name": "alpha", "status": "active", "note": "still clean" }] })
                .to_string(),
        ))
        .unwrap();
    let post_clean_resp = client.request(post_clean_req).await.unwrap();
    assert_eq!(post_clean_resp.status(), 200);
    let post_clean_bytes = post_clean_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(!vessel_intel::contains_static_outbound_secret(&post_clean_bytes));

    // 4) Regression (r22 #1): simulate concurrent body growth past 64 KiB JSON on the small weekly
    //    report, then PATCH title-only under saturated slot -> 503 with ZERO DB title mutation!
    let big_escaped_body = "\"".repeat(32_768);
    Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE vessel_weekly_reports SET body=?1 WHERE project_id='alpha' AND id=?2",
            rusqlite::params![&big_escaped_body, &weekly_id],
        )
        .unwrap();
    let patch_body = json!({ "title": "Title after growth" }).to_string();
    let req_patch_503 = Request::builder()
        .method("PATCH")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly/{weekly_id}"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(patch_body.clone()))
        .unwrap();
    let resp_patch_503 = tokio::time::timeout(
        std::time::Duration::from_secs(9),
        client.request(req_patch_503),
    )
    .await
    .expect("grown weekly PATCH must fail with 503 under saturation")
    .unwrap();
    assert_eq!(resp_patch_503.status(), 503);
    let title_unchanged: String = Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT title FROM vessel_weekly_reports WHERE project_id='alpha' AND id=?1",
            [&weekly_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(title_unchanged, "Small initial");

    // Release slot -> retry title-only PATCH succeeds with exact >64 KiB budget sizing!
    release_slot.notify_one();
    holder_task.await.unwrap();
    let req_patch_ok = Request::builder()
        .method("PATCH")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly/{weekly_id}"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {owner_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(patch_body))
        .unwrap();
    let resp_patch_ok = client.request(req_patch_ok).await.unwrap();
    assert_eq!(resp_patch_ok.status(), 200);
    let patch_ok_bytes = resp_patch_ok.into_body().collect().await.unwrap().to_bytes();
    assert!(patch_ok_bytes.len() > 64 * 1024);
    let patch_ok_json: Value = serde_json::from_slice(&patch_ok_bytes).unwrap();
    assert_eq!(patch_ok_json["title"], "Title after growth");

    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r23_regressions_member_decisions_filtered_redacted_quota_reauth_and_egress_dynamic() {
    use axum::routing::any;
    use http::Request;
    use http_body_util::BodyExt;
    use hyper_util::client::legacy::{Client, connect::HttpConnector};
    use hyper_util::rt::TokioExecutor;
    use rusqlite::Connection;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    use crate::vessel::{alerts, egress_guard, intel_bridge};

    let root = std::env::temp_dir().join(format!(
        "bridge-r23-decisions-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    crate::platform::set_mode(&root, 0o700).unwrap();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(root.clone());

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    vessel_intel::guard::initialize(&db).unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert(
        "vessel_shared_root".into(),
        json!(root.join("shared").to_str().unwrap()),
    );
    raw.insert("gzip_min_bytes".into(), json!(0));
    let cfg = Config { raw, app: root.clone() };
    let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
    members
        .registry
        .add_member("owner", "Owner", "owner", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .register("alpha", "alpha", WriteBy::Local, false)
        .unwrap();
    members
        .registry
        .register("beta", "beta", WriteBy::Local, false)
        .unwrap();
    // 2-char unauthorized project `zz` redacts to a 6-byte marker (3x UTF-8 expansion!).
    members
        .registry
        .register("zz", "zz", WriteBy::Local, false)
        .unwrap();
    members
        .registry
        .add_member("alice", "Alice", "member", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .grant("alice", "alpha", "merge", WriteBy::Local)
        .unwrap();
    let (_, alice_tok) = members
        .registry
        .new_token("alice", "r23-alice", WriteBy::Local)
        .unwrap();

    let fleet = Arc::new(alerts::Fleet::new(&db, &root, vec![]).unwrap());
    let privacy = Arc::new(vessel_intel::Privacy::new(vec![]));
    let listen_addr: std::net::SocketAddr = "127.0.0.1:8791".parse().unwrap();
    let (intel_router, intel_app) =
        intel_bridge::router(&cfg, &db, &[listen_addr], None, members.clone(), None).unwrap();
    let intel_app = Arc::new(intel_app);

    let slot_entered = Arc::new(Notify::new());
    let release_slot = Arc::new(Notify::new());
    let s_enter = slot_entered.clone();
    let s_rel = release_slot.clone();

    struct HoldBody {
        rx: tokio::sync::mpsc::Receiver<std::result::Result<bytes::Bytes, std::io::Error>>,
        on_first_poll: Option<Arc<Notify>>,
    }
    impl http_body::Body for HoldBody {
        type Data = bytes::Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<std::result::Result<http_body::Frame<Self::Data>, Self::Error>>>
        {
            if let Some(notify) = self.on_first_poll.take() {
                notify.notify_one();
            }
            match self.rx.poll_recv(cx) {
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    std::task::Poll::Ready(Some(Ok(http_body::Frame::data(bytes))))
                }
                std::task::Poll::Ready(Some(Err(err))) => std::task::Poll::Ready(Some(Err(err))),
                std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
                std::task::Poll::Pending => std::task::Poll::Pending,
            }
        }
    }

    let members_srv = members.clone();
    let intel_srv = intel_app.clone();
    let fleet_srv = fleet.clone();
    let privacy_srv = privacy.clone();

    let base = intel_router
        .route(
            "/_hold_slot",
            axum::routing::get(move || {
                let s_enter = s_enter.clone();
                let s_rel = s_rel.clone();
                async move {
                    let (tx, rx) = tokio::sync::mpsc::channel::<
                        std::result::Result<bytes::Bytes, std::io::Error>,
                    >(2);
                    tokio::spawn(async move {
                        let _ = tx.send(Ok(bytes::Bytes::from_static(b"{\"hold\":"))).await;
                        s_rel.notified().await;
                        let _ = tx.send(Ok(bytes::Bytes::from_static(b"true}"))).await;
                    });
                    let body = Body::new(HoldBody {
                        rx,
                        on_first_poll: Some(s_enter),
                    });
                    axum::response::Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(body)
                        .unwrap()
                }
            }),
        )
        .fallback(any(move |req: Request<Body>| {
            let m = members_srv.clone();
            let i = intel_srv.clone();
            let f = fleet_srv.clone();
            let p = privacy_srv.clone();
            async move {
                m.vessel_request(
                    "127.0.0.1".into(),
                    req,
                    VesselCtx {
                        fleet: f.as_ref(),
                        plugins: None,
                        intel: Some(&i),
                        privacy: Some(p.as_ref()),
                        migration: None,
                    },
                )
                .await
            }
        }));

    let wrapped = egress_guard::wrap_router(
        base,
        egress_guard::EgressGuardState::with_limits(1, 256 * 1024),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, wrapped).await;
    });
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();

    // Seed huge 80 KiB entry on `beta` (invisible to `alice`!) while `alpha` is tiny.
    decisions::update(&db, |doc| {
        doc["projects"]["name:beta"] = json!({
            "name": "beta",
            "status": "active",
            "note": "b".repeat(80 * 1024),
        });
        doc["projects"]["name:alpha"] = json!({
            "name": "alpha",
            "status": "active",
            "note": "initial",
        });
        Ok(())
    })
    .unwrap();

    // Saturate the single global large-scan slot!
    let client_hold = client.clone();
    let holder_task = tokio::spawn(async move {
        let req = Request::builder()
            .method("GET")
            .uri(format!("http://{addr}/_hold_slot"))
            .body(Body::empty())
            .unwrap();
        let resp = client_hold.request(req).await.unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.into_body().collect().await.unwrap();
    });
    slot_entered.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    // 1) Regression (r23 #2a): Non-owner `alice`'s filtered view is <64 KiB even though full
    //    `decisions.json` is >80 KiB -> MUST succeed 200 OK immediately under saturated slot!
    let req_filtered_small = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "items": [{ "key": "name:alpha", "name": "alpha", "status": "active", "note": "alice small" }] })
                .to_string(),
        ))
        .unwrap();
    let resp_filtered_small = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.request(req_filtered_small),
    )
    .await
    .expect("filtered <64 KiB member receipt must NOT block on saturated slot")
    .unwrap();
    assert_eq!(resp_filtered_small.status(), 200);
    let body_small = resp_filtered_small.into_body().collect().await.unwrap().to_bytes();
    assert!(body_small.len() < 64 * 1024);
    let parsed_small: Value = serde_json::from_slice(&body_small).unwrap();
    assert!(parsed_small["decisions"]["projects"].get("name:beta").is_none());
    assert_eq!(parsed_small["decisions"]["projects"]["name:alpha"]["note"], "alice small");

    // 2) Regression (r23 #2b): Legacy field on `name:alpha` has `"zz "` x 11_000 (~33 KiB raw,
    //    <64 KiB unfiltered!), which `view::redact` expands to a 6-byte mask plus a space x 11_000 (~77 KiB >= 64 KiB!).
    //    Under saturated slot -> MUST reject 503 BEFORE disk commit (note stays "alice small")!
    decisions::update(&db, |doc| {
        doc["projects"]["name:alpha"]["legacy_pad"] = json!("zz ".repeat(11_000));
        Ok(())
    })
    .unwrap();
    let expand_body = json!({
        "items": [{ "key": "name:alpha", "name": "alpha", "status": "active", "note": "expanded post" }]
    })
    .to_string();
    let req_expand_503 = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(expand_body.clone()))
        .unwrap();
    let resp_expand_503 = tokio::time::timeout(
        std::time::Duration::from_secs(9),
        client.request(req_expand_503),
    )
    .await
    .expect("redaction-expanded >=64 KiB receipt must hit 503 under saturation")
    .unwrap();
    assert_eq!(resp_expand_503.status(), 503);
    assert_eq!(
        decisions::read(&db).unwrap()["projects"]["name:alpha"]["note"],
        "alice small",
        "rejected expanded member decision must NOT touch disk"
    );

    // Release slot -> same request succeeds 200 OK with >64 KiB redacted response!
    release_slot.notify_one();
    holder_task.await.unwrap();
    let req_expand_ok = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(expand_body))
        .unwrap();
    let resp_expand_ok = client.request(req_expand_ok).await.unwrap();
    assert_eq!(resp_expand_ok.status(), 200);
    let expand_bytes = resp_expand_ok.into_body().collect().await.unwrap().to_bytes();
    assert!(expand_bytes.len() >= 64 * 1024);
    let expand_str = std::str::from_utf8(&expand_bytes).unwrap();
    let hidden = super::super::view::Names::from(["zz".to_owned()]);
    let regex = super::super::view::MatcherCache::default().get(&hidden).unwrap();
    let replacement = super::super::view::redact(json!("zz"), regex.as_deref(), &hidden);
    let marker = replacement.as_str().unwrap();
    assert_eq!(marker.len(), 6);
    assert!(expand_str.contains(marker));
    assert!(!expand_str.contains("zz "));
    assert_eq!(
        decisions::read(&db).unwrap()["projects"]["name:alpha"]["note"],
        "expanded post"
    );

    // 3) Regression (r23 #1 on POST /api/decisions): revoking `alice`'s `merge` grant while
    //    awaiting quota MUST reject with 403 and leave `decisions.json` untouched!
    let hit_dec = Arc::new(Notify::new());
    let go_dec = Arc::new(Notify::new());
    let hd = hit_dec.clone();
    let gd = go_dec.clone();
    let pausing_dec = vessel_intel::LargeResponseReserver(Arc::new(move |needed: usize| {
        let hd = hd.clone();
        let gd = gd.clone();
        Box::pin(async move {
            hd.notify_one();
            gd.notified().await;
            Ok(vessel_intel::LargeResponseHold::new(Arc::new(()), needed))
        })
    }));
    let mut direct_req = Request::builder()
        .method("POST")
        .uri("/api/decisions")
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .header("content-length", "0")
        .body(Body::empty())
        .unwrap();
    let revoke_payload = json!({
        "items": [{ "key": "name:alpha", "name": "alpha", "status": "active", "note": "should not save" }]
    })
    .to_string();
    *direct_req.headers_mut().get_mut("content-length").unwrap() =
        revoke_payload.len().to_string().parse().unwrap();
    *direct_req.body_mut() = Body::from(revoke_payload);
    direct_req.extensions_mut().insert(pausing_dec);
    let m_dir = members.clone();
    let f_dir = fleet.clone();
    let i_dir = intel_app.clone();
    let p_dir = privacy.clone();
    let dec_task = tokio::spawn(async move {
        m_dir
            .vessel_request(
                "127.0.0.1".into(),
                direct_req,
                VesselCtx {
                    fleet: f_dir.as_ref(),
                    plugins: None,
                    intel: Some(&i_dir),
                    privacy: Some(p_dir.as_ref()),
                    migration: None,
                },
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), hit_dec.notified())
        .await
        .expect("decision POST must enter quota wait");
    // Downgrade `alice` from `merge` to `ro` while awaiting quota!
    members
        .registry
        .grant("alice", "alpha", "ro", WriteBy::Local)
        .unwrap();
    go_dec.notify_one();
    let dec_resp = dec_task.await.unwrap();
    assert_eq!(dec_resp.status(), 403);
    assert_eq!(
        decisions::read(&db).unwrap()["projects"]["name:alpha"]["note"],
        "expanded post",
        "revoked member decision must NOT modify decisions.json"
    );

    // 4) Regression (r23 #3 end-to-end through REAL `egress_guard_middleware`!):
    //    Dynamic-only cookie secret (not caught by static Privacy!) rejects BOTH POST /api/decisions
    //    (HTTP 400, 0 disk change) and POST /handovers/.../annotate (HTTP 403, 0 DB change) BEFORE commit!
    members
        .registry
        .grant("alice", "alpha", "merge", WriteBy::Local)
        .unwrap();
    decisions::update(&db, |doc| {
        doc["projects"]["name:alpha"].as_object_mut().unwrap().shift_remove("legacy_pad");
        doc["projects"]["name:alpha"]["note"] = json!("clean before dyn");
        Ok(())
    })
    .unwrap();
    let dyn_cookie_val = ["Dyn", "Cookie", "Marker", "R23Val"].join("");
    let req_dyn_dec = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/api/decisions"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("cookie", format!("custom_dyn={dyn_cookie_val}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "items": [{
                    "key": "name:alpha",
                    "name": "alpha",
                    "status": "active",
                    "note": format!("leaks {dyn_cookie_val}")
                }]
            })
            .to_string(),
        ))
        .unwrap();
    let resp_dyn_dec = client.request(req_dyn_dec).await.unwrap();
    assert_eq!(resp_dyn_dec.status(), 400, "dynamic egress rule must reject BEFORE commit (not 503)");
    assert_eq!(
        decisions::read(&db).unwrap()["projects"]["name:alpha"]["note"],
        "clean before dyn",
        "dynamic egress rejection must leave decisions.json untouched"
    );

    // Seed handover with historical markdown containing ONLY `dyn_cookie_val` (passes static Privacy!).
    Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO handover_docs(project_id,work_id,title,author,source_markdown,recall_ids,status,created_at,updated_at)
             VALUES ('alpha','2026-12-08-dyn','Dyn doc','alice',?1,'[]','draft',100,100)",
            rusqlite::params![format!("line 1\nmarker {dyn_cookie_val}\nline 3")],
        )
        .unwrap();
    let req_dyn_ann = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/handovers/2026-12-08-dyn/annotate"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("cookie", format!("custom_dyn={dyn_cookie_val}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "op": "comment", "line_start": 1, "line_end": 1, "text": "clean comment" })
                .to_string(),
        ))
        .unwrap();
    let resp_dyn_ann = client.request(req_dyn_ann).await.unwrap();
    assert_eq!(resp_dyn_ann.status(), 403, "dynamic egress rule must reject handover BEFORE commit (not 503)");
    let ann_cnt: i64 = Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM handover_annotations WHERE project_id='alpha' AND work_id='2026-12-08-dyn'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ann_cnt, 0, "dynamic egress rejection must leave handover_annotations empty");

    // 5) Regression (r24 #2 end-to-end through REAL `egress_guard_middleware`!):
    //    Dynamic cookie matching ONLY a response header (`content-type: application/json`,
    //    NOT present in the JSON body!) MUST reject BEFORE DB commit so `handover_annotations`
    //    has ZERO rows (preventing commit-then-503 duplicate annotations on retry).
    Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO handover_docs(project_id,work_id,title,author,source_markdown,recall_ids,status,created_at,updated_at)
             VALUES ('alpha','2026-12-08-hdr','Benign doc','alice','line 1\nbenign body\nline 3','[]','draft',100,100)",
            [],
        )
        .unwrap();
    let req_hdr_only = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/handovers/2026-12-08-hdr/annotate"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("cookie", "hdr_probe=application/json")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "op": "comment", "line_start": 1, "line_end": 1, "text": "clean note" })
                .to_string(),
        ))
        .unwrap();
    let resp_hdr_only = client.request(req_hdr_only).await.unwrap();
    assert!(
        !resp_hdr_only.status().is_success(),
        "header-only dynamic hit must not succeed, got {}",
        resp_hdr_only.status()
    );
    let hdr_ann_cnt: i64 = Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM handover_annotations WHERE project_id='alpha' AND work_id='2026-12-08-hdr'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        hdr_ann_cnt, 0,
        "header-only dynamic egress hit must leave handover_annotations completely untouched"
    );

    // Clean retry without that cookie succeeds once with exactly 1 annotation (zero duplicates).
    let req_hdr_retry = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/handovers/2026-12-08-hdr/annotate"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "op": "comment", "line_start": 1, "line_end": 1, "text": "clean note" })
                .to_string(),
        ))
        .unwrap();
    let resp_hdr_retry = client.request(req_hdr_retry).await.unwrap();
    assert_eq!(resp_hdr_retry.status(), 201);
    let hdr_ann_after: i64 = Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM handover_annotations WHERE project_id='alpha' AND work_id='2026-12-08-hdr'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hdr_ann_after, 1);

    // 6) Regression (r24 #3 end-to-end through REAL `egress_guard_middleware`!):
    //    `weekly_upload` & `shared_files` PUT MUST check the final planned receipt (headers + body)
    //    against `EgressSafetyChecker` BEFORE `upload.commit()`, so a filename hitting ONLY a
    //    per-request dynamic cookie (passing static Privacy!) rejects with 403 and leaves ZERO
    //    formal attachment files on disk!
    fs::create_dir_all(root.join("shared/alpha")).unwrap();
    let dyn_fname = ["report-", "r24dyn", "att99", ".txt"].concat();
    let req_wk_dyn = Request::builder()
        .method("POST")
        .uri(format!(
            "http://{addr}/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename={dyn_fname}"
        ))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("cookie", format!("wk_dyn={dyn_fname}"))
        .header("content-length", "11")
        .body(Body::from("hello world"))
        .unwrap();
    let resp_wk_dyn = client.request(req_wk_dyn).await.unwrap();
    assert_eq!(
        resp_wk_dyn.status(),
        if cfg!(target_os = "linux") { 403 } else { 503 },
        "weekly_upload must reject before commit (Linux policy denial or unavailable platform)"
    );
    let weekly_dir = root.join("shared/alpha/weekly");
    let count_files_recursive = |dir: &PathBuf| -> usize {
        fn walk(p: &std::path::Path, acc: &mut usize) {
            if let Ok(rd) = fs::read_dir(p) {
                for ent in rd.flatten() {
                    let path = ent.path();
                    if path.is_dir() {
                        walk(&path, acc);
                    } else if path.is_file() {
                        *acc += 1;
                    }
                }
            }
        }
        let mut n = 0;
        walk(dir, &mut n);
        n
    };
    assert_eq!(
        count_files_recursive(&weekly_dir),
        0,
        "rejected weekly_upload must leave ZERO formal attachment files on disk"
    );

    // Header-only dynamic hit on `weekly_upload` also leaves ZERO formal files on disk!
    let req_wk_hdr = Request::builder()
        .method("POST")
        .uri(format!(
            "http://{addr}/api/vessel/weekly/upload?project=alpha&period=2026-W49&filename=clean-r24.txt"
        ))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("cookie", "hdr_probe=application/json")
        .header("content-length", "5")
        .body(Body::from("hello"))
        .unwrap();
    let resp_wk_hdr = client.request(req_wk_hdr).await.unwrap();
    assert!(!resp_wk_hdr.status().is_success());
    assert_eq!(
        count_files_recursive(&weekly_dir),
        0,
        "header-only rejected weekly_upload must leave ZERO formal attachment files on disk"
    );

    // Dynamic filename hit on `shared_files` PUT also rejects BEFORE commit with ZERO file on disk!
    let dyn_shared = ["shared-", "r24dyn", "put88", ".txt"].concat();
    let req_sh_dyn = Request::builder()
        .method("PUT")
        .uri(format!(
            "http://{addr}/api/vessel/files?project=alpha&path={dyn_shared}"
        ))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("cookie", format!("sh_dyn={dyn_shared}"))
        .header("content-length", "5")
        .body(Body::from("hello"))
        .unwrap();
    let resp_sh_dyn = client.request(req_sh_dyn).await.unwrap();
    assert_eq!(
        resp_sh_dyn.status(),
        if cfg!(target_os = "linux") { 403 } else { 503 },
        "shared_files PUT must reject before commit (Linux policy denial or unavailable platform)"
    );
    assert!(
        !root.join("shared/alpha").join(&dyn_shared).exists(),
        "rejected shared_files PUT must leave ZERO committed file on disk"
    );

    server.abort();
}

#[tokio::test]
async fn r28_regression_weekly_list_budget_stays_under_real_egress_guard_16mib() {
    use http_body_util::BodyExt;
    use hyper_util::{
        client::legacy::{Client, connect::HttpConnector},
        rt::TokioExecutor,
    };
    use rusqlite::Connection;
    use tokio::net::TcpListener;

    use crate::vessel::{egress_guard, intel_bridge};

    let root = std::env::temp_dir().join(format!(
        "bridge-r28-weekly-budget-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    crate::platform::set_mode(&root, 0o700).unwrap();
    struct Clean(PathBuf);
    impl Drop for Clean {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _clean = Clean(root.clone());

    let db = root.join("vessel.db");
    decisions::initialize(&db).unwrap();
    vessel_intel::guard::initialize(&db).unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    let mut raw = serde_json::Map::new();
    raw.insert(
        "vessel_shared_root".into(),
        json!(root.join("shared").to_str().unwrap()),
    );
    let cfg = Config { raw, app: root.clone() };
    let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
    members
        .registry
        .add_member("owner", "Owner", "owner", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .register("alpha", "alpha", WriteBy::Local, false)
        .unwrap();
    members
        .registry
        .add_member("alice", "Alice", "member", PASSWORD, WriteBy::Local)
        .unwrap();
    members
        .registry
        .grant("alice", "alpha", "merge", WriteBy::Local)
        .unwrap();
    let (_, alice_tok) = members
        .registry
        .new_token("alice", "r28-alice", WriteBy::Local)
        .unwrap();

    let listen_addr: std::net::SocketAddr = "127.0.0.1:8791".parse().unwrap();
    let (intel_router, _intel_app) =
        intel_bridge::router(&cfg, &db, &[listen_addr], None, members.clone(), None).unwrap();
    let wrapped =
        egress_guard::wrap_router(intel_router, egress_guard::EgressGuardState::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, wrapped).await;
    });
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();

    let dir_pad = "d".repeat(200);
    let heavy_atts: Vec<Value> = (0..20)
        .map(|i| {
            let name = format!("att-{i:02}-{}.txt", "a".repeat(95));
            json!({
                "path": format!("weekly/2026-W01/{dir_pad}/{name}"),
                "name": name,
                "size": 1024,
            })
        })
        .collect();
    let heavy_body_max = "\"".repeat(32_768);
    let escaped_body_65k = "\"".repeat(32_000);

    // 1) Populate 200 legal heavy-escaped weekly reports (each ~65 KiB <= 70 KiB, total ~13 MiB) ->
    //    GET /v1/projects/alpha/weekly through REAL 16 MiB egress_guard_middleware returns 200 with all 200 intact!
    {
        let conn = Connection::open(&db).unwrap();
        for i in 0..199usize {
            let id = format!("wkrep-r28-ok-{i:03}");
            let period = format!("2026-W{:02}", (i % 40) + 1);
            conn.execute(
                "INSERT INTO vessel_weekly_reports(
                     project_id,id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                 ) VALUES ('alpha',?1,'manual',?2,'重转义合法周报',?3,'alice','[]',?4,?4,'alice')",
                rusqlite::params![id, period, &escaped_body_65k, 1_700_000_000i64 + i as i64],
            )
            .unwrap();
        }
    }
    let post_200 = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "period": "2026-W42",
                "title": "第200条重转义合法周报",
                "body": escaped_body_65k,
            })
            .to_string(),
        ))
        .unwrap();
    let resp_200 = client.request(post_200).await.unwrap();
    assert_eq!(resp_200.status(), 201, "200th heavy-escaped report (~13 MiB total) must succeed 201");

    let list_req_1 = Request::builder()
        .method("GET")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
        .header("authorization", format!("Bearer {alice_tok}"))
        .body(Body::empty())
        .unwrap();
    let list_resp_1 = client.request(list_req_1).await.unwrap();
    assert_eq!(
        list_resp_1.status(),
        200,
        "GET /weekly with 200 heavy-escaped legal reports must pass real 16 MiB egress_guard with 200"
    );
    let list_bytes_1 = list_resp_1.into_body().collect().await.unwrap().to_bytes();
    assert!(
        list_bytes_1.len() > 12 * 1024 * 1024 && list_bytes_1.len() <= 14 * 1024 * 1024,
        "serialized list should be ~13 MiB, got {} bytes",
        list_bytes_1.len()
    );
    let list_json_1: Value = serde_json::from_slice(&list_bytes_1).unwrap();
    assert_eq!(list_json_1["items"].as_array().unwrap().len(), 200);

    // 2) Try POST & PATCH of a single item > 70 KiB (32 KiB `"` + 20 attachments ~75+ KiB) ->
    //    both MUST reject with HTTP 400 (rolled back, zero dirty write),
    //    and GET /v1/projects/alpha/weekly through REAL 16 MiB egress_guard STILL returns 200 with all 200 items!
    let overflow_post = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "period": "2026-W49",
                "title": "单条超70KiB",
                "body": heavy_body_max,
                "attachments": heavy_atts,
            })
            .to_string(),
        ))
        .unwrap();
    let overflow_post_resp = client.request(overflow_post).await.unwrap();
    assert_eq!(overflow_post_resp.status(), 400);
    let post_err: Value = serde_json::from_slice(
        &overflow_post_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert!(post_err["error"].as_str().unwrap_or("").contains("70 KiB"));

    let overflow_patch = Request::builder()
        .method("PATCH")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly/wkrep-r28-ok-000"))
        .header("x-bridge", "1")
        .header("authorization", format!("Bearer {alice_tok}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "body": heavy_body_max,
                "attachments": heavy_atts,
            })
            .to_string(),
        ))
        .unwrap();
    let overflow_patch_resp = client.request(overflow_patch).await.unwrap();
    assert_eq!(overflow_patch_resp.status(), 400);
    let patch_err: Value = serde_json::from_slice(
        &overflow_patch_resp.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    assert!(patch_err["error"].as_str().unwrap_or("").contains("70 KiB"));
    {
        let conn = Connection::open(&db).unwrap();
        let cnt: i64 = conn
            .query_row(
                "SELECT count(*) FROM vessel_weekly_reports WHERE project_id='alpha'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 200, "rejected >70 KiB POST must roll back");
        let (orig_body, orig_atts): (String, String) = conn
            .query_row(
                "SELECT body, attachments FROM vessel_weekly_reports WHERE project_id='alpha' AND id='wkrep-r28-ok-000'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(orig_body, escaped_body_65k, "rejected >70 KiB PATCH must roll back body");
        assert_eq!(orig_atts, "[]", "rejected >70 KiB PATCH must roll back attachments");
    }

    let list_req_2 = Request::builder()
        .method("GET")
        .uri(format!("http://{addr}/v1/projects/alpha/weekly"))
        .header("authorization", format!("Bearer {alice_tok}"))
        .body(Body::empty())
        .unwrap();
    let list_resp_2 = client.request(list_req_2).await.unwrap();
    assert_eq!(
        list_resp_2.status(),
        200,
        "GET /weekly must STILL return 200 through real 16 MiB egress_guard after blocked overflows"
    );
    let list_json_2: Value =
        serde_json::from_slice(&list_resp_2.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(list_json_2["items"].as_array().unwrap().len(), 200);

    server.abort();
}
