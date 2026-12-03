use std::path::Path;
use std::sync::LazyLock;

use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use fancy_regex::Regex;

use crate::{plugins::Req, web};

static ALLOWED: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"\A(?:index\.html|login\.html|vessel\.html|app\.js|[a-z]+\.css|icon\.(?:svg|ico)|core/[a-z]+\.js|views/(?:projects|members|pod|pod_shell|pod_chat)\.js|vendor/[A-Za-z0-9._-]+\.js)\z"
).unwrap());
static SCRUB: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    let bounded = |w: &str| Regex::new(&format!(r"(?<![A-Za-z0-9_])(?i:{w})(?![A-Za-z0-9_])")).unwrap();
    vec![
        (Regex::new(r"(?<![\d.])(?:10\.\d{1,3}|192\.168|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\.\d{1,3}\.\d{1,3}(?::\d{1,5})?(?![\d.])").unwrap(), "■■"),
        (bounded("ubuntu"), "中枢"), (bounded("mac"), "机器2"), (bounded("win-desktop"), "机器3"),
        (bounded("win-laptop"), "机器4"), (bounded(r"(?<=--h-)desktop"), "机器3"),
        (bounded(r"(?<=--h-)laptop"), "机器4"), (Regex::new("投屏机").unwrap(), "新电脑"),
    ]
});

fn scrub(input: String) -> Option<String> {
    SCRUB.iter().try_fold(input, |text, (rx, to)| rx.try_replacen(&text, 0, *to).ok().map(|s| s.into_owned()))
}

async fn read(root: &Path, file: &str) -> Option<Vec<u8>> {
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let path = tokio::fs::canonicalize(root.join(file)).await.ok()?;
    if !path.starts_with(&root) || !tokio::fs::metadata(&path).await.ok()?.is_file() { return None; }
    tokio::fs::read(path).await.ok()
}

pub(super) async fn login(r: &Req, root: &Path) -> Response<Body> {
    let page = match read(root, "login.html").await {
        Some(raw) => String::from_utf8(raw).ok().and_then(scrub)
            .map(|text| text.replacen("<body>", "<body data-login=\"member\">", 1)),
        None => None,
    };
    let page = page.unwrap_or_else(|| "<!doctype html><meta charset=utf-8><p>舰桥：请先登录（登录页没找到）。</p>".into());
    web::html(&r.method, &r.target, 200, Bytes::from(page))
}

pub(super) async fn serve(r: &Req, root: &Path) -> Response<Body> {
    let decoded = percent_encoding::percent_decode_str(&r.path).decode_utf8_lossy();
    let rel = if matches!(decoded.as_ref(), "/" | "/pod" | "/pod/") {
        "vessel.html"
    } else if decoded.ends_with('/') || !decoded.rsplit('/').next().unwrap_or("").contains('.') {
        "index.html"
    } else {
        decoded.strip_prefix('/').unwrap_or(&decoded)
    };
    let not_found = || web::text(&r.method, &r.target, 404, "没有这个文件");
    if !ALLOWED.is_match(rel).unwrap_or(false) { return not_found(); }
    let Some(raw) = read(root, rel).await else { return not_found() };
    let (_, ext) = rel.rsplit_once('.').unwrap();
    let (raw, content_type) = if ext == "ico" { (raw, "image/x-icon") } else {
        let content_type = match ext {
            "html" => "text/html; charset=utf-8", "js" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8", _ => "image/svg+xml",
        };
        let Some(mut text) = String::from_utf8(raw).ok().and_then(scrub) else { return not_found() };
        if rel == "index.html" {
            text = text.replacen("<body>", "<body data-profile=\"vessel\">", 1)
                .replace("<script src=\"/spider.js\"></script>", "");
        }
        (text.into_bytes(), content_type)
    };
    Response::builder().status(200).header("content-type", content_type).header("content-length", raw.len())
        .header("cache-control", "no-cache").body(if r.method == "HEAD" { Body::empty() } else { Body::from(raw) }).unwrap()
}
