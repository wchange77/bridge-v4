use super::*;
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[test]
fn parses_only_portable_join_bundles() {
    let url = |scheme, authority| format!("{scheme}://{authority}");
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
        ("intel_url", json!(url("https", "@vessel.example.invalid"))),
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
            json!([{"project_id": "demo", "repo": "demo", "token": "never-reflect-this"}]),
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
        (
            "projects",
            json!(
                (0..17)
                    .map(|i| json!({"project_id": format!("p{i}"), "repo": "demo"}))
                    .collect::<Vec<_>>()
            ),
        ),
    ] {
        let mut bad = bundle.clone();
        bad[field] = value;
        let message = parse_join_bundle(&bad.to_string()).err().expect(field);
        assert!(!message.contains("never-reflect-this"));
    }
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
        .connect(connect(None), cleaner.clone(), || {})
        .await
        .unwrap();
    assert_eq!(vessel.local_llm_url(), None);
    announce.store(true, Ordering::SeqCst);
    vessel
        .connect(connect(None), cleaner.clone(), || {})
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
        .connect(connect(Some(manual.clone())), cleaner.clone(), || {})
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
                || {}
            )
            .await
            .is_err()
    );
    assert!(
        vessel
            .connect(connect(Some("not a URL".into())), cleaner, || {})
            .await
            .is_err()
    );
    assert_eq!(vessel.local_llm_url(), Some(manual));
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    let saved = std::fs::read_to_string(temp.path().join("vessel-config.json")).unwrap();
    assert!(!saved.contains(&token));
    vessel.disconnect();
    assert_eq!(vessel.local_llm_url(), None);
    assert_eq!(Vessel::open(temp.path()).local_llm_url(), None);
    server.abort();
}
