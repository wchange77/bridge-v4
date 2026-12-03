//! Synchronous outbound HTTP used from model and notification workers.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use http::{HeaderName, HeaderValue, Method, Uri, uri::Authority};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::ServerName};

const MAX_HEAD: u64 = 64 << 10;
const MAX_BODY: u64 = 64 << 20;

trait Io: Read + Write {}
impl<T: Read + Write> Io for T {}
type Stream = Box<dyn Io>;
pub(crate) type Reply = (u16, String, Vec<u8>);

fn io_error(e: io::Error) -> String {
    if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) {
        "TimeoutError: timed out".into()
    } else { format!("OSError: {e}") }
}

fn connect(dial: &str, timeout: Duration) -> Result<Stream, String> {
    let addrs = dial.to_socket_addrs().map_err(|e| format!("URLError: <urlopen error {e}>"))?;
    let mut last = "URLError: <urlopen error 找不到地址>".to_string();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(sock) => {
                sock.set_read_timeout(Some(timeout)).and_then(|_| sock.set_write_timeout(Some(timeout))).map_err(io_error)?;
                return Ok(Box::new(sock));
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => last = io_error(e),
            Err(e) => last = format!("URLError: <urlopen error [Errno {}] {}>",
                e.raw_os_error().unwrap_or(0), e.to_string().split(" (os error").next().unwrap_or("")),
        }
    }
    Err(last)
}

fn tls(stream: Stream, host: &str) -> Result<Stream, String> {
    static TLS: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    let config = TLS.get_or_init(|| {
        let certs = rustls_native_certs::load_native_certs();
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(certs.certs);
        if roots.is_empty() { return Err("OSError: 找不到系统 HTTPS 信任证书".into()); }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()
            .map_err(|e| format!("OSError: TLS 设置无效：{e}"))?
            .with_root_certificates(roots).with_no_client_auth();
        Ok(Arc::new(cfg))
    }).clone()?;
    let host = host.trim_start_matches('[').trim_end_matches(']').to_owned();
    let name = ServerName::try_from(host).map_err(|_| "URLError: HTTPS 主机名无效".to_string())?;
    let client = ClientConnection::new(config, name).map_err(|e| format!("URLError: TLS 初始化失败：{e}"))?;
    Ok(Box::new(StreamOwned::new(client, stream)))
}

fn env_proxy(key: &str) -> Option<String> {
    std::env::var(key.to_ascii_lowercase()).ok().or_else(|| std::env::var(key).ok())
        .filter(|v| !v.is_empty())
}

fn bypass_proxy(host: &str, with_port: &str, rules: &str) -> bool {
    let ends = |name: &str, rule: &str| name == rule || name.strip_suffix(rule).is_some_and(|p| p.ends_with('.'));
    rules.split(',').map(|x| x.trim().trim_start_matches('.').to_ascii_lowercase()).any(|rule| {
        rule == "*" || (!rule.is_empty() && (ends(host, &rule) || ends(with_port, &rule)))
    })
}

fn endpoint(auth: &Authority, default: u16) -> String {
    format!("{}:{}", auth.host(), auth.port_u16().unwrap_or(default))
}

fn proxy_auth(userinfo: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(userinfo).collect::<Vec<_>>();
    let mut encoded = crate::kitcall::b64url(&decoded).replace('-', "+").replace('_', "/");
    while !encoded.len().is_multiple_of(4) { encoded.push('='); }
    encoded
}

