//! Unified Axum outbound secret 503 circuit breaker.
//!
//! Adapted from `wgytcdx / agent-console-oss` (`hub/src/server.mjs`, MIT) and hardened into a
//! single top-level Axum middleware covering `/api/vessel/*`, `/api/vessel/ext/*`,
//! `/api/vessel/join-info`, and merged `/api/intel/*` / `/v1/*`:
//! - Scans application-controlled response headers on EVERY response (including 1xx/204/304/HEAD
//!   and streaming responses); `Set-Cookie` is only permitted when explicitly bound via
//!   `AllowedSetCookie` by trusted login/logout handlers;
//! - Streaming bypass (shared downloads & vessel SSE) requires an explicit crate-private
//!   `TrustedStreamingResponse` response extension (never trusting raw MIME/Disposition headers);
//! - Always buffers and scans `/api/vessel/ext/*` (2 MiB cap) regardless of declared headers;
//! - Scans non-`ext` vessel/intel bodies up to 16 MiB (covering all `200 × 70 KiB` = `13.67 MiB`
//!   native weekly reports enforced by `weekly.rs` with `>= 2.3 MiB` headroom for normal read-only
//!   workflows, legacy items, envelope, and redaction deltas; oversized read-only legacy
//!   projections hit dedicated 503),
//!   decompressing `Content-Encoding: gzip` bounded before scanning and failing closed on unknown
//!   encodings, distinguishing scan-limit overflow from credential circuit breaks;
//! - Uses a priority-bounded dynamic candidate set (<=32 entries, <=8 KiB total) with a
//!   single-pass O(N) 12-byte Bloom + static scanner over raw and `%XX`-decoded views, offloading
//!   gzip/large bodies (>=64 KiB) to `spawn_blocking` so async workers stay responsive;
//! - Token-minting endpoints (`POST /api/members/(token|link-token)`) only exempt the single exact
//!   newly minted `"token"` value bound via `MintedMemberToken` on 2xx responses, scanning all
//!   other merged member-table fields and error responses strictly;
//! - Trips fail-closed to HTTP 503 with fixed JSON (zero original fields/bytes), `no-store`,
//!   `nosniff`, and strict `sandbox` CSP; enforces `sandbox` CSP on SVG responses as well.

use std::{
    io::{Read, Write},
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
};
use bytes::Bytes;
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use http_body_util::BodyExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::plugins::PluginManager;

const PLUGIN_EXT_PREFIX: &str = "/api/vessel/ext/";
const MAX_PLUGIN_SCAN_BYTES: usize = 2 * 1024 * 1024;
/// Covers all `200 × 70 KiB` (`13.67 MiB`) native weekly reports enforced by `weekly.rs`, leaving
/// `>= 2.3 MiB` headroom for normal read-only workflows, legacy items, envelope, and redaction
/// deltas; oversized read-only legacy projections hit dedicated 503.
const MAX_DEFAULT_SCAN_BYTES: usize = 16 * 1024 * 1024;
const OFFLOAD_SCAN_BYTES: usize = 64 * 1024;
const BUFFER_BUDGET_CHUNK_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_LARGE_SCANS: usize = 4;
/// Total peak scan memory budget across concurrent large/gzip scans (accounting for raw +
/// decompressed + unescaped/re-encoded copies).
const MAX_TOTAL_SCAN_BUDGET_BYTES: usize = 64 * 1024 * 1024;
const SCAN_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const MIN_DYNAMIC_SECRET_LEN: usize = 12;
pub(crate) const MAX_DYNAMIC_CANDIDATES: usize = 32;
pub(crate) const MAX_DYNAMIC_TOTAL_BYTES: usize = 8 * 1024;
const MAX_SINGLE_DYNAMIC_CANDIDATE: usize = 2048;

pub(crate) const SANDBOX_CSP: &str = "default-src 'none'; sandbox; frame-ancestors 'none'";
pub(crate) const CIRCUIT_BREAKER_BODY: &str =
    r#"{"ok":false,"error":"响应命中出站凭据熔断，已拦截"}"#;
pub(crate) const SCAN_LIMIT_EXCEEDED_BODY: &str =
    r#"{"ok":false,"error":"响应超出出站安全扫描体积上限，已拦截"}"#;

/// Crate-private response extension bound by `POST /api/members/(token|link-token)` on 2xx success
/// so ONLY the exact newly minted `"token"` value is exempted while all other fields remain scanned.
#[derive(Clone, Debug)]
pub(crate) struct MintedMemberToken(pub(crate) String);

/// Crate-private response extension bound by trusted login/logout handlers so ONLY that exact
/// single `Set-Cookie` header value is allowed out of the egress guard.
#[derive(Clone, Debug)]
pub(crate) struct AllowedSetCookie(pub(crate) String);

/// Crate-private response extension bound ONLY by trusted streaming handlers (`shared.rs` downloads
/// and `vessel-intel` link SSE) to authorize streaming passthrough without buffering to EOF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrustedStreamingResponse {
    SharedDownload,
    VesselSse,
}

