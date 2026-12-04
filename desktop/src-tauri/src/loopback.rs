use crate::{random_token, terminal::Terminals};
use axum::{
    Json, Router,
    body::{Body, HttpBody},
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;
use std::{
    future::poll_fn,
    io,
    net::{Ipv4Addr, TcpListener},
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

pub(crate) const MAX_REQUEST_BYTES: usize = 8192;
pub(crate) const MAX_MCP_REQUEST_BYTES: usize = 32 * 1024;
const MAX_HEADERS_BYTES: usize = 8192;
const MAX_IN_FLIGHT: usize = 16;
pub(crate) const MAX_MCP_IN_FLIGHT: usize = 4;
const REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Serialize)]
pub struct ControlInfo {
    pub address: String,
    pub token: String,
}

#[derive(Clone)]
struct Control {
    info: ControlInfo,
    terminals: Arc<Terminals>,
    on_stop: Arc<dyn Fn(Option<u32>) + Send + Sync>,
}

pub struct Loopback {
    listener: TcpListener,
    pub info: ControlInfo,
}

impl Loopback {
    pub fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let info = ControlInfo {
            address: listener.local_addr()?.to_string(),
            token: random_token::<32>()?,
        };
        Ok(Self { listener, info })
    }

    pub async fn serve(self, terminals: Arc<Terminals>) -> io::Result<()> {
        self.serve_with(terminals, Router::new(), |_| {}).await
    }

    pub async fn serve_with(
        self,
        terminals: Arc<Terminals>,
        extra: Router,
        on_stop: impl Fn(Option<u32>) + Send + Sync + 'static,
    ) -> io::Result<()> {
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        let address: Arc<str> = Arc::from(self.info.address.as_str());
        let api_permits = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
        let mcp_permits = Arc::new(Semaphore::new(MAX_MCP_IN_FLIGHT));
        let app = router(Control {
            info: self.info,
            terminals,
            on_stop: Arc::new(on_stop),
        })
        .merge(extra)
        .layer(middleware::from_fn(move |request, next| {
            request_limits(
                address.clone(),
                api_permits.clone(),
                mcp_permits.clone(),
                request,
                next,
            )
        }));
        axum::serve(listener, app).await
    }
}

