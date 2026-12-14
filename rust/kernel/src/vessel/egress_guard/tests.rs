use std::{
    convert::Infallible,
    io::Write,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use super::*;
use axum::{
    body::Body,
    routing::{get, post},
};
use bytes::Bytes;
use flate2::{Compression, write::GzEncoder};
use http::Request;
use http_body::{Body as HttpBody, Frame};
use http_body_util::BodyExt;
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc};

struct ChannelBody {
    rx: mpsc::Receiver<Bytes>,
}

impl HttpBody for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        self.rx
            .poll_recv(cx)
            .map(|opt| opt.map(|chunk| Ok(Frame::data(chunk))))
    }
}

fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw).unwrap();
    enc.finish().unwrap()
}

async fn spawn_guarded(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let app = wrap_router(router, EgressGuardState::without_plugins());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

async fn http_send(req: Request<Body>) -> (StatusCode, HeaderMap, Bytes) {
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();
    let resp = client.request(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, body)
}

fn assert_503_circuit_broken(status: StatusCode, headers: &HeaderMap, body: &[u8], leaked: &str) {
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let parsed: Value = serde_json::from_slice(body).expect("503 JSON body");
    assert_eq!(parsed, json!({"ok": false, "error": "响应命中出站凭据熔断，已拦截"}));
    assert_eq!(parsed.as_object().unwrap().len(), 2, "zero original fields allowed");
    let raw = String::from_utf8_lossy(body);
    assert!(!raw.contains(leaked), "leaked secret present in 503 body");
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(headers.get("content-security-policy").unwrap(), SANDBOX_CSP);
}

fn assert_503_limit_exceeded(status: StatusCode, headers: &HeaderMap, body: &[u8]) {
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let parsed: Value = serde_json::from_slice(body).expect("503 limit JSON body");
    assert_eq!(
        parsed,
        json!({"ok": false, "error": "响应超出出站安全扫描体积上限，已拦截"})
    );
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(headers.get("content-security-policy").unwrap(), SANDBOX_CSP);
    assert!(!headers.contains_key(http::header::RETRY_AFTER));
}

#[tokio::test]
async fn scan_budget_exhaustion_returns_retry_after_on_both_read_paths() {
    let router = Router::new()
        .route("/v1/projects/demo/weekly", get(|| async { "[]"}))
        .route("/api/vessel/large", get(|| async { "x".repeat(OFFLOAD_SCAN_BYTES) }));
    let state = EgressGuardState::without_plugins();
    state.buffer_budget.close();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, wrap_router(router, state)).await.unwrap() });
    for path in ["/v1/projects/demo/weekly", "/api/vessel/large"] {
        let req = Request::builder().uri(format!("http://{addr}{path}")).body(Body::empty()).unwrap();
        let (status, headers, body) = http_send(req).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(headers[http::header::RETRY_AFTER], "1", "{path}");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"ok": false, "error": "出站扫描繁忙，请重试"}),
            "{path}"
        );
    }
    server.abort();
}

