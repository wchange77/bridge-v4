use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use axum::{extract::Request, response::Response};
use serde_json::{Map, Value, json};
use vessel_intel::{Error, LocalLlm, Privacy, parse_http_url};

use crate::{
    config::Config,
    members::{
        Members,
        registry::{Level, level, map, repo_of, valid_id, valid_project},
    },
    web::{self, Rendered},
};

#[derive(Clone, Copy, Debug)]
pub(super) struct ListenerAddr(pub(super) SocketAddr);

pub(super) struct Metadata {
    pub(super) vessel_url: Option<String>,
    pub(super) explicit_vessel_url: bool,
    pub(super) bound_origins: Vec<String>,
    pub(super) local_llm_url: Option<String>,
    pub(super) local_llm_model: Option<String>,
    pub(super) privacy: Privacy,
}

impl Metadata {
    pub(super) fn configured(
        cfg: &Config,
        bound_addrs: &[SocketAddr],
        privacy: Privacy,
    ) -> Result<Self, String> {
        let mut bound_origins = Vec::new();
        for &address in bound_addrs {
            if !address.ip().is_unspecified() {
                let candidate = origin(&format!("http://{address}"))?;
                if !bound_origins.contains(&candidate) {
                    bound_origins.push(candidate);
                }
            }
        }
        let explicit = text(&cfg.raw, "vessel_url")?;
        let explicit_vessel_url = explicit.is_some();
        let vessel_url = match explicit {
            Some(url) => Some(origin(url)?),
            None => bound_origins.first().cloned(),
        };
        let model = text(&cfg.raw, "local_llm_model")?;
        let local_llm_url = local_model(text(&cfg.raw, "local_llm_url")?, model)?;
        let local_llm_model = local_llm_url
            .as_ref()
            .and_then(|_| model.map(str::to_owned));
        Ok(Self {
            vessel_url,
            explicit_vessel_url,
            bound_origins,
            local_llm_url,
            local_llm_model,
            privacy,
        })
    }

    fn effective_vessel_url(&self, request: &Request) -> Option<&str> {
        if self.explicit_vessel_url {
            return self.vessel_url.as_deref();
        }
        if let Some(ListenerAddr(local)) = request.extensions().get::<ListenerAddr>() {
            if let Ok(candidate) = origin(&format!("http://{local}")) {
                if let Some(matched) = self.bound_origins.iter().find(|o| *o == &candidate) {
                    return Some(matched.as_str());
                }
            }
        } else if let Some(host) = request
            .headers()
            .get(http::header::HOST)
            .and_then(|v| v.to_str().ok())
            .or_else(|| request.uri().authority().map(|a| a.as_str()))
        {
            let trimmed = host.trim();
            if !trimmed.is_empty() && !trimmed.contains('/') && !trimmed.contains('@') {
                if let Ok(candidate) = origin(&format!("http://{trimmed}")) {
                    if let Some(matched) = self.bound_origins.iter().find(|o| *o == &candidate) {
                        return Some(matched.as_str());
                    }
                }
            }
        }
        self.vessel_url.as_deref()
    }

    pub(super) fn for_member(&self, data: &Value, member: &str, key: Option<&str>) -> Value {
        self.for_member_with_url(data, member, key, self.vessel_url.as_deref())
    }

    fn for_member_with_url(
        &self,
        data: &Value,
        member: &str,
        key: Option<&str>,
        vessel_url: Option<&str>,
    ) -> Value {
        let projects = project_entries(data, member, &self.privacy);
        let allowed_ids: Vec<&str> = projects.iter().map(|(id, _)| id.as_str()).collect();
        let foreign: Vec<_> = map(&data["projects"])
            .filter(|(id, _)| allowed_ids.binary_search(&id.as_str()).is_err())
            .flat_map(|(id, _)| [id.clone(), repo_of(data, id).to_owned()])
            .chain(
                map(&data["members"])
                    .filter(|(id, _)| id.as_str() != member)
                    .map(|(id, _)| id.clone()),
            )
            .filter(|label| label.len() >= 3 && label.bytes().any(|b| b.is_ascii_alphabetic()))
            .collect();
        let allowed = |text: &'_ str| self.privacy.check(text, &foreign).is_ok();
        let llm_url = self.local_llm_url.as_deref().filter(|url| allowed(url));
        let llm_model = llm_url.and_then(|_| {
            self.local_llm_model
                .as_deref()
                .filter(|name| allowed(name))
        });
        document(
            vessel_url.filter(|url| allowed(url)),
            llm_url,
            llm_model,
            key,
            projects,
        )
    }