fn tunnel(proxy: &str, target: &str, timeout: Duration) -> Result<Stream, String> {
    let (scheme, other) = proxy.split_once("://").unwrap_or(("http", proxy));
    let default = match scheme { "https" => 443, "http" => 80, _ => return Err("URLError: 不支持这个 HTTPS 代理协议".into()) };
    let raw = other.split(['/', '?', '#']).next().unwrap_or("");
    let (login, auth) = raw.rsplit_once('@').map_or((None, raw), |(login, auth)| (Some(login), auth));
    let auth: Authority = auth.parse().map_err(|_| "URLError: HTTPS 代理地址无效".to_string())?;
    let mut sock = connect(&endpoint(&auth, default), timeout)?;
    if scheme == "https" { sock = tls(sock, auth.host())?; }
    let auth_header = login.map_or_else(String::new, |s| format!("Proxy-Authorization: Basic {}\r\n", proxy_auth(s)));
    write!(sock, "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{auth_header}\r\n").map_err(io_error)?;
    let mut reader = BufReader::new(sock);
    let (code, _, _) = receive_head(&mut reader)?;
    if code != 200 { return Err(format!("URLError: HTTPS 代理拒绝 CONNECT（{code}）")); }
    if !reader.buffer().is_empty() { return Err("URLError: HTTPS 代理回复无效".into()); }
    Ok(reader.into_inner())
}

fn receive_head(reader: &mut impl BufRead) -> Result<(u16, String, Vec<(String, String)>), String> {
    let mut head = reader.take(MAX_HEAD);
    let mut line = String::new();
    head.read_line(&mut line).map_err(io_error)?;
    if line.is_empty() { return Err("RemoteDisconnected: Remote end closed connection without response".into()); }
    let mut status = line.trim_end_matches(['\r', '\n']).splitn(3, ' ');
    if !status.next().is_some_and(|p| p.starts_with("HTTP/")) { return Err("BadStatusLine: 回的不是 HTTP".into()); }
    let code = status.next().and_then(|x| x.parse::<u16>().ok()).ok_or("BadStatusLine: 回的不是 HTTP")?;
    let reason = status.next().unwrap_or("").to_owned();
    let mut headers = vec![];
    loop {
        line.clear();
        let n = head.read_line(&mut line).map_err(io_error)?;
        if line == "\r\n" { return Ok((code, reason, headers)); }
        if n == 0 { return Err("OSError: HTTP 响应头不完整或太大".into()); }
        let (key, value) = line.split_once(':').ok_or("OSError: HTTP 响应头无效")?;
        headers.push((key.to_ascii_lowercase(), value.trim().to_owned()));
    }
}

fn body(reader: &mut impl BufRead, code: u16, headers: &[(String, String)]) -> Result<Vec<u8>, String> {
    if matches!(code, 204 | 304) { return Ok(vec![]); }
    let head = |key: &str| headers.iter().find_map(|(k, v)| (k == key).then_some(v.as_str()));
    let mut data = Vec::new();
    if head("transfer-encoding").is_some_and(|s| s.split(',').any(|v| v.trim().eq_ignore_ascii_case("chunked"))) {
        loop {
            let mut line = String::new();
            reader.by_ref().take(1024).read_line(&mut line).map_err(io_error)?;
            let text = line.strip_suffix("\r\n").ok_or("OSError: HTTP 分块长度不完整")?;
            let size = u64::from_str_radix(text.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| "OSError: HTTP 分块长度无效")?;
            if size == 0 { break; }
            if size > MAX_BODY - data.len() as u64 { return Err("OSError: HTTP 响应正文太大".into()); }
            let read = reader.by_ref().take(size).read_to_end(&mut data).map_err(io_error)? as u64;
            let mut crlf = [0; 2];
            reader.read_exact(&mut crlf).map_err(io_error)?;
            if read != size || crlf != *b"\r\n" { return Err("OSError: HTTP 分块不完整".into()); }
        }
    } else if let Some(len) = head("content-length") {
        let len: u64 = len.parse().map_err(|_| "OSError: HTTP 响应长度无效")?;
        if len > MAX_BODY { return Err("OSError: HTTP 响应正文太大".into()); }
        if reader.by_ref().take(len).read_to_end(&mut data).map_err(io_error)? as u64 != len {
            return Err("OSError: HTTP 响应正文不完整".into());
        }
    } else {
        reader.by_ref().take(MAX_BODY + 1).read_to_end(&mut data).map_err(io_error)?;
        if data.len() as u64 > MAX_BODY { return Err("OSError: HTTP 响应正文太大".into()); }
    }
    Ok(data)
}