#[derive(Clone)]
pub(crate) struct EgressGuardState {
    plugins: Option<Arc<PluginManager>>,
    large_scan_slots: Arc<Semaphore>,
    buffer_budget: Arc<Semaphore>,
    total_budget_chunks: u32,
}

impl Default for EgressGuardState {
    fn default() -> Self {
        let total_chunks = (MAX_TOTAL_SCAN_BUDGET_BYTES / BUFFER_BUDGET_CHUNK_BYTES) as u32;
        Self {
            plugins: None,
            large_scan_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_LARGE_SCANS)),
            buffer_budget: Arc::new(Semaphore::new(total_chunks as usize)),
            total_budget_chunks: total_chunks,
        }
    }
}

impl EgressGuardState {
    pub(crate) fn new(plugins: Arc<PluginManager>) -> Self {
        Self {
            plugins: Some(plugins),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn without_plugins() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_limits(large_scan_slots: usize, max_total_buffered_bytes: usize) -> Self {
        let chunks = (max_total_buffered_bytes / BUFFER_BUDGET_CHUNK_BYTES).max(1) as u32;
        Self {
            plugins: None,
            large_scan_slots: Arc::new(Semaphore::new(large_scan_slots.max(1))),
            buffer_budget: Arc::new(Semaphore::new(chunks as usize)),
            total_budget_chunks: chunks,
        }
    }
}

/// Wraps a top-level vessel/intel `Router` with the unified outbound 503 circuit breaker.
pub(crate) fn wrap_router(router: Router, state: EgressGuardState) -> Router {
    router.layer(middleware::from_fn_with_state(state, egress_guard_middleware))
}

pub(crate) struct UnsizedEmptyBody;

impl http_body::Body for UnsizedEmptyBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Ready(None)
    }
}

fn circuit_breaker_response() -> Response {
    fixed_503_response(CIRCUIT_BREAKER_BODY)
}

pub(crate) fn scan_limit_exceeded_response() -> Response {
    fixed_503_response(SCAN_LIMIT_EXCEEDED_BODY)
}

fn fixed_503_response(body: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::SERVICE_UNAVAILABLE)
        .header("content-type", "application/json; charset=utf-8")
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .header("content-security-policy", SANDBOX_CSP)
        .body(Body::from(body))
        .expect("static 503 egress guard response")
}

fn is_large_response_route(method: &Method, path: &str) -> bool {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return false;
    }
    let trimmed = path.trim_end_matches('/');
    let segs: Vec<&str> = trimmed.split('/').collect();
    match segs.as_slice() {
        ["", "v1", "projects", p, "weekly"] if !p.is_empty() => true,
        ["", "v1", "projects", p, "handovers"] if !p.is_empty() => true,
        ["", "v1", "projects", p, "handovers", id] if !p.is_empty() && !id.is_empty() => true,
        ["", "v1", "projects", p, "recall", id] if !p.is_empty() && !id.is_empty() => true,
        _ => false,
    }
}

