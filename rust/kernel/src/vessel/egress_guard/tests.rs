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

#[tokio::test]
async fn large_routes_serialize_before_handler_materialization_and_small_json_bypasses_scan_slots() {
    use std::{
        future::Future as _,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };
    use tokio::sync::{Mutex, Notify, oneshot};

    let active_weekly = Arc::new(AtomicUsize::new(0));
    let peak_weekly = Arc::new(AtomicUsize::new(0));
    let aw = active_weekly.clone();
    let pw = peak_weekly.clone();

    let slow_started = Arc::new(Notify::new());
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let release_rx_slot = Arc::new(Mutex::new(Some(release_rx)));
    let ss = slow_started.clone();

    struct HoldStreamBody {
        started: Option<Arc<Notify>>,
        rx: oneshot::Receiver<()>,
        done: bool,
    }
    impl http_body::Body for HoldStreamBody {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
            if let Some(n) = self.started.take() {
                n.notify_one();
            }
            if self.done {
                return Poll::Ready(None);
            }
            match Pin::new(&mut self.rx).poll(cx) {
                Poll::Ready(_) => {
                    self.done = true;
                    Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"slow-done")))))
                }
                Poll::Pending => Poll::Pending,
            }
        }
    }

    let router = Router::new()
        .route(
            "/v1/projects/alpha/weekly",
            get(move || {
                let active = aw.clone();
                let peak = pw.clone();
                async move {
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({
                        "ok": true,
                        "pad": "w".repeat(128 * 1024),
                    }))
                }
            }),
        )
        .route(
            "/api/vessel/hold-slot",
            get(move || {
                let started = ss.clone();
                let rx_slot = release_rx_slot.clone();
                async move {
                    let rx = rx_slot.lock().await.take().expect("single hold-slot request");
                    Response::builder()
                        .status(200)
                        .header("content-type", "text/plain")
                        .body(Body::new(HoldStreamBody {
                            started: Some(started),
                            rx,
                            done: false,
                        }))
                        .unwrap()
                }
            }),
        )
        .route(
            "/api/vessel/small-json",
            get(|| async { axum::Json(serde_json::json!({"ok": true, "fast": 1})) }),
        );

    // Tight limit: ONLY 1 concurrent large scan slot!
    let state = EgressGuardState::with_limits(1, 512 * 1024);
    let app = wrap_router(router, state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    // 1. Regression (r5 #3): 4 concurrent `GET /v1/projects/alpha/weekly` requests MUST serialize
    //    BEFORE entering the handler so peak concurrent materializations == 1!
    let mut joins = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let u = format!("{base}/v1/projects/alpha/weekly");
        joins.spawn(async move {
            http_send(Request::builder().uri(u).body(Body::empty()).unwrap()).await
        });
    }
    while let Some(res) = joins.join_next().await {
        let (st, _, body) = res.unwrap();
        assert_eq!(st, StatusCode::OK);
        assert!(body.len() > 128 * 1024);
    }
    assert_eq!(
        peak_weekly.load(Ordering::SeqCst),
        1,
        "large weekly route must acquire scan slot BEFORE handler materializes response"
    );

    // 2. Regression (r5 #4): while the ONLY large scan slot is held by an unknown-length stream,
    //    ordinary small `axum::Json(...)` responses (relying on `size_hint().exact()`) MUST NOT
    //    contend for `large_scan_slots` and must complete 200 OK immediately!
    let hold_url = format!("{base}/api/vessel/hold-slot");
    let hold_task = tokio::spawn(async move {
        http_send(Request::builder().uri(hold_url).body(Body::empty()).unwrap()).await
    });
    tokio::time::timeout(Duration::from_secs(2), slow_started.notified())
        .await
        .expect("hold stream must enter body polling and hold the sole large scan slot");

    let small_t0 = std::time::Instant::now();
    let (s_st, _, s_body) = tokio::time::timeout(
        Duration::from_millis(500),
        http_send(
            Request::builder()
                .uri(format!("{base}/api/vessel/small-json"))
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await
    .expect("small axum::Json response must not block behind held large_scan_slots");
    assert_eq!(s_st, StatusCode::OK);
    assert!(s_body.windows(8).any(|w| w == b"\"fast\":1"));
    assert!(
        small_t0.elapsed() < Duration::from_millis(300),
        "small Json took too long while large slot held: {:?}",
        small_t0.elapsed()
    );

    let _ = release_tx.send(());
    let (h_st, _, h_body) = hold_task.await.unwrap();
    assert_eq!(h_st, StatusCode::OK);
    assert_eq!(h_body.as_ref(), b"slow-done");

    server.abort();
}

#[tokio::test]
async fn cancelled_large_route_keeps_slot_held_until_spawn_blocking_exits() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Notify;

    let active_blocking = Arc::new(AtomicUsize::new(0));
    let peak_blocking = Arc::new(AtomicUsize::new(0));
    let total_entries = Arc::new(AtomicUsize::new(0));
    let first_entered = Arc::new(Notify::new());
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_slot = Arc::new(Mutex::new(Some(release_rx)));

    let ab = active_blocking.clone();
    let pb = peak_blocking.clone();
    let te = total_entries.clone();
    let fe = first_entered.clone();
    let rs = release_slot.clone();

    let router = Router::new().route(
        "/v1/projects/{project}/weekly",
        get(move |hold: Option<axum::Extension<vessel_intel::LargeResponseHold>>| {
            let active = ab.clone();
            let peak = pb.clone();
            let entries = te.clone();
            let entered = fe.clone();
            let rel = rs.clone();
            async move {
                let payload = tokio::task::spawn_blocking(move || {
                    let _hold = hold;
                    let idx = entries.fetch_add(1, Ordering::SeqCst);
                    let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);
                    if idx == 0 {
                        entered.notify_one();
                        if let Some(rx) = rel.lock().unwrap().take() {
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }
                    } else {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                    serde_json::json!({
                        "ok": true,
                        "pad": "w".repeat(96 * 1024),
                    })
                })
                .await
                .unwrap();
                axum::Json(payload)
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

    // 1. Start Request 1 and cancel/drop the HTTP client connection immediately once its
    //    `spawn_blocking` closure is running.
    let req1_url = format!("{base}/v1/projects/alpha/weekly");
    let req1_handle = tokio::spawn(async move {
        let _ = http_send(Request::builder().uri(req1_url).body(Body::empty()).unwrap()).await;
    });
    tokio::time::timeout(Duration::from_secs(2), first_entered.notified())
        .await
        .expect("first weekly spawn_blocking must start");
    req1_handle.abort();
    let _ = req1_handle.await;

    // 2. Immediately retry Request 2 while Request 1's blocking task is STILL running:
    //    the LargeResponseHold moved into Request 1's `spawn_blocking` MUST keep the sole slot
    //    occupied so Request 2 cannot overlap with Request 1!
    let req2_url = format!("{base}/v1/projects/alpha/weekly");
    let req2_handle = tokio::spawn(async move {
        http_send(Request::builder().uri(req2_url).body(Body::empty()).unwrap()).await
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        total_entries.load(Ordering::SeqCst),
        1,
        "retry request must wait for cancelled request's spawn_blocking to drop LargeResponseHold"
    );
    assert_eq!(peak_blocking.load(Ordering::SeqCst), 1);

    // 3. Release Request 1's blocking task -> Request 2 now runs cleanly and peak concurrency stays 1.
    let _ = release_tx.send(());
    let (st2, _, body2) = tokio::time::timeout(Duration::from_secs(3), req2_handle)
        .await
        .expect("retry request must finish once blocking task releases hold")
        .unwrap();
    assert_eq!(st2, StatusCode::OK);
    assert!(body2.len() > 96 * 1024);
    assert_eq!(total_entries.load(Ordering::SeqCst), 2);
    assert_eq!(
        peak_blocking.load(Ordering::SeqCst),
        1,
        "cancelled request + immediate retry must never overlap blocking materializations"
    );

    server.abort();
}

#[tokio::test]
async fn head_requests_on_large_weekly_routes_share_pre_reservation_and_hold_on_cancel() {
    // End-to-end against the REAL production `vessel_intel::router(intel_app)` + `list_weekly`
    // handler layered with production `intel_bridge::token_domain` AND `egress_guard::wrap_router`:
    // 1. Verifies token-domain parity: `bvl_` link token can `GET /weekly` (200) but gets
    //    `403 Forbidden` on `HEAD /weekly`, while `bm_` member token is allowed on both.
    // 2. Uses an explicit synchronization barrier inside `EmbeddedAccess::other_project_labels`
    //    (invoked inside `list_weekly`'s `spawn_blocking` closure AFTER moving `LargeResponseHold`)
    //    so cancellation happens strictly AFTER the blocking task owns the quota slot!
    struct BlockingWeeklyAccess {
        member_tok: String,
        link_tok: String,
        block_once: std::sync::atomic::AtomicBool,
        entered_tx: std::sync::Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
        release_gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    }

    impl vessel_intel::EmbeddedAccess for BlockingWeeklyAccess {
        fn authenticate(
            &self,
            headers: &http::HeaderMap,
        ) -> vessel_intel::Result<vessel_intel::Identity> {
            let Some(raw) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
                return Err(vessel_intel::Error::Auth);
            };
            let Some(tok) = raw.strip_prefix("Bearer ") else {
                return Err(vessel_intel::Error::Auth);
            };
            if tok == self.member_tok {
                Ok(vessel_intel::Identity::Member("alice".into()))
            } else if tok == self.link_tok {
                Ok(vessel_intel::Identity::Link("alice".into()))
            } else {
                Err(vessel_intel::Error::Auth)
            }
        }

        fn project(&self, project: &str) -> Option<vessel_intel::Project> {
            (project == "8092-1").then(|| vessel_intel::Project {
                public_engineering: true,
                allow_deepseek: false,
                repos: vec!["demo/alpha".into()],
                aliases: Vec::new(),
            })
        }

        fn permits(
            &self,
            member: &str,
            project: &str,
            _permission: vessel_intel::Permission,
        ) -> bool {
            member == "alice" && project == "8092-1"
        }

        fn projects(&self) -> Vec<String> {
            vec!["8092-1".into()]
        }

        fn members(&self, project: &str) -> Vec<String> {
            if project == "8092-1" {
                vec!["alice".into()]
            } else {
                Vec::new()
            }
        }

        fn other_project_labels(&self, _project: Option<&str>) -> vessel_intel::Result<Vec<String>> {
            if self
                .block_once
                .compare_exchange(
                    true,
                    false,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                )
                .is_ok()
            {
                if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let (lock, cv) = &*self.release_gate;
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*released {
                    let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                        break;
                    };
                    let (guard, wait_res) = cv
                        .wait_timeout(released, rem)
                        .unwrap_or_else(|e| e.into_inner());
                    released = guard;
                    if wait_res.timed_out() {
                        break;
                    }
                }
            }
            Ok(Vec::new())
        }
    }

    struct ReleaseGateGuard(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
    impl ReleaseGateGuard {
        fn release(&self) {
            let (lock, cv) = &*self.0;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
    }
    impl Drop for ReleaseGateGuard {
        fn drop(&mut self) {
            self.release();
        }
    }

    struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            if let Some(handle) = self.0.take() {
                handle.abort();
            }
        }
    }

    struct CleanupDir(std::path::PathBuf);
    impl Drop for CleanupDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_dir = std::env::temp_dir().join(format!(
        "bridge-egress-head-{}-{uniq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let _cleanup = CleanupDir(tmp_dir.clone());
    let db_path = tmp_dir.join("weekly-head.sqlite");
    let member_token = ["bm_", "headtest0123456789abcdef0123456789"].concat();
    let link_token = ["bvl_", "headtest0123456789abcdef012345678"].concat();

    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let release_gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let release_guard = ReleaseGateGuard(release_gate.clone());
    let access = Arc::new(BlockingWeeklyAccess {
        member_tok: member_token.clone(),
        link_tok: link_token.clone(),
        block_once: std::sync::atomic::AtomicBool::new(false),
        entered_tx: std::sync::Mutex::new(Some(entered_tx)),
        release_gate: release_gate.clone(),
    });
    let db = vessel_intel::Database::open(&db_path).unwrap();
    let intel_app = vessel_intel::App::with_embedded_outbound(
        db,
        access.clone(),
        vessel_intel::Privacy::default(),
        Vec::new(),
        None,
        vessel_intel::Outbound::default(),
    )
    .unwrap();
    let state = EgressGuardState::with_limits(1, 512 * 1024);
    let state_obs = state.clone();
    // Mount the EXACT production middleware stack: `token_domain` inside `egress_guard`.
    let intel_router = vessel_intel::router(intel_app)
        .route_layer(middleware::from_fn(super::super::intel_bridge::token_domain));
    let app = wrap_router(intel_router, state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = AbortOnDrop(Some(tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    })));
    let base = format!("http://{addr}");
    let url = format!("{base}/v1/projects/8092-1/weekly");
    let member_auth = format!("Bearer {member_token}");
    let link_auth = format!("Bearer {link_token}");

    // 1. Production token-domain parity: `bvl_` link token reads `GET /weekly` (200 OK)
    //    but MUST receive `403 Forbidden` on `HEAD /weekly`, releasing the scan slot cleanly.
    let (link_get_st, _, link_get_body) = http_send(
        Request::builder()
            .method(Method::GET)
            .uri(&url)
            .header("authorization", &link_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(link_get_st, StatusCode::OK);
    assert!(!link_get_body.is_empty());

    let (link_head_st, _, _) = http_send(
        Request::builder()
            .method(Method::HEAD)
            .uri(&url)
            .header("authorization", &link_auth)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        link_head_st,
        StatusCode::FORBIDDEN,
        "link token bvl_ must be denied by production token_domain on HEAD /weekly"
    );
    assert_eq!(state_obs.large_scan_slots.available_permits(), 1);

    // 2. Arm deterministic barrier inside `list_weekly`'s `spawn_blocking`, fire `HEAD /weekly`
    //    with `bm_` member token, and wait for explicit signal proving `spawn_blocking` now owns
    //    `LargeResponseHold` BEFORE cancelling Request 1!
    access
        .block_once
        .store(true, std::sync::atomic::Ordering::Release);
    let head1 = tokio::spawn({
        let u = url.clone();
        let a = member_auth.clone();
        async move {
            let _ = http_send(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(u)
                    .header("authorization", a)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        }
    });
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("list_weekly spawn_blocking must signal after taking ownership of LargeResponseHold")
    })
    .await
    .unwrap();
    assert_eq!(
        state_obs.large_scan_slots.available_permits(),
        0,
        "sole large_scan_slots permit must be held while spawn_blocking is running"
    );

    // 3. Abort Request 1 strictly AFTER confirming blocking task took ownership of the quota;
    //    the sole slot MUST stay occupied (0 permits) while blocking task remains parked!
    head1.abort();
    let _ = head1.await;
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(
        state_obs.large_scan_slots.available_permits(),
        0,
        "cancelled production HEAD /weekly must keep LargeResponseHold occupied until spawn_blocking exits"
    );

    // 4. Fire retry `HEAD /v1/projects/8092-1/weekly` while Request 1's blocking task still holds
    //    the slot, confirm it serializes behind Request 1, then release the barrier so Request 2
    //    completes 200 OK with empty body and returns the slot cleanly back to 1!
    let head2 = tokio::spawn({
        let u = url.clone();
        let a = member_auth.clone();
        async move {
            http_send(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(u)
                    .header("authorization", a)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        }
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(
        !head2.is_finished(),
        "retry HEAD must remain serialized while cancelled Request 1 still holds LargeResponseHold"
    );
    release_guard.release();
    let (st2, _, body2) = tokio::time::timeout(Duration::from_secs(3), head2)
        .await
        .expect("retry HEAD must finish once cancelled blocking task exits")
        .unwrap();
    assert_eq!(st2, StatusCode::OK);
    assert!(body2.is_empty(), "HEAD response body must be empty");
    assert_eq!(state_obs.large_scan_slots.available_permits(), 1);

    // Route helper matches large routes for GET/HEAD and excludes POST.
    assert!(is_large_response_route(&Method::HEAD, "/v1/projects/alpha/weekly"));
    assert!(is_large_response_route(&Method::HEAD, "/v1/projects/alpha/handovers"));
    assert!(is_large_response_route(&Method::HEAD, "/v1/projects/alpha/recall/r1"));
    assert!(!is_large_response_route(&Method::POST, "/v1/projects/alpha/weekly"));
}

#[tokio::test]
async fn egress_guard_and_privacy_match_on_plain_text_and_json_unicode_escapes_and_long_jwt_headers() {
    fn b64url_no_pad(input: &[u8]) -> String {
        const TAB: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
        let mut i = 0;
        while i + 3 <= input.len() {
            let v = ((input[i] as u32) << 16)
                | ((input[i + 1] as u32) << 8)
                | (input[i + 2] as u32);
            out.push(TAB[((v >> 18) & 63) as usize] as char);
            out.push(TAB[((v >> 12) & 63) as usize] as char);
            out.push(TAB[((v >> 6) & 63) as usize] as char);
            out.push(TAB[(v & 63) as usize] as char);
            i += 3;
        }
        let rem = input.len() - i;
        if rem == 1 {
            let v = (input[i] as u32) << 16;
            out.push(TAB[((v >> 18) & 63) as usize] as char);
            out.push(TAB[((v >> 12) & 63) as usize] as char);
        } else if rem == 2 {
            let v = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(TAB[((v >> 18) & 63) as usize] as char);
            out.push(TAB[((v >> 12) & 63) as usize] as char);
            out.push(TAB[((v >> 6) & 63) as usize] as char);
        }
        out
    }

    let x5c_hdr = b64url_no_pad(
        format!(
            "{{\"x5c\":[\"{}\"],\"alg\":\"RS256\"}}",
            "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A".repeat(70)
        )
        .as_bytes(),
    );
    assert!(x5c_hdr.len() > 2500);
    let long_jwt = format!("{x5c_hdr}.eyJzdWIiOiIxMjM0In0.sigLong12345678");
    let plain_unquoted = ["note xoxb\\u002d", "123456789012-abcdefghijkl ok"].concat();
    let json_quoted = format!("{{\"msg\":\"{}\"}}", ["xoxb\\u002d", "123456789012-abcdefghijkl"].concat());
    let plain_glpat = ["log glpat\\u002d", "abcdef0123456789ABCD end"].concat();
    let plain_long_jwt = format!("plain {long_jwt} tail");
    let json_long_jwt = format!("{{\"token\":\"{long_jwt}\"}}");
    // Regression (r11 #1 & #2): fullwidth credentials (both plain-text and JSON) and long >2500 B
    // JWT headers padded with >2000 bytes of legal JSON whitespace before/after `{` MUST be
    // blocked identically by BOTH `Privacy::check` AND `egress_guard`!
    let fullwidth_plain = ["note \u{ff58}\u{ff4f}\u{ff58}\u{ff42}\u{ff0d}", "123456789012-abcdefghijkl ok"].concat();
    let fullwidth_json = format!(
        "{{\"msg\":\"{}\"}}",
        ["\u{ff58}\u{ff4f}\u{ff58}\u{ff42}\u{ff0d}", "123456789012-abcdefghijkl"].concat()
    );
    let ws_hdr = b64url_no_pad(
        format!("{}{{\"alg\":\"RS256\"}}", " ".repeat(2000)).as_bytes(),
    );
    assert!(ws_hdr.len() > 2500);
    let ws_long_jwt = format!("plain {ws_hdr}.eyJzdWIiOiIxMjM0In0.sigWs12345678 end");
    // Regression (r12 #1 & #2): fullwidth backslash `\uXXXX` (plain + JSON) and empty-key `""`
    // short & long (>2500 B) JOSE headers blocked identically by BOTH `Privacy` and `egress_guard`!
    let fw_bs_plain = ["note xoxb\u{ff3c}u002d", "123456789012-abcdefghijkl ok"].concat();
    let fw_bs_json = format!(
        "{{\"msg\":\"{}\"}}",
        ["xoxb\u{ff3c}u002d", "123456789012-abcdefghijkl"].concat()
    );
    let empty_key_short_hdr = b64url_no_pad(br#"{"":1,"alg":"HS256"}"#);
    let empty_key_long_hdr = b64url_no_pad(
        format!("{{\"\":\"{}\",\"alg\":\"HS256\"}}", "x".repeat(2100)).as_bytes(),
    );
    assert!(empty_key_long_hdr.len() > 2500);
    let empty_key_short_jwt = format!("plain {empty_key_short_hdr}.eyJzdWIiOiIxIn0.sigShort12345");
    let empty_key_long_jwt = format!("plain {empty_key_long_hdr}.eyJzdWIiOiIxIn0.sigLong123456");
    // Regression (r13 #1 & #2): mixed fullwidth + percent-encoded `\uFF0d` (unescaping yields a new
    // fullwidth hyphen requiring final in-place folding) AND sentence-final 3-part JWS (short & long
    // headers immediately followed by `.`) MUST be blocked identically by `Privacy::check` AND real
    // HTTP 503 `egress_guard`!
    let fw_pct_unesc_plain = [
        "note \u{ff58}\u{ff4f}\u{ff58}\u{ff42}%5cuFF0d",
        "123456789012-abcdefghijkl ok",
    ]
    .concat();
    let fw_pct_unesc_json = format!(
        "{{\"msg\":\"{}\"}}",
        [
            "\u{ff58}\u{ff4f}\u{ff58}\u{ff42}%5cuFF0d",
            "123456789012-abcdefghijkl",
        ]
        .concat()
    );
    let sent_short_hdr = b64url_no_pad(br#"{"alg":"HS256"}"#);
    let sent_short_jws = format!("Please rotate {sent_short_hdr}.eyJzdWIiOiIxIn0.sigSentence12.");
    let sent_long_jws = format!("Please rotate {empty_key_long_hdr}.eyJzdWIiOiIxIn0.sigLongSent34.");
    // Regression (r14 #3): RFC 7515 detached-payload JWS (`header..signature`, empty seg2) in
    // BOTH short and >2500 B long headers blocked identically by `Privacy::check` AND HTTP 503!
    let detached_short_jws = format!("Detached {sent_short_hdr}..sigDetachedShort12.");
    let detached_long_jws = format!("Detached {empty_key_long_hdr}..sigDetachedLong34.");
    let benign_plain = "ordinary log line\\nnext line\\u0020value=42".to_owned();
    let benign_json = "{\"msg\":\"ordinary\\nline\\u0020ok\"}".to_owned();

    let privacy = vessel_intel::Privacy::default();
    for (label, payload, expect_blocked) in [
        ("plain unquoted \\uXXXX", plain_unquoted.as_str(), true),
        ("json quoted \\uXXXX", json_quoted.as_str(), true),
        ("plain unquoted glpat \\uXXXX", plain_glpat.as_str(), true),
        ("plain >2500B x5c JWT", plain_long_jwt.as_str(), true),
        ("json >2500B x5c JWT", json_long_jwt.as_str(), true),
        ("plain fullwidth credential", fullwidth_plain.as_str(), true),
        ("json fullwidth credential", fullwidth_json.as_str(), true),
        ("plain fullwidth backslash \\uXXXX", fw_bs_plain.as_str(), true),
        ("json fullwidth backslash \\uXXXX", fw_bs_json.as_str(), true),
        ("short empty-key JOSE JWT", empty_key_short_jwt.as_str(), true),
        ("long >2500B empty-key JOSE JWT", empty_key_long_jwt.as_str(), true),
        ("plain fullwidth+pct \\uFF0d", fw_pct_unesc_plain.as_str(), true),
        ("json fullwidth+pct \\uFF0d", fw_pct_unesc_json.as_str(), true),
        ("sentence-final short JWS", sent_short_jws.as_str(), true),
        ("sentence-final long JWS", sent_long_jws.as_str(), true),
        ("detached-payload short JWS", detached_short_jws.as_str(), true),
        ("detached-payload long JWS", detached_long_jws.as_str(), true),
        ("plain whitespace-padded >2500B JWT", ws_long_jwt.as_str(), true),
        ("benign plain text", benign_plain.as_str(), false),
        ("benign json", benign_json.as_str(), false),
    ] {
        let priv_blocked = privacy.check(payload, &[]).is_err();
        let egress_blocked = contains_outbound_secret(payload.as_bytes(), &[]);
        assert_eq!(
            priv_blocked, expect_blocked,
            "Privacy verdict mismatch for {label}"
        );
        assert_eq!(
            egress_blocked, expect_blocked,
            "egress_guard verdict mismatch for {label}"
        );
        assert_eq!(
            priv_blocked, egress_blocked,
            "Privacy and egress_guard must agree on {label}"
        );
    }

    // End-to-end HTTP check: plain-text & JSON `\uXXXX`, fullwidth credentials, fullwidth-backslash
    // `\uXXXX`, mixed fullwidth+percent `\uFF0d`, sentence-final & detached-payload JWS, and
    // empty-key long JOSE JWT all trigger 503 through `wrap_router`, while benign passes 200.
    let p_plain = plain_unquoted.clone();
    let p_json = json_quoted.clone();
    let p_fw_plain = fullwidth_plain.clone();
    let p_fw_json = fullwidth_json.clone();
    let p_fw_bs_plain = fw_bs_plain.clone();
    let p_fw_bs_json = fw_bs_json.clone();
    let p_empty_key_long = empty_key_long_jwt.clone();
    let p_fw_pct_plain = fw_pct_unesc_plain.clone();
    let p_fw_pct_json = fw_pct_unesc_json.clone();
    let p_sent_short = sent_short_jws.clone();
    let p_sent_long = sent_long_jws.clone();
    let p_detached_short = detached_short_jws.clone();
    let p_detached_long = detached_long_jws.clone();
    let p_ok = benign_plain.clone();
    let router = Router::new()
        .route(
            "/plain-leak",
            get(move || {
                let s = p_plain.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain")], s) }
            }),
        )
        .route(
            "/json-leak",
            get(move || {
                let s = p_json.clone();
                async move { ([(http::header::CONTENT_TYPE, "application/json")], s) }
            }),
        )
        .route(
            "/fw-plain-leak",
            get(move || {
                let s = p_fw_plain.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], s) }
            }),
        )
        .route(
            "/fw-json-leak",
            get(move || {
                let s = p_fw_json.clone();
                async move { ([(http::header::CONTENT_TYPE, "application/json")], s) }
            }),
        )
        .route(
            "/fw-bs-plain-leak",
            get(move || {
                let s = p_fw_bs_plain.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], s) }
            }),
        )
        .route(
            "/fw-bs-json-leak",
            get(move || {
                let s = p_fw_bs_json.clone();
                async move { ([(http::header::CONTENT_TYPE, "application/json")], s) }
            }),
        )
        .route(
            "/empty-key-long-jwt-leak",
            get(move || {
                let s = p_empty_key_long.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain")], s) }
            }),
        )
        .route(
            "/fw-pct-unesc-plain-leak",
            get(move || {
                let s = p_fw_pct_plain.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], s) }
            }),
        )
        .route(
            "/fw-pct-unesc-json-leak",
            get(move || {
                let s = p_fw_pct_json.clone();
                async move { ([(http::header::CONTENT_TYPE, "application/json")], s) }
            }),
        )
        .route(
            "/sent-short-jws-leak",
            get(move || {
                let s = p_sent_short.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain")], s) }
            }),
        )
        .route(
            "/sent-long-jws-leak",
            get(move || {
                let s = p_sent_long.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain")], s) }
            }),
        )
        .route(
            "/detached-short-jws-leak",
            get(move || {
                let s = p_detached_short.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain")], s) }
            }),
        )
        .route(
            "/detached-long-jws-leak",
            get(move || {
                let s = p_detached_long.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain")], s) }
            }),
        )
        .route(
            "/plain-ok",
            get(move || {
                let s = p_ok.clone();
                async move { ([(http::header::CONTENT_TYPE, "text/plain")], s) }
            }),
        );
    let app = wrap_router(router, EgressGuardState::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    for path in [
        "/plain-leak",
        "/json-leak",
        "/fw-plain-leak",
        "/fw-json-leak",
        "/fw-bs-plain-leak",
        "/fw-bs-json-leak",
        "/empty-key-long-jwt-leak",
        "/fw-pct-unesc-plain-leak",
        "/fw-pct-unesc-json-leak",
        "/sent-short-jws-leak",
        "/sent-long-jws-leak",
        "/detached-short-jws-leak",
        "/detached-long-jws-leak",
    ] {
        let (st, _, _) = http_send(
            Request::builder()
                .uri(format!("{base}{path}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{path} must return 503");
    }

    let (st_ok, _, body_ok) = http_send(
        Request::builder()
            .uri(format!("{base}/plain-ok"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK);
    assert_eq!(body_ok.as_ref(), benign_plain.as_bytes());

    server.abort();
}
