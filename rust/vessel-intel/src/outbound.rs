use std::{io::Read, net::IpAddr, path::{Component, Path, PathBuf}, sync::{Mutex, OnceLock}, time::Duration};

use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request,
    body::Bytes,
    header::{AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST, HeaderValue},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Builder, Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use serde_json::{Value, json};
use url::{Host, Url};

use crate::{Error, Result, acl::slug};

pub(crate) enum Endpoint {
    Http(Url),
    #[cfg(unix)]
    Unix {
        socket: PathBuf,
        path: String,
        expected_peer_uid: u32,
    },
}

type HttpClient = Client<HttpConnector, Full<Bytes>>;
type HttpsClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

static HTTP_POOL: OnceLock<HttpClient> = OnceLock::new();
static HTTPS_POOL: OnceLock<HttpsClient> = OnceLock::new();

fn pool_builder() -> Builder {
    let mut builder = Client::builder(TokioExecutor::new());
    builder.pool_timer(TokioTimer::new()).pool_max_idle_per_host(8);
    builder
}

fn init_https() -> Result<&'static HttpsClient> {
    // A failed trust-store read can be retried without caching a failed client.
    static INIT: Mutex<()> = Mutex::new(());
    let _guard = INIT.lock().map_err(|_| Error::Unavailable)?;
    if let Some(client) = HTTPS_POOL.get() {
        return Ok(client);
    }
    let connector = HttpsConnectorBuilder::new()
        .with_native_roots()
        .map_err(|_| Error::Unavailable)?
        .https_only()
        .enable_http1()
        .build();
    Ok(HTTPS_POOL.get_or_init(|| pool_builder().build(connector)))
}

#[derive(Default)]
pub struct Outbound {
    embeddings: Option<(Url, String)>,
    pub(crate) deepseek: Option<crate::models::DeepSeek>,
    pub(crate) local_llm: Option<crate::models::LocalLlmClient>,
}

pub(crate) fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

pub fn parse_http_url(endpoint: &str) -> Result<Url> {
    let (_, address) = endpoint.split_once("://").ok_or(Error::Invalid)?;
    let authority = address.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || endpoint.contains('\\')
        || endpoint.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(Error::Invalid);
    }
    let url = Url::parse(endpoint).map_err(|_| Error::Invalid)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.host().is_none()
        || url.port() == Some(0)
    {
        return Err(Error::Invalid);
    }
    Ok(url)
}

