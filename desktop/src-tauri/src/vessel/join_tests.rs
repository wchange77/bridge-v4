use super::*;
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[test]
fn parses_only_portable_join_bundles() {
    let url = |scheme: &str, authority: &str| format!("{scheme}://{authority}");
    let bundle = json!({
        "schema": "bridge-vessel-join-v1",
        "vessel_url": url("https", "vessel.example.invalid"),
        "intel_url": format!("http://[{}]", std::net::Ipv6Addr::LOCALHOST),
        "local_llm_url": url("http", "localhost/decide"),
        "local_llm_model": "example/model:v2",
        "clean_signing_key": "aB".repeat(32),
        "projects": [{"project_id": "demo", "repo": "example/demo"}]
    });
    let parsed = parse_join_bundle(&bundle.to_string()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), bundle);
    let ip4 = |a, b, c, d| std::net::Ipv4Addr::new(a, b, c, d);
    let ip6 = |a, b, c, d, e, f, g, h| std::net::Ipv6Addr::new(a, b, c, d, e, f, g, h);
    let sample_lan = url("http", &format!("{}:8791", ip4(10, 20, 30, 40)));
    // Trims whitespace, normalizes blank optional strings to None, and accepts Option A LAN/Tailscale HTTP + safe names.
    let padded = json!({
        "schema": "bridge-vessel-join-v1",
        "vessel_url": format!(" {sample_lan} "),
        "intel_url": "  ",
        "local_llm_url": "",
        "local_llm_model": " qwen-asia-7b ",
        "clean_signing_key": "   ",
        "projects": [{"project_id": " task-4b ", "repo": " desk_ui/flask_api "}]
    });
    let normalized = parse_join_bundle(&padded.to_string()).unwrap();
    assert_eq!(normalized.vessel_url, sample_lan);
    assert_eq!(normalized.intel_url, None);
    assert_eq!(normalized.local_llm_url, None);
    assert_eq!(normalized.local_llm_model.as_deref(), Some("qwen-asia-7b"));
    assert_eq!(normalized.clean_signing_key, None);
    assert_eq!(normalized.projects[0].project_id, "task-4b");
    assert_eq!(normalized.projects[0].repo, "desk_ui/flask_api");
    for octets in [
        [10, 20, 30, 40],
        [172, 16, 0, 1],
        [192, 168, 1, 5],
        [100, 64, 0, 1],
        [100, 127, 255, 254],
    ] {
        let lan_origin = url("http", &format!("{}:8791", std::net::Ipv4Addr::from(octets)));
        let mut ok = bundle.clone();
        ok["vessel_url"] = json!(lan_origin);
        assert!(parse_join_bundle(&ok.to_string()).is_ok(), "{lan_origin}");
    }
    let mut minimal = bundle.clone();
    minimal.as_object_mut().unwrap().remove("intel_url");
    minimal.as_object_mut().unwrap().remove("local_llm_url");
    minimal.as_object_mut().unwrap().remove("local_llm_model");
    minimal["clean_signing_key"] = json!(null);
    minimal["projects"] = json!([]);
    assert!(parse_join_bundle(&minimal.to_string()).is_ok());

    for (field, value) in [
        ("schema", json!("bridge-vessel-join-v2")),
        ("token", json!("never-reflect-this")),
        ("member_token", json!(null)),
        ("vessel_url", json!(url("http", "vessel.example.invalid"))),
        ("vessel_url", json!(url("http", "localhost:8791"))),
        ("vessel_url", json!(url("http", "box.lan:8791"))),
        ("vessel_url", json!(url("http", "box.local:8791"))),
        ("vessel_url", json!(url("http", &format!("{}:8791", ip4(127, 0, 0, 2))))),
        ("vessel_url", json!(url("http", &format!("{}:8791", ip4(8, 8, 8, 8))))),
        ("vessel_url", json!(url("http", &format!("[{}]:8791", ip4(10, 0, 0, 1).to_ipv6_mapped())))),
        ("vessel_url", json!(url("https", "vessel.example.invalid:0"))),
        ("vessel_url", json!(url("http", &format!("{}:0", ip4(10, 0, 0, 1))))),
        ("vessel_url", json!(url("https", &ip4(169, 254, 169, 254).to_string()))),
        ("vessel_url", json!(url("https", &format!("[{}]", ip6(0xfe80, 0, 0, 0, 0, 0, 0, 1))))),
        ("vessel_url", json!(url("https", &format!("[{}]", ip6(0xfc00, 0, 0, 0, 0, 0, 0, 1))))),
        ("vessel_url", json!(url("https", &format!("[{}]", ip6(0xfd00, 0, 0, 0, 0, 0, 0, 1))))),
        ("vessel_url", json!(url("https", &std::net::Ipv4Addr::UNSPECIFIED.to_string()))),
        ("vessel_url", json!(url("https", &format!("[{}]", std::net::Ipv6Addr::UNSPECIFIED)))),
        ("vessel_url", json!(url("https", &ip4(224, 0, 0, 1).to_string()))),
        ("vessel_url", json!(url("https", &std::net::Ipv4Addr::BROADCAST.to_string()))),
        ("vessel_url", json!(url("https", &format!("[{}]", ip6(0xff02, 0, 0, 0, 0, 0, 0, 1))))),
        ("vessel_url", json!(url("https", &format!("[{}]", ip4(169, 254, 169, 254).to_ipv6_mapped())))),
        ("intel_url", json!(url("https", "@vessel.example.invalid"))),
        ("local_llm_model", json!(format!("{}{}", "AKIA", "IOSFODNN7EXAMPLE"))),
        ("local_llm_model", json!(format!("{}{}", "ASIA", "0123456789ABCDEF"))),
        ("local_llm_model", json!(format!("{}{}", "gho_", "fixture"))),
        (
            "vessel_url",
            json!(url("https", "vessel.example.invalid/path")),
        ),
        (
            "local_llm_url",
            json!(url(
                "https",
                "model.example.invalid/?access%5ftoken=never-reflect-this"
            )),
        ),
        (
            "local_llm_url",
            json!(url("https", "model.example.invalid/#never-reflect-this")),
        ),
        (
            "local_llm_url",
            json!(url("https", "model.example.invalid/%62vl_fixture")),
        ),
        (
            "local_llm_url",
            json!(url("https", "model.example.invalid/bvl_fixture")),
        ),
        ("clean_signing_key", json!("a".repeat(63))),
        ("clean_signing_key", json!("z".repeat(64))),
        ("projects", json!(["demo"])),
        (
            "projects",
            json!([{"project_id": "demo", "repo": "demo", "path": "invalid"}]),
        ),
        (
            "projects",
            json!([{"project_id": "demo", "repo": "demo", "token": "dummy".repeat(4)}]),
        ),
        (
            "projects",
            json!([{"project_id": "demo", "repo": "bvl_fixture"}]),
        ),
        (
            "projects",
            json!([{"project_id": "demo", "repo": "bad/extra/path"}]),
        ),
        (
            "projects",
            json!([{"project_id": "demo", "repo": "demo"}, {"project_id": "demo", "repo": "other"}]),
        ),
    ] {
        let mut bad = bundle.clone();
        bad[field] = value;
        let message = parse_join_bundle(&bad.to_string()).err().expect(field);
        assert!(!message.contains("never-reflect-this"));
    }
    let mut large = bundle.clone();
    large["projects"] = json!((0..20).map(|i| json!({"project_id": format!("p{i}"), "repo": "demo"})).collect::<Vec<_>>());
    let slots = parse_join_bundle(&large.to_string()).unwrap().projects;
    assert_eq!(slots.len(), 16);
    assert_eq!(slots[15].project_id, "p15");
    large["projects"][19]["project_id"] = json!("p15");
    assert!(parse_join_bundle(&large.to_string()).is_err());
    let duplicate = bundle
        .to_string()
        .replacen('{', "{\"schema\":\"bridge-vessel-join-v1\",", 1);
    assert!(parse_join_bundle(&duplicate).is_err());
    assert!(parse_join_bundle("not JSON").is_err());
    assert!(parse_join_bundle(&format!("{}{bundle}", " ".repeat(65_536))).is_err());
}

