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
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    future::poll_fn,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    path::{Path as FsPath, PathBuf},
    pin::Pin,
    sync::Arc,
    thread,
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
const MAX_INSTANCE_INFO_BYTES: u64 = 4096;

#[derive(Clone, Deserialize, Serialize)]
pub struct ControlInfo {
    pub address: String,
    pub token: String,
}

#[derive(Clone)]
struct Control {
    info: ControlInfo,
    terminals: Arc<Terminals>,
    on_stop: Arc<dyn Fn(Option<u32>) + Send + Sync>,
    on_show: Arc<dyn Fn() + Send + Sync>,
}

pub struct Loopback {
    listener: TcpListener,
    pub info: ControlInfo,
    on_show: Arc<dyn Fn() + Send + Sync>,
}

impl Loopback {
    pub fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let info = ControlInfo {
            address: listener.local_addr()?.to_string(),
            token: random_token::<32>()?,
        };
        Ok(Self {
            listener,
            info,
            on_show: Arc::new(|| {}),
        })
    }

    pub fn with_show(mut self, on_show: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_show = Arc::new(on_show);
        self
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
            on_show: self.on_show,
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

pub enum InstanceAcquire {
    Primary(SingleInstance),
    WokeExisting,
    LockedUnreachable,
}

pub struct SingleInstance {
    _lock: File,
    info_path: PathBuf,
}

impl SingleInstance {
    pub fn acquire(state_dir: &FsPath) -> io::Result<InstanceAcquire> {
        fs::create_dir_all(state_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(state_dir, fs::Permissions::from_mode(0o700));
        }
        let lock_path = state_dir.join("instance.lock");
        let info_path = state_dir.join("instance.json");
        reject_symlink(&lock_path)?;
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc_o_nofollow());
        }
        let lock = opts.open(&lock_path)?;
        match lock.try_lock() {
            Ok(()) => Ok(InstanceAcquire::Primary(Self {
                _lock: lock,
                info_path,
            })),
            Err(fs::TryLockError::WouldBlock) => {
                if wake_existing(&info_path) {
                    Ok(InstanceAcquire::WokeExisting)
                } else {
                    Ok(InstanceAcquire::LockedUnreachable)
                }
            }
            Err(fs::TryLockError::Error(error)) => Err(error),
        }
    }

    pub fn publish(&self, info: &ControlInfo) -> io::Result<()> {
        reject_symlink(&self.info_path)?;
        let parent = self
            .info_path
            .parent()
            .ok_or_else(|| io::Error::other("invalid instance info path"))?;
        let payload = serde_json::to_vec(info).map_err(io::Error::other)?;
        let nonce = random_token::<8>()?;
        let tmp_path = parent.join(format!("instance.{}.{nonce}.tmp", std::process::id()));
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let write_result = (|| -> io::Result<()> {
            let mut file = opts.open(&tmp_path)?;
            file.write_all(&payload)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(error);
        }
        if let Err(error) = fs::rename(&tmp_path, &self.info_path) {
            #[cfg(windows)]
            if error.kind() == io::ErrorKind::AlreadyExists {
                let _ = fs::remove_file(&self.info_path);
                if fs::rename(&tmp_path, &self.info_path).is_ok() {
                    return Ok(());
                }
            }
            let _ = fs::remove_file(&tmp_path);
            return Err(error);
        }
        Ok(())
    }

    pub fn clear(&self) {
        let _ = fs::remove_file(&self.info_path);
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(unix)]
fn libc_o_nofollow() -> i32 {
    rustix::fs::OFlags::NOFOLLOW.bits() as i32
}

fn reject_symlink(path: &FsPath) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing symlink in instance state",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn wake_existing(info_path: &FsPath) -> bool {
    for attempt in 0..10 {
        if wake_once(info_path) {
            return true;
        }
        if attempt < 9 {
            thread::sleep(Duration::from_millis(100));
        }
    }
    false
}