pub(crate) fn request(method: Method, url: &str, payload: &[u8], headers: &[(String, String)], timeout: f64, allow_proxy: bool) -> Result<Reply, String> {
    exchange(method, url, payload, headers, timeout, allow_proxy).map(|(code, reason, _, body)| (code, reason, body))
}

pub(crate) fn exchange(method: Method, url: &str, payload: &[u8], headers: &[(String, String)], timeout: f64, allow_proxy: bool) -> Result<(u16, String, Vec<(String, String)>, Vec<u8>), String> {
    let uri: Uri = url.parse().map_err(|_| "URLError: 模型或通知地址无效".to_string())?;
    let https = match uri.scheme_str() {
        Some("http") => false,
        Some("https") => true,
        _ => return Err("OSError: 模型和通知出口只接 HTTP 或 HTTPS".into()),
    };
    let auth = uri.authority().filter(|a| !a.as_str().contains('@')).ok_or("URLError: 模型或通知地址缺少主机")?;
    let dial = endpoint(auth, if https { 443 } else { 80 });
    let timeout = Duration::try_from_secs_f64(timeout.max(0.001)).map_err(|_| "TimeoutError: 超时设置无效")?;
    let port_default = auth.as_str().to_ascii_lowercase();
    let proxy = (https && allow_proxy && !bypass_proxy(&auth.host().to_ascii_lowercase(), &port_default, &env_proxy("NO_PROXY").unwrap_or_default()))
        .then(|| env_proxy("HTTPS_PROXY")).flatten();
    let mut head = format!("{method} {} HTTP/1.1\r\nHost: {}\r\n", uri.path_and_query().map_or("/", |v| v.as_str()), auth);
    for (key, value) in headers {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| "OSError: 无效的 HTTP 请求头名称")?;
        if matches!(name.as_str(), "host" | "content-length" | "transfer-encoding" | "connection" | "proxy-authorization") {
            return Err("OSError: 不能覆盖 HTTP 传输头".into());
        }
        HeaderValue::from_str(value).map_err(|_| "OSError: 无效的 HTTP 请求头值")?;
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\nConnection: close\r\nUser-Agent: bridge-kernel\r\n\r\n", payload.len()));
    let sock = match proxy { Some(p) => tunnel(&p, &dial, timeout)?, None => connect(&dial, timeout)? };
    let mut sock = if https { tls(sock, auth.host())? } else { sock };
    sock.write_all(head.as_bytes()).and_then(|_| sock.write_all(payload)).and_then(|_| sock.flush()).map_err(io_error)?;
    let mut reader = BufReader::new(sock);
    for _ in 0..8 {
        let (status, reason, headers) = receive_head(&mut reader)?;
        if !(100..200).contains(&status) || status == 101 {
            let data = if method == Method::HEAD { Vec::new() } else { body(&mut reader, status, &headers)? };
            return Ok((status, reason, headers, data));
        }
    }
    Err("OSError: HTTP 临时响应太多".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_bypass_and_framing() {
        assert!(bypass_proxy("a.example", "a.example:443", ".example,other.local"));
        assert!(bypass_proxy("a.example", "a.example:443", "A.EXAMPLE:443"));
        assert!(!bypass_proxy("a.example", "a.example:443", "a.example:8443"));
        assert!(!bypass_proxy("badexample", "badexample:443", "example"));
        assert_eq!(proxy_auth("name:p%40ss"), "bmFtZTpwQHNz");
        let mut response = &b"HTTP/1.1 429 Too Many\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"[..];
        let (status, reason, headers) = receive_head(&mut response).unwrap();
        assert_eq!((status, reason), (429, "Too Many".into()));
        assert_eq!(body(&mut response, status, &headers).unwrap(), b"abc");
        let mut short = &b"a"[..];
        assert!(body(&mut short, 200, &[("content-length".into(), "3".into())]).is_err());
    }
}