pub(crate) async fn egress_guard_middleware(
    State(state): State<EgressGuardState>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_owned();
    let method = req.method().clone();
    let is_plugin_ext = path.starts_with(PLUGIN_EXT_PREFIX);
    let is_token_mint_route = method == Method::POST
        && matches!(path.as_str(), "/api/members/token" | "/api/members/link-token");

    let (auth_secrets, primary_cookies, other_cookies) = extract_request_secrets(req.headers());
    // For known multi-megabyte GET/HEAD JSON routes (weekly/handovers/recall), acquire the
    // large-scan slot and memory budget BEFORE invoking the downstream handler, and attach a
    // cloned Arc hold to request extensions so downstream `spawn_blocking` tasks keep the slot
    // held until exit even if the outer HTTP request future is cancelled.
    // For mutating routes (POST/PUT/PATCH/DELETE), NEVER acquire a scan slot before the handler
    // finishes reading & validating the request body (preventing slow/stalled clients from
    // pinning scan slots!). Instead inject a lightweight `LargeResponseReserver` callback so
    // handlers whose response may reach >=64 KiB reserve quota AFTER body validation and BEFORE
    // committing disk/DB writes, then return the `LargeResponseHold` via response extensions.
    let pre_reservation = if is_large_response_route(&method, &path) {
        match reserve_large_scan(&state, BodyEncoding::Identity, None, MAX_DEFAULT_SCAN_BYTES, 0)
            .await
        {
            Ok(resv) => {
                let eff = resv.effective_limit;
                let shared = Arc::new(resv);
                req.extensions_mut().insert(vessel_intel::LargeResponseHold::new(
                    Arc::clone(&shared) as Arc<dyn std::any::Any + Send + Sync>,
                    eff,
                ));
                Some(shared)
            }
            Err(err) => return err.into_response(),
        }
    } else {
        if !matches!(method, Method::GET | Method::HEAD) {
            let st_for_reserver = state.clone();
            req.extensions_mut()
                .insert(vessel_intel::LargeResponseReserver(Arc::new(
                    move |min_required_bytes: usize| {
                        let st = st_for_reserver.clone();
                        Box::pin(async move {
                            let target = min_required_bytes.max(OFFLOAD_SCAN_BYTES);
                            let resv = reserve_large_scan(
                                &st,
                                BodyEncoding::Identity,
                                Some(target),
                                MAX_DEFAULT_SCAN_BYTES,
                                0,
                            )
                            .await
                            .map_err(BodyReadError::into_response)?;
                            if min_required_bytes > resv.effective_limit {
                                return Err(scan_limit_exceeded_response());
                            }
                            let eff = resv.effective_limit;
                            Ok(vessel_intel::LargeResponseHold::new(
                                Arc::new(resv) as Arc<dyn std::any::Any + Send + Sync>,
                                eff,
                            ))
                        })
                    },
                )));
            let plugins_for_checker = state.plugins.clone();
            let auth_for_checker = auth_secrets.clone();
            let primary_for_checker = primary_cookies.clone();
            let other_for_checker = other_cookies.clone();
            req.extensions_mut()
                .insert(vessel_intel::EgressSafetyChecker(Arc::new(
                    move |resp_headers: &HeaderMap, bytes: &[u8]| {
                        let plugin_tokens = plugins_for_checker
                            .as_ref()
                            .map(|plugins| plugins.active_runtime_tokens())
                            .unwrap_or_default();
                        let dynamic_tokens = bound_dynamic_candidates(
                            plugin_tokens,
                            auth_for_checker.clone(),
                            primary_for_checker.clone(),
                            other_for_checker.clone(),
                        );
                        let matcher = DynamicMatcher::new(&dynamic_tokens);
                        !headers_contain_outbound_secret(resp_headers, &matcher, None)
                            && !scan_with_percent_decoding(bytes, &matcher)
                    },
                )));
        }
        None
    };
    let resp = next.run(req).await;

    let plugin_tokens = state
        .plugins
        .as_ref()
        .map(|plugins| plugins.active_runtime_tokens())
        .unwrap_or_default();
    let dynamic_tokens =
        bound_dynamic_candidates(plugin_tokens, auth_secrets, primary_cookies, other_cookies);
    let matcher = DynamicMatcher::new(&dynamic_tokens);

    let (mut parts, body) = resp.into_parts();
    let handler_reservation = parts
        .extensions
        .remove::<vessel_intel::LargeResponseHold>()
        .and_then(|hold| hold.guard.downcast::<LargeScanReservation>().ok());
    let pre_reservation = pre_reservation.or(handler_reservation);
    let allowed_set_cookie = parts
        .extensions
        .remove::<AllowedSetCookie>()
        .map(|ext| ext.0);
    let trusted_stream = parts.extensions.remove::<TrustedStreamingResponse>();
    let minted_token = if is_token_mint_route && parts.status.is_success() {
        parts
            .extensions
            .remove::<MintedMemberToken>()
            .map(|ext| ext.0)
    } else {
        parts.extensions.remove::<MintedMemberToken>();
        None
    };

    // Always inspect application-controlled response headers BEFORE any early return
    // (including 1xx/204/304/HEAD and trusted streaming responses).
    if headers_contain_outbound_secret(&parts.headers, &matcher, allowed_set_cookie.as_deref()) {
        return circuit_breaker_response();
    }

    let status = parts.status;
    if status.is_informational()
        || matches!(status, StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED)
        || method == Method::HEAD
    {
        // `GET` re-compresses verified gzip payloads with a clean header & fast compression,
        // so omit any raw `Content-Length` on `HEAD` gzip responses rather than disagreeing.
        // Return an unsized empty body so Hyper does not synthesize `Content-Length: 0`.
        if method == Method::HEAD
            && matches!(parse_content_encoding(&parts.headers), Ok(BodyEncoding::Gzip))
        {
            parts.headers.remove(http::header::CONTENT_LENGTH);
            apply_svg_sandbox(&mut parts.headers);
            return Response::from_parts(parts, Body::new(UnsizedEmptyBody));
        }
        apply_svg_sandbox(&mut parts.headers);
        return Response::from_parts(parts, body);
    }

    if !is_plugin_ext
        && trusted_stream.is_some_and(|kind| trusted_stream_matches_headers(kind, &parts.headers))
    {
        return Response::from_parts(parts, body);
    }

    let encoding = match parse_content_encoding(&parts.headers) {
        Ok(enc) => enc,
        Err(()) => return circuit_breaker_response(),
    };

    let limit = if is_plugin_ext {
        MAX_PLUGIN_SCAN_BYTES
    } else {
        MAX_DEFAULT_SCAN_BYTES
    };
    let declared_len = parse_declared_content_length(&parts.headers);
    if declared_len.is_some_and(|len| len > limit) {
        return scan_limit_exceeded_response();
    }

    let (bytes, reservation) = match read_bounded_body(
        body,
        encoding,
        declared_len,
        limit,
        &state,
        pre_reservation,
    )
    .await
    {
        Ok(pair) => pair,
        Err(err) => return err.into_response(),
    };

    let scan_outcome = if let Some(resv) = reservation {
        let scan_limit = resv.effective_limit;
        match tokio::task::spawn_blocking(move || {
            let _resv = resv;
            let owned_matcher = DynamicMatcher::new(&dynamic_tokens);
            scan_body_payload(
                bytes,
                encoding,
                scan_limit,
                &owned_matcher,
                &dynamic_tokens,
                minted_token.as_deref(),
            )
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => BodyScanOutcome::CircuitBreaker,
        }
    } else {
        scan_body_payload(
            bytes,
            encoding,
            limit,
            &matcher,
            &dynamic_tokens,
            minted_token.as_deref(),
        )
    };

    match scan_outcome {
        BodyScanOutcome::CleanIdentity(clean_bytes) => {
            apply_svg_sandbox(&mut parts.headers);
            Response::from_parts(parts, Body::from(clean_bytes))
        }
        BodyScanOutcome::CleanReencoded(clean_gz) => {
            apply_svg_sandbox(&mut parts.headers);
            parts.headers.remove(http::header::CONTENT_LENGTH);
            if let Ok(len_val) = HeaderValue::from_str(&clean_gz.len().to_string()) {
                parts.headers.insert(http::header::CONTENT_LENGTH, len_val);
            }
            Response::from_parts(parts, Body::from(clean_gz))
        }
        BodyScanOutcome::CircuitBreaker => circuit_breaker_response(),
        BodyScanOutcome::ScanLimitExceeded => scan_limit_exceeded_response(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyEncoding {
    Identity,
    Gzip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyReadError {
    TooLarge,
    BudgetExhausted,
    Stream,
}

impl BodyReadError {
    fn into_response(self) -> Response {
        match self {
            Self::TooLarge => scan_limit_exceeded_response(),
            Self::BudgetExhausted => {
                let mut response = fixed_503_response(r#"{"ok":false,"error":"出站扫描繁忙，请重试"}"#);
                response.headers_mut().insert(http::header::RETRY_AFTER, HeaderValue::from_static("1"));
                response
            }
            Self::Stream => circuit_breaker_response(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BodyScanOutcome {
    CleanIdentity(Bytes),
    CleanReencoded(Bytes),
    CircuitBreaker,
    ScanLimitExceeded,
}

/// Single-shot upfront reservation for a large or gzip scan (one concurrency slot + full worst-case
/// peak memory budget covering raw + decompressed + unescaped/re-encoded copies). Never acquired
/// incrementally while holding partial permits, so multi-stream deadlocks are impossible.
struct LargeScanReservation {
    _slot: OwnedSemaphorePermit,
    _budget: OwnedSemaphorePermit,
    effective_limit: usize,
}

fn parse_declared_content_length(headers: &HeaderMap) -> Option<usize> {
    let mut iter = headers.get_all(http::header::CONTENT_LENGTH).iter();
    let first = iter.next()?.to_str().ok()?.trim().parse::<usize>().ok()?;
    if iter.next().is_some() {
        return None;
    }
    Some(first)
}

async fn reserve_large_scan(
    state: &EgressGuardState,
    encoding: BodyEncoding,
    declared_len: Option<usize>,
    limit: usize,
    already_buffered: usize,
) -> Result<LargeScanReservation, BodyReadError> {
    let slot = tokio::time::timeout(
        SCAN_ACQUIRE_TIMEOUT,
        state.large_scan_slots.clone().acquire_owned(),
    )
    .await
    .map_err(|_| BodyReadError::BudgetExhausted)?
    .map_err(|_| BodyReadError::BudgetExhausted)?;

    let total_budget_bytes = (state.total_budget_chunks as usize) * BUFFER_BUDGET_CHUNK_BYTES;
    // Peak memory multiplier accounts for:
    // - Identity: raw body + unescaped/percent-decoded scan copy (2x).
    // - Gzip: compressed raw body + decompressed plaintext + unescaped/re-encoded copy (3x).
    let (peak_bytes, effective_limit) = match encoding {
        BodyEncoding::Identity => {
            let max_eff = (total_budget_bytes / 2).max(OFFLOAD_SCAN_BYTES);
            let target_len = declared_len
                .map(|n| n.max(already_buffered))
                .unwrap_or(limit)
                .min(limit);
            let eff = target_len.min(max_eff);
            if already_buffered > eff || declared_len.is_some_and(|n| n > eff) {
                return Err(BodyReadError::TooLarge);
            }
            (eff.saturating_mul(2), eff)
        }
        BodyEncoding::Gzip => {
            let max_eff = (total_budget_bytes / 3).max(OFFLOAD_SCAN_BYTES);
            let eff = limit.min(max_eff);
            if already_buffered > eff || declared_len.is_some_and(|n| n > eff) {
                return Err(BodyReadError::TooLarge);
            }
            let raw_est = declared_len.unwrap_or(eff).min(eff);
            (raw_est.saturating_add(eff.saturating_mul(2)), eff)
        }
    };

    let needed_chunks = (peak_bytes.div_ceil(BUFFER_BUDGET_CHUNK_BYTES) as u32)
        .clamp(1, state.total_budget_chunks);
    let budget = tokio::time::timeout(
        SCAN_ACQUIRE_TIMEOUT,
        state.buffer_budget.clone().acquire_many_owned(needed_chunks),
    )
    .await
    .map_err(|_| BodyReadError::BudgetExhausted)?
    .map_err(|_| BodyReadError::BudgetExhausted)?;

    Ok(LargeScanReservation {
        _slot: slot,
        _budget: budget,
        effective_limit,
    })
}

async fn read_bounded_body(
    mut body: Body,
    encoding: BodyEncoding,
    declared_len: Option<usize>,
    limit: usize,
    state: &EgressGuardState,
    pre_reservation: Option<Arc<LargeScanReservation>>,
) -> Result<(Bytes, Option<Arc<LargeScanReservation>>), BodyReadError> {
    // Combine `Content-Length` with `http_body::Body::size_hint().exact()` so ordinary small
    // Axum `Json(...)`/`String`/`Bytes` responses (which have no `Content-Length` header yet in
    // middleware) take the fast non-slot path instead of contending for `large_scan_slots`.
    let exact_len = declared_len.or_else(|| {
        http_body::Body::size_hint(&body)
            .exact()
            .and_then(|n| usize::try_from(n).ok())
    });
    if exact_len.is_some_and(|len| len > limit) {
        return Err(BodyReadError::TooLarge);
    }

    // Acquire upfront slot + full worst-case peak budget BEFORE reading even the first frame for:
    // - any gzip response,
    // - any unknown-length stream (`exact_len.is_none()`), or
    // - any response with `exact_len >= OFFLOAD_SCAN_BYTES`.
    // Only small fixed-length non-gzip responses (`exact_len < OFFLOAD_SCAN_BYTES`) bypass global slots.
    let reservation = match (pre_reservation, encoding) {
        (Some(resv), BodyEncoding::Identity) => {
            if exact_len.is_some_and(|len| len > resv.effective_limit) {
                return Err(BodyReadError::TooLarge);
            }
            if exact_len.is_some_and(|len| len < OFFLOAD_SCAN_BYTES) {
                drop(resv);
                None
            } else {
                Some(resv)
            }
        }
        (Some(resv), BodyEncoding::Gzip) => {
            // Drop pre-acquired 2x identity reservation BEFORE requesting the 3x gzip budget
            // so concurrent gzip responses can never deadlock holding partial permits.
            drop(resv);
            Some(Arc::new(
                reserve_large_scan(state, BodyEncoding::Gzip, exact_len, limit, 0).await?,
            ))
        }
        (None, _) => {
            if encoding == BodyEncoding::Gzip
                || exact_len.is_none()
                || exact_len.is_some_and(|len| len >= OFFLOAD_SCAN_BYTES)
            {
                Some(Arc::new(
                    reserve_large_scan(state, encoding, exact_len, limit, 0).await?,
                ))
            } else {
                None
            }
        }
    };

    let base_limit = reservation
        .as_ref()
        .map_or(limit, |resv| resv.effective_limit);
    // When bypassing global scan slots based on `exact_len`, fail closed if actual frames ever
    // exceed `exact_len` so a misbehaving body can never slip > OFFLOAD_SCAN_BYTES past the quota.
    let effective_limit = if reservation.is_none() {
        exact_len.map_or(base_limit, |exp| base_limit.min(exp))
    } else {
        base_limit
    };
    let mut single_frame: Option<Bytes> = None;
    let mut buf: Vec<u8> = Vec::new();

    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|_| BodyReadError::Stream)?;
        if let Ok(data) = frame.into_data() {
            if data.is_empty() {
                continue;
            }
            // Zero-copy fast path when the entire body arrives in a single `Bytes` frame:
            // avoids duplicating handler-generated single-frame buffers into a second `Vec`.
            if buf.is_empty() && single_frame.is_none() {
                if data.len() > effective_limit {
                    return Err(BodyReadError::TooLarge);
                }
                single_frame = Some(data);
                continue;
            }
            if let Some(first) = single_frame.take() {
                let next_len = first.len().saturating_add(data.len());
                if next_len > effective_limit {
                    return Err(BodyReadError::TooLarge);
                }
                let initial_cap = exact_len
                    .map(|d| d.max(next_len).min(effective_limit))
                    .unwrap_or_else(|| next_len.min(effective_limit));
                buf = Vec::with_capacity(initial_cap);
                buf.extend_from_slice(&first);
                drop(first);
                buf.extend_from_slice(&data);
                continue;
            }
            let next_len = buf.len().saturating_add(data.len());
            if next_len > effective_limit {
                return Err(BodyReadError::TooLarge);
            }
            if buf.capacity() < next_len {
                let desired = buf
                    .capacity()
                    .saturating_mul(2)
                    .max(next_len)
                    .min(effective_limit);
                buf.reserve_exact(desired - buf.len());
            }
            buf.extend_from_slice(&data);
        }
    }
    let out = match single_frame {
        Some(bytes) => bytes,
        None => Bytes::from(buf),
    };
    Ok((out, reservation))
}

fn parse_content_encoding(headers: &HeaderMap) -> Result<BodyEncoding, ()> {
    let mut encodings = Vec::new();
    for val in headers.get_all(http::header::CONTENT_ENCODING) {
        let raw = val.to_str().map_err(|_| ())?;
        for part in raw.split(',') {
            let enc = part.trim().to_ascii_lowercase();
            if enc.is_empty() || enc == "identity" {
                continue;
            }
            encodings.push(enc);
        }
    }
    match encodings.as_slice() {
        [] => Ok(BodyEncoding::Identity),
        [single] if single == "gzip" || single == "x-gzip" => Ok(BodyEncoding::Gzip),
        _ => Err(()),
    }
}

fn decompress_gzip_bounded(raw: &[u8], limit: usize) -> Result<Vec<u8>, BodyScanOutcome> {
    if raw.is_empty() {
        return Err(BodyScanOutcome::CircuitBreaker);
    }
    let cap = limit.saturating_add(1);
    let mut decoder = MultiGzDecoder::new(raw);
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let read = decoder
            .read(&mut chunk)
            .map_err(|_| BodyScanOutcome::CircuitBreaker)?;
        if read == 0 {
            break;
        }
        let next_len = out.len().saturating_add(read);
        if next_len > limit {
            return Err(BodyScanOutcome::ScanLimitExceeded);
        }
        if out.capacity() < next_len {
            let desired = out.capacity().saturating_mul(2).max(next_len).min(cap);
            out.reserve_exact(desired - out.len());
        }
        out.extend_from_slice(&chunk[..read]);
    }
    Ok(out)
}

fn reencode_clean_gzip(plaintext: &[u8]) -> Result<Bytes, BodyScanOutcome> {
    // Re-compressing verified plaintext with an empty gzip header guarantees that untrusted
    // gzip member metadata (FNAME, FCOMMENT, FEXTRA) can never bypass scanning or leak out.
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(plaintext)
        .map_err(|_| BodyScanOutcome::CircuitBreaker)?;
    let compressed = encoder
        .finish()
        .map_err(|_| BodyScanOutcome::CircuitBreaker)?;
    Ok(Bytes::from(compressed))
}

fn scan_body_payload(
    raw: Bytes,
    encoding: BodyEncoding,
    limit: usize,
    matcher: &DynamicMatcher<'_>,
    dynamic_tokens: &[String],
    minted_token: Option<&str>,
) -> BodyScanOutcome {
    match encoding {
        BodyEncoding::Identity => {
            let leaked = if let Some(minted) = minted_token
                && let Some(masked) = mask_exact_minted_token_once(&raw, minted, dynamic_tokens)
            {
                let res = scan_with_percent_decoding(&masked, matcher);
                drop(masked);
                res
            } else {
                scan_with_percent_decoding(&raw, matcher)
            };
            if leaked {
                BodyScanOutcome::CircuitBreaker
            } else {
                BodyScanOutcome::CleanIdentity(raw)
            }
        }
        BodyEncoding::Gzip => {
            let decoded_buf = match decompress_gzip_bounded(&raw, limit) {
                Ok(out) => out,
                Err(outcome) => return outcome,
            };
            // Release compressed raw buffer IMMEDIATELY after decompression so peak simultaneous
            // live memory stays strictly bounded (`<= max(raw + plain, 2 * plain)`).
            drop(raw);

            let leaked = if let Some(minted) = minted_token
                && let Some(masked) =
                    mask_exact_minted_token_once(&decoded_buf, minted, dynamic_tokens)
            {
                let res = scan_with_percent_decoding(&masked, matcher);
                drop(masked);
                res
            } else {
                scan_with_percent_decoding(&decoded_buf, matcher)
            };
            if leaked {
                return BodyScanOutcome::CircuitBreaker;
            }

            let reencoded = reencode_clean_gzip(&decoded_buf);
            drop(decoded_buf);
            match reencoded {
                Ok(clean) => BodyScanOutcome::CleanReencoded(clean),
                Err(outcome) => outcome,
            }
        }
    }
}

/// Exempts ONLY the single exact newly minted `"token"` value on a verified JSON object response
/// from `POST /api/members/(token|link-token)`. Any other field, duplicate JSON key, error body,
/// caller request credential, or runtime `bvp_` token remains untouched in the raw bytes and is
/// scanned strictly.
fn mask_exact_minted_token_once(
    plaintext: &[u8],
    minted: &str,
    dynamic_tokens: &[String],
) -> Option<Vec<u8>> {
    if minted.len() < MIN_DYNAMIC_SECRET_LEN
        || !(minted.starts_with("bm_") || minted.starts_with("bvl_"))
    {
        return None;
    }
    if dynamic_tokens.iter().any(|existing| existing == minted) {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_slice(plaintext).ok()?;
    let obj = parsed.as_object()?;
    if obj.get("token").and_then(serde_json::Value::as_str) != Some(minted) {
        return None;
    }
    // Locate the exact `"token":"<minted>"` or `"token": "<minted>"` span in raw JSON bytes and
    // mask ONLY that single value occurrence so any duplicate key or echoed copy elsewhere still trips.
    let needle_compact = format!("\"token\":\"{minted}\"");
    let needle_spaced = format!("\"token\": \"{minted}\"");
    let (match_start, prefix_len) = if let Some(pos) = find_first_subslice(plaintext, needle_compact.as_bytes()) {
        (pos, "\"token\":\"".len())
    } else if let Some(pos) = find_first_subslice(plaintext, needle_spaced.as_bytes()) {
        (pos, "\"token\": \"".len())
    } else {
        return None;
    };
    let val_start = match_start + prefix_len;
    let val_end = val_start + minted.len();
    let mut masked = Vec::with_capacity(plaintext.len());
    masked.extend_from_slice(&plaintext[..val_start]);
    masked.extend_from_slice(b"[MINTED_EXEMPT]");
    masked.extend_from_slice(&plaintext[val_end..]);
    Some(masked)
}

fn find_first_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn trusted_stream_matches_headers(kind: TrustedStreamingResponse, headers: &HeaderMap) -> bool {
    match kind {
        TrustedStreamingResponse::VesselSse => is_sse(headers),
        TrustedStreamingResponse::SharedDownload => is_shared_attachment_download(headers),
    }
}

fn headers_contain_outbound_secret(
    headers: &HeaderMap,
    matcher: &DynamicMatcher<'_>,
    allowed_set_cookie: Option<&str>,
) -> bool {
    let mut allowed_cookie_used = false;
    for (name, value) in headers.iter() {
        let raw = value.as_bytes();
        if *name == http::header::SET_COOKIE {
            if !allowed_cookie_used
                && let Some(expected) = allowed_set_cookie
                && raw == expected.as_bytes()
            {
                allowed_cookie_used = true;
                continue;
            }
            return true;
        }
        if matches!(
            *name,
            http::header::AUTHORIZATION
                | http::header::PROXY_AUTHORIZATION
                | http::header::COOKIE
        ) {
            if !raw.is_empty() {
                return true;
            }
            continue;
        }
        if !raw.is_empty() && scan_with_percent_decoding(raw, matcher) {
            return true;
        }
    }
    false
}

fn apply_svg_sandbox(headers: &mut HeaderMap) {
    if is_svg(headers) {
        headers.insert(
            http::header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(SANDBOX_CSP),
        );
        headers.insert(
            http::header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
    }
}

fn media_type(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(str::trim)
}

fn is_sse(headers: &HeaderMap) -> bool {
    media_type(headers).is_some_and(|mt| mt.eq_ignore_ascii_case("text/event-stream"))
}

fn is_svg(headers: &HeaderMap) -> bool {
    media_type(headers).is_some_and(|mt| mt.eq_ignore_ascii_case("image/svg+xml"))
}

fn is_shared_attachment_download(headers: &HeaderMap) -> bool {
    let octet = media_type(headers)
        .is_some_and(|mt| mt.eq_ignore_ascii_case("application/octet-stream"));
    if !octet {
        return false;
    }
    headers
        .get(http::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(str::trim)
        .is_some_and(|disp| disp.eq_ignore_ascii_case("attachment"))
}

fn extract_request_secrets(headers: &HeaderMap) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut auth = Vec::new();
    for val in headers.get_all(http::header::AUTHORIZATION) {
        if let Ok(raw) = val.to_str() {
            let trimmed = raw.trim();
            if trimmed.len() >= MIN_DYNAMIC_SECRET_LEN {
                auth.push(trimmed.to_owned());
            }
            if let Some((_, tok)) = trimmed.split_once(char::is_whitespace) {
                let tok = tok.trim();
                if tok.len() >= MIN_DYNAMIC_SECRET_LEN {
                    auth.push(tok.to_owned());
                }
            }
        }
    }
    let mut primary_cookies = Vec::new();
    let mut other_cookies = Vec::new();
    for val in headers.get_all(http::header::COOKIE) {
        if let Ok(raw) = val.to_str() {
            for pair in raw.split(';') {
                if let Some((k, v)) = pair.split_once('=') {
                    let k = k.trim();
                    let v = v.trim().trim_matches('"');
                    if v.len() >= MIN_DYNAMIC_SECRET_LEN {
                        if k.eq_ignore_ascii_case("bridge_member")
                            || k.eq_ignore_ascii_case("bridge_session")
                        {
                            primary_cookies.push(v.to_owned());
                        } else {
                            other_cookies.push(v.to_owned());
                        }
                    }
                }
            }
        }
    }
    (auth, primary_cookies, other_cookies)
}

/// Bounds dynamic candidates to `<= MAX_DYNAMIC_CANDIDATES` and `<= MAX_DYNAMIC_TOTAL_BYTES`,
/// preserving priority: live runtime plugin tokens > Authorization headers > Bridge session cookies > other cookies.
pub(crate) fn bound_dynamic_candidates(
    plugin_tokens: Vec<String>,
    auth_secrets: Vec<String>,
    primary_cookies: Vec<String>,
    other_cookies: Vec<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut total_bytes = 0usize;
    for group in [plugin_tokens, auth_secrets, primary_cookies, other_cookies] {
        for cand in group {
            let len = cand.len();
            if !(MIN_DYNAMIC_SECRET_LEN..=MAX_SINGLE_DYNAMIC_CANDIDATE).contains(&len) {
                continue;
            }
            if out.iter().any(|existing: &String| existing == &cand) {
                continue;
            }
            if out.len() >= MAX_DYNAMIC_CANDIDATES
                || total_bytes.saturating_add(len) > MAX_DYNAMIC_TOTAL_BYTES
            {
                continue;
            }
            total_bytes += len;
            out.push(cand);
        }
    }
    out
}

/// Single-pass O(N) multi-pattern matcher for bounded dynamic secrets (`len >= 12`).
/// Uses a 2048-bit (256-byte) cache-resident Bloom filter keyed on the first 12 bytes so ordinary
/// bytes pay only a few register operations regardless of candidate count (<= 32).
struct DynamicEntry<'a> {
    k0: u64,
    k1: u32,
    bytes: &'a [u8],
}

struct DynamicMatcher<'a> {
    bloom: [u64; 32],
    entries: Vec<DynamicEntry<'a>>,
}

impl<'a> DynamicMatcher<'a> {
    fn new(candidates: &'a [String]) -> Self {
        let mut bloom = [0u64; 32];
        let mut entries = Vec::with_capacity(candidates.len().min(MAX_DYNAMIC_CANDIDATES));
        let mut total_bytes = 0usize;
        for cand in candidates {
            let b = cand.as_bytes();
            if !(MIN_DYNAMIC_SECRET_LEN..=MAX_SINGLE_DYNAMIC_CANDIDATE).contains(&b.len()) {
                continue;
            }
            if entries.len() >= MAX_DYNAMIC_CANDIDATES
                || total_bytes.saturating_add(b.len()) > MAX_DYNAMIC_TOTAL_BYTES
            {
                break;
            }
            let k0 = read_u64_le(b, 0);
            let k1 = read_u32_le(b, 8);
            let h = mix12(k0, k1) & 2047;
            bloom[h >> 6] |= 1u64 << (h & 63);
            total_bytes += b.len();
            entries.push(DynamicEntry { k0, k1, bytes: b });
        }
        Self { bloom, entries }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    fn matches_at(&self, haystack: &[u8], i: usize) -> bool {
        if self.entries.is_empty() || i + MIN_DYNAMIC_SECRET_LEN > haystack.len() {
            return false;
        }
        let w0 = read_u64_le(haystack, i);
        let w1 = read_u32_le(haystack, i + 8);
        let h = mix12(w0, w1) & 2047;
        if (self.bloom[h >> 6] & (1u64 << (h & 63))) == 0 {
            return false;
        }
        for entry in &self.entries {
            if entry.k0 == w0 && entry.k1 == w1 && haystack[i..].starts_with(entry.bytes) {
                return true;
            }
        }
        false
    }
}

#[inline]
fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
    let chunk: [u8; 8] = bytes[offset..offset + 8].try_into().unwrap();
    u64::from_le_bytes(chunk)
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    let chunk: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
    u32::from_le_bytes(chunk)
}

#[inline]
fn mix12(k0: u64, k1: u32) -> usize {
    let v = (k0 ^ ((k1 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)))
        .wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((v ^ (v >> 31)) as usize) & 2047
}

/// Deterministic linear-time (zero-backtracking) outbound secret scanner over raw and
/// percent-decoded (`%XX`, up to 2 passes) views of `body`.
#[cfg(test)]
pub(crate) fn contains_outbound_secret(body: &[u8], dynamic_tokens: &[String]) -> bool {
    let matcher = DynamicMatcher::new(dynamic_tokens);
    scan_with_percent_decoding(body, &matcher)
}

/// Scans raw, 1x/2x percent-decoded, and bounded backslash/JSON-unescaped + 1x/2x percent-decoded
/// views via the shared `vessel_intel::scan_outbound_views` helper (single source of truth with
/// `vessel_intel::Privacy`, covering both JSON and plain-text responses with at most one
/// `<= body.len()` intermediate buffer live at any instant).
fn scan_with_percent_decoding(body: &[u8], matcher: &DynamicMatcher<'_>) -> bool {
    vessel_intel::scan_outbound_views(body, |view| scan_single_view(view, matcher))
}

fn scan_single_view(bytes: &[u8], matcher: &DynamicMatcher<'_>) -> bool {
    // Single-pass linear scan covering BOTH bounded dynamic multi-pattern tokens AND the shared
    // static credential rules (`vessel_intel::acl::scan_static_credential_at`) in O(N) with zero
    // backtracking.
    let n = bytes.len();
    let has_dyn = !matcher.is_empty();
    let mut i = 0;
    while i < n {
        if has_dyn && matcher.matches_at(bytes, i) {
            return true;
        }
        if vessel_intel::scan_static_credential_at(bytes, i) {
            return true;
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests;
