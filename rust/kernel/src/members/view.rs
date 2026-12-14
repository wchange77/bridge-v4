use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use fancy_regex::Regex;
use serde_json::{Map, Value, json};

use crate::{auth::Who, config::truthy, plugins::Req, py};
use super::registry::{grants, level_name, list, low, lower, map, repo_of, role_name};

pub(crate) struct Principal {
    pub id: String,
    pub owner: bool,
    pub public: Value,
}

impl Principal {
    pub(super) fn new(id: &str, row: &Value) -> Self {
        let role = row["role"].as_str().unwrap_or("");
        Self { id: id.into(), owner: role == "owner",
            public: json!({"id": id, "name": row["name"], "role": role, "role_name": role_name(role)}) }
    }

    pub(super) fn me(&self, d: &Value) -> Value {
        let projects = grants(d, &self.id).map(|g| g.into_iter().map(|(name, lv)| {
            json!({"name": name, "level": lv, "level_name": level_name(&lv)})
        }).collect::<Vec<_>>());
        json!({"ok": true, "member": self.public, "projects": projects})
    }

    pub(super) fn who(&self) -> Who {
        if self.owner { Who::Owner } else { Who::Member }
    }
}

#[derive(Default)]
pub(crate) struct Access {
    pub member: Option<Principal>,
    pub ops: bool,
    pub(super) raw: bool,
}

pub(super) type Names = BTreeSet<String>;

pub(super) fn universe(d: &Value, decisions: &Value) -> Names {
    let mut names = Names::new();
    for (k, _) in map(&d["projects"]) {
        names.extend([low(k), low(repo_of(d, k))]);
    }
    names.extend(map(&decisions["projects"]).map(|(_, v)| lower(&v["name"])));
    names.retain(|s| s.chars().count() >= 2);
    names
}

pub(super) fn text_names(d: &Value, projects: &Names) -> Names {
    let registered: Names = map(&d["projects"]).map(|(k, _)| low(k)).collect();
    let mut out = projects.clone();
    out.extend(map(&d["projects"]).filter(|(k, _)| projects.contains(&low(k)))
        .map(|(k, _)| low(repo_of(d, k))).filter(|repo| !registered.contains(repo)));
    out
}

#[derive(Default)]
pub(super) struct MatcherCache(Mutex<Option<(Names, Option<Arc<Regex>>)>>);

impl MatcherCache {
    pub(super) fn get(&self, names: &Names) -> Result<Option<Arc<Regex>>, fancy_regex::Error> {
        let mut cache = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, r)) = cache.as_ref().filter(|(old, _)| old == names) { return Ok(r.clone()); }
        let regex = if names.is_empty() { None } else {
            let mut terms: Vec<_> = names.iter().collect();
            terms.sort_by_key(|s| (std::cmp::Reverse(s.chars().count()), s.as_str()));
            let alternatives = terms.into_iter().map(|s| fancy_regex::escape(s).into_owned()).collect::<Vec<_>>().join("|");
            Some(Arc::new(Regex::new(&format!(r"(?<![A-Za-z0-9_])(?i:{alternatives})(?![A-Za-z0-9_])"))?))
        };
        *cache = Some((names.clone(), regex.clone()));
        Ok(regex)
    }
}

/// Regex errors deny an uncertain match instead of leaking a project.
fn hits(rx: Option<&Regex>, s: &str, names: &Names) -> bool {
    rx.is_some_and(|r| r.find_iter(s).any(|m| m.map_or(true, |m| names.contains(&m.as_str().to_lowercase()))))
}

pub(super) fn redact(v: Value, regex: Option<&Regex>, deny: &Names) -> Value {
    if deny.is_empty() { return v; }
    match v {
        Value::Object(m) => Value::Object(m.into_iter().filter(|(k, _)| !hits(regex, k, deny))
            .map(|(k, v)| (k, redact(v, regex, deny))).collect()),
        Value::Array(rows) => Value::Array(rows.into_iter().filter(|r| !hits(regex, &py::py_json(r), deny)).collect()),
        Value::String(s) => {
            let Some(r) = regex else { return Value::String(s) };
            let mut start = 0;
            let mut matched = false;
            let mut out = String::new();
            for m in r.find_iter(&s) {
                let Ok(m) = m else { return json!("■■") };
                if deny.contains(&m.as_str().to_lowercase()) {
                    if !matched {
                        out.reserve(s.len());
                        matched = true;
                    }
                    out.push_str(&s[start..m.start()]);
                    out.push_str("■■");
                    start = m.end();
                }
            }
            if !matched {
                return Value::String(s);
            }
            out.push_str(&s[start..]);
            Value::String(out)
        }
        other => other,
    }
}

pub(super) fn decisions_member_view(obj: &Value, projects: &Names) -> Value {
    let projects: Map<_, _> = map(&obj["decisions"]["projects"])
        .filter(|(_, v)| v.is_object() && projects.contains(&lower(&v["name"])))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    json!({
        "ok": true,
        "statuses": obj["statuses"],
        "commit": {"state": obj["commit"]["state"]},
        "decisions": {"projects": projects}
    })
}