    /// 只有选中一个可派卡的公开项目才列出可接卡者。无参通告仍然只含项目和仓库名。
    fn project_grants(&self, data: &Value, member: &str, project: &str, device: bool) -> Value {
        let (Some(repo), Some(access)) =
            (public_repo(data, project, &self.privacy), level(data, member, project))
        else {
            return json!({"projects":[]});
        };
        let mut recipients = Vec::new();
        if access != Level::Read {
            let foreign = super::intel_bridge::other_project_labels(data, Some(project));
            for (id, _) in map(&data["members"]) {
                if !valid_id(id) || super::intel_bridge::service_actor(id)
                    || self.privacy.check(id, &foreign).is_err()
                {
                    continue;
                }
                if let Some(grant) = level(data, id, project).filter(|v| *v != Level::Read) {
                    recipients.push(json!({"member":id,"access":grant.name()}));
                }
            }
        }
        let mut row = json!({"project_id":project,"repo":repo,"access":access.name(),"recipients":recipients});
        if device {
            row["git_key_count"] = json!(crate::git_gate::project_key_count(data, member, project));
        }
        json!({"projects":[row]})
    }

    fn authorized_document(
        &self,
        members: &Members,
        request: &Request,
    ) -> vessel_intel::Result<Value> {
        let headers = request.headers();
        let (identity, data) = members.intel_snapshot(headers)?;
        let id = identity
            .member()
            .filter(|id| !super::intel_bridge::service_actor(id))
            .ok_or(Error::Forbidden)?;
        #[derive(serde::Deserialize)]
        struct Selection {
            project: Option<String>,
        }
        let axum::extract::Query(query) = axum::extract::Query::<Selection>::try_from_uri(request.uri())
            .map_err(|_| Error::Invalid)?;
        let document = match query.project {
            Some(project) => self.project_grants(&data, id, &project, matches!(identity, vessel_intel::Identity::Link(_))),
            None => self.for_member_with_url(
                &data,
                id,
                members.clean_signing_key(),
                self.effective_vessel_url(request),
            ),
        };
        let (current, grants) = members.intel_snapshot(headers)?;
        if current.member() != Some(id) || (!Arc::ptr_eq(&data, &grants) && data != grants) {
            return Err(Error::Forbidden);
        }
        Ok(document)
    }

    pub(super) fn response(&self, members: &Members, request: &Request) -> Response {
        let (code, document) = match self.authorized_document(members, request) {
            Ok(value) => (200, value),
            Err(Error::Auth) => (
                401,
                json!({"ok":false, "error":"需要有效的成员会话或设备令牌"}),
            ),
            Err(Error::Invalid) => (400, json!({"ok":false, "error":"项目查询格式错误"})),
            Err(Error::Forbidden) => (403, json!({"ok":false, "error":"入舰信息访问被拒绝"})),
            Err(_) => (503, json!({"ok":false, "error":"入舰信息暂不可用"})),
        };
        web::json(
            request.method().as_str(),
            request.uri().path(),
            request.headers(),
            code,
            &Rendered::new(document.to_string(), String::new()),
            &[],
            usize::MAX,
        )
    }
}

pub(super) fn text<'a>(raw: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| format!("{key} 须是字符串")),
    }
}

pub(super) fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden_ip(IpAddr::V4(v4));
            }
            let head = v6.segments()[0];
            v6.is_unspecified()
                || v6.is_multicast()
                || (head & 0xffc0) == 0xfe80
                || (head & 0xfe00) == 0xfc00
        }
    }
}

pub(super) fn is_cleartext_allowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4 == Ipv4Addr::LOCALHOST
                || v4.is_private()
                || matches!(v4.octets(), [100, 64..=127, ..])
        }
        IpAddr::V6(v6) => v6 == Ipv6Addr::LOCALHOST,
    }
}

