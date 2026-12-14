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