pub(super) fn project_view(r: &Req, obj: &Value, projects: &Names, allow: &Names, regex: Option<&Regex>) -> Value {
    let access = r.members.as_ref().unwrap();
    if access.raw { return obj.clone(); }
    let Some(member) = access.member.as_ref() else {
        return match (access.ops, r.path.as_str()) {
            (true, "/api/health") => json!({"ok": obj["ok"], "version": obj["version"]}),
            (true, "/api/busy") => json!({"ok": obj["ok"] == true, "busy": vec!["有在跑的任务"; list(&obj["busy"]).len()]}),
            _ => json!({"ok": false, "error": "需要登录（成员账号）", "login": true}),
        };
    };
    if !obj.is_object() { return no_access(); }
    if r.path == "/api/ui" {
        let mut m = member.public.clone();
        m["pages"] = json!(["projects"]);
        return json!({"ok":true, "profile":"vessel", "nav_groups":true, "members":m});
    }
    if r.path == "/api/whoami" {
        let auth = if r.headers.contains_key("authorization") { "bearer" } else { "cookie" };
        return json!({"ok": true, "auth": auth, "member": member.public, "who": member.who().name(),
            "owner": member.owner, "can_unlock": false, "host": null, "ip": r.ip});
    }
    if member.owner { return obj.clone(); }
    if obj["ok"] == false {
        return json!({"ok": false, "error": "取数出错了（详细原因只给管理员看）"});
    }
    match r.path.as_str() {
        "/api/health" => json!({"ok": obj["ok"], "version": obj["version"]}),
        "/api/fleet" => obj.clone(),
        "/api/status" => {
            let mut out: Map<String, Value> = ["ok", "fetched_at", "took", "app_version"].into_iter()
                .filter_map(|k| Some((k.to_string(), obj.get(k)?.clone()))).collect();
            out.insert("data".into(), if obj["data"].is_object() { status_view(&obj["data"], projects, allow, regex) } else { Value::Null });
            Value::Object(out)
        }
        "/api/decisions" => decisions_member_view(obj, projects),
        _ => no_access(),
    }
}

fn no_access() -> Value { json!({"ok": false, "error": "成员看不了这个"}) }

fn status_view(d: &Value, projects: &Names, allow: &Names, rx: Option<&Regex>) -> Value {
    let entries = list(&d["projects"]);
    let mut other_projects: Names = entries.iter().map(|r| lower(&r["project"])).filter(|p| !projects.contains(p)).collect();
    let totals: Vec<_> = entries.iter().filter(|r| r.is_object() && projects.contains(&lower(&r["project"]))).collect();
    let hosts: Map<_, _> = map(&d["projects_live"]).filter(|(_, p)| p.is_object()).map(|(host, p)| {
        let rows = list(&p["repos"]);
        other_projects.extend(rows.iter().map(|r| lower(&r["name"])).filter(|p| !projects.contains(p)));
        let repos: Vec<_> = rows.iter().filter(|r| r.is_object() && projects.contains(&lower(&r["name"]))).collect();
        let mut row = json!({"repos": repos});
        if let Some(at) = p.get("collected_at") { row["collected_at"] = at.clone(); }
        (host.clone(), row)
    }).collect();
    let alerts: Vec<_> = list(&d["alerts"]).iter().filter(|a| {
        let text = py::py_json(a);
        a.is_object() && hits(rx, &text, allow) && !hits(rx, &text, &other_projects)
    }).collect();
    let mut out = json!({"generated": d["generated"], "kit_version": d["kit_version"]});
    if truthy(d.get("projects_from")) { out["projects_from"] = d["projects_from"].clone(); }
    out["projects"] = json!(totals);
    out["projects_live"] = Value::Object(hosts);
    out["alerts"] = json!(alerts);
    out
}

#[test]
fn repo_alias_cannot_authorize_a_project() {
    let projects = Names::from(["alpha".into()]);
    let d = json!({"projects": {"alpha": {"repo": "beta"}}});
    let allow = text_names(&d, &projects);
    assert!(allow.contains("beta"));
    let rows = json!({"projects": [{"project": "alpha"}, {"project": "beta"}],
        "alerts": [{"text": "alpha 正常"}, {"text": "beta 私有告警"}]});
    let rx = MatcherCache::default().get(&allow).unwrap().unwrap();
    let shown = status_view(&rows, &projects, &allow, Some(&rx));
    assert_eq!(shown["projects"], json!([{"project": "alpha"}]));
    assert_eq!(shown["alerts"], json!([{"text": "alpha 正常"}]));
    let d = json!({"projects": {"alpha": {"repo": "beta"}, "beta": {"repo": "gamma"}}});
    assert!(!text_names(&d, &projects).contains("beta"));
}
