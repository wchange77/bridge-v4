use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App, Error, Identity, Permission, Result,
    acl::slug,
    guard::{self, ActionContext, GuardDecision, Surface, Verdict},
    now_sql,
    recall::MAX_RECALL_LIMIT,
};

const VERSION: &str = "2025-11-25";
const VERSIONS: &[&str] = &[VERSION, "2025-06-18", "2025-03-26"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    project_id: String,
    query: String,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    work_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallArgs {
    project_id: String,
    id: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_recall_limit")]
    limit: usize,
    #[serde(default)]
    work_id: Option<String>,
}

fn default_limit() -> usize {
    8
}

fn default_recall_limit() -> usize {
    MAX_RECALL_LIMIT
}

enum McpErr {
    Core(Error),
    Guard(GuardDecision),
}

impl From<Error> for McpErr {
    fn from(value: Error) -> Self {
        Self::Core(value)
    }
}

fn guard_error(id: Value, decision: GuardDecision) -> Response {
    let (status, code, needs_confirm) = match decision.verdict {
        Verdict::Confirm => (StatusCode::CONFLICT, -32009, true),
        Verdict::Block | Verdict::Allow => (StatusCode::FORBIDDEN, -32003, false),
    };
    (
        status,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": status.canonical_reason(),
                "data": {
                    "needs_confirm": needs_confirm,
                    "verdict": decision.verdict.as_str(),
                    "risk_flags": decision.risk_flags,
                    "detail": decision.detail,
                }
            }
        })),
    )
        .into_response()
}

fn missing(id: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})),
    )
        .into_response()
}

