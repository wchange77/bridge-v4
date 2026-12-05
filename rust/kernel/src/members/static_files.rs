use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use fancy_regex::Regex;

use crate::{plugins::Req, web};
use super::view::Names;

static ALLOWED: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"\A(?:index\.html|login\.html|vessel\.html|fleet\.html|app\.js|[a-z]+\.css|icon\.(?:svg|ico)|core/[a-z]+\.js|views/(?:projects|members|pod|pod_shell|pod_chat|pod_fleet|pod_weekly|pod_plugins)\.js|vendor/[A-Za-z0-9._-]+\.js)\z"
).unwrap());
static PRIVATE_IP: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"(?<![\d.])(?:10\.\d{1,3}|192\.168|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\.\d{1,3}\.\d{1,3}(?::\d{1,5})?(?![\d.])"
).unwrap());
static HOST_LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r#"\[data-h\s*=\s*["']([A-Za-z0-9][A-Za-z0-9_.-]{0,62})["']\s*\]"#
).unwrap());
static HOST_COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"--h-[A-Za-z0-9_-]+").unwrap());
static HOST_MATCHER: LazyLock<Mutex<Option<(Names, Option<Arc<Regex>>)>>> = LazyLock::new(|| Mutex::new(None));

fn host_regex(names: &Names) -> Result<Option<Arc<Regex>>, fancy_regex::Error> {
    let mut cache = HOST_MATCHER.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, rx)) = cache.as_ref().filter(|(old, _)| old == names) {
        return Ok(rx.clone());
    }
    let regex = if names.is_empty() {
        None
    } else {
        let mut terms: Vec<_> = names.iter().collect();
        terms.sort_by_key(|s| (std::cmp::Reverse(s.chars().count()), s.as_str()));
        let alternatives = terms.into_iter().map(|s| fancy_regex::escape(s).into_owned()).collect::<Vec<_>>().join("|");
        // Keep `data.upstream.foo` / `data.upstream?.foo` wire property lookups intact while scrubbing host labels everywhere else.
        Some(Arc::new(Regex::new(&format!(
            r"(?<![A-Za-z0-9_])(?<!upstream\.)(?<!upstream\?\.)(?i:{alternatives})(?![A-Za-z0-9_])"
        ))?))
    };
    *cache = Some((names.clone(), regex.clone()));
    Ok(regex)
}

fn scrub(input: &str, stylesheet: &str) -> Option<String> {
    // Stylesheet selectors declare the host labels present in the bundled personal dashboard.
    let names: Names = HOST_LABEL.captures_iter(stylesheet)
        .map(|m| m.map(|c| c[1].to_ascii_lowercase())).collect::<Result<_, _>>().ok()?;
    let text = PRIVATE_IP.try_replacen(input, 0, "[redacted]").ok()?;
    let text = HOST_COLOR.try_replacen(&text, 0, "--member-host-color").ok()?;
    let text = match host_regex(&names).ok()? {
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

async fn read_optional(root: &Path, file: &str) -> Option<Option<Vec<u8>>> {
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let candidate = root.join(file);
    match tokio::fs::symlink_metadata(&candidate).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
        Ok(_) => {}
    }
    read(&root, file).await.map(Some)
}

async fn read_scrubbed(root: &Path, file: &str) -> Option<String> {
    let text = String::from_utf8(read(root, file).await?).ok()?;
    if file == "app.css" { return scrub(&text, &text); }
    let stylesheet = match read_optional(root, "app.css").await? {
        Some(raw) => String::from_utf8(raw).ok()?,
        None => String::new(),
    };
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
    } else if matches!(decoded.as_ref(), "/devices" | "/devices/") {
        "fleet.html"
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
    let asset = format!("const labels = ['BOX-A', 'box-b', 'box-b2', '{lan}:3000', '192.0.2.3']; const up = data.upstream?.box_a ?? data.upstream?.box-a ?? data.upstream.box-b;");
    assert_eq!(
        scrub(&asset, css).unwrap(),
        "const labels = ['host', 'host', 'box-b2', '[redacted]', '192.0.2.3']; const up = data.upstream?.box_a ?? data.upstream?.box-a ?? data.upstream.box-b;"
    );
    let css = scrub(css, css).unwrap();
    assert!(css.contains(r#"[data-h="host"]"#) && !css.contains("--h-"));
}

#[tokio::test]
async fn devices_page_and_its_module_are_served() {
    let dir = crate::platform::preferred_tmp_dir().join(format!("bridge-static-fleet-{}", crate::sign::hex(&crate::sign::random(6))));
    std::fs::create_dir_all(dir.join("views")).unwrap();
    std::fs::write(dir.join("fleet.html"), "<h1>设备</h1>").unwrap();
    std::fs::write(dir.join("views/pod_fleet.js"), "export const x = 1;").unwrap();
    std::fs::write(dir.join("views/pod_weekly.js"), "export const w = 1;").unwrap();
    std::fs::write(dir.join("views/pod_plugins.js"), "export const p = 1;").unwrap();
    let get = |path: &str| Req { ip: "127.0.0.1".into(), method: "GET".into(), target: path.into(), path: path.into(),
        query: String::new(), headers: Default::default(), members: None };
    for (path, body) in [
        ("/devices", "<h1>设备</h1>"),
        ("/devices/", "<h1>设备</h1>"),
        ("/views/pod_fleet.js", "export const x = 1;"),
        ("/views/pod_weekly.js", "export const w = 1;"),
        ("/views/pod_plugins.js", "export const p = 1;"),
    ] {
        let response = serve(&get(path), &dir).await;
        assert_eq!(response.status(), 200, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16).await.unwrap();
        assert_eq!(bytes, body.as_bytes(), "{path}");
    }
    assert_eq!(serve(&get("/views/fleet.js"), &dir).await.status(), 404);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn missing_app_css_degrades_safely_without_404() {
    let dir = std::env::temp_dir().join(format!("bridge-static-no-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lan = std::net::Ipv4Addr::new(10, 20, 30, 40);
    std::fs::write(dir.join("vessel.html"), format!("<!-- {lan} --h-foo --><h1>Pod</h1>")).unwrap();
    let served = read_scrubbed(&dir, "vessel.html").await.expect("missing app.css must not fail closed to 404");
    assert_eq!(served, "<!-- [redacted] --member-host-color --><h1>Pod</h1>");
    let _ = std::fs::remove_dir_all(&dir);
}
