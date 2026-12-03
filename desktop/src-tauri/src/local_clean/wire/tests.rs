use super::*;
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const GENERATION: &str = "01010101010101010101010101010101";
const ID: &str = "02020202020202020202020202020202";

fn signed_card(manifest: &Value, signer: &Ed25519KeyPair) -> Value {
    let text = manifest.to_string();
    let digest = hex::encode(Blake2b512::digest(text.as_bytes()));
    let message = format!("vessel-clean-manifest-v1\n{digest}\n");
    json!({"id":ID,"card_type":"vessel-clean","state":"pending_host_confirm",
        "manifest":manifest,"manifest_json":text,"blake2b":digest,
        "manifest_signature":hex::encode(signer.sign(message.as_bytes()))})
}

#[derive(Clone)]
struct Server {
    cards: Arc<parking_lot::Mutex<Value>>,
    claims: Arc<AtomicUsize>,
    root_alias: String,
    local_file: PathBuf,
    device_key: Vec<u8>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forged_tampered_wrong_device_old_grant_and_expired_manifests_never_claim_or_move() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("public-data");
    fs::create_dir(&root).unwrap();
    let file = root.join("duplicate");
    fs::write(&file, b"duplicate").unwrap();
    let cleaner = Cleaner::open(base.join("clean")).unwrap();
    let policy = Settings {
        enabled: true,
        roots: vec![root],
    };
    cleaner.configure(policy.clone()).unwrap();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let signer = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
    let forged = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
    let client = VesselClient::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        format!("bvl_{}", "A".repeat(43)),
    )
    .unwrap();
    let who =
        serde_json::from_value(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
            .unwrap();
    let link = CleanLink::new(client, who, Some(&hex::encode(signer.public_key()))).unwrap();
    let (key, aliases) = link.key(&cleaner, true).unwrap();
    let files = scan(&policy, &aliases).unwrap();
    let indexed = files.values().next().unwrap();
    let root_alias = indexed.root.clone();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let manifest = json!({
        "version":1,"id":ID,"member":"alice","device":"desk","generation":GENERATION,"action":"trash",
        "created_at":now,"expires_at":now+86400,
        "files":[{"host":"desk","path":indexed.row.path,"to":format!("{root_alias}/{}/{ID}/0/{}",paths::TRASH,alias(&aliases,&file)),
            "size":indexed.row.size,"blake2b":indexed.row.blake2b}]
    });
    let valid = signed_card(&manifest, &signer);
    save_file(
        &link.index_path(&cleaner),
        &Index {
            alias_version: ALIAS_VERSION_V1,
            generation: GENERATION.into(),
            roots: vec![root_alias.clone()],
            files,
        },
    )
    .unwrap();
    let fixture = Server {
        cards: Arc::new(parking_lot::Mutex::new(valid.clone())),
        claims: Arc::new(AtomicUsize::new(0)),
        root_alias,
        local_file: file.clone(),
        device_key: key.public_key().as_ref().to_vec(),
    };
    let app = Router::new()
        .route(
            "/api/vessel/clean/grant",
            get(|State(server): State<Server>| async move {
                Json(json!({"ok":true,"version":1,"enabled":true,
                "generation":GENERATION,"roots":[server.root_alias]}))
            }),
        )
        .route(
            "/api/vessel/clean/cards",
            get(|State(server): State<Server>| async move {
                Json(json!({"ok":true,"cards":[server.cards.lock().clone()]}))
            }),
        )
        .route("/api/vessel/clean/claim", post(claim))
        .with_state(fixture.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let card = link.cards(&cleaner).await.unwrap().pop().unwrap();
    let preview = link.preview(&cleaner, card).unwrap();

    let mut missing = valid.clone();
    missing
        .as_object_mut()
        .unwrap()
        .remove("manifest_signature");
    let mut wrong_digest = manifest.clone();
    wrong_digest["files"][0]["blake2b"] = "0".repeat(128).into();
    let wrong_digest = signed_card(&wrong_digest, &signer);
    let mut tampered = wrong_digest.clone();
    tampered["manifest_signature"] = valid["manifest_signature"].clone();
    let mut wrong_device = manifest.clone();
    wrong_device["device"] = "other".into();
    let mut old_grant = manifest.clone();
    old_grant["generation"] = "0".repeat(32).into();
    let mut expired = manifest.clone();
    expired["created_at"] = (now - 86401).into();
    expired["expires_at"] = (now - 1).into();
    for (name, card) in [
        ("unsigned", missing),
        ("forged", signed_card(&manifest, &forged)),
        ("tampered digest and entry", tampered),
        ("signed digest differs from local index", wrong_digest),
        ("other device", signed_card(&wrong_device, &signer)),
        ("old grant", signed_card(&old_grant, &signer)),
        ("expired", signed_card(&expired, &signer)),
    ] {
        *fixture.cards.lock() = card;
        assert!(link.cards(&cleaner).await.unwrap().is_empty(), "{name}");
        assert!(
            link.execute(&cleaner, &preview.ticket).await.is_err(),
            "{name}"
        );
        assert_eq!(fixture.claims.load(Ordering::SeqCst), 0, "{name}");
        assert!(
            file.is_file() && !file.parent().unwrap().join(paths::TRASH).exists(),
            "{name}"
        );
    }
    *fixture.cards.lock() = valid;
    assert!(link.execute(&cleaner, &preview.ticket).await.unwrap().state == ResultState::Moved);
    assert_eq!(fixture.claims.load(Ordering::SeqCst), 1);
    assert!(!file.exists());
    task.abort();
}

#[test]
fn rejected_or_unconfirmed_claim_never_moves_and_only_ambiguous_claim_queues_decline() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("public-data");
    fs::create_dir(&data).unwrap();
    let file = data.join("duplicate");
    fs::write(&file, b"duplicate").unwrap();
    let cleaner = Cleaner::open(root.join("clean")).unwrap();
    cleaner
        .configure(Settings {
            enabled: true,
            roots: vec![data],
        })
        .unwrap();
    for (id, may_have_claimed) in [("not-claimed", false), ("reply-lost", true)] {
        let digest = hex::encode(Blake2b512::digest(b"duplicate"));
        let offer = Offer {
            id: id.into(),
            targets: vec![Target {
                path: file.clone(),
                blake2b: digest.clone(),
            }],
        };
        let receipt = ReceiptWire {
            id: id.into(),
            blake2b: digest,
            decision: "applied".into(),
            signature: "synthetic-applied".into(),
            decline_signature: Some("synthetic-decline".into()),
        };
        let preview = cleaner.prepare("vessel", offer, Some(receipt)).unwrap();
        assert!(
            cleaner
                .execute_claimed_confirmed(&preview.ticket, "vessel", false, || Err(ClaimFailure {
                    message: "fixture claim failed".into(),
                    may_have_claimed,
                }))
                .is_err()
        );
        assert_eq!(fs::read(&file).unwrap(), b"duplicate");
        let saved = cleaner.load("vessel", id).unwrap().unwrap();
        assert!(saved.stage == Stage::Undone);
        assert_eq!(
            saved
                .remote
                .as_ref()
                .map(|receipt| receipt.signature.as_str()),
            may_have_claimed.then_some("synthetic-decline")
        );
        assert_eq!(saved.delivered, !may_have_claimed);
    }
}

