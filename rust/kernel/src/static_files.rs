//! 页面文件（server.py 交给 SimpleHTTPRequestHandler 的那部分）：路径规整、防穿越、Content-Type、Last-Modified、If-Modified-Since → 304、找不到 404。
//! 没有扩展名、以 / 结尾的路径回首页（server.py do_GET 里改写成 /index.html）。

use axum::body::Body;
use bytes::Bytes;
use http::{HeaderMap, Response};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::web;

pub struct Static {
    pub dir: PathBuf,
    /// 扩展名（带点、小写）→ Content-Type；启动时问过滤子进程（本机 Python 的 mimetypes，和原版一样读 /etc/mime.types）
    pub mime: HashMap<String, String>,
}

/// 目录里出现过的扩展名。
pub fn extensions(dir: &Path) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(x) = p.extension().and_then(|x| x.to_str()) {
                out.insert(format!(".{}", x.to_ascii_lowercase()));
            }
        }
    }
    out.into_iter().collect()
}

fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (b.get(i + 1).and_then(|c| (*c as char).to_digit(16)), b.get(i + 2).and_then(|c| (*c as char).to_digit(16))) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// SimpleHTTPRequestHandler.translate_path：去掉查询和片段、解码、normpath、丢掉 . 和 ..。回 (路径, 是否以 / 结尾)。
fn translate(dir: &Path, target: &str) -> (PathBuf, bool) {
    let path = target.split('?').next().unwrap_or("").split('#').next().unwrap_or("");
    let trailing = path.trim_end().ends_with('/');
    let path = unquote(path);
    let mut words: Vec<&str> = Vec::new();
    for w in path.split('/') {
        match w {
            "" | "." => {}
            ".." => {
                words.pop();
            }
            w => words.push(w),
        }
    }
    let mut p = dir.to_path_buf();
    for w in words {
        p.push(w);
    }
    (p, trailing)
}

/// 秒数 → IMF-fixdate（"Sun, 29 Nov 2026 01:16:08 GMT"），和 email.utils.formatdate(usegmt=True) 一样。
pub fn http_date(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    // civil_from_days（Howard Hinnant）
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if mo <= 2 { 1 } else { 0 };
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(mo - 1) as usize];
    format!("{wd}, {d:02} {mon} {y} {h:02}:{m:02}:{s:02} GMT")
}

/// IMF-fixdate → 秒数（浏览器送的 If-Modified-Since 都是这个格式；别的格式认不出就当没送，和原版解析失败时一样）。
fn parse_http_date(s: &str) -> Option<i64> {
    let p: Vec<&str> = s.split_whitespace().collect();
    if p.len() != 6 || !p[0].ends_with(',') || (p[5] != "GMT" && p[5] != "UTC") {
        return None;
    }
    let d: i64 = p[1].parse().ok()?;
    let mo = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| *m == p[2])? as i64 + 1;
    let y: i64 = p[3].parse().ok()?;
    let t: Vec<i64> = p[4].split(':').map(|x| x.parse().ok()).collect::<Option<Vec<_>>>()?;
    if t.len() != 3 {
        return None;
    }
    // days_from_civil
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + t[0] * 3600 + t[1] * 60 + t[2])
}

impl Static {
    fn mime_of(&self, p: &Path) -> String {
        let ext = p.extension().and_then(|x| x.to_str()).map(|x| format!(".{}", x.to_ascii_lowercase())).unwrap_or_default();
        self.mime.get(&ext).cloned().unwrap_or_else(|| "application/octet-stream".into())
    }

    pub async fn serve(&self, method: &str, target: &str, req: &HeaderMap) -> Response<Body> {
        let path_only = target.split('?').next().unwrap_or("/");
        let base = path_only.rsplit('/').next().unwrap_or("");
        let target = if path_only.ends_with('/') || !base.contains('.') { "/index.html".to_string() } else { target.to_string() };
        let (mut p, trailing) = translate(&self.dir, &target);
        if p.is_dir() {
            if !trailing {   // 原版：301 到加了 / 的地址
                let (path, q) = target.split_once('?').map_or((target.as_str(), None), |(a, b)| (a, Some(b)));
                let loc = format!("{path}/{}", q.map_or(String::new(), |q| format!("?{q}")));
                return Response::builder().status(301).header("location", loc).header("content-length", "0").header("cache-control", "no-cache").body(Body::empty()).unwrap();
            }
            match ["index.html", "index.htm"].iter().map(|i| p.join(i)).find(|x| x.is_file()) {
                Some(x) => p = x,
                None => return web::error_page(method, &target, 404, "File not found", "Nothing matches the given URI"),
            }
        } else if trailing {
            return web::error_page(method, &target, 404, "File not found", "Nothing matches the given URI");
        }
        let Ok(meta) = tokio::fs::metadata(&p).await else {
            return web::error_page(method, &target, 404, "File not found", "Nothing matches the given URI");
        };
        let mtime = crate::platform::mtime_parts(&meta).0;
        if !req.contains_key("if-none-match") {
            if let Some(ims) = req.get("if-modified-since").and_then(|v| v.to_str().ok()).and_then(parse_http_date) {
                if mtime <= ims {
                    return Response::builder().status(304).header("cache-control", "no-cache").body(Body::empty()).unwrap();
                }
            }
        }
        let data = if method == "HEAD" { None } else {
            match tokio::fs::read(&p).await {
                Ok(d) => Some(Bytes::from(d)),
                Err(_) => return web::error_page(method, &target, 404, "File not found", "Nothing matches the given URI"),
            }
        };
        Response::builder().status(200).header("content-type", self.mime_of(&p)).header("content-length", meta.len().to_string())
            .header("last-modified", http_date(mtime)).header("cache-control", "no-cache")
            .body(data.map_or_else(Body::empty, Body::from)).unwrap()
    }
}
