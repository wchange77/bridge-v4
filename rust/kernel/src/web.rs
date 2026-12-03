//! 回应的写法（计划 3.1「HTTP 响应头」，和 server.py 的 send_json、end_headers、静态文件一样）。

use axum::body::Body;
use bytes::Bytes;
use http::{HeaderMap, Response};
use std::io::Write;
use std::sync::OnceLock;

/// 过滤、序列化之后的一份 JSON：正文、ETag，压缩过的那份用到时才算、算一次。
pub struct Rendered {
    pub body: Bytes,
    pub etag: String,
    gz: OnceLock<Bytes>,
}

impl Rendered {
    pub fn new(body: String, etag: String) -> Rendered {
        Rendered { body: Bytes::from(body), etag, gz: OnceLock::new() }
    }

    pub(crate) fn cache_bytes(&self) -> usize {
        // Reserve space for the lazy gzip copy, including gzip overhead for incompressible input.
        self.body.len().saturating_mul(2).saturating_add(self.body.len() / 64)
            .saturating_add(64).saturating_add(self.etag.capacity())
    }

    fn gzipped(&self) -> Bytes {
        self.gz.get_or_init(|| {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(5));
            e.write_all(&self.body).unwrap();
            Bytes::from(e.finish().unwrap().into_boxed_slice())
        }).clone()
    }
}

/// 原版 end_headers：路径不在 /api/ 下的回应都加 Cache-Control: no-cache。
fn no_cache(target: &str) -> bool {
    !target.starts_with("/api/")
}

/// send_json：ETag 只给 GET / HEAD 的 200、且没有额外的头（比如登录的 Set-Cookie）；If-None-Match 里有它就回 304；
/// 正文到 gzip_min、对方收 gzip 就压缩（带 Vary）；接口一律 no-store。HEAD 只回头（rust/DIFFS.md 第 7 条）。
pub fn json(method: &str, target: &str, req: &HeaderMap, code: u16, r: &Rendered, extra: &[(&str, String)], gzip_min: usize) -> Response<Body> {
    let etag = (code == 200 && (method == "GET" || method == "HEAD") && extra.is_empty() && !r.etag.is_empty())
        .then_some(r.etag.as_str());
    if let Some(e) = etag {
        let inm = req.get_all("if-none-match").iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join(",");
        if inm.split(',').any(|t| t.trim() == e) {
            let mut b = Response::builder().status(304).header("etag", e).header("cache-control", "no-store");
            if no_cache(target) {
                b = b.header("cache-control", "no-cache");
            }
            return b.body(Body::empty()).unwrap();
        }
    }
    let accept = req.get_all("accept-encoding").iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join(",").to_ascii_lowercase();
    let gz = r.body.len() >= gzip_min && accept.contains("gzip");
    let body = if gz { r.gzipped() } else { r.body.clone() };
    let mut b = Response::builder().status(code).header("content-type", "application/json; charset=utf-8").header("cache-control", "no-store");
    if let Some(e) = etag {
        b = b.header("etag", e);
    }
    if gz {
        b = b.header("content-encoding", "gzip").header("vary", "Accept-Encoding");
    }
    b = b.header("content-length", body.len().to_string());
    for (k, v) in extra {
        b = b.header(*k, v.as_str());
    }
    if no_cache(target) {
        b = b.header("cache-control", "no-cache");
    }
    b.body(if method == "HEAD" { Body::empty() } else { Body::from(body) }).unwrap()
}

/// 原版直接写的纯文本回应（403 的「只对四台机器开放」、访客、扫码过期）：Content-Type 加 Content-Length；HEAD 不写正文。
pub fn text(method: &str, target: &str, code: u16, msg: &str) -> Response<Body> {
    let mut b = Response::builder().status(code).header("content-type", "text/plain; charset=utf-8").header("content-length", msg.len().to_string());
    if no_cache(target) {
        b = b.header("cache-control", "no-cache");
    }
    b.body(if method == "HEAD" { Body::empty() } else { Body::from(msg.to_string()) }).unwrap()
}

/// 原版 do_HEAD 给没登录的：401 / 403、只有 Content-Length: 0。
pub fn empty(target: &str, code: u16) -> Response<Body> {
    let mut b = Response::builder().status(code).header("content-length", "0");
    if no_cache(target) {
        b = b.header("cache-control", "no-cache");
    }
    b.body(Body::empty()).unwrap()
}

/// 页面（登录页）：text/html; charset=utf-8。
pub fn html(method: &str, target: &str, code: u16, page: Bytes) -> Response<Body> {
    let mut b = Response::builder().status(code).header("content-type", "text/html; charset=utf-8").header("content-length", page.len().to_string());
    if no_cache(target) {
        b = b.header("cache-control", "no-cache");
    }
    b.body(if method == "HEAD" { Body::empty() } else { Body::from(page) }).unwrap()
}

/// Python http.server 的 send_error 页面（静态文件找不到时）。
pub fn error_page(method: &str, target: &str, code: u16, message: &str, explain: &str) -> Response<Body> {
    let page = format!("<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: {code}</p>\n        <p>Message: {message}.</p>\n        <p>Error code explanation: {code} - {explain}.</p>\n    </body>\n</html>\n");
    let mut b = Response::builder().status(code).header("content-type", "text/html;charset=utf-8").header("content-length", page.len().to_string());
    if no_cache(target) {
        b = b.header("cache-control", "no-cache");
    }
    b.body(if method == "HEAD" { Body::empty() } else { Body::from(page) }).unwrap()
}