pub(crate) fn public_url(value: &str) -> bool {
    if value.len() > 512 {
        return false;
    }
    let Ok(url) = parse_http_url(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.port().is_none()
        && url.query().is_none()
        && url.host_str().is_some_and(|host| {
            host.contains('.')
                && host.parse::<IpAddr>().is_err()
                && !host.ends_with('.')
                && host.rsplit('.').next().is_some_and(|tld| {
                    !matches!(
                        tld,
                        "local"
                            | "localhost"
                            | "lan"
                            | "internal"
                            | "test"
                            | "invalid"
                            | "home"
                            | "onion"
                    )
                })
        })
}

impl Outbound {
    pub fn with_embeddings(mut self, endpoint: &str, model: &str) -> Result<Self> {
        let endpoint = parse_http_url(endpoint)?;
        if !loopback(&endpoint)
            || endpoint.query().is_some()
            || endpoint.path() != "/v1/embeddings"
            || !model.split('/').all(slug)
            || model.len() > 128
        {
            return Err(Error::Invalid);
        }
        self.embeddings = Some((endpoint, model.to_owned()));
        Ok(self)
    }

    pub fn is_empty(&self) -> bool {
        self.embeddings.is_none() && self.deepseek.is_none() && self.local_llm.is_none()
    }

    pub(crate) fn embedding_source(&self) -> Option<(&str, &str)> {
        self.embeddings.as_ref().map(|(url, model)| (url.as_str(), model.as_str()))
    }

    pub(crate) async fn embed(&self, text: &[String]) -> Option<Vec<Vec<f32>>> {
        let (url, model) = self.embeddings.as_ref()?;
        let payload = json!({"model":model,"input":text});
        let reply = request_json(
            url,
            Method::POST,
            None,
            Some(payload),
            Duration::from_secs(2),
        )
        .await
        .ok()?;
        let rows = reply.get("data")?.as_array()?;
        if rows.len() != text.len() {
            return None;
        }
        let mut ordered = vec![None; rows.len()];
        for row in rows {
            let index = usize::try_from(row.get("index")?.as_u64()?).ok()?;
            let vector = serde_json::from_value(row.get("embedding")?.clone()).ok()?;
            if ordered.get_mut(index)?.replace(vector).is_some() {
                return None;
            }
        }
        ordered.into_iter().collect()
    }
}

#[cfg(unix)]
pub fn read_secret_env_file(path: &Path, keys: &[&str]) -> Result<String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    if keys.is_empty() {
        return Err(Error::Invalid);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::Forbidden)?;
    let stat = file.metadata().map_err(|_| Error::Forbidden)?;
    let euid = unsafe { libc::geteuid() };
    if !stat.is_file()
        || stat.uid() != euid
        || stat.permissions().mode() & 0o777 != 0o600
        || stat.len() > 16_384
    {
        return Err(Error::Forbidden);
    }
    let mut data = String::new();
    file.take(16_385)
        .read_to_string(&mut data)
        .map_err(|_| Error::Forbidden)?;
    if data.len() > 16_384 {
        return Err(Error::Forbidden);
    }
    let mut matched: Option<&str> = None;
    for line in data.lines() {
        let trimmed = line.trim_start();
        for key in keys {
            if let Some(rest) = trimmed
                .strip_prefix(key)
                .and_then(|s| s.strip_prefix('='))
            {
                if matched.replace(rest.trim()).is_some() {
                    return Err(Error::Forbidden);
                }
            }
        }
    }
    let value = matched.ok_or(Error::Forbidden)?;
    let value = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(value);
    if value.is_empty() {
        return Err(Error::Forbidden);
    }
    Ok(value.to_owned())
}

#[cfg(not(unix))]
pub fn read_secret_env_file(_path: &Path, _keys: &[&str]) -> Result<String> {
    Err(Error::Forbidden)
}

#[cfg(unix)]
pub fn lookup_uid(user: &str) -> Result<u32> {
    if user.is_empty()
        || user.len() > 64
        || !user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(Error::Invalid);
    }
    let cname = std::ffi::CString::new(user).map_err(|_| Error::Invalid)?;
    let mut buf_len: usize = 1024;
    loop {
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
        let mut buf = vec![0u8; buf_len];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `cname` is NUL-terminated, `pwd` and `buf` are valid writable storage for `getpwnam_r`.
        let rc = unsafe {
            libc::getpwnam_r(
                cname.as_ptr(),
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &mut result,
            )
        };
        if rc == 0 {
            if result.is_null() {
                return Err(Error::Invalid);
            }
            // SAFETY: `result` is non-null so `pwd` was initialized by `getpwnam_r`.
            return Ok(unsafe { (*result).pw_uid });
        }
        if rc == libc::ERANGE && buf_len < 65_536 {
            buf_len *= 2;
            continue;
        }
        return Err(Error::Invalid);
    }
}

#[cfg(unix)]
pub(crate) fn validate_unix_socket_path(socket: &Path) -> Result<PathBuf> {
    let raw = socket.to_str().ok_or(Error::Invalid)?;
    if !socket.is_absolute()
        || raw.is_empty()
        || raw.len() > 104
        || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        || socket
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(Error::Invalid);
    }
    if let Ok(meta) = std::fs::symlink_metadata(socket)
        && meta.file_type().is_symlink()
    {
        return Err(Error::Invalid);
    }
    Ok(socket.to_path_buf())
}

pub(crate) async fn request_endpoint_json(
    endpoint: &Endpoint,
    method: Method,
    bearer: Option<&str>,
    payload: Option<Value>,
    timeout: Duration,
) -> Result<Value> {
    match endpoint {
        Endpoint::Http(url) => request_json(url, method, bearer, payload, timeout).await,
        #[cfg(unix)]
        Endpoint::Unix {
            socket,
            path,
            expected_peer_uid,
        } => {
            request_json_unix(
                socket,
                path,
                *expected_peer_uid,
                method,
                bearer,
                payload,
                timeout,
            )
            .await
        }
    }
}