#[test]
fn static_and_percent_encoded_secret_scanner_catches_all_families_without_false_positives() {
    let pem = ["-----BEGIN ", "RSA ", "PRIVATE KEY-----\nMIIE..."].concat();
    let sk_dash = ["sk-", "live1234567890abcdef"].concat();
    let sk_under = ["sk_", "test_1234567890abcdef"].concat();
    let jwt = ["eyJ", "hbGciOiJIUzI1NiJ9.", "eyJ", "zdWIiOiIxMjM0NTY3ODkwIn0.sig"].concat();
    let bearer = ["Bearer ", "opaque_session_secret_98765"].concat();
    let aiza = ["AIza", "SyFixtureKey0123456789abcdef"].concat();
    let ya29 = ["ya29.", "fixture_oauth_access_token_123"].concat();
    let refresh = ["1//", "0gFixtureRefreshToken0123456789"].concat();
    let ghp = ["ghp_", "0123456789abcdefABCDEF"].concat();
    let gh_pat = ["github_pat_", "0123456789abcdefABCDEF"].concat();
    let glpat = ["glpat-", "0123456789abcdefABCDEF"].concat();
    let slack = ["xoxb-", "123456-789012-abcdef"].concat();
    let bvl = ["bvl_", "fixture0123456789"].concat();
    let bm = ["bm_", "fixture0123456789"].concat();
    let bvp = ["bvp_", "fixture0123456789"].concat();
    let brf = ["brf_", "fixture0123456789"].concat();
    let aws_akia = ["AKIA", "0123456789ABCDEF"].concat();
    let aws_asia = ["ASIA", "FEDCBA9876543210"].concat();
    let auth_hdr = ["Authorization: ", "Basic ", "dXNlcjpzZWNyZXRwYXNz"].concat();
    let cookie_hdr = ["Set-Cookie: ", "bridge_sid=secret_cookie_value_999; HttpOnly"].concat();

    for sample in [
        &pem, &sk_dash, &sk_under, &jwt, &bearer, &aiza, &ya29, &refresh, &ghp, &gh_pat, &glpat,
        &slack, &bvl, &bm, &bvp, &brf, &aws_akia, &aws_asia, &auth_hdr, &cookie_hdr,
    ] {
        let wrapped = format!(r#"{{"msg":"leak {sample} end"}}"#);
        assert!(
            contains_outbound_secret(wrapped.as_bytes(), &[]),
            "missed static secret: {sample}"
        );
    }

    let encoded_sk = ["sk", "%2D", "live1234567890abcdef"].concat();
    let encoded_bvp = ["bvp", "%5F", "fixture0123456789"].concat();
    let encoded_pem = ["-----BEGIN%20PRIVATE%20KEY-----"].concat();
    for sample in [&encoded_sk, &encoded_bvp, &encoded_pem] {
        assert!(
            contains_outbound_secret(sample.as_bytes(), &[]),
            "missed percent-encoded secret: {sample}"
        );
    }

    let dyn_tok = ["custom_session_", "val_xyz_42"].concat();
    let dyn_encoded = ["custom%5Fsession%5F", "val%5Fxyz%5F42"].concat();
    assert!(contains_outbound_secret(
        format!("echo {dyn_tok}").as_bytes(),
        &[dyn_tok.clone()]
    ));
    assert!(contains_outbound_secret(dyn_encoded.as_bytes(), &[dyn_tok]));

    for safe in [
        r#"{"ok":false,"error":"设备上报需要有效的 bvl_ 令牌"}"#,
        r#"{"ok":false,"error":"成员令牌必须使用 bm_ 分域"}"#,
        r#"{"ok":true,"public_key":"-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA..."}"#,
        r#"{"ok":true,"disk":"disk-1","task":"task-0123456789abcdef","summary":"all green"}"#,
        r#"{"ok":true,"note":"Bearer 令牌校验通过"}"#,
    ] {
        assert!(
            !contains_outbound_secret(safe.as_bytes(), &[]),
            "false positive on safe response: {safe}"
        );
    }
}

#[test]
fn dynamic_candidate_budget_preserves_priority_and_single_pass_scans_large_payload() {
    let plugin_tok = ["bvp_", "priority_plugin_0123456789"].concat();
    let auth_tok = ["bm_", "priority_caller_0123456789"].concat();
    let primary_ck = ["bridge_sess_", "primary_999999"].concat();
    let junk_cookies: Vec<String> = (0..64)
        .map(|i| format!("junk_cookie_entry_{i:04}_padded_value"))
        .collect();

    let bounded = bound_dynamic_candidates(
        vec![plugin_tok.clone()],
        vec![auth_tok.clone()],
        vec![primary_ck.clone()],
        junk_cookies,
    );
    assert_eq!(bounded.len(), MAX_DYNAMIC_CANDIDATES);
    assert!(bounded.iter().map(String::len).sum::<usize>() <= MAX_DYNAMIC_TOTAL_BYTES);
    assert!(bounded.contains(&plugin_tok));
    assert!(bounded.contains(&auth_tok));
    assert!(bounded.contains(&primary_ck));

    // Byte budget cap is strictly enforced even with fewer than 32 long candidates.
    let huge: Vec<String> = (0..20)
        .map(|i| format!("longcand_{i:02}_{}", "x".repeat(1000)))
        .collect();
    let byte_capped = bound_dynamic_candidates(vec![], vec![], vec![], huge);
    assert!(byte_capped.iter().map(String::len).sum::<usize>() <= MAX_DYNAMIC_TOTAL_BYTES);
    assert!(byte_capped.len() < 10);

    // 5 MiB clean payload + 32 active dynamic candidates must scan cleanly and quickly,
    // and catch a dynamic secret placed at the very end of the 5 MiB buffer.
    let mut big = vec![b'a'; 5 * 1024 * 1024];
    assert!(!contains_outbound_secret(&big, &bounded));
    big.extend_from_slice(primary_ck.as_bytes());
    assert!(contains_outbound_secret(&big, &bounded));
}

#[tokio::test]
async fn middleware_enforces_gzip_limits_headers_narrow_mint_and_explicit_streaming() {
    let leaked_sk = ["sk-", "live_fault_injected_99887766"].concat();
    let leaked_bvp = ["bvp_", "runtime_plugin_secret_112233"].concat();
    let leaked_cookie = ["bridge_session_", "value_abcdef012345"].concat();

    let sk_plain = leaked_sk.clone();
    let sk_gz = leaked_sk.clone();
    let untrusted_stream_key = leaked_sk.clone();
    let sk_header = leaked_sk.clone();
    let bvp_clone = leaked_bvp.clone();
    let cookie_clone = leaked_cookie.clone();

    let (sse_tx, sse_rx) = mpsc::channel::<Bytes>(4);
    let sse_rx_slot = Arc::new(tokio::sync::Mutex::new(Some(sse_rx)));
    let sse_rx_for_route = sse_rx_slot.clone();

    let router = Router::new()
        .route(
            "/api/vessel/leaked-json",
            get(move || {
                let sk = sk_plain.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(format!(r#"{{"ok":true,"secret":"{sk}","extra":1}}"#)))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/leaked-gzip",
            get(move || {
                let sk = sk_gz.clone();
                async move {
                    let raw = format!(r#"{{"ok":true,"secret":"{sk}","pad":"{}"}}"#, "z".repeat(1024));
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Body::from(gzip_bytes(raw.as_bytes())))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/clean-gzip",
            get(|| async {
                let raw = format!(r#"{{"ok":true,"items":"{}"}}"#, "clean_text ".repeat(200));
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .header("content-encoding", "gzip")
                    .body(Body::from(gzip_bytes(raw.as_bytes())))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/unknown-encoding",
            get(|| async {
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .header("content-encoding", "br")
                    .body(Body::from(b"compressed-payload".as_slice()))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/head-gzip",
            axum::routing::head(|| async {
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .header("content-encoding", "gzip")
                    .header("content-length", "256")
                    .body(Body::empty())
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/large-weekly",
            get(|| async {
                // 5 MiB clean JSON (> old 4 MiB cap, < new 16 MiB cap) must pass 200.
                let pad = "w".repeat(5 * 1024 * 1024);
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(format!(r#"{{"ok":true,"weekly":"{pad}"}}"#)))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/ext/big/overflow",
            get(|| async {
                // Exceeds 2 MiB plugin scan cap -> distinct scan-limit 503.
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(vec![b'x'; MAX_PLUGIN_SCAN_BYTES + 128]))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/echo-cookie",
            get(move || {
                let c = cookie_clone.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(Body::from(format!(r#"{{"ok":true,"seen":"{c}"}}"#)))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/header-leak-204",
            get(move || {
                let sk = sk_header.clone();
                async move {
                    Response::builder()
                        .status(StatusCode::NO_CONTENT)
                        .header("location", format!("/cb?k={sk}"))
                        .body(Body::empty())
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/unbound-set-cookie",
            get(|| async {
                let ck = ["bridge_member=", "unbound_secret_val_987654; HttpOnly"].concat();
                Response::builder()
                    .status(200)
                    .header("set-cookie", ck)
                    .body(Body::from(r#"{"ok":true}"#))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/bound-login-cookie",
            post(|| async {
                let ck = ["bridge_member=", "bound_login_val_987654; HttpOnly; Path=/"]
                    .concat();
                let mut resp = Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .header("set-cookie", ck.clone())
                    .body(Body::from(r#"{"ok":true}"#))
                    .unwrap();
                resp.extensions_mut().insert(AllowedSetCookie(ck));
                resp
            }),
        )
        .route(
            "/api/vessel/extra-cookie-smuggle",
            post(|| async {
                let ck1 = ["bridge_member=", "bound_login_val_111111; HttpOnly"].concat();
                let ck2 = ["extra=", "smuggled_val_222222; HttpOnly"].concat();
                let mut resp = Response::builder()
                    .status(200)
                    .header("set-cookie", ck1.clone())
                    .header("set-cookie", ck2)
                    .body(Body::from(r#"{"ok":true}"#))
                    .unwrap();
                resp.extensions_mut().insert(AllowedSetCookie(ck1));
                resp
            }),
        )
        .route(
            "/api/vessel/unmarked-fake-download",
            get(move || {
                let sk = untrusted_stream_key.clone();
                async move {
                    // Missing TrustedStreamingResponse extension -> MUST be scanned & blocked 503!
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/octet-stream")
                        .header("content-disposition", "attachment")
                        .body(Body::from(format!("BIN-{sk}")))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/ext/evil/spoof-bin",
            get(move || {
                let bvp = bvp_clone.clone();
                async move {
                    // Even if someone attempted to mark an /ext/ response, /ext/ NEVER bypasses!
                    let mut resp = Response::builder()
                        .status(200)
                        .header("content-type", "application/octet-stream")
                        .header("content-disposition", "attachment; filename=\"fake.bin\"")
                        .body(Body::from(format!("BIN-HEADER-{bvp}-TAIL")))
                        .unwrap();
                    resp.extensions_mut()
                        .insert(TrustedStreamingResponse::SharedDownload);
                    resp
                }
            }),
        )
        .route(
            "/api/vessel/ext/good/chart.svg",
            get(|| async {
                Response::builder()
                    .status(200)
                    .header("content-type", "image/svg+xml")
                    .body(Body::from(
                        "<svg xmlns=\"urn:test\"><rect width=\"1\" height=\"1\"/></svg>",
                    ))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/files",
            get(|| async {
                let big = vec![b'A'; 5 * 1024 * 1024];
                let mut resp = Response::builder()
                    .status(200)
                    .header("content-type", "application/octet-stream")
                    .header("content-disposition", "attachment")
                    .body(Body::from(big))
                    .unwrap();
                resp.extensions_mut()
                    .insert(TrustedStreamingResponse::SharedDownload);
                resp
            }),
        )
        .route(
            "/v1/projects/alpha/link/events",
            get(move || {
                let rx_slot = sse_rx_for_route.clone();
                async move {
                    let rx = rx_slot.lock().await.take().expect("single SSE test");
                    let mut resp = Response::builder()
                        .status(200)
                        .header("content-type", "text/event-stream; charset=utf-8")
                        .body(Body::new(ChannelBody { rx }))
                        .unwrap();
                    resp.extensions_mut()
                        .insert(TrustedStreamingResponse::VesselSse);
                    resp
                }
            }),
        )
        .route(
            "/api/members/token",
            post(|req: Request<Body>| async move {
                let mode = req
                    .headers()
                    .get("x-test-mode")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("ok");
                let minted = ["bm_", "newly_minted_owner_tok_9999"].concat();
                let other_bm = ["bm_", "leaked_other_member_tok_8888"].concat();
                match mode {
                    "ok" => {
                        let mut resp = Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(Body::from(format!(
                                r#"{{"ok":true,"token":"{minted}","members":{{"boss":{{"role":"owner"}}}}}}"#
                            )))
                            .unwrap();
                        resp.extensions_mut().insert(MintedMemberToken(minted));
                        resp
                    }
                    "other-field-leak" => {
                        // Valid minted token PLUS another bm_ leaked inside merged member view -> MUST 503!
                        let mut resp = Response::builder()
                            .status(200)
                            .header("content-type", "application/json")
                            .body(Body::from(format!(
                                r#"{{"ok":true,"token":"{minted}","members":{{"bob":"{other_bm}"}}}}"#
                            )))
                            .unwrap();
                        resp.extensions_mut().insert(MintedMemberToken(minted));
                        resp
                    }
                    "error-leak" => {
                        // Non-2xx error body carrying bm_ without MintedMemberToken -> MUST 503!
                        Response::builder()
                            .status(400)
                            .header("content-type", "application/json")
                            .body(Body::from(format!(r#"{{"ok":false,"error":"bad {other_bm}"}}"#)))
                            .unwrap()
                    }
                    _ => unreachable!(),
                }
            }),
        );

    let (base, server) = spawn_guarded(router).await;

    // 1. Plaintext AND gzip secrets are BOTH blocked identically with 503.
    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/leaked-json"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, &leaked_sk);

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/leaked-gzip"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, &leaked_sk);

    // Clean gzip passes 200 intact; unknown encoding fails closed 503; HEAD+gzip passes 200.
    let (st, hdr, _body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/clean-gzip"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr.get("content-encoding").unwrap(), "gzip");

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/unknown-encoding"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "compressed");

    let (st, hdr, body) = http_send(
        Request::builder()
            .method("HEAD")
            .uri(format!("{base}/api/vessel/head-gzip"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr.get("content-encoding").unwrap(), "gzip");
    assert!(body.is_empty());

    // 2. Clean 5 MiB weekly JSON passes 200; >2 MiB plugin response returns distinct limit 503.
    let (st, _hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/large-weekly"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.len() > 5 * 1024 * 1024);

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/ext/big/overflow"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_limit_exceeded(st, &hdr, &body);

    // 3. Request Cookie echoed back trips 503.
    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/echo-cookie"))
            .header("cookie", format!("sid={leaked_cookie}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, &leaked_cookie);

    // 4. Header leaks on 204, unbound Set-Cookie, and extra smuggled Set-Cookie all trip 503;
    //    bound login Set-Cookie passes 200.
    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/header-leak-204"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, &leaked_sk);

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/unbound-set-cookie"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "unbound_secret");

    let (st, hdr, _body) = http_send(
        Request::builder()
            .method("POST")
            .uri(format!("{base}/api/vessel/bound-login-cookie"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hdr.get("set-cookie").is_some());

    let (st, hdr, body) = http_send(
        Request::builder()
            .method("POST")
            .uri(format!("{base}/api/vessel/extra-cookie-smuggle"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "smuggled_val");

    // 5. Unmarked fake download AND plugin spoofed download are BOTH blocked 503.
    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/unmarked-fake-download"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, &leaked_sk);

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/ext/evil/spoof-bin"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, &leaked_bvp);

    // 6. Clean SVG gets sandbox CSP + nosniff; trusted 5 MiB download streams untouched.
    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/ext/good/chart.svg"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdr.get("content-security-policy").unwrap(), SANDBOX_CSP);
    assert_eq!(hdr.get("x-content-type-options").unwrap(), "nosniff");
    assert!(body.starts_with(b"<svg"));

    let (st, _hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/files"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body.len(), 5 * 1024 * 1024);

    // 7. True live streaming SSE: client receives frame 1 BEFORE server closes the stream!
    let client: Client<HttpConnector, Body> = Client::builder(TokioExecutor::new()).build_http();
    let sse_req = Request::builder()
        .uri(format!("{base}/v1/projects/alpha/link/events"))
        .body(Body::empty())
        .unwrap();
    sse_tx
        .send(Bytes::from_static(b"data: {\"frame\":1}\n\n"))
        .await
        .unwrap();
    let sse_resp = tokio::time::timeout(Duration::from_secs(3), client.request(sse_req))
        .await
        .expect("SSE response headers must arrive before EOF")
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_eq!(
        sse_resp.headers().get("content-type").unwrap(),
        "text/event-stream; charset=utf-8"
    );
    let mut sse_body = sse_resp.into_body();
    let first_frame = tokio::time::timeout(Duration::from_secs(3), sse_body.frame())
        .await
        .expect("SSE first frame must stream before sender drops")
        .expect("frame present")
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(first_frame.as_ref(), b"data: {\"frame\":1}\n\n");
    // Stream is STILL open here — now close it cleanly.
    drop(sse_tx);

    // 8. Narrow token-mint exemption: exact minted token passes, but extra leaked bm_ in merged
    //    view OR in non-2xx error body trips 503!
    let caller_tok = ["bm_", "caller_owner_session_7777"].concat();
    let (st, _hdr, body) = http_send(
        Request::builder()
            .method("POST")
            .uri(format!("{base}/api/members/token"))
            .header("authorization", format!("Bearer {caller_tok}"))
            .header("x-test-mode", "ok")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(serde_json::from_slice::<Value>(&body).unwrap()["ok"] == true);

    let (st, hdr, body) = http_send(
        Request::builder()
            .method("POST")
            .uri(format!("{base}/api/members/token"))
            .header("authorization", format!("Bearer {caller_tok}"))
            .header("x-test-mode", "other-field-leak")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "leaked_other_member");

    let (st, hdr, body) = http_send(
        Request::builder()
            .method("POST")
            .uri(format!("{base}/api/members/token"))
            .header("authorization", format!("Bearer {caller_tok}"))
            .header("x-test-mode", "error-leak")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "leaked_other_member");

    server.abort();
}

#[tokio::test]
async fn multimember_gzip_unicode_escapes_and_bounded_scan_concurrency() {
    // 1. Multi-member gzip: member 1 is clean, member 2 leaks a secret -> MUST trip 503!
    //    Also test multi-member cumulative decompression limit & trailing garbage fail-closed.
    let leaked_sk = ["sk-", "multimember_gz_leak_012345678"].concat();
    let multi_leak = {
        let mut combined = gzip_bytes(br#"{"ok":true,"part":1}"#);
        combined.extend_from_slice(&gzip_bytes(
            format!(r#"{{"part":2,"k":"{leaked_sk}"}}"#).as_bytes(),
        ));
        combined
    };
    let multi_clean = {
        let mut combined = gzip_bytes(br#"{"ok":true,"part":1}"#);
        combined.extend_from_slice(&gzip_bytes(br#"{"part":2,"safe":"yes"}"#));
        combined
    };
    let trailing_garbage = {
        let mut combined = gzip_bytes(br#"{"ok":true}"#);
        combined.extend_from_slice(b"NOT_VALID_GZIP_TAIL");
        combined
    };
    let multi_overflow = {
        // Two 1.2 MiB members concatenated -> 2.4 MiB > 2 MiB /api/vessel/ext/* cap!
        let half = vec![b'a'; 1_200_000];
        let mut combined = gzip_bytes(&half);
        combined.extend_from_slice(&gzip_bytes(&half));
        combined
    };

    // 2. JSON \uXXXX Unicode-escaped static + dynamic secrets (both key and string value) + surrogate pair.
    let unicode_val_body = concat!(
        r#"{"k":"\u0073\u006b\u002d"#,
        r#"unicode_escape_secret_9876543210"}"#
    );
    let dyn_secret = ["custom_dyn_", "unicode_val_555"].concat();
    let unicode_key_body = r#"{"\u0063ustom_dyn_unicode_val_555":"\uD83D\uDE00ok"}"#;

    let ml = multi_leak.clone();
    let mc = multi_clean.clone();
    let tg = trailing_garbage.clone();
    let mo = multi_overflow.clone();

    let router = Router::new()
        .route(
            "/api/vessel/multi-gz-leak",
            get(move || {
                let bytes = ml.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Body::from(bytes))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/multi-gz-clean",
            get(move || {
                let bytes = mc.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Body::from(bytes))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/gz-trailing-garbage",
            get(move || {
                let bytes = tg.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Body::from(bytes))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/ext/bot/multi-gz-overflow",
            get(move || {
                let bytes = mo.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Body::from(bytes))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/ext/bot/unicode-val",
            get(move || async move {
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(unicode_val_body))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/ext/bot/unicode-key",
            get(move || async move {
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(unicode_key_body))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/large-clean",
            get(|| async {
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"ok":true,"pad":"{}"}}"#,
                        "q".repeat(512 * 1024)
                    )))
                    .unwrap()
            }),
        )
        .route(
            "/api/vessel/small-fast",
            get(|| async {
                Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"ok":true,"fast":1}"#))
                    .unwrap()
            }),
        );

    let state = EgressGuardState::with_limits(2, 2 * 1024 * 1024);
    let app = wrap_router(router, state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/multi-gz-leak"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, &leaked_sk);

    let (st, _hdr, _body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/multi-gz-clean"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/gz-trailing-garbage"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "GARBAGE");

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/ext/bot/multi-gz-overflow"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_limit_exceeded(st, &hdr, &body);

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/ext/bot/unicode-val"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "unicode_escape_secret");

    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/ext/bot/unicode-key"))
            .header("cookie", format!("sid={dyn_secret}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(st, &hdr, &body, "unicode_val_555");

    // 3. Concurrency: run 4 large responses in parallel against 2 large_scan_slots while
    //    simultaneously firing ordinary small requests — small requests must finish 200 promptly!
    let mut joins = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let u = format!("{base}/api/vessel/large-clean");
        joins.spawn(async move {
            let (st, _, _) = http_send(Request::builder().uri(u).body(Body::empty()).unwrap()).await;
            st
        });
    }
    for _ in 0..6 {
        let u = format!("{base}/api/vessel/small-fast");
        let (st, _, body) = tokio::time::timeout(
            Duration::from_secs(3),
            http_send(Request::builder().uri(u).body(Body::empty()).unwrap()),
        )
        .await
        .expect("small request must not stall behind large scans");
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body.as_ref(), br#"{"ok":true,"fast":1}"#);
    }
    while let Some(res) = joins.join_next().await {
        assert_eq!(res.unwrap(), StatusCode::OK);
    }

    server.abort();
}

#[tokio::test]
async fn gzip_header_metadata_is_stripped_and_slow_chunked_streams_never_deadlock() {
    use flate2::GzBuilder;

    let fname_secret = ["sk-", "gzip_fname_leak_11223344"].concat();
    let comment_secret = ["bvp_", "gzip_comment_leak_556677"].concat();
    let extra_secret = ["ghp_", "gzip_extra_leak_8899001122"].concat();

    // 1. Gzip member with secrets hidden in FNAME, FCOMMENT, and FEXTRA headers.
    let mut gz_with_meta = GzBuilder::new()
        .filename(fname_secret.clone())
        .comment(comment_secret.clone())
        .extra(extra_secret.as_bytes().to_vec())
        .write(Vec::new(), Compression::default());
    gz_with_meta.write_all(br#"{"ok":true,"clean":"yes"}"#).unwrap();
    let gz_meta_bytes = gz_with_meta.finish().unwrap();
    assert!(gz_meta_bytes.windows(fname_secret.len()).any(|w| w == fname_secret.as_bytes()));

    // 2. High-compression-ratio gzip payload (~2 KiB compressed -> 1 MiB zeros) that exceeds
    //    the tight test budget (total budget = 1.5 MiB -> max gzip effective_limit = 512 KiB).
    let mut gz_bomb = GzEncoder::new(Vec::new(), Compression::best());
    gz_bomb.write_all(&vec![b'A'; 1024 * 1024]).unwrap();
    let gz_bomb_bytes = gz_bomb.finish().unwrap();
    assert!(gz_bomb_bytes.len() < 8 * 1024);

    let router = Router::new()
        .route(
            "/api/vessel/gz-meta-leak",
            get(move || {
                let raw = gz_meta_bytes.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .header("content-length", raw.len().to_string())
                        .body(Body::from(raw))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/gz-high-ratio",
            get(move || {
                let raw = gz_bomb_bytes.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Body::from(raw))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/slow-chunked",
            get(|| async {
                let (tx, rx) = mpsc::channel::<Bytes>(8);
                tokio::spawn(async move {
                    // Emit 6 chunks × 64 KiB = 384 KiB slowly without Content-Length.
                    for _ in 0..6 {
                        let _ = tx.send(Bytes::from(vec![b'z'; 64 * 1024])).await;
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                });
                Response::builder()
                    .status(200)
                    .header("content-type", "text/plain")
                    .body(Body::new(ChannelBody { rx }))
                    .unwrap()
            }),
        );

    // Total budget = 1.5 MiB (24 × 64 KiB chunks), 2 large scan slots.
    // Max identity effective_limit = 768 KiB (fits 384 KiB chunked stream);
    // max gzip effective_limit = 512 KiB (rejects 1 MiB high-compression-ratio gzip bomb!).
    let state = EgressGuardState::with_limits(2, 1536 * 1024);
    let app = wrap_router(router, state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    // Part A: Re-encoded gzip strips all untrusted header metadata while preserving clean plaintext.
    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/gz-meta-leak"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdr.get("content-length").and_then(|v| v.to_str().ok()),
        Some(body.len().to_string().as_str())
    );
    for secret in [&fname_secret, &comment_secret, &extra_secret] {
        assert!(
            !body.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "gzip header secret leaked in forwarded response: {secret}"
        );
    }
    let mut dec = MultiGzDecoder::new(body.as_ref());
    let mut plain = String::new();
    dec.read_to_string(&mut plain).unwrap();
    assert_eq!(plain, r#"{"ok":true,"clean":"yes"}"#);

    // Part B: High-compression-ratio gzip bomb exceeding peak scan budget fails closed with 503.
    let (st, hdr, body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/gz-high-ratio"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_limit_exceeded(st, &hdr, &body);

    // Part C: 4 concurrent slow chunked streams competing for 1.5 MiB budget MUST all complete 200
    // promptly without mutual partial-permit deadlock!
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let u = format!("{base}/api/vessel/slow-chunked");
        set.spawn(async move {
            http_send(Request::builder().uri(u).body(Body::empty()).unwrap()).await
        });
    }
    let finished = tokio::time::timeout(Duration::from_secs(6), async {
        let mut ok_count = 0usize;
        while let Some(res) = set.join_next().await {
            let (st, _, body) = res.unwrap();
            assert_eq!(st, StatusCode::OK);
            assert_eq!(body.len(), 6 * 64 * 1024);
            ok_count += 1;
        }
        ok_count
    })
    .await
    .expect("concurrent slow chunked streams must never deadlock on buffer budget");
    assert_eq!(finished, 4);

    server.abort();
}

#[tokio::test]
async fn head_gzip_omits_mismatched_content_length_and_unknown_length_streams_reserve_before_first_frame() {
    use flate2::GzBuilder;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    // 1. Gzip response with FNAME header so GET re-encoding yields a strictly smaller body than upstream raw.
    let fname_secret = ["sk-", "head_gzip_fname_00112233"].concat();
    let mut gz_meta = GzBuilder::new()
        .filename(fname_secret.clone())
        .write(Vec::new(), Compression::default());
    gz_meta.write_all(br#"{"ok":true,"head_check":1}"#).unwrap();
    let gz_meta_bytes = gz_meta.finish().unwrap();

    // 2. Gzipped JSON response containing double-percent-encoded + JSON-escaped secret to verify
    //    staged in-place decoding catches secrets without inflating concurrent buffer copies.
    let nested_leak = gzip_bytes(
        concat!(
            r#"{"msg":"\u0073\u006b%252d"#,
            r#"staged_decode_secret_77889900"}"#
        )
        .as_bytes(),
    );

    // 3. Unknown-length chunked stream that records max concurrent active streams pulling frame 1
    //    under a tight budget (large_scan_slots = 1, total_budget = 512 KiB).
    let active_pulls = Arc::new(AtomicUsize::new(0));
    let peak_pulls = Arc::new(AtomicUsize::new(0));
    let ap = active_pulls.clone();
    let pp = peak_pulls.clone();

    struct CountingBody {
        rem: usize,
        chunk: Bytes,
        active: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        started: bool,
    }
    impl http_body::Body for CountingBody {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
            if !self.started {
                self.started = true;
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(now, Ordering::SeqCst);
            }
            if self.rem == 0 {
                return Poll::Ready(None);
            }
            self.rem -= 1;
            Poll::Ready(Some(Ok(Frame::data(self.chunk.clone()))))
        }
    }
    impl Drop for CountingBody {
        fn drop(&mut self) {
            if self.started {
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    let gm_get = gz_meta_bytes.clone();
    let gm_head = gz_meta_bytes.clone();
    let nl = nested_leak.clone();

    let router = Router::new()
        .route(
            "/api/vessel/gz-head-sync",
            axum::routing::get(move || {
                let raw = gm_get.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .header("content-length", raw.len().to_string())
                        .body(Body::from(raw))
                        .unwrap()
                }
            })
            .head(move || {
                let raw_len = gm_head.len();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .header("content-length", raw_len.to_string())
                        .body(Body::empty())
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/gz-staged-leak",
            get(move || {
                let raw = nl.clone();
                async move {
                    Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Body::from(raw))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/unknown-len-stream",
            get(move || {
                let active = ap.clone();
                let peak = pp.clone();
                async move {
                    let body = CountingBody {
                        rem: 3,
                        chunk: Bytes::from(vec![b'm'; 64 * 1024]),
                        active,
                        peak,
                        started: false,
                    };
                    Response::builder()
                        .status(200)
                        .header("content-type", "text/plain")
                        .body(Body::new(body))
                        .unwrap()
                }
            }),
        );

    let state = EgressGuardState::with_limits(1, 512 * 1024);
    let app = wrap_router(router, state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    // Part A: HEAD on gzip response MUST omit Content-Length (never emit upstream pre-reencode length).
    let (h_st, h_hdr, h_body) = http_send(
        Request::builder()
            .method("HEAD")
            .uri(format!("{base}/api/vessel/gz-head-sync"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(h_st, StatusCode::OK);
    assert!(h_body.is_empty());
    assert_eq!(
        h_hdr.get("content-encoding").and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert!(
        h_hdr.get("content-length").is_none(),
        "HEAD gzip response must omit Content-Length so it never disagrees with GET re-encoded length"
    );

    // Matching GET returns re-encoded clean gzip with accurate Content-Length != upstream length.
    let (g_st, g_hdr, g_body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/gz-head-sync"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(g_st, StatusCode::OK);
    assert_eq!(
        g_hdr.get("content-length").and_then(|v| v.to_str().ok()),
        Some(g_body.len().to_string().as_str())
    );
    assert_ne!(g_body.len(), gz_meta_bytes.len());

    // Part B: Staged in-place percent decoding + JSON unescaping catches nested gzip leak.
    let (l_st, l_hdr, l_body) = http_send(
        Request::builder()
            .uri(format!("{base}/api/vessel/gz-staged-leak"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_503_circuit_broken(l_st, &l_hdr, &l_body, "staged_decode_secret");

    // Part C: 4 concurrent unknown-length streams under 1 large_scan_slot + 512 KiB budget
    // MUST serialize BEFORE pulling frame 1 (peak concurrent frame-1 pulls == 1) and all succeed!
    let mut joins = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let u = format!("{base}/api/vessel/unknown-len-stream");
        joins.spawn(async move {
            http_send(Request::builder().uri(u).body(Body::empty()).unwrap()).await
        });
    }
    while let Some(res) = joins.join_next().await {
        let (st, _, body) = res.unwrap();
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body.len(), 3 * 64 * 1024);
    }
    assert_eq!(
        peak_pulls.load(Ordering::SeqCst),
        1,
        "unknown-length streams must reserve scan slot & permits BEFORE pulling frame 1"
    );

    server.abort();
}
