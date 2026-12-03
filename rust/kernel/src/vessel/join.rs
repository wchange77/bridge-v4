use serde_json::{Map, Value, json};
use vessel_intel::{LocalLlm, Privacy, parse_http_url};

use crate::members::registry::{level, map, repo_of, valid_project};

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

pub(super) fn project_ids(data: &Value, member: &str, privacy: &Privacy) -> Vec<String> {
    let mut projects: Vec<_> = map(&data["projects"])
        .filter(|(id, _)| {
            public_repo(data, id, privacy).is_some() && level(data, member, id).is_some()
        })
        .map(|(id, _)| id.clone())
        .collect();
    projects.sort_unstable();
    projects
}

pub(super) fn document(
    vessel_url: Option<&str>,
    local_llm_url: Option<&str>,
    signing_key: Option<&str>,
    projects: Vec<String>,
) -> Value {
    json!({
        "schema": "bridge-vessel-join-v1",
        "vessel_url": vessel_url,
        "intel_url": vessel_url,
        "local_llm_url": local_llm_url,
        "clean_signing_key": signing_key,
        "projects": projects,
    })
}
