use std::{net::IpAddr, sync::{Mutex, OnceLock}, time::Duration};

use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request,
    body::Bytes,
    header::{AUTHORIZATION, CONTENT_TYPE, HOST, HeaderValue},
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Builder, Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioTimer},
};
use serde_json::{Value, json};
use url::{Host, Url};

use crate::{Error, Result, acl::slug};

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
    pub(crate) local_llm: Option<crate::models::LocalLlm>,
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
}
