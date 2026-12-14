use crate::members::registry::valid_id;
use crate::vessel::clean_auth::{self as clean, Device, Error as CleanError};

use super::{Body, CLEAN_PUBLIC_KEY, Members, NodeScope, Rendered, Req, Response, bearer, error, json, member_read_error, parse_qs, read_body, web};

impl Members {
    pub(super) async fn clean_api(&self, r: &mut Req, body: &mut Body) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        if r.path == CLEAN_PUBLIC_KEY { return self.clean_result(r, self.clean_public_key()).await; }
        let query = parse_qs(&r.query);
        let one = |key: &str| query.get(key).filter(|values| values.len() == 1).map(|v| v[0].as_str());
        let device = match (one("device"), one("host")) {
            (Some(d), None) | (None, Some(d)) => d,
            (Some(d), Some(h)) if d == h => d,
            _ => return self.clean_result(r, Err(CleanError::Denied)).await,
        };
        if !valid_id(device) { return self.clean_result(r, Err(CleanError::Denied)).await; }
        let id = r.members.as_ref().unwrap().member.as_ref().unwrap().id.clone();
        let device = Device { member:&id, id:device };
        let route = r.path.strip_prefix("/api/vessel/clean/").unwrap_or("");
        let now = crate::sign::now();
        if matches!(r.method.as_str(), "GET" | "HEAD") {
            let result = tokio::task::block_in_place(|| {
                if route == "card" { return clean::status(&self.decisions, device, one("id").unwrap_or(""), now as i64); }
                clean::browse(&self.decisions, device, route, |key| one(key).unwrap_or("").to_string(), now)
            });
            return self.clean_result(r, result).await;
        }
        if r.header("x-bridge") != Some("1") { return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await; }
        let value = match read_body(body, r).await {
            Ok(v) => v,
            Err(e) => return self.member_error(r, e).await,
        };
        let result = self.member_write(r, &id, || match (r.method.as_str(), route) {
            ("POST", "request") => clean::request(&self.decisions, device, &value, now as i64),
            ("DELETE", "grant") => clean::revoke(&self.decisions, device),
            _ => Err(CleanError::Missing),
        });
        match result {
            Ok(got) => {
                if let Ok(v) = &got {
                    self.registry.audit(&id, &r.ip, &r.path, &format!("{} · {}", device.id, v["id"].as_str().unwrap_or("")), true, 0);
                }
                self.clean_result(r, got).await
            }
            Err(e) => self.member_error(r, e).await,
        }
    }

    pub(super) async fn clean_node(&self, r: &mut Req, body: &mut Body) -> Response<Body> {
        let token = match bearer(&r.headers).map(str::to_string) {
            Some(t) if NodeScope::VesselLink.accepts(&t) => t,
            Some(_) => return member_read_error(r, 403, "清理连接需要 bvl_ 令牌"),
            None => return member_read_error(r, 401, "需要舰桥连接令牌"),
        };
        const INVALID_LINK: &str = "舰桥连接令牌无效或已过期";
        const UNAVAILABLE_LINK: &str = "成员或设备权限不可用";
        let link = || {
            let (d, s) = self.registry.snapshot()?;
            Ok::<_, super::Error>(self.registry.identify_link(&d, &s, &token)
                .map(|(member, id)| (member.to_owned(), id.to_owned())))
        };
        let (member, id) = match link() {
            Ok(Some(who)) => who,
            Ok(None) => return member_read_error(r, 401, INVALID_LINK),
            Err(_) => return member_read_error(r, 503, UNAVAILABLE_LINK),
        };
        let route = r.path.strip_prefix("/api/vessel/clean/").unwrap_or("");
        let db = self.decisions.as_path();
        let got = if r.method == "POST" {
            if r.header("x-bridge") != Some("1") { return member_read_error(r, 403, "缺少 X-Bridge 请求头"); }
            let value = match read_body(body, r).await {
                Ok(v) => v,
                Err(_) => return member_read_error(r, 400, "请求体要是 JSON 对象"),
            };
            tokio::task::block_in_place(|| {
                let (_lock, member, id) = self.registry.authorized_link(&token)?;
                let device = Device { member:&member, id:&id };
                let now = crate::sign::now() as i64;
                Ok(match route {
                    "grant" => clean::grant(db, device, &value),
                    "revoke" => clean::revoke(db, device),
                    "index" => clean::index(db, device, &value),
                    "claim" => clean::claim(db, device, &value, now),
                    "receipt" => clean::receipt(db, device, &value, now),
                    _ => Err(CleanError::Missing),
                })
            })
        } else {
            let device = Device { member:&member, id:&id };
            Ok(tokio::task::block_in_place(|| match route {
                "grant" => clean::grant_status(db, device),
                "cards" => self.clean_signer.as_ref().ok_or(CleanError::Unavailable)
                    .and_then(|signer| clean::cards(db, device, crate::sign::now() as i64, signer)),
                "public-key" => self.clean_public_key(),
                _ => Err(CleanError::Missing),
            }))
        };
        let (code, v) = match got {
            Ok(Ok(v)) => (200, v),
            Ok(Err(e)) => clean_error(e),
            Err(super::Error::AuthenticationChanged) => return member_read_error(r, 401, INVALID_LINK),
            Err(_) => return member_read_error(r, 503, UNAVAILABLE_LINK),
        };
        let gzip_min = if matches!(r.method.as_str(), "GET" | "HEAD") { self.gzip_min } else { usize::MAX };
        let response = web::json(&r.method, &r.target, &r.headers, code, &Rendered::new(v.to_string(), String::new()), &[], gzip_min);
        if r.method != "POST" {
            match link() {
                Ok(Some(current)) if current == (member, id) => {}
                Ok(_) => return member_read_error(r, 401, INVALID_LINK),
                Err(_) => return member_read_error(r, 503, UNAVAILABLE_LINK),
            }
        }
        response
    }

    async fn clean_result(&self, r: &Req, result: std::result::Result<serde_json::Value, CleanError>) -> Response<Body> {
        let (code, payload) = match result {
            Ok(v) => (if r.path.ends_with("/request") { 201 } else { 200 }, v),
            Err(e) => clean_error(e),
        };
        self.send_json(r, code, &payload, &[]).await
    }

    fn clean_public_key(&self) -> Result<serde_json::Value, CleanError> {
        let key = self.clean_signing_key().ok_or(CleanError::Unavailable)?;
        Ok(json!({"ok":true,"public_key":key}))
    }
}

fn clean_error(err: CleanError) -> (u16, serde_json::Value) {
    let (code, message) = match err {
        CleanError::Denied => (403, "没有设备或目录授权，或设备回执不匹配"),
        CleanError::Invalid => (400, "文件索引或清理请求格式错误"),
        CleanError::Missing => (404, "没有这项清理记录"),
        CleanError::Conflict => (409, "授权版本、路径或确认状态已变化"),
        CleanError::Unavailable => (503, "舰艇清理服务不可用"),
    };
    (code, error(message))
}