fn wake_once(info_path: &FsPath) -> bool {
    let Ok(meta) = fs::symlink_metadata(info_path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_INSTANCE_INFO_BYTES {
        return false;
    }
    let Ok(file) = File::open(info_path) else {
        return false;
    };
    let mut raw = Vec::new();
    if file
        .take(MAX_INSTANCE_INFO_BYTES + 1)
        .read_to_end(&mut raw)
        .is_err()
        || raw.len() as u64 > MAX_INSTANCE_INFO_BYTES
    {
        return false;
    }
    let Ok(info) = serde_json::from_slice::<ControlInfo>(&raw) else {
        return false;
    };
    let Ok(addr) = info.address.parse::<SocketAddrV4>() else {
        return false;
    };
    if !addr.ip().is_loopback()
        || addr.port() == 0
        || info.token.len() < 16
        || info.token.bytes().any(|b| b <= b' ' || b == 0x7f)
    {
        return false;
    }
    let Ok(mut stream) =
        TcpStream::connect_timeout(&SocketAddr::V4(addr), Duration::from_millis(500))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let request = format!(
        "POST /api/show HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        info.token
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 64];
    let Ok(read) = stream.read(&mut head) else {
        return false;
    };
    let prefix = String::from_utf8_lossy(&head[..read]);
    prefix.starts_with("HTTP/1.1 200")
        || prefix.starts_with("HTTP/1.1 204")
        || prefix.starts_with("HTTP/1.0 200")
        || prefix.starts_with("HTTP/1.0 204")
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
        .route("/api/show", post(show_window))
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

async fn show_window(State(control): State<Control>, headers: HeaderMap) -> StatusCode {
    if let Err(status) = authorize(&headers, &control.info) {
        return status;
    }
    (control.on_show)();
    StatusCode::NO_CONTENT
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

    #[tokio::test]
    async fn single_instance_wakes_running_process_and_enforces_auth() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let primary = match SingleInstance::acquire(dir.path()).unwrap() {
            InstanceAcquire::Primary(guard) => guard,
            _ => panic!("expected primary instance"),
        };
        let shown = Arc::new(AtomicUsize::new(0));
        let counter = shown.clone();
        let server = Loopback::bind().unwrap().with_show(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let info = server.info.clone();
        primary.publish(&info).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::symlink_metadata(dir.path().join("instance.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let task = tokio::spawn(server.serve(Arc::new(Terminals::new(|_| {}))));

        // Unauthenticated /api/show is rejected and does not fire callback.
        let mut unauth = tokio::net::TcpStream::connect(&info.address).await.unwrap();
        unauth
            .write_all(
                format!(
                    "POST /api/show HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                    info.address
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut resp = String::new();
        unauth.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 401 "), "{resp}");
        assert_eq!(shown.load(Ordering::SeqCst), 0);

        // Second instance hits lock and wakes primary cleanly.
        let dir_path = dir.path().to_path_buf();
        let second = tokio::task::spawn_blocking(move || SingleInstance::acquire(&dir_path))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(second, InstanceAcquire::WokeExisting));
        assert_eq!(shown.load(Ordering::SeqCst), 1);

        drop(primary);
        assert!(!dir.path().join("instance.json").exists());
        task.abort();
    }

    #[test]
    fn wake_once_rejects_non_loopback_and_malformed_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let info_path = dir.path().join("instance.json");
        let local_zero = format!("{}:0", Ipv4Addr::LOCALHOST);
        let local_port = format!("{}:8791", Ipv4Addr::LOCALHOST);
        let cases = [
            r#"{"address":"192.0.2.1:8791","token":"0123456789abcdef0123456789abcdef"}"#.to_owned(),
            format!(r#"{{"address":"{local_zero}","token":"0123456789abcdef0123456789abcdef"}}"#),
            format!(r#"{{"address":"{local_port}","token":"short"}}"#),
            format!(
                "{{\"address\":\"{local_port}\",\"token\":\"0123456789abcdef\\r\\nX-Bad: 1\"}}"
            ),
        ];
        for payload in &cases {
            fs::write(&info_path, payload).unwrap();
            assert!(!wake_once(&info_path), "should reject {payload}");
        }
        #[cfg(unix)]
        {
            let target = dir.path().join("real.json");
            fs::write(
                &target,
                format!(
                    r#"{{"address":"{local_port}","token":"0123456789abcdef0123456789abcdef"}}"#
                ),
            )
            .unwrap();
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(!wake_once(&link));
        }
    }
}