fn error(id: Value, error: Error, code: i32) -> Response {
    let status = error.status();
    let mut response = (status, Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":status.canonical_reason()}}))).into_response();
    if error == Error::Auth {
        response
            .headers_mut()
            .insert("www-authenticate", "Bearer".parse().unwrap());
    }
    response
}

async fn rpc(State(app): State<App>, headers: HeaderMap, Json(input): Json<Value>) -> Response {
    let caller = match app.identity(&headers) {
        Ok(who) if who.member().is_some() => who,
        Ok(_) => return error(Value::Null, Error::Forbidden, -32000),
        Err(err) => return error(Value::Null, err, -32000),
    };
    let id = input.get("id").cloned().unwrap_or_default();
    let safe_id = id
        .as_str()
        .is_some_and(|id| id.len() <= 128 && app.safe(None, id).is_ok())
        || id.is_i64()
        || id.is_u64();
    if input["jsonrpc"] != "2.0" || (input.get("id").is_some() && !safe_id) {
        return error(Value::Null, Error::Invalid, -32600);
    }
    if headers
        .get("mcp-protocol-version")
        .is_some_and(|value| !value.to_str().ok().is_some_and(|v| VERSIONS.contains(&v)))
    {
        return error(id, Error::Invalid, -32600);
    }
    let Some(method) = input["method"].as_str() else {
        return error(id, Error::Invalid, -32600);
    };
    if id.is_null() {
        return if method.starts_with("notifications/") {
            StatusCode::ACCEPTED.into_response()
        } else {
            error(id, Error::Invalid, -32600)
        };
    }
    let params = &input["params"];
    let answer: std::result::Result<Value, McpErr> = match method {
        "initialize" => Ok(
            json!({"protocolVersion":params["protocolVersion"].as_str().filter(|v| VERSIONS.contains(v)).unwrap_or(VERSION),
            "capabilities":{"resources":{},"tools":{}},"serverInfo":{"name":"vessel-intel","version":env!("CARGO_PKG_VERSION")}}),
        ),
        "ping" => Ok(json!({})),
        "resources/list" => Ok(list(&app, &caller)),
        "resources/templates/list" => Ok(templates()),
        "resources/read" => read(&app, &caller, &headers, params)
            .map(|(uri, mime, text)| json!({"contents":[{"uri":uri,"mimeType":mime,"text":text}]})),
        "tools/list" => Ok(tools()),
        "tools/call" => call(&app, &caller, &headers, params).await,
        _ => return missing(id),
    };
    match answer {
        Ok(result) => Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response(),
        Err(McpErr::Guard(decision)) => guard_error(id, decision),
        Err(McpErr::Core(err)) => error(
            id,
            err,
            if err == Error::Invalid {
                -32602
            } else {
                -32000
            },
        ),
    }
}

fn list(app: &App, caller: &Identity) -> Value {
    let mut resources = vec![];
    let mut projects = app.0.access.projects();
    projects.sort_unstable();
    projects.dedup();
    for project in projects.into_iter().filter(|id| app.0.access.authorized(caller, id, Permission::Read)) {
        for (prefix, suffix, name) in [
            ("kb", "", "Knowledge tree"),
            ("skills", "/skills.lock", "Skills lock"),
            (
                "skills",
                "/migrated-catalog",
                "Migrated public skill metadata",
            ),
            ("radar", "", "Radar"),
        ] {
            resources.push(json!({"uri":format!("vessel://{prefix}/{project}{suffix}"),"name":format!("{name} · {project}"),"mimeType":"application/json"}));
        }
    }
    json!({"resources":resources})
}

fn templates() -> Value {
    json!({"resourceTemplates":[
        {"uriTemplate":"vessel://skills/{project_id}/{id}/{version}","name":"Pinned public skill","mimeType":"text/markdown"},
        {"uriTemplate":"vessel://recall/{project_id}/{id}","name":"Spilled recall blob","mimeType":"application/json"},
        {"uriTemplate":"vessel://handover/{project_id}/{work_id}","name":"Project handover document","mimeType":"application/json"}
    ]})
}

fn resolve_work_id(
    app: &App,
    project: &str,
    explicit: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<String>> {
    if let Some(work) = explicit {
        let trimmed = work.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if !slug(trimmed) {
            return Err(Error::Invalid);
        }
        app.safe(Some(project), trimmed)?;
        return Ok(Some(trimmed.to_owned()));
    }
    guard::work_id_from_headers(app, Some(project), headers)
}

fn read<'a>(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    params: &'a Value,
) -> std::result::Result<(&'a str, &'static str, String), McpErr> {
    let member = caller.member().ok_or(Error::Forbidden)?;
    let confirmed = guard::confirmed_header(caller, headers);
    let Some(uri) = params["uri"].as_str().filter(|s| s.len() <= 360) else {
        guard::record_denied_probe(
            app,
            "_invalid",
            member,
            None,
            Surface::Mcp,
            "resources/read",
            "missing_uri",
            &[],
            "invalid_uri",
        );
        return Err(Error::Invalid.into());
    };
    let Some(stripped) = uri.strip_prefix("vessel://") else {
        let flags: &[&str] = if app.safe(None, uri).is_err() {
            &["sensitive_probe"]
        } else {
            &[]
        };
        guard::record_denied_probe(
            app,
            "_invalid",
            member,
            None,
            Surface::Mcp,
            "resources/read",
            uri,
            flags,
            "invalid_scheme",
        );
        return Err(if flags.is_empty() {
            Error::Invalid
        } else {
            Error::Forbidden
        }
        .into());
    };
    let parts = stripped.split('/').collect::<Vec<_>>();
    let Some(&project) = parts.get(1) else {
        guard::record_denied_probe(
            app,
            "_invalid",
            member,
            None,
            Surface::Mcp,
            "resources/read",
            uri,
            &[],
            "missing_project",
        );
        return Err(Error::Invalid.into());
    };
    let kind = parts[0];
    if !app.0.access.authorized(caller, project, Permission::Read) {
        let work = params["work_id"]
            .as_str()
            .filter(|w| slug(w))
            .map(str::to_owned)
            .or_else(|| guard::work_id_from_headers(app, None, headers).ok().flatten());
        guard::record_denied_probe(
            app,
            project,
            member,
            work.as_deref(),
            Surface::Mcp,
            "resources/read",
            uri,
            &["cross_project_denied", "cross_project_probe"],
            "cross_project_403",
        );
        return Err(Error::Forbidden.into());
    }
    if app.safe(Some(project), uri).is_err() {
        guard::record_denied_probe(
            app,
            project,
            member,
            None,
            Surface::Mcp,
            "resources/read",
            uri,
            &["sensitive_probe"],
            "sensitive_uri_rejected",
        );
        return Err(Error::Forbidden.into());
    }
    let work_id = match resolve_work_id(app, project, params["work_id"].as_str(), headers) {
        Ok(w) => w,
        Err(Error::Forbidden) => {
            guard::record_denied_probe(
                app,
                project,
                member,
                None,
                Surface::Mcp,
                "resources/read",
                uri,
                &["sensitive_probe"],
                "sensitive_work_id_rejected",
            );
            return Err(Error::Forbidden.into());
        }
        Err(err) => return Err(err.into()),
    };
    let action = format!("resources/read:{kind}");
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: project,
        work_id: work_id.as_deref(),
        surface: Surface::Mcp,
        action: &action,
        target: uri,
        is_write_or_egress: false,
        is_read: true,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(
            project,
            member,
            work_id.as_deref(),
            Surface::Mcp,
            &action,
            uri,
            &decision,
            None,
        );
        return Err(McpErr::Guard(decision));
    }

    let fetched: Result<(&'static str, String, usize)> = match parts.as_slice() {
        ["kb", _] => app.page_tree(project, "", 15, work_id.as_deref()).map(|v| {
            let text = v.to_string();
            let bytes = text.len();
            ("application/json", text, bytes)
        }),
        ["skills", _, "skills.lock"] => app.skills_lock(project).map(|v| {
            let text = v.to_string();
            let bytes = text.len();
            ("application/json", text, bytes)
        }),
        ["skills", _, "migrated-catalog"] => app.migrated_catalog(project).map(|v| {
            let text = v.to_string();
            let bytes = text.len();
            ("application/json", text, bytes)
        }),
        ["skills", _, id, version] => app.skill(project, id, version).map(|text| {
            let bytes = text.len();
            ("text/markdown", text, bytes)
        }),
        ["radar", _] => app.radar(project).map(|v| {
            let text = v.to_string();
            let bytes = text.len();
            ("application/json", text, bytes)
        }),
        ["recall", _, id] => app
            .read_recall(project, id, 0, MAX_RECALL_LIMIT)
            .and_then(|slice| {
                let bytes = slice.returned_bytes;
                let text = serde_json::to_string(&slice).map_err(|_| Error::Storage)?;
                Ok(("application/json", text, bytes))
            }),
        ["handover", _, work] => app.read_handover_for_mcp(project, work).map(|v| {
            let text = v.to_string();
            let bytes = text.len();
            ("application/json", text, bytes)
        }),
        _ => Err(Error::NotFound),
    };

    match fetched {
        Ok((mime, text, bytes)) => {
            let mut flags = decision.risk_flags;
            if decision.verdict == Verdict::Confirm && confirmed {
                flags.push("confirmed_by_human".into());
            }
            let effective_work = work_id
                .as_deref()
                .or_else(|| (kind == "handover").then(|| parts.get(2).copied()).flatten());
            app.record_audit_raw(
                project,
                member,
                effective_work,
                Surface::Mcp,
                &action,
                uri,
                &flags,
                Verdict::Allow,
                &format!("bytes={bytes}"),
            )?;
            Ok((uri, mime, text))
        }
        Err(Error::Forbidden) => {
            guard::record_denied_probe(
                app,
                project,
                member,
                work_id.as_deref(),
                Surface::Mcp,
                &action,
                uri,
                &["sensitive_probe"],
                "privacy_or_policy_rejected",
            );
            Err(Error::Forbidden.into())
        }
        Err(err) => {
            guard::record_denied_probe(
                app,
                project,
                member,
                work_id.as_deref(),
                Surface::Mcp,
                &action,
                uri,
                &[],
                "read_rejected",
            );
            Err(err.into())
        }
    }
}

