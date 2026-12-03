use std::{net::SocketAddr, sync::Arc};

use axum::{extract::Request, response::Response};
use serde_json::{Map, Value, json};
use vessel_intel::{Error, LocalLlm, Privacy, parse_http_url};

use crate::{
    config::Config,
    members::{
        Members,
        registry::{level, map, repo_of, valid_project},
    },
    web::{self, Rendered},
};

pub(super) struct Metadata {
    pub(super) vessel_url: Option<String>,
    pub(super) local_llm_url: Option<String>,
    pub(super) local_llm_model: Option<String>,
    pub(super) privacy: Privacy,
}

impl Metadata {
    pub(super) fn configured(
        cfg: &Config,
        address: SocketAddr,
        privacy: Privacy,
    ) -> Result<Self, String> {
        let vessel_url = match text(&cfg.raw, "vessel_url")? {
            Some(url) => Some(origin(url)?),
            None if address.ip().is_unspecified() => None,
            None => Some(origin(&format!("http://{address}"))?),
        };
        let model = text(&cfg.raw, "local_llm_model")?;
        let local_llm_url = local_model(text(&cfg.raw, "local_llm_url")?, model)?;
        let local_llm_model = local_llm_url
            .as_ref()
            .and_then(|_| model.map(str::to_owned));
        Ok(Self {
            vessel_url,
            local_llm_url,
            local_llm_model,
            privacy,
        })
    }

    pub(super) fn for_member(&self, data: &Value, member: &str, key: Option<&str>) -> Value {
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
            .filter(|label| !label.is_empty())
            .collect();
        let allowed = |text: &'_ str| self.privacy.check(text, &foreign).is_ok();
        let llm_url = self.local_llm_url.as_deref().filter(|url| allowed(url));
        let llm_model = llm_url.and_then(|_| {
            self.local_llm_model
                .as_deref()
                .filter(|name| allowed(name))
        });
        document(
            self.vessel_url.as_deref().filter(|url| allowed(url)),
            llm_url,
            llm_model,
            key,
            projects,
        )
    }

    fn authorized_document(
        &self,
        members: &Members,
        headers: &http::HeaderMap,
    ) -> vessel_intel::Result<Value> {
        let (identity, data) = members.intel_snapshot(headers)?;
        let id = identity
            .member()
            .filter(|id| !super::intel_bridge::service_actor(id))
            .ok_or(Error::Forbidden)?;
        let document = self.for_member(&data, id, members.clean_signing_key());
        let (current, grants) = members.intel_snapshot(headers)?;
        if current.member() != Some(id) || (!Arc::ptr_eq(&data, &grants) && data != grants) {
            return Err(Error::Forbidden);
        }
        Ok(document)
    }

    pub(super) fn response(&self, members: &Members, request: &Request) -> Response {
        let (code, document) = match self.authorized_document(members, request.headers()) {
            Ok(value) => (200, value),
            Err(Error::Auth) => (
                401,
                json!({"ok":false, "error":"需要有效的成员会话或设备令牌"}),
            ),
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

pub(super) fn origin(input: &str) -> Result<String, String> {
    let invalid = || "vessel_url 须是无账号、路径和查询参数的 HTTP(S) 地址".to_string();
    let url = parse_http_url(input).map_err(|_| invalid())?;
    if url.path() != "/" || url.query().is_some() || !safe_url(input, url.path()) {
        return Err(invalid());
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

fn project_entries(data: &Value, member: &str, privacy: &Privacy) -> Vec<(String, String)> {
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
}