#[tokio::test]
async fn join_info_is_optional_authenticated_and_only_model_settings_are_saved() {
    let announce = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(AtomicUsize::new(0));
    let route_announce = announce.clone();
    let route_requests = requests.clone();
    let token = format!("bvl_{}", "A".repeat(43));
    let expected_auth = format!("Bearer {token}");
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let advertised_model = format!("{endpoint}/model");
    let advertised = advertised_model.clone();
    let app = Router::new()
        .route(
            "/api/vessel/link/whoami",
            get(|| async {
                Json(json!({"ok": true, "who": "node", "member": "fixture", "device": "device"}))
            }),
        )
        .route(
            "/api/vessel/join-info",
            get(move |headers: axum::http::HeaderMap| {
                let announce = route_announce.clone();
                let requests = route_requests.clone();
                let expected_auth = expected_auth.clone();
                let advertised = advertised.clone();
                async move {
                    assert_eq!(headers["authorization"].to_str().unwrap(), expected_auth);
                    requests.fetch_add(1, Ordering::SeqCst);
                    if announce.load(Ordering::SeqCst) {
                        Json(json!({"local_llm_url": advertised, "local_llm_model": "example/decision:v1"})).into_response()
                    } else {
                        StatusCode::NOT_FOUND.into_response()
                    }
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let cleaner = Arc::new(Cleaner::open(temp.path().join("clean")).unwrap());
    let vessel = Vessel::open(temp.path());
    let connect = |model: Option<String>| {
        let mut request: Connect = serde_json::from_value(json!({
            "endpoint": endpoint, "token": token, "projects": []
        }))
        .unwrap();
        assert!(request.local_llm_url.is_none());
        request.local_llm_url = model;
        request
    };
    vessel
        .connect(connect(None), cleaner.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(vessel.local_llm_url(), None);
    announce.store(true, Ordering::SeqCst);
    vessel
        .connect(connect(None), cleaner.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(
        vessel.local_llm_url().as_deref(),
        Some(advertised_model.as_str())
    );
    assert_eq!(
        vessel.local_llm_model().as_deref(),
        Some("example/decision:v1")
    );
    assert_eq!(
        Vessel::open(temp.path()).local_llm_url(),
        vessel.local_llm_url()
    );
    let manual = format!("{endpoint}/manual-model");
    vessel
        .connect(connect(Some(manual.clone())), cleaner.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(
        Vessel::open(temp.path()).local_llm_url(),
        Some(manual.clone())
    );
    assert!(
        vessel
            .connect(
                connect(Some(format!("{endpoint}/?auth=bvl_fixture"))),
                cleaner.clone(),
                |_| {}
            )
            .await
            .is_err()
    );
    assert!(
        vessel
            .connect(connect(Some("not a URL".into())), cleaner.clone(), |_| {})
            .await
            .is_err()
    );
    assert_eq!(vessel.local_llm_url(), Some(manual.clone()));
    assert_eq!(requests.load(Ordering::SeqCst), 3);
    // Reconnecting same endpoint with local_llm_url: None refreshes from advertised_model instead of resurrecting stale manual URL.
    vessel
        .connect(connect(None), cleaner.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(
        vessel.local_llm_url().as_deref(),
        Some(advertised_model.as_str())
    );
    assert_eq!(requests.load(Ordering::SeqCst), 4);
    // Reconnecting same endpoint with local_llm_url: None when server no longer advertises clears persisted local_llm_url/model.
    announce.store(false, Ordering::SeqCst);
    vessel
        .connect(connect(None), cleaner.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(vessel.local_llm_url(), None);
    assert_eq!(vessel.local_llm_model(), None);
    assert_eq!(Vessel::open(temp.path()).local_llm_url(), None);
    assert_eq!(Vessel::open(temp.path()).local_llm_model(), None);
    assert_eq!(requests.load(Ordering::SeqCst), 5);
    let saved = std::fs::read_to_string(temp.path().join("vessel-config.json")).unwrap();
    assert!(!saved.contains(&token));
    assert!(temp.path().join("vessel-session.json").is_file());
    // Saved 0600 session auto-reconnects on a fresh Vessel instance and is wiped on disconnect.
    let restarted = Vessel::open(temp.path());
    assert!(restarted.auto_connect(cleaner.clone(), |_| {}).await);
    assert!(restarted.view().configured);
    restarted.disconnect();
    assert!(!temp.path().join("vessel-session.json").exists());
    vessel.disconnect();
    assert_eq!(vessel.local_llm_url(), None);
    assert_eq!(Vessel::open(temp.path()).local_llm_url(), None);
    server.abort();
}

#[tokio::test]
async fn disconnect_wins_over_in_flight_connect_race() {
    let token = format!("bvl_{}", "D".repeat(43));
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let reached_route = reached.clone();
    let release_route = release.clone();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/api/vessel/link/whoami",
        get(move || {
            let reached = reached_route.clone();
            let release = release_route.clone();
            async move {
                reached.notify_one();
                release.notified().await;
                Json(json!({"ok": true, "who": "node", "member": "fixture", "device": "device"}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let cleaner = Arc::new(Cleaner::open(temp.path().join("clean")).unwrap());
    let vessel = Arc::new(Vessel::open(temp.path()));
    let request: Connect = serde_json::from_value(json!({
        "endpoint": endpoint,
        "token": token,
        "local_llm_url": format!("{endpoint}/model"),
        "local_llm_model": "qwen-asia-7b",
        "projects": []
    }))
    .unwrap();
    let connecting = {
        let vessel = vessel.clone();
        tokio::spawn(async move { vessel.connect(request, cleaner, |_| {}).await })
    };
    reached.notified().await;
    vessel.disconnect();
    release.notify_one();
    let outcome = connecting.await.unwrap();
    assert!(outcome.is_err(), "in-flight connect must not overwrite disconnect");
    assert!(!vessel.view().configured);
    assert_eq!(vessel.local_llm_url(), None);
    assert_eq!(Vessel::open(temp.path()).local_llm_url(), None);
    server.abort();
}
