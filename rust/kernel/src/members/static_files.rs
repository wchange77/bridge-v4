use std::path::Path;
use std::sync::LazyLock;

use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use fancy_regex::Regex;

use crate::{plugins::Req, web};
use super::view::{MatcherCache, Names};

static ALLOWED: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"\A(?:index\.html|login\.html|vessel\.html|app\.js|[a-z]+\.css|icon\.(?:svg|ico)|core/[a-z]+\.js|views/(?:projects|members|pod|pod_shell|pod_chat)\.js|vendor/[A-Za-z0-9._-]+\.js)\z"
).unwrap());
static PRIVATE_IP: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"(?<![\d.])(?:10\.\d{1,3}|192\.168|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\.\d{1,3}\.\d{1,3}(?::\d{1,5})?(?![\d.])"
).unwrap());
static HOST_LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r#"\[data-h\s*=\s*["']([A-Za-z0-9][A-Za-z0-9_.-]{0,62})["']\s*\]"#
).unwrap());
static HOST_COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"--h-[A-Za-z0-9_-]+").unwrap());
static HOST_MATCHER: LazyLock<MatcherCache> = LazyLock::new(MatcherCache::default);

fn scrub(input: &str, stylesheet: &str) -> Option<String> {
    // Stylesheet selectors declare the host labels present in the bundled personal dashboard.
    let names: Names = HOST_LABEL.captures_iter(stylesheet)
        .map(|m| m.map(|c| c[1].to_ascii_lowercase())).collect::<Result<_, _>>().ok()?;
    let text = PRIVATE_IP.try_replacen(input, 0, "■■").ok()?;
    let text = HOST_COLOR.try_replacen(&text, 0, "--member-host-color").ok()?;
    let text = match HOST_MATCHER.get(&names).ok()? {
        Some(rx) => rx.try_replacen(&text, 0, "host").ok()?.into_owned(),
        None => text.into_owned(),
    };
    Some(text)
}

async fn read(root: &Path, file: &str) -> Option<Vec<u8>> {
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let path = tokio::fs::canonicalize(root.join(file)).await.ok()?;
    if !path.starts_with(&root) || !tokio::fs::metadata(&path).await.ok()?.is_file() { return None; }
    tokio::fs::read(path).await.ok()
}

async fn read_scrubbed(root: &Path, file: &str) -> Option<String> {
    let text = String::from_utf8(read(root, file).await?).ok()?;
    if file == "app.css" { return scrub(&text, &text); }
    let stylesheet = String::from_utf8(read(root, "app.css").await?).ok()?;
    scrub(&text, &stylesheet)
}

pub(super) async fn login(r: &Req, root: &Path) -> Response<Body> {
    let page = read_scrubbed(root, "login.html").await
        .map(|text| text.replacen("<body>", "<body data-login=\"member\">", 1));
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
    let (_, ext) = rel.rsplit_once('.').unwrap();
    let (raw, content_type) = if ext == "ico" {
        let Some(raw) = read(root, rel).await else { return not_found() };
        (raw, "image/x-icon")
    } else {
        let content_type = match ext {
            "html" => "text/html; charset=utf-8", "js" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8", _ => "image/svg+xml",
        };
        let Some(mut text) = read_scrubbed(root, rel).await else { return not_found() };
        if rel == "index.html" {
            text = text.replacen("<body>", "<body data-profile=\"vessel\">", 1)
                .replace("<script src=\"/spider.js\"></script>", "");
        }
        (text.into_bytes(), content_type)
    };
    Response::builder().status(200).header("content-type", content_type).header("content-length", raw.len())
        .header("cache-control", "no-cache").body(if r.method == "HEAD" { Body::empty() } else { Body::from(raw) }).unwrap()
}

#[test]
fn static_host_labels_and_private_addresses_are_scrubbed() {
    let lan = std::net::Ipv4Addr::new(192, 168, 1, 7);
    let css = r#"[data-h="box-a"] { --hc: var(--h-box-a); } [data-h='box-b'] { --hc: var(--h-secondary); }"#;
    let asset = format!("const labels = ['BOX-A', 'box-b', 'box-b2', '{lan}:3000', '192.0.2.3'];");
    assert_eq!(scrub(&asset, css).unwrap(), "const labels = ['host', 'host', 'box-b2', '■■', '192.0.2.3'];");
    let css = scrub(css, css).unwrap();
    assert!(css.contains(r#"[data-h="host"]"#) && !css.contains("--h-"));
}