pub(super) fn origin(input: &str) -> Result<String, String> {
    let invalid = || {
        "vessel_url 须是无凭证、路径、查询和编码的 HTTPS 地址，或回环/局域网私网/Tailscale HTTP 地址"
            .to_string()
    };
    if input.contains('%') {
        return Err(invalid());
    }
    let url = parse_http_url(input).map_err(|_| invalid())?;
    if url.path() != "/" || url.query().is_some() || !safe_url(input, url.path()) {
        return Err(invalid());
    }
    let host = url.host_str().ok_or_else(invalid)?;
    let parsed_ip: Option<IpAddr> = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
        .parse()
        .ok();
    match url.scheme() {
        "https" => {
            if parsed_ip.is_some_and(is_forbidden_ip) {
                return Err(invalid());
            }
        }
        "http" => {
            if !parsed_ip.is_some_and(is_cleartext_allowed_ip) {
                return Err(invalid());
            }
        }
        _ => return Err(invalid()),
    }
    Ok(url.origin().ascii_serialization())
}

pub(super) fn local_model(
    url: Option<&str>,
    model: Option<&str>,
) -> Result<Option<String>, String> {
    let (url, model) = match (url, model) {
        (None, None) => return Ok(None),
        (Some(url), Some(model)) => (url, model),
        _ => return Err("local_llm_url 和 local_llm_model 须同时设置".into()),
    };
    let local = LocalLlm::new(url, model).map_err(|_| "本地模型的 URL 或模型名无效")?;
    if local.url().query().is_some() || !safe_url(url, local.url().path()) {
        return Err("供入舰使用的本地模型 URL 不得含查询参数或私密信息".into());
    }
    Ok(Some(local.url().to_string()))
}

fn safe_url(input: &str, path: &str) -> bool {
    let privacy = Privacy::default();
    input.len() <= 512
        && privacy.check(input, &[]).is_ok()
        && privacy.check(path, &[]).is_ok()
        && !path.split('/').any(super::paths::sensitive_component)
}

pub(super) fn public_repo<'a>(data: &'a Value, id: &'a str, privacy: &Privacy) -> Option<&'a str> {
    let row = data["projects"].get(id)?.as_object()?;
    let repo = repo_of(data, id);
    (public_project_name(id, privacy)
        && public_name(repo, privacy)
        && row
            .get("public_engineering")
            .is_none_or(|value| value == true)
        && !crate::config::truthy(row.get("private"))
        && row.get("visibility").is_none_or(|value| value == "public"))
    .then_some(repo)
}

fn public_name(name: &str, privacy: &Privacy) -> bool {
    valid_project(name)
        && !name.contains("..")
        && !super::paths::sensitive_component(name)
        && privacy.check(name, &[]).is_ok()
}

pub(super) fn public_project_name(name: &str, privacy: &Privacy) -> bool {
    name.len() <= 80 && public_name(name, privacy)
}

pub(super) fn project_entries(data: &Value, member: &str, privacy: &Privacy) -> Vec<(String, String)> {
    let mut projects: Vec<_> = map(&data["projects"])
        .filter_map(|(id, _)| {
            let repo = public_repo(data, id, privacy)?;
            level(data, member, id)?;
            Some((id.clone(), repo.to_owned()))
        })
        .collect();
    projects.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    projects
}