fn tools() -> Value {
    let kb_schema = json!({"type":"object","properties":{"project_id":{"type":"string"},"query":{"type":"string"},
        "limit":{"type":"integer","minimum":1,"maximum":20},"work_id":{"type":"string"}},"required":["project_id","query"],"additionalProperties":false});
    let recall_schema = json!({"type":"object","properties":{"project_id":{"type":"string"},"id":{"type":"string"},
        "offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":16384},"work_id":{"type":"string"}},
        "required":["project_id","id"],"additionalProperties":false});
    let readonly = json!({"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false});
    json!({"tools":[
        {"name":"search_kb","description":"Search the authorized project's Markdown knowledge base.","inputSchema":kb_schema,"annotations":readonly},
        {"name":"read_kb_tree","description":"Find sections by document heading without embeddings.","inputSchema":kb_schema,"annotations":readonly},
        {"name":"recall","description":"Read a spilled blob from SQLite recall storage by id with byte pagination (max 16384 bytes).","inputSchema":recall_schema,"annotations":readonly}
    ]})
}

async fn call(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    params: &Value,
) -> std::result::Result<Value, McpErr> {
    let member = caller.member().ok_or(Error::Forbidden)?;
    let confirmed = guard::confirmed_header(caller, headers);
    let Some(name) = params["name"].as_str() else {
        return Err(Error::Invalid.into());
    };
    let action = format!("tools/call:{name}");
    match name {
        "search_kb" | "read_kb_tree" => {
            let input: Lookup = match serde_json::from_value(params["arguments"].clone()) {
                Ok(v) => v,
                Err(_) => {
                    let proj = params["arguments"]["project_id"].as_str().unwrap_or("_invalid");
                    guard::record_denied_probe(
                        app,
                        proj,
                        member,
                        None,
                        Surface::Mcp,
                        &action,
                        "invalid_arguments",
                        &[],
                        "invalid_arguments",
                    );
                    return Err(Error::Invalid.into());
                }
            };
            if !app
                .0
                .access
                .authorized(caller, &input.project_id, Permission::Read)
            {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    input.work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &input.query,
                    &["cross_project_denied", "cross_project_probe"],
                    "cross_project_403",
                );
                return Err(Error::Forbidden.into());
            }
            if !(1..=20).contains(&input.limit) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    input.work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    "invalid_limit",
                    &[],
                    "invalid_limit",
                );
                return Err(Error::Invalid.into());
            }
            let work_id = match resolve_work_id(app, &input.project_id, input.work_id.as_deref(), headers) {
                Ok(w) => w,
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        None,
                        Surface::Mcp,
                        &action,
                        "work_id",
                        &["sensitive_probe"],
                        "sensitive_work_id_rejected",
                    );
                    return Err(Error::Forbidden.into());
                }
                Err(err) => return Err(err.into()),
            };
            let decision = app.evaluate_guard(&ActionContext {
                ts: now_sql(),
                actor: member,
                project_id: &input.project_id,
                work_id: work_id.as_deref(),
                surface: Surface::Mcp,
                action: &action,
                target: &input.query,
                is_write_or_egress: false,
                is_read: true,
                is_authorized_project: true,
                confirmed,
            })?;
            if decision.verdict == Verdict::Block
                || (decision.verdict == Verdict::Confirm && !confirmed)
            {
                let _ = app.record_guard_decision(
                    &input.project_id,
                    member,
                    work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &input.query,
                    &decision,
                    None,
                );
                return Err(McpErr::Guard(decision));
            }
            let outcome = if name == "search_kb" {
                app.search_kb(&input.project_id, &input.query, input.limit, work_id.as_deref())
                    .await
            } else {
                app.page_tree(&input.project_id, &input.query, input.limit, work_id.as_deref())
            };
            match outcome {
                Ok(result) => {
                    let mut flags = decision.risk_flags;
                    if decision.verdict == Verdict::Confirm && confirmed {
                        flags.push("confirmed_by_human".into());
                    }
                    let serialized = result.to_string();
                    app.record_audit_raw(
                        &input.project_id,
                        member,
                        work_id.as_deref(),
                        Surface::Mcp,
                        &action,
                        &input.query,
                        &flags,
                        Verdict::Allow,
                        &format!("bytes={}", serialized.len()),
                    )?;
                    Ok(json!({"content":[{"type":"text","text":serialized}],"structuredContent":result,"isError":false}))
                }
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        work_id.as_deref(),
                        Surface::Mcp,
                        &action,
                        &input.query,
                        &["sensitive_probe"],
                        "sensitive_query_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        work_id.as_deref(),
                        Surface::Mcp,
                        &action,
                        &input.query,
                        &[],
                        "query_error",
                    );
                    Err(err.into())
                }
            }
        }
        "recall" => {
            let input: RecallArgs = match serde_json::from_value(params["arguments"].clone()) {
                Ok(v) => v,
                Err(_) => {
                    let proj = params["arguments"]["project_id"].as_str().unwrap_or("_invalid");
                    guard::record_denied_probe(
                        app,
                        proj,
                        member,
                        None,
                        Surface::Mcp,
                        &action,
                        "invalid_arguments",
                        &[],
                        "invalid_arguments",
                    );
                    return Err(Error::Invalid.into());
                }
            };
            if !app
                .0
                .access
                .authorized(caller, &input.project_id, Permission::Read)
            {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    input.work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &input.id,
                    &["cross_project_denied", "cross_project_probe"],
                    "cross_project_403",
                );
                return Err(Error::Forbidden.into());
            }
            if !(1..=MAX_RECALL_LIMIT).contains(&input.limit) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    input.work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &input.id,
                    &[],
                    "invalid_limit",
                );
                return Err(Error::Invalid.into());
            }
            let work_id = match resolve_work_id(app, &input.project_id, input.work_id.as_deref(), headers) {
                Ok(w) => w,
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        None,
                        Surface::Mcp,
                        &action,
                        "work_id",
                        &["sensitive_probe"],
                        "sensitive_work_id_rejected",
                    );
                    return Err(Error::Forbidden.into());
                }
                Err(err) => return Err(err.into()),
            };
            let decision = app.evaluate_guard(&ActionContext {
                ts: now_sql(),
                actor: member,
                project_id: &input.project_id,
                work_id: work_id.as_deref(),
                surface: Surface::Mcp,
                action: &action,
                target: &input.id,
                is_write_or_egress: false,
                is_read: true,
                is_authorized_project: true,
                confirmed,
            })?;
            if decision.verdict == Verdict::Block
                || (decision.verdict == Verdict::Confirm && !confirmed)
            {
                let _ = app.record_guard_decision(
                    &input.project_id,
                    member,
                    work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &input.id,
                    &decision,
                    None,
                );
                return Err(McpErr::Guard(decision));
            }
            match app.read_recall(&input.project_id, &input.id, input.offset, input.limit) {
                Ok(slice) => {
                    let mut flags = decision.risk_flags;
                    if decision.verdict == Verdict::Confirm && confirmed {
                        flags.push("confirmed_by_human".into());
                    }
                    let returned_bytes = slice.returned_bytes;
                    let effective_work = work_id.as_deref().or(slice.work_id.as_deref());
                    let result = serde_json::to_value(&slice).map_err(|_| Error::Storage)?;
                    app.record_audit_raw(
                        &input.project_id,
                        member,
                        effective_work,
                        Surface::Mcp,
                        &action,
                        &input.id,
                        &flags,
                        Verdict::Allow,
                        &format!("bytes={returned_bytes}"),
                    )?;
                    Ok(json!({"content":[{"type":"text","text":result.to_string()}],"structuredContent":result,"isError":false}))
                }
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        work_id.as_deref(),
                        Surface::Mcp,
                        &action,
                        &input.id,
                        &["sensitive_probe"],
                        "sensitive_recall_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        work_id.as_deref(),
                        Surface::Mcp,
                        &action,
                        &input.id,
                        &[],
                        "recall_error",
                    );
                    Err(err.into())
                }
            }
        }
        _ => Err(Error::Invalid.into()),
    }
}

#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/mcp", post(rpc))
}