#[cfg(unix)]
async fn request_json_unix(
    socket: &Path,
    path: &str,
    expected_peer_uid: u32,
    method: Method,
    bearer: Option<&str>,
    payload: Option<Value>,
    timeout: Duration,
) -> Result<Value> {
    use std::os::unix::fs::FileTypeExt;
    let meta = std::fs::symlink_metadata(socket).map_err(|_| Error::Unavailable)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
        return Err(Error::Unavailable);
    }
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, "localhost")
        .header(CONNECTION, "close");
    if let Some(bearer) = bearer {
        let mut value =
            HeaderValue::from_str(&format!("Bearer {bearer}")).map_err(|_| Error::Invalid)?;
        value.set_sensitive(true);
        req = req.header(AUTHORIZATION, value);
    }
    if payload.is_some() {
        req = req.header(CONTENT_TYPE, "application/json");
    }
    let req = req
        .body(Full::new(Bytes::from(
            payload.map_or_else(String::new, |v| v.to_string()),
        )))
        .map_err(|_| Error::Invalid)?;

    tokio::time::timeout(timeout, async {
        let stream = tokio::net::UnixStream::connect(socket)
            .await
            .map_err(|_| Error::Unavailable)?;
        let cred = stream.peer_cred().map_err(|_| Error::Unavailable)?;
        if cred.uid() != expected_peer_uid {
            return Err(Error::Unavailable);
        }
        let io = TokioIo::new(stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
            .await
            .map_err(|_| Error::Unavailable)?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });
        let result = async {
            let response = sender
                .send_request(req)
                .await
                .map_err(|_| Error::Unavailable)?;
            if !response.status().is_success() {
                return Err(match response.status().as_u16() {
                    401 => Error::Auth,
                    403 => Error::Forbidden,
                    _ => Error::Unavailable,
                });
            }
            let body = Limited::new(response.into_body(), 1_048_576)
                .collect()
                .await
                .map_err(|_| Error::Unavailable)?
                .to_bytes();
            serde_json::from_slice(&body).map_err(|_| Error::Unavailable)
        }
        .await;
        conn_task.abort();
        result
    })
    .await
    .map_err(|_| Error::Unavailable)?
}