async fn request_limits(
    address: Arc<str>,
    api_permits: Arc<Semaphore>,
    mcp_permits: Arc<Semaphore>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let headers = request.headers();
    check(headers, &address)?;
    let bytes = headers
        .iter()
        .map(|(key, value)| key.as_str().len() + value.len() + 4)
        .sum::<usize>();
    if bytes > MAX_HEADERS_BYTES {
        return Err(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
    }
    // 舰桥的工具（/card/tool）和本机 MCP 一样：请求体大一些，并发少一些。
    let is_mcp = matches!(request.uri().path(), "/mcp" | "/card/tool");
    let max_body = if is_mcp {
        MAX_MCP_REQUEST_BYTES
    } else {
        MAX_REQUEST_BYTES
    };
    if let Some(length) = headers.get(header::CONTENT_LENGTH) {
        let length = length
            .to_str()
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or(StatusCode::BAD_REQUEST)?;
        if length > max_body as u64 {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
    }
    let permits = if is_mcp { mcp_permits } else { api_permits };
    let _permit = permits
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let (parts, body) = request.into_parts();
    let body = tokio::time::timeout(REQUEST_BODY_TIMEOUT, limited_body(body, max_body))
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)??;
    Ok(next.run(Request::from_parts(parts, body)).await)
}

async fn limited_body(mut body: Body, max_bytes: usize) -> Result<Body, StatusCode> {
    let mut bytes = Vec::new();
    while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let frame = frame.map_err(|_| StatusCode::BAD_REQUEST)?;
        if let Ok(chunk) = frame.into_data() {
            if chunk.len() > max_bytes - bytes.len() {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
    }
    Ok(Body::from(bytes))
}

fn router(control: Control) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/sessions", get(sessions))
        .route("/api/terminate", post(stop_all))
        .route("/api/terminate/{id}", post(stop_one))
        .with_state(control)
}

pub(crate) fn check(headers: &HeaderMap, address: &str) -> Result<(), StatusCode> {
    let hosts = headers.get_all(header::HOST);
    if headers.contains_key(header::ORIGIN)
        || hosts.iter().count() != 1
        || hosts.iter().next().and_then(|host| host.to_str().ok()) != Some(address)
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

pub(crate) fn authorize(headers: &HeaderMap, info: &ControlInfo) -> Result<(), StatusCode> {
    check(headers, &info.address)?;
    let presented = bearer(headers)?;
    if bool::from(presented.as_bytes().ct_eq(info.token.as_bytes())) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Result<&str, StatusCode> {
    let authorization = headers.get_all(header::AUTHORIZATION);
    if authorization.iter().count() != 1 {
        return Err(StatusCode::UNAUTHORIZED);
    }
    authorization
        .iter()
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|token| !token.is_empty())
        .ok_or(StatusCode::UNAUTHORIZED)
}

async fn health(State(control): State<Control>, headers: HeaderMap) -> Response {
    match check(&headers, &control.info.address) {
        Ok(()) => Json(serde_json::json!({"ok": true, "profile": "bridge"})).into_response(),
        Err(status) => status.into_response(),
    }
}

async fn sessions(State(control): State<Control>, headers: HeaderMap) -> Response {
    match authorize(&headers, &control.info) {
        Ok(()) => Json(control.terminals.states()).into_response(),
        Err(status) => status.into_response(),
    }
}

async fn stop_one(
    State(control): State<Control>,
    headers: HeaderMap,
    Path(id): Path<u32>,
) -> StatusCode {
    stop(control, headers, Some(id)).await
}

async fn stop_all(State(control): State<Control>, headers: HeaderMap) -> StatusCode {
    stop(control, headers, None).await
}

async fn stop(control: Control, headers: HeaderMap, id: Option<u32>) -> StatusCode {
    if let Err(status) = authorize(&headers, &control.info) {
        return status;
    }
    (control.on_stop)(id);
    match tokio::task::spawn_blocking(move || control.terminals.stop(id)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT,
        Ok(Err(_)) => StatusCode::NOT_FOUND,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn rejects_oversized_malformed_and_slow_local_requests() {
        use tokio::net::TcpStream;
        use tokio::time::timeout;

        let server = Loopback::bind().unwrap();
        let address = server.info.address.clone();
        let serve = tokio::spawn(server.serve(Arc::new(Terminals::new(|_| {}))));
        let request = |body: &str| {
            format!("GET /api/health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{body}")
        };
        async fn send(address: &str, data: &str) -> String {
            let mut socket = TcpStream::connect(address).await.unwrap();
            socket.write_all(data.as_bytes()).await.unwrap();
            let mut result = Vec::new();
            let read = timeout(Duration::from_secs(3), socket.read_to_end(&mut result))
                .await
                .unwrap();
            assert!(read.is_ok() || read.unwrap_err().kind() == io::ErrorKind::ConnectionReset);
            String::from_utf8(result).unwrap()
        }

        let huge = request(&format!(
            "Content-Length: {}\r\n\r\n",
            MAX_REQUEST_BYTES + 1
        ));
        assert!(send(&address, &huge).await.starts_with("HTTP/1.1 413"));
        let chunked = request(&format!(
            "Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            MAX_REQUEST_BYTES + 1,
            "x".repeat(MAX_REQUEST_BYTES + 1)
        ));
        assert!(send(&address, &chunked).await.starts_with("HTTP/1.1 413"));
        let invalid = request("Content-Length: invalid\r\n\r\n");
        assert!(send(&address, &invalid).await.starts_with("HTTP/1.1 400"));
        let duplicated = request(&format!("Host: {address}\r\n\r\n"));
        assert!(
            send(&address, &duplicated)
                .await
                .starts_with("HTTP/1.1 403")
        );
        let headers = request(&format!("X-Pad: {}\r\n\r\n", "x".repeat(MAX_HEADERS_BYTES)));
        assert!(send(&address, &headers).await.starts_with("HTTP/1.1 431"));

        let mut slow_bodies = Vec::new();
        let partial = request("Content-Length: 5\r\n\r\nx");
        for _ in 0..MAX_IN_FLIGHT {
            let mut socket = TcpStream::connect(&address).await.unwrap();
            socket.write_all(partial.as_bytes()).await.unwrap();
            slow_bodies.push(socket);
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(
            send(&address, &request("\r\n"))
                .await
                .starts_with("HTTP/1.1 429")
        );
        for mut socket in slow_bodies {
            let mut bytes = Vec::new();
            timeout(Duration::from_secs(3), socket.read_to_end(&mut bytes))
                .await
                .unwrap()
                .unwrap();
            assert!(bytes.starts_with(b"HTTP/1.1 408"));
        }
        assert!(
            send(&address, &request("\r\n"))
                .await
                .starts_with("HTTP/1.1 200")
        );
        serve.abort();
        assert!(serve.await.unwrap_err().is_cancelled());
        eprintln!(
            "loopback-limits declared=413 chunked=413 malformed=400 duplicate_host=403 headers=431 concurrent=429 timed_out=16 final_health=200"
        );
    }

    #[tokio::test]
    async fn serves_only_loopback_and_checks_host_origin_and_token() {
        let server = Loopback::bind().unwrap();
        let info = server.info.clone();
        assert!(info.address.starts_with("127.0.0.1:"));
        let task = tokio::spawn(server.serve(Arc::new(Terminals::new(|_| {}))));
        for (path, method, host, extra, status) in [
            (
                "/api/health",
                "GET",
                info.address.as_str(),
                String::new(),
                "200",
            ),
            (
                "/api/sessions",
                "GET",
                info.address.as_str(),
                String::new(),
                "401",
            ),
            (
                "/api/sessions",
                "GET",
                "remote.example",
                format!("Authorization: Bearer {}\r\n", info.token),
                "403",
            ),
            (
                "/api/sessions",
                "GET",
                info.address.as_str(),
                "Authorization: Bearer wrong\r\n".into(),
                "401",
            ),
            (
                "/api/sessions",
                "GET",
                info.address.as_str(),
                format!(
                    "Origin: http://{}\r\nAuthorization: Bearer {}\r\n",
                    info.address, info.token
                ),
                "403",
            ),
            (
                "/api/sessions",
                "GET",
                info.address.as_str(),
                format!("Origin: null\r\nAuthorization: Bearer {}\r\n", info.token),
                "403",
            ),
            (
                "/api/terminate",
                "POST",
                info.address.as_str(),
                format!(
                    "Origin: http://example.org\r\nAuthorization: Bearer {}\r\n",
                    info.token
                ),
                "403",
            ),
            (
                "/api/terminate",
                "POST",
                info.address.as_str(),
                format!("Authorization: Bearer {}\r\n", info.token),
                "204",
            ),
        ] {
            let mut stream = tokio::net::TcpStream::connect(&info.address).await.unwrap();
            stream.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{extra}\r\n").as_bytes()).await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                stream.read_to_string(&mut response),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status} ")),
                "{response}"
            );
        }
        task.abort();
    }
}
