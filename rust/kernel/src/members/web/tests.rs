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
        self.members.vessel_request("127.0.0.1".into(), req, &self.fleet, migration).await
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
        let response = f.members.vessel_request("127.0.0.1".into(), req, &f.fleet, None).await;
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