fn document(
    vessel_url: Option<&str>,
    local_llm_url: Option<&str>,
    local_llm_model: Option<&str>,
    signing_key: Option<&str>,
    projects: Vec<(String, String)>,
) -> Value {
    let projects: Vec<Value> = projects
        .into_iter()
        .map(|(project_id, repo)| json!({ "project_id": project_id, "repo": repo }))
        .collect();
    json!({
        "schema": "bridge-vessel-join-v1",
        "vessel_url": vessel_url,
        "intel_url": vessel_url,
        "local_llm_url": local_llm_url,
        "local_llm_model": local_llm_model,
        "clean_signing_key": signing_key,
        "projects": projects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_metadata_redacts_restricted_labels_and_host_paths() {
        let metadata = Metadata {
            vessel_url: Some("https://vessel.example".into()),
            explicit_vessel_url: true,
            bound_origins: Vec::new(),
            local_llm_url: Some("https://models.example/locked-project/reply".into()),
            local_llm_model: Some("example/model".into()),
            privacy: Privacy::new(vec![vessel_intel::digest("restricted-fixture")]),
        };
        let data = json!({
            "members":{"fixture-member":{"role":"member","status":"active"}},
            "projects":{
                "shared-project":{"repo":"example"},
                "locked-project":{"repo":"example-other"},
                "masked-project":{"repo":"restricted-fixture"},
                "private-project":{"repo":"example-private","private":true}
            },
            "grants":{"fixture-member":{"shared-project":"ro","masked-project":"ro","private-project":"ro"}}
        });
        let view = metadata.for_member(&data, "fixture-member", None);
        assert_eq!(
            view["projects"],
            json!([{"project_id": "shared-project", "repo": "example"}])
        );
        assert_eq!(view["local_llm_url"], Value::Null);
        assert_eq!(view["local_llm_model"], Value::Null);
        assert_eq!(view["vessel_url"], "https://vessel.example");
        assert!(
            local_model(
                Some("https://models.example/%68ome/fixture/reply"),
                Some("example/model")
            )
            .is_err()
        );
        assert!(
            local_model(
                Some("https://models.example/reply?version=2"),
                Some("example/model")
            )
            .is_err()
        );
    }

    #[test]
    fn numeric_projects_and_two_char_members_do_not_redact_vessel_or_llm_urls() {
        let metadata = Metadata {
            vessel_url: Some("http://10.0.0.10:8791".into()),
            explicit_vessel_url: false,
            bound_origins: vec![format!("http://{}:8791", std::net::Ipv4Addr::new(10, 0, 0, 10))],
            local_llm_url: Some("http://10.0.0.5:8009/v1/systemone".into()),
            local_llm_model: Some("example/v1-ai".into()),
            privacy: Privacy::default(),
        };
        let data = json!({
            "members": {
                "alice": {"role": "member", "status": "active"},
                "v1": {"role": "member", "status": "active"},
                "ai": {"role": "member", "status": "active"},
                "co": {"role": "member", "status": "active"},
                "other-member": {"role": "member", "status": "active"}
            },
            "projects": {
                "shared-project": {"repo": "example"},
                "10": {"repo": "10"},
                "8791": {"repo": "8791"},
                "8009": {"repo": "8009"}
            },
            "grants": {
                "alice": {"shared-project": "ro"}
            }
        });
        let view = metadata.for_member(&data, "alice", None);
        assert_eq!(view["vessel_url"], "http://10.0.0.10:8791");
        assert_eq!(view["intel_url"], "http://10.0.0.10:8791");
        assert_eq!(view["local_llm_url"], "http://10.0.0.5:8009/v1/systemone");
        assert_eq!(view["local_llm_model"], "example/v1-ai");

        // A 3+ char alphabetic foreign member label still triggers redaction.
        let leaky = Metadata {
            vessel_url: Some("https://other-member.example".into()),
            explicit_vessel_url: true,
            bound_origins: Vec::new(),
            local_llm_url: Some("http://10.0.0.5:8009/v1/systemone".into()),
            local_llm_model: Some("example/v1-ai".into()),
            privacy: Privacy::default(),
        };
        let redacted = leaky.for_member(&data, "alice", None);
        assert_eq!(redacted["vessel_url"], Value::Null);
        assert_eq!(redacted["intel_url"], Value::Null);
        assert_eq!(redacted["local_llm_url"], "http://10.0.0.5:8009/v1/systemone");
    }

    #[test]
    fn selected_project_only_advertises_authorized_card_recipients() {
        let cfg = Config { raw: Map::new(), app: std::path::PathBuf::from("/fixture") };
        let meta = Metadata::configured(&cfg, &[], Privacy::new(vec![vessel_intel::digest("masked")])).unwrap();
        let member = json!({"role":"member","status":"active"});
        let data = json!({
            "members":{"alice":member,"bob":member,"reader":member,"other":member,"masked":member,
                "vessel-system":member, "vessel-bot":member, "lost":{"role":"member","status":"disabled"},
                "guest":{"role":"guest","status":"active"}},
            "projects":{"alpha":{"repo":"example"},"beta":{},"hidden":{"private":true}},
            "grants":{"alice":{"alpha":"handback","hidden":"merge"},"bob":{"alpha":"merge"},
                "reader":{"alpha":"ro"},"guest":{"alpha":"merge"},"other":{"beta":"merge"},
                "lost":{"alpha":"merge"},"masked":{"alpha":"merge"},"vessel-system":{"alpha":"merge"},
                "vessel-bot":{"alpha":"handback"}}
        });
        let grant = |member, project| meta.project_grants(&data, member, project, false);
        assert_eq!(grant("alice","alpha"), json!({"projects":[{"project_id":"alpha","repo":"example",
            "access":"handback","recipients":[{"member":"alice","access":"handback"},{"member":"bob","access":"merge"}]}]}));
        for id in ["reader", "guest"] {
            let info = grant(id,"alpha");
            assert_eq!(info["projects"][0]["access"], "ro");
            assert_eq!(info["projects"][0]["recipients"], json!([]));
        }
        for name in ["beta", "hidden", "missing"] {
            assert_eq!(grant("alice", name), json!({"projects":[]}));
        }
        assert_eq!(meta.for_member(&data, "alice", None)["projects"], json!([{"project_id":"alpha","repo":"example"}]));
    }

    #[test]
    fn selected_device_gets_only_its_own_project_key_count() {
        let cfg = Config { raw: Map::new(), app: std::path::PathBuf::from("/fixture") };
        let meta = Metadata::configured(&cfg, &[], Privacy::default()).unwrap();
        let key = format!("ssh-ed25519 {} example", "B".repeat(68));
        let data = json!({
            "members":{
                "alice":{"role":"member","status":"active","keys":[
                    {"id":"000000000001","key":key},
                    {"id":"000000000002","key":key,"project":"alpha"},
                    {"id":"000000000003","key":key,"project":"other"},
                    {"id":"bad","key":key}
                ]},
                "bob":{"role":"member","status":"active","keys":[{"id":"000000000004","key":key,"project":""}]},
                "reader":{"role":"member","status":"active","keys":[{"id":"000000000005","key":key,"project":"beta"}]},
                "guest":{"role":"guest","status":"active","keys":[{"id":"000000000006","key":key}]}
            },
            "projects":{"alpha":{},"beta":{},"other":{},"hidden":{"private":true}},
            "grants":{"alice":{"alpha":"handback","beta":"ro","hidden":"ro"},
                "bob":{"alpha":"merge"},"reader":{"alpha":"ro"},"guest":{"alpha":"ro"}}
        });
        let device = |member, project| meta.project_grants(&data, member, project, true);
        let mut expected = meta.project_grants(&data, "alice", "alpha", false);
        assert!(expected["projects"][0].get("git_key_count").is_none());
        expected["projects"][0]["git_key_count"] = json!(2);
        assert_eq!(device("alice", "alpha"), expected);
        assert_eq!(device("alice", "beta")["projects"][0]["git_key_count"], 1);
        assert_eq!(device("bob", "alpha")["projects"][0]["git_key_count"], 1);
        assert_eq!(device("reader", "alpha")["projects"][0]["git_key_count"], 0);
        assert_eq!(device("guest", "alpha")["projects"][0]["git_key_count"], 0);
        for project in ["hidden", "other", "unknown"] {
            assert_eq!(device("alice", project), json!({"projects":[]}));
        }
        assert_eq!(meta.for_member(&data, "alice", None)["projects"],
            json!([{"project_id":"alpha","repo":"alpha"},{"project_id":"beta","repo":"beta"}]));
    }

    #[test]
    fn origin_allows_lan_tailscale_loopback_http_and_safe_https_only() {
        for ok in [
            "http://127.0.0.1:8791",
            "http://[::1]:8791",
            "http://10.0.0.10:8791",
            "http://172.16.0.1:8791",
            "http://172.31.255.254:8791",
            "http://192.168.1.20:8791",
            "http://100.64.0.1:8791",
            "http://100.127.255.254:8791",
            "https://vessel.example",
            "https://vessel.example:8443",
            "https://198.51.100.10:8443",
            "https://10.0.0.10:8443",
            "https://127.0.0.1:8443",
            "https://[::1]:8443",
        ] {
            assert!(origin(ok).is_ok(), "expected ok: {ok}");
        }
        for bad in [
            "http://127.0.0.2:8791",
            "http://localhost:8791",
            "http://vessel.lan:8791",
            "http://vessel.local:8791",
            "http://vessel.example:8791",
            "http://172.32.0.1:8791",
            "http://100.63.255.255:8791",
            "http://100.128.0.1:8791",
            "http://198.51.100.10:8791",
            "http://169.254.169.254:8791",
            "http://[fe80::1]:8791",
            "http://[fc00::1]:8791",
            "http://[fd12::1]:8791",
            "http://[::ffff:10.0.0.10]:8791",
            "http://[::ffff:127.0.0.1]:8791",
            "http://0.0.0.0:8791",
            "http://[::]:8791",
            "http://10.0.0.10:0",
            "https://vessel.example:0",
            "https://169.254.169.254",
            "https://[fe80::1]",
            "https://[fc00::1]",
            "https://[fd00::1]",
            "https://0.0.0.0",
            "https://[::]",
            "https://255.255.255.255",
            "https://224.0.0.1",
            "https://[ff02::1]",
            "https://[::ffff:169.254.169.254]",
            "https://[::ffff:0.0.0.0]",
            "https://vessel.example/%2e",
            "https://vessel.example/path",
            "https://vessel.example/?q=1",
            "https://user:pass@vessel.example",
        ] {
            assert!(origin(bad).is_err(), "expected err: {bad}");
        }
    }

    #[test]
    fn dual_bind_join_selects_request_interface_and_preserves_explicit_vessel_url() {
        let lan = SocketAddr::from(([172, 19, 42, 5], 8791));
        let ts = SocketAddr::from(([100, 68, 42, 5], 8791));
        let lan_origin = format!("http://{lan}");
        let ts_origin = format!("http://{ts}");
        let cfg = Config { raw: Map::new(), app: std::path::PathBuf::from("/fixture") };
        let meta = Metadata::configured(&cfg, &[lan, ts], Privacy::default()).unwrap();
        let data = json!({
            "members": {"alice": {"role": "member", "status": "active"}},
            "projects": {"demo": {"repo": "demo"}},
            "grants": {"alice": {"demo": "ro"}}
        });

        // 1. Accepting listener on Tailscale returns Tailscale origin even if Host header is spoofed.
        let mut ts_req = Request::builder()
            .uri("/api/vessel/join-info")
            .header(http::header::HOST, "evil.example:8791")
            .body(axum::body::Body::empty())
            .unwrap();
        ts_req.extensions_mut().insert(ListenerAddr(ts));
        let ts_url = meta.effective_vessel_url(&ts_req);
        assert_eq!(ts_url, Some(ts_origin.as_str()));
        let ts_doc = meta.for_member_with_url(&data, "alice", None, ts_url);
        assert_eq!(ts_doc["vessel_url"], ts_origin);
        assert_eq!(ts_doc["intel_url"], ts_origin);

        // 2. Accepting listener on LAN returns LAN origin.
        let mut lan_req = Request::builder()
            .uri("/api/vessel/join-info")
            .body(axum::body::Body::empty())
            .unwrap();
        lan_req.extensions_mut().insert(ListenerAddr(lan));
        assert_eq!(meta.effective_vessel_url(&lan_req), Some(lan_origin.as_str()));

        // 3. Without ListenerAddr, only an exact bound origin Host is accepted; untrusted Host falls back to primary.
        let ts_host_req = Request::builder()
            .uri("/api/vessel/join-info")
            .header(http::header::HOST, ts.to_string())
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(meta.effective_vessel_url(&ts_host_req), Some(ts_origin.as_str()));

        let other_lan = SocketAddr::from(([172, 19, 42, 6], 8791)).to_string();
        let other_ts = SocketAddr::from(([100, 68, 42, 6], 8791)).to_string();
        for spoofed in ["evil.example:8791", &other_ts, &other_lan] {
            let req = Request::builder()
                .uri("/api/vessel/join-info")
                .header(http::header::HOST, spoofed)
                .body(axum::body::Body::empty())
                .unwrap();
            assert_eq!(
                meta.effective_vessel_url(&req),
                Some(lan_origin.as_str()),
                "spoofed Host {spoofed} must fall back to primary bound origin"
            );
        }

        // 4. Explicit owner-configured vessel_url is always preserved across both interfaces.
        let mut explicit_raw = Map::new();
        explicit_raw.insert("vessel_url".into(), json!("https://vessel.example"));
        let explicit_cfg = Config { raw: explicit_raw, app: std::path::PathBuf::from("/fixture") };
        let explicit_meta = Metadata::configured(&explicit_cfg, &[lan, ts], Privacy::default()).unwrap();
        assert_eq!(explicit_meta.effective_vessel_url(&ts_req), Some("https://vessel.example"));
        assert_eq!(explicit_meta.effective_vessel_url(&lan_req), Some("https://vessel.example"));
    }
}