pub(crate) async fn request_json(
    url: &Url,
    method: Method,
    bearer: Option<&str>,
    payload: Option<Value>,
    timeout: Duration,
) -> Result<Value> {
    // Connector policy is selected by the caller. No redirects and no ambient proxy/config lookup.
    let header = url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
    let mut req = Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(HOST, header);
    if let Some(bearer) = bearer {
        let mut value =
            HeaderValue::from_str(&format!("Bearer {bearer}")).map_err(|_| Error::Invalid)?;
        value.set_sensitive(true);
        req = req.header(AUTHORIZATION, value);
    }
    if payload.is_some() {
        req = req.header(CONTENT_TYPE, "application/json");
    }
    let req = req
        .body(Full::new(Bytes::from(
            payload.map_or_else(String::new, |v| v.to_string()),
        )))
        .map_err(|_| Error::Invalid)?;
    tokio::time::timeout(timeout, async {
        let response = if url.scheme() == "https" {
            let client = match HTTPS_POOL.get() {
                Some(client) => client,
                None => tokio::task::spawn_blocking(init_https).await.map_err(|_| Error::Unavailable)??,
            };
            client.request(req).await
        } else {
            HTTP_POOL.get_or_init(|| {
                let mut connector = HttpConnector::new();
                connector.set_nodelay(true);
                pool_builder().build(connector)
            })
                .request(req)
                .await
        }
        .map_err(|_| Error::Unavailable)?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                401 => Error::Auth,
                403 => Error::Forbidden,
                _ => Error::Unavailable,
            });
        }
        let body = Limited::new(response.into_body(), 1_048_576)
            .collect()
            .await
            .map_err(|_| Error::Unavailable)?
            .to_bytes();
        serde_json::from_slice(&body).map_err(|_| Error::Unavailable)
    })
    .await
    .map_err(|_| Error::Unavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::{BufRead, BufReader, Write}, sync::{Arc, atomic::{AtomicUsize, Ordering}}};
    use tokio::net::TcpListener;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_requests_leave_reusable_http_connections() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/json", listener.local_addr().unwrap())).unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let server = tokio::spawn({
            let accepts = accepts.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    accepts.fetch_add(1, Ordering::Relaxed);
                    tokio::task::spawn_blocking(move || {
                        let stream = stream.into_std().unwrap();
                        stream.set_nonblocking(false).unwrap();
                        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                        let mut stream = BufReader::new(stream);
                        let mut line = String::new();
                        while stream.read_line(&mut line).unwrap_or(0) > 0 {
                            if line == "\r\n" {
                                let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
                                if stream.get_mut().write_all(reply).is_err() { break; }
                            }
                            line.clear();
                        }
                    });
                }
            }
        });
        let request = || request_json(&url, Method::GET, None, None, Duration::from_secs(2));
        for response in futures_util::future::join_all((0..8).map(|_| request())).await {
            assert_eq!(response.unwrap(), json!({"ok":true}));
        }
        let warmed = accepts.load(Ordering::Relaxed);
        assert!((1..=8).contains(&warmed));
        for _ in 0..16 {
            assert_eq!(request().await.unwrap(), json!({"ok":true}));
        }
        let total = accepts.load(Ordering::Relaxed);
        assert!(total <= warmed + 1, "follow-up requests opened fresh sockets: {warmed} -> {total}");
        eprintln!("HTTP/1 socket accepts over 8 parallel and 16 sequential requests: {warmed} -> {total}");
        server.abort();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn concurrent_tls_startup_shares_one_client() {
        let starts = (0..4).map(|_| tokio::task::spawn_blocking(init_https)).collect::<Vec<_>>();
        let clients = futures_util::future::join_all(starts).await;
        let pooled = HTTPS_POOL.get().unwrap();
        assert!(clients.into_iter().all(|client| std::ptr::eq(client.unwrap().unwrap(), pooled)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_socket_verifies_peer_uid_before_sending_bearer_or_body() {
        use std::os::unix::fs::symlink;
        use tokio::net::UnixListener;

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("vi-uds-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("egress.sock");
        let link_path = dir.join("egress.link");
        let listener = UnixListener::bind(&sock_path).unwrap();
        symlink(&sock_path, &link_path).unwrap();

        let bytes_received = Arc::new(AtomicUsize::new(0));
        let server = tokio::spawn({
            let bytes_received = bytes_received.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let counter = bytes_received.clone();
                    tokio::task::spawn_blocking(move || {
                        let mut stream = stream.into_std().unwrap();
                        stream.set_nonblocking(false).unwrap();
                        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                        let mut buf = vec![0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        counter.fetch_add(n, Ordering::SeqCst);
                        if n > 0 {
                            let reply = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}";
                            let _ = stream.write_all(reply);
                        }
                    });
                }
            }
        });

        let my_uid = unsafe { libc::geteuid() };
        let fixture_auth = ["uds", "fixture", "auth", "12345"].join("-");

        // Mismatched peer UID must fail closed before sending a single byte of auth or body.
        let wrong_uid = my_uid.wrapping_add(1);
        let err = request_json_unix(
            &sock_path,
            "/deepseek/chat/completions",
            wrong_uid,
            Method::POST,
            Some(&fixture_auth),
            Some(json!({"model": "deepseek-chat"})),
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(err, Err(Error::Unavailable));
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(bytes_received.load(Ordering::SeqCst), 0, "must not send bytes on peer UID mismatch");

        // Symlink path must also fail closed without sending bytes.
        let sym_err = request_json_unix(
            &link_path,
            "/deepseek/chat/completions",
            my_uid,
            Method::POST,
            Some(&fixture_auth),
            Some(json!({"model": "deepseek-chat"})),
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(sym_err, Err(Error::Unavailable));
        assert_eq!(bytes_received.load(Ordering::SeqCst), 0);

        // Matching peer UID succeeds and transmits the request.
        let ok = request_json_unix(
            &sock_path,
            "/deepseek/chat/completions",
            my_uid,
            Method::POST,
            Some(&fixture_auth),
            Some(json!({"model": "deepseek-chat"})),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(ok, json!({"ok": true}));
        assert!(bytes_received.load(Ordering::SeqCst) > 0);

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