async fn claim(
    State(server): State<Server>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["x-bridge"], "1");
    assert!(
        headers["authorization"]
            .to_str()
            .unwrap()
            .starts_with("Bearer bvl_")
    );
    assert!(server.local_file.is_file(), "claim must precede rename");
    let digest = server.cards.lock()["blake2b"].as_str().unwrap().to_owned();
    assert_eq!(body["id"], ID);
    assert_eq!(body["generation"], GENERATION);
    assert_eq!(body["blake2b"], digest);
    let message = format!("vessel-clean-claim-v1\nalice\ndesk\n{ID}\n{GENERATION}\n{digest}\n");
    UnparsedPublicKey::new(&ED25519, server.device_key)
        .verify(
            message.as_bytes(),
            &hex::decode(body["signature"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
    server.claims.fetch_add(1, Ordering::SeqCst);
    Json(json!({"ok":true, "state":"inflight", "id":ID}))
}

#[test]
fn alias_key_uses_domain_separated_sha256_not_raw_ed25519_seed() {
    let seed = [0x42u8; 32];
    let derived = derive_alias_key(&seed);
    let sample = Path::new("/public/archive/dup.bin");

    let mut expected_ctx = digest::Context::new(&digest::SHA256);
    expected_ctx.update(b"vessel-clean-alias-v1\0");
    expected_ctx.update(&seed);
    let expected_key = hmac::Key::new(hmac::HMAC_SHA256, expected_ctx.finish().as_ref());
    assert_eq!(alias(&derived, sample), alias(&expected_key, sample));

    let raw_key = hmac::Key::new(hmac::HMAC_SHA256, &seed);
    assert_ne!(alias(&derived, sample), alias(&raw_key, sample));
    assert_ne!(root_alias(&derived, sample), root_alias(&raw_key, sample));

    let mut wrong_domain_ctx = digest::Context::new(&digest::SHA256);
    wrong_domain_ctx.update(b"vessel-clean-alias-v2\0");
    wrong_domain_ctx.update(&seed);
    let wrong_domain_key = hmac::Key::new(hmac::HMAC_SHA256, wrong_domain_ctx.finish().as_ref());
    assert_ne!(alias(&derived, sample), alias(&wrong_domain_key, sample));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_raw_seed_index_smoothly_migrates_and_preserves_trash_undo_and_receipts() {
    const NEW_GENERATION: &str = "03030303030303030303030303030303";
    const LEGACY_CARD_ID: &str = "04040404040404040404040404040404";

    #[derive(Clone)]
    struct MigrationServer {
        enabled: Arc<parking_lot::Mutex<bool>>,
        version: Arc<parking_lot::Mutex<u64>>,
        generation: Arc<parking_lot::Mutex<String>>,
        roots: Arc<parking_lot::Mutex<Vec<String>>>,
        rows: Arc<parking_lot::Mutex<Vec<Value>>>,
        cards: Arc<parking_lot::Mutex<Vec<Value>>>,
        grant_posts: Arc<AtomicUsize>,
        index_posts: Arc<AtomicUsize>,
        receipt_posts: Arc<AtomicUsize>,
        device_public_key: Vec<u8>,
    }

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("public-data");
    fs::create_dir(&root).unwrap();
    let moved_before_upgrade = root.join("already-moved.bin");
    let remaining_dup = root.join("still-here.bin");
    fs::write(&moved_before_upgrade, b"pre-migration-payload").unwrap();
    fs::write(&remaining_dup, b"post-migration-payload").unwrap();

    let cleaner = Cleaner::open(base.join("clean")).unwrap();
    let policy = Settings {
        enabled: true,
        roots: vec![root.clone()],
    };
    cleaner.configure(policy.clone()).unwrap();

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let signer = Ed25519KeyPair::from_seed_unchecked(&[9; 32]).unwrap();
    let client = VesselClient::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        format!("bvl_{}", "B".repeat(43)),
    )
    .unwrap();
    let who =
        serde_json::from_value(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
            .unwrap();
    let link = CleanLink::new(client, who, Some(&hex::encode(signer.public_key()))).unwrap();

    // Generate the device key, then read its raw seed to construct an authentic pre-v1 index.
    let (signing_key, derived_aliases) = link.key(&cleaner, true).unwrap();
    let seed_hex: String = read_file(&link.key_path(&cleaner), 128).unwrap().unwrap();
    let raw_seed = hex::decode(seed_hex).unwrap();
    let legacy_aliases = hmac::Key::new(hmac::HMAC_SHA256, &raw_seed);
    let legacy_root_alias = root_alias(&legacy_aliases, &root);
    let v1_root_alias = root_alias(&derived_aliases, &root);
    assert_ne!(legacy_root_alias, v1_root_alias);

    // Move one file into `_dup_待删除/` before migration with a signed receipt pending delivery.
    let moved_digest = hex::encode(Blake2b512::digest(b"pre-migration-payload"));
    let pre_scoped = format!("alice\ndesk\n{LEGACY_CARD_ID}\n{GENERATION}\n{moved_digest}\n");
    let pre_sig = hex::encode(
        signing_key.sign(format!("vessel-clean-receipt-v1\n{pre_scoped}applied\n").as_bytes()),
    );
    let pre_offer = Offer {
        id: LEGACY_CARD_ID.into(),
        targets: vec![Target {
            path: moved_before_upgrade.clone(),
            blake2b: moved_digest.clone(),
        }],
    };
    let pre_receipt = ReceiptWire {
        id: LEGACY_CARD_ID.into(),
        blake2b: moved_digest,
        decision: "applied".into(),
        signature: pre_sig,
        decline_signature: None,
    };
    let pre_preview = cleaner
        .prepare(&link.binding, pre_offer, Some(pre_receipt))
        .unwrap();
    cleaner
        .execute_claimed_confirmed(&pre_preview.ticket, &link.binding, false, || Ok(()))
        .unwrap();
    assert!(!moved_before_upgrade.exists());
    let undo_items = cleaner.undoable().unwrap();
    assert_eq!(undo_items.len(), 1);
    let undo_key = undo_items[0].key.clone();

    // Persist a legacy v0 index JSON (without `alias_version`) using old raw-seed HMAC aliases.
    let legacy_files = scan(&policy, &legacy_aliases).unwrap();
    let legacy_entry = legacy_files.values().next().unwrap();
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let legacy_manifest = json!({
        "version": 1, "id": ID, "member": "alice", "device": "desk",
        "generation": GENERATION, "action": "trash",
        "created_at": now, "expires_at": now + 86400,
        "files": [{
            "host": "desk",
            "path": legacy_entry.row.path,
            "to": format!("{legacy_root_alias}/{}/{ID}/0/{}", paths::TRASH, alias(&legacy_aliases, &remaining_dup)),
            "size": legacy_entry.row.size,
            "blake2b": legacy_entry.row.blake2b
        }]
    });
    let legacy_card = signed_card(&legacy_manifest, &signer);
    save_file(
        &link.index_path(&cleaner),
        &json!({
            "generation": GENERATION,
            "roots": [legacy_root_alias],
            "files": legacy_files,
        }),
    )
    .unwrap();

    let state = MigrationServer {
        enabled: Arc::new(parking_lot::Mutex::new(true)),
        version: Arc::new(parking_lot::Mutex::new(1)),
        generation: Arc::new(parking_lot::Mutex::new(GENERATION.into())),
        roots: Arc::new(parking_lot::Mutex::new(vec![legacy_root_alias.clone()])),
        rows: Arc::new(parking_lot::Mutex::new(Vec::new())),
        cards: Arc::new(parking_lot::Mutex::new(vec![legacy_card])),
        grant_posts: Arc::new(AtomicUsize::new(0)),
        index_posts: Arc::new(AtomicUsize::new(0)),
        receipt_posts: Arc::new(AtomicUsize::new(0)),
        device_public_key: signing_key.public_key().as_ref().to_vec(),
    };

    let app = Router::new()
        .route(
            "/api/vessel/clean/grant",
            get(|State(s): State<MigrationServer>| async move {
                let enabled = *s.enabled.lock();
                let version = *s.version.lock();
                let generation = s.generation.lock().clone();
                let roots = s.roots.lock().clone();
                Json(json!({
                    "ok": true,
                    "version": version,
                    "enabled": enabled,
                    "generation": if enabled { Value::String(generation) } else { Value::Null },
                    "roots": if enabled { json!(roots) } else { Value::Null },
                }))
            })
            .post(
                |State(s): State<MigrationServer>, Json(body): Json<Value>| async move {
                    let roots: Vec<String> = serde_json::from_value(body["roots"].clone()).unwrap();
                    let version = body["version"].as_u64().unwrap();
                    let public_key = hex::decode(body["public_key"].as_str().unwrap()).unwrap();
                    assert_eq!(public_key, s.device_public_key);
                    let sig = hex::decode(body["signature"].as_str().unwrap()).unwrap();
                    let encoded = serde_json::to_string(&("alice", "desk", version, &roots)).unwrap();
                    let msg = format!("vessel-clean-grant-v1\n{encoded}");
                    UnparsedPublicKey::new(&ED25519, &public_key)
                        .verify(msg.as_bytes(), &sig)
                        .unwrap();
                    *s.version.lock() = version + 1;
                    *s.generation.lock() = NEW_GENERATION.into();
                    *s.roots.lock() = roots;
                    s.grant_posts.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"ok": true, "generation": NEW_GENERATION}))
                },
            ),
        )
        .route(
            "/api/vessel/clean/index",
            post(
                |State(s): State<MigrationServer>, Json(body): Json<Value>| async move {
                    assert_eq!(body["generation"], NEW_GENERATION);
                    let rows = body["rows"].as_array().unwrap().clone();
                    let count = rows.len();
                    *s.rows.lock() = rows;
                    s.index_posts.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"ok": true, "rows": count}))
                },
            ),
        )
        .route(
            "/api/vessel/clean/cards",
            get(|State(s): State<MigrationServer>| async move {
                Json(json!({"ok": true, "cards": s.cards.lock().clone()}))
            }),
        )
        .route(
            "/api/vessel/clean/receipt",
            post(
                |State(s): State<MigrationServer>, Json(body): Json<Value>| async move {
                    s.receipt_posts.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "ok": true,
                        "id": body["id"],
                        "state": body["decision"]
                    }))
                },
            ),
        )
        .with_state(state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // 1) Revoked server grant must NOT trigger automatic re-grant even with legacy index.
    *state.enabled.lock() = false;
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 0);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 0);

    // 2) Active legacy grant triggers one-time smooth migration to v1 domain-separated aliases.
    *state.enabled.lock() = true;
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 1);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 1);
    assert_eq!(state.roots.lock().as_slice(), &[v1_root_alias.clone()]);
    let uploaded_rows = state.rows.lock().clone();
    assert_eq!(uploaded_rows.len(), 1);
    assert_eq!(
        uploaded_rows[0]["path"].as_str().unwrap(),
        format!("{v1_root_alias}/{}", alias(&derived_aliases, &remaining_dup))
    );
    let migrated_index: Index = read_file(&link.index_path(&cleaner), 1024 * 1024)
        .unwrap()
        .unwrap();
    assert_eq!(migrated_index.alias_version, ALIAS_VERSION_V1);
    assert_eq!(migrated_index.generation, NEW_GENERATION);

    // 3) Stale card under old generation is rejected without re-publishing.
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 1);

    // 4) Fresh card issued against the migrated v1 generation verifies cleanly.
    let v1_entry = migrated_index.files.values().next().unwrap();
    let v1_manifest = json!({
        "version": 1, "id": ID, "member": "alice", "device": "desk",
        "generation": NEW_GENERATION, "action": "trash",
        "created_at": now, "expires_at": now + 86400,
        "files": [{
            "host": "desk",
            "path": v1_entry.row.path,
            "to": format!("{v1_root_alias}/{}/{ID}/0/{}", paths::TRASH, alias(&derived_aliases, &remaining_dup)),
            "size": v1_entry.row.size,
            "blake2b": v1_entry.row.blake2b
        }]
    });
    *state.cards.lock() = vec![signed_card(&v1_manifest, &signer)];
    let verified_cards = link.cards(&cleaner).await.unwrap();
    assert_eq!(verified_cards.len(), 1);
    assert_eq!(verified_cards[0].offer.targets[0].path, remaining_dup);

    // 5) Pre-migration receipt flush and `_dup_待删除/` real-path restore both still succeed.
    assert_eq!(link.flush(&cleaner).await.unwrap(), 1);
    assert_eq!(state.receipt_posts.load(Ordering::SeqCst), 1);
    let undone = cleaner.undo(&undo_key).unwrap();
    assert!(undone.state == ResultState::Undone);
    assert_eq!(fs::read(&moved_before_upgrade).unwrap(), b"pre-migration-payload");

    // 6) Unpublished offline root edits on a v0 index are NOT silently migrated/uploaded,
    //    while a partial migration (server grant already at v1, local index still v0 matching
    //    current settings) resumes cleanly without stalling.
    let extra_root = base.join("offline-added");
    fs::create_dir(&extra_root).unwrap();
    let v0_index_for_root = Index {
        generation: GENERATION.into(),
        alias_version: 0,
        roots: vec![legacy_root_alias.clone()],
        files: BTreeMap::new(),
    };
    save_file(&link.index_path(&cleaner), &v0_index_for_root).unwrap();
    *state.generation.lock() = GENERATION.into();
    *state.roots.lock() = vec![legacy_root_alias.clone()];
    cleaner
        .configure(Settings {
            enabled: true,
            roots: vec![root.clone(), extra_root.clone()],
        })
        .unwrap();
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 1);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 1);

    // Partial-migration recovery: settings back to original `root`, server already rotated to v1 roots.
    cleaner
        .configure(Settings {
            enabled: true,
            roots: vec![root.clone()],
        })
        .unwrap();
    *state.generation.lock() = NEW_GENERATION.into();
    *state.roots.lock() = vec![v1_root_alias.clone()];
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 2);
    let recovered: Index = read_file(&link.index_path(&cleaner), 1024 * 1024)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.alias_version, ALIAS_VERSION_V1);

    task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_revocation_during_auto_migration_and_recovery_never_regrants() {
    const NEW_GENERATION: &str = "05050505050505050505050505050505";

    #[derive(Clone)]
    struct RaceServer {
        grant_gets: Arc<AtomicUsize>,
        grant_posts: Arc<AtomicUsize>,
        index_posts: Arc<AtomicUsize>,
        first_roots: Arc<parking_lot::Mutex<Vec<String>>>,
        first_generation: Arc<parking_lot::Mutex<String>>,
        second_enabled: Arc<parking_lot::Mutex<bool>>,
        second_version: Arc<parking_lot::Mutex<u64>>,
        second_roots: Arc<parking_lot::Mutex<Option<Vec<String>>>>,
    }

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("public-data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("dup.bin"), b"payload").unwrap();

    let cleaner = Cleaner::open(base.join("clean")).unwrap();
    let policy = Settings {
        enabled: true,
        roots: vec![root.clone()],
    };
    cleaner.configure(policy).unwrap();

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let signer = Ed25519KeyPair::from_seed_unchecked(&[11; 32]).unwrap();
    let client = VesselClient::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        format!("bvl_{}", "C".repeat(43)),
    )
    .unwrap();
    let who =
        serde_json::from_value(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
            .unwrap();
    let link = CleanLink::new(client, who, Some(&hex::encode(signer.public_key()))).unwrap();
    let (_, derived_aliases) = link.key(&cleaner, true).unwrap();
    let seed_hex: String = read_file(&link.key_path(&cleaner), 128).unwrap().unwrap();
    let raw_seed = hex::decode(seed_hex).unwrap();
    let legacy_aliases = hmac::Key::new(hmac::HMAC_SHA256, &raw_seed);
    let legacy_root_alias = root_alias(&legacy_aliases, &root);
    let v1_root_alias = root_alias(&derived_aliases, &root);

    let state = RaceServer {
        grant_gets: Arc::new(AtomicUsize::new(0)),
        grant_posts: Arc::new(AtomicUsize::new(0)),
        index_posts: Arc::new(AtomicUsize::new(0)),
        first_roots: Arc::new(parking_lot::Mutex::new(vec![legacy_root_alias.clone()])),
        first_generation: Arc::new(parking_lot::Mutex::new(GENERATION.into())),
        second_enabled: Arc::new(parking_lot::Mutex::new(false)),
        second_version: Arc::new(parking_lot::Mutex::new(2)),
        second_roots: Arc::new(parking_lot::Mutex::new(None)),
    };

    let app = Router::new()
        .route(
            "/api/vessel/clean/grant",
            get(|State(s): State<RaceServer>| async move {
                let call = s.grant_gets.fetch_add(1, Ordering::SeqCst);
                if call % 2 == 0 {
                    Json(json!({
                        "ok": true,
                        "version": 1,
                        "enabled": true,
                        "generation": s.first_generation.lock().clone(),
                        "roots": s.first_roots.lock().clone(),
                    }))
                } else {
                    let enabled = *s.second_enabled.lock();
                    let version = *s.second_version.lock();
                    let roots = s.second_roots.lock().clone();
                    Json(json!({
                        "ok": true,
                        "version": version,
                        "enabled": enabled,
                        "generation": if enabled { Value::String(NEW_GENERATION.into()) } else { Value::Null },
                        "roots": roots,
                    }))
                }
            })
            .post(|State(s): State<RaceServer>, Json(_): Json<Value>| async move {
                s.grant_posts.fetch_add(1, Ordering::SeqCst);
                Json(json!({"ok": true, "generation": NEW_GENERATION}))
            }),
        )
        .route(
            "/api/vessel/clean/index",
            post(|State(s): State<RaceServer>, Json(body): Json<Value>| async move {
                s.index_posts.fetch_add(1, Ordering::SeqCst);
                let count = body["rows"].as_array().map_or(0, Vec::len);
                Json(json!({"ok": true, "rows": count}))
            }),
        )
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let write_v0_index = || {
        save_file(
            &link.index_path(&cleaner),
            &Index {
                alias_version: 0,
                generation: GENERATION.into(),
                roots: vec![legacy_root_alias.clone()],
                files: BTreeMap::new(),
            },
        )
        .unwrap();
    };

    // Case 1: v0->v1 auto-migration revoked during scan (enabled=false, version=2) must NOT POST /grant.
    write_v0_index();
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_gets.load(Ordering::SeqCst), 2);
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 0);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 0);
    let still_v0: Index = read_file(&link.index_path(&cleaner), 1024 * 1024)
        .unwrap()
        .unwrap();
    assert_eq!(still_v0.alias_version, 0);

    // Case 2: v0->v1 auto-migration where server grant version changed during scan must NOT POST /grant.
    *state.second_enabled.lock() = true;
    *state.second_version.lock() = 2;
    *state.second_roots.lock() = Some(vec![legacy_root_alias.clone()]);
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 0);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 0);

    // Case 3: partial-migration recovery revoked during scan must NEVER POST /grant or /index.
    *state.first_generation.lock() = NEW_GENERATION.into();
    *state.first_roots.lock() = vec![v1_root_alias.clone()];
    *state.second_enabled.lock() = false;
    *state.second_version.lock() = 2;
    *state.second_roots.lock() = None;
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 0);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 0);

    // Case 4: partial-migration recovery where server roots changed during scan must NEVER POST /grant or /index.
    *state.second_enabled.lock() = true;
    *state.second_version.lock() = 1;
    *state.second_roots.lock() = Some(vec!["/bridge-clean/other".into()]);
    assert!(link.cards(&cleaner).await.unwrap().is_empty());
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 0);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 0);

    // Case 5: explicit user publish() still succeeds and sends POST /grant + POST /index.
    *state.first_roots.lock() = vec![legacy_root_alias];
    state.grant_gets.store(1, Ordering::SeqCst);
    *state.second_enabled.lock() = false;
    *state.second_version.lock() = 3;
    *state.second_roots.lock() = None;
    assert_eq!(link.publish(&cleaner).await.unwrap(), 1);
    assert_eq!(state.grant_posts.load(Ordering::SeqCst), 1);
    assert_eq!(state.index_posts.load(Ordering::SeqCst), 1);

    server.abort();
}
