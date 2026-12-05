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
    App, Error, Identity, Permission, Proof, Result,
    acl::slug,
    chat,
    components::ComponentId,
    guard::{self, ActionContext, GuardDecision, Surface, Verdict},
    help::{self, Card, CardStatus, EvidenceSubmitError},
    now_sql,
    recall::{self, MAX_RECALL_LIMIT},
    review::{self, ReviewOp},
};

const VERSION: &str = "2025-11-25";
const VERSIONS: &[&str] = &[VERSION, "2025-06-18", "2025-03-26"];
const MAX_LIST_LIMIT: usize = 50;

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListProjectsArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListHelpCardsArgs {
    project_id: String,
    #[serde(default)]
    status: Option<CardStatus>,
    #[serde(default = "default_list_limit")]
    limit: usize,
    #[serde(default)]
    work_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetHelpCardArgs {
    project_id: String,
    work_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitHelpEvidenceArgs {
    project_id: String,
    work_id: String,
    proof: Proof,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListHandoversArgs {
    project_id: String,
    #[serde(default = "default_list_limit")]
    limit: usize,
    #[serde(default)]
    work_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetHandoverArgs {
    project_id: String,
    work_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateHandoverArgs {
    project_id: String,
    work_id: String,
    title: String,
    source_markdown: String,
    #[serde(default)]
    recall_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnnotateHandoverArgs {
    project_id: String,
    work_id: String,
    op: ReviewOp,
    line_start: usize,
    line_end: usize,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PostPodMessageArgs {
    project_id: String,
    thread_id: i64,
    body: String,
    #[serde(default)]
    work_id: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAuditCallsArgs {
    project_id: String,
    #[serde(default)]
    work_id: Option<String>,
    #[serde(default)]
    verdict: Option<Verdict>,
    #[serde(default = "default_list_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    8
}

fn default_recall_limit() -> usize {
    MAX_RECALL_LIMIT
}

fn default_list_limit() -> usize {
    20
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
        "resources/templates/list" => Ok(templates(&app)),
        "resources/read" => {
            follow_before_read(&app, &caller, params).await;
            read(&app, &caller, &headers, params)
                .map(|(uri, mime, text)| json!({"contents":[{"uri":uri,"mimeType":mime,"text":text}]}))
        }
        "tools/list" => Ok(tools(&app)),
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

fn resource_component(kind: &str) -> Option<ComponentId> {
    match kind {
        "kb" | "kb-docs" | "skills" | "recall" => Some(ComponentId::Knowledge),
        "radar" => Some(ComponentId::Radar),
        "handover" => Some(ComponentId::Cards),
        _ => None,
    }
}

fn tool_component(name: &str) -> Option<ComponentId> {
    match name {
        "search_kb" | "read_kb_tree" | "recall" => Some(ComponentId::Knowledge),
        "list_help_cards"
        | "get_help_card"
        | "submit_help_evidence"
        | "list_handovers"
        | "get_handover"
        | "create_handover"
        | "annotate_handover" => Some(ComponentId::Cards),
        "post_pod_message" => Some(ComponentId::Chat),
        _ => None,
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
            ("kb-docs", "", "Knowledge documents"),
            ("skills", "/skills.lock", "Skills lock"),
            (
                "skills",
                "/migrated-catalog",
                "Migrated public skill metadata",
            ),
            ("radar", "", "Radar"),
        ] {
            if resource_component(prefix).is_some_and(|comp| !app.component_enabled(comp)) {
                continue;
            }
            resources.push(json!({"uri":format!("vessel://{prefix}/{project}{suffix}"),"name":format!("{name} · {project}"),"mimeType":"application/json"}));
        }
    }
    json!({"resources":resources})
}

fn templates(app: &App) -> Value {
    let mut items = Vec::new();
    if app.component_enabled(ComponentId::Knowledge) {
        items.extend([
            json!({"uriTemplate":"vessel://kb/{project_id}/{path}","name":"Knowledge document","mimeType":"application/json"}),
            json!({"uriTemplate":"vessel://skills/{project_id}/{id}/{version}","name":"Pinned public skill","mimeType":"text/markdown"}),
            json!({"uriTemplate":"vessel://recall/{project_id}/{id}","name":"Spilled recall blob","mimeType":"application/json"}),
        ]);
    }
    if app.component_enabled(ComponentId::Cards) {
        items.push(json!({"uriTemplate":"vessel://handover/{project_id}/{work_id}","name":"Project handover document","mimeType":"application/json"}));
    }
    json!({"resourceTemplates": items})
}

/// 读知识库前先跟上项目仓库。只对调用方有读权限的项目做，读不到仓库就照用旧索引。
async fn follow_before_read(app: &App, caller: &Identity, params: &Value) {
    if !app.component_enabled(ComponentId::Knowledge) {
        return;
    }
    let Some(rest) = params["uri"].as_str().and_then(|uri| uri.strip_prefix("vessel://")) else {
        return;
    };
    let mut parts = rest.split('/');
    if !matches!(parts.next(), Some("kb" | "kb-docs")) {
        return;
    }
    if let Some(project) = parts.next()
        && app.0.access.authorized(caller, project, Permission::Read)
    {
        app.follow_repository(project).await;
    }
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
        app.safe(Some(project), trimmed)?;
        if !slug(trimmed) {
            return Err(Error::Invalid);
        }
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
    let confirmed = guard::confirmed_by_human(app, caller, headers)?;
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
    if let Some(comp) = resource_component(kind)
        && !app.component_enabled(comp)
    {
        return Err(Error::NotFound.into());
    }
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
        ["kb", _, rest @ ..] => app.read_kb_page(project, &rest.join("/"), work_id.as_deref()).map(|v| {
            let text = v.to_string();
            let bytes = text.len();
            ("application/json", text, bytes)
        }),
        ["kb-docs", _] => app.kb_documents(project).map(|v| {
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

fn tools(app: &App) -> Value {
    let kb_schema = json!({"type":"object","properties":{"project_id":{"type":"string"},"query":{"type":"string"},
        "limit":{"type":"integer","minimum":1,"maximum":20},"work_id":{"type":"string"}},"required":["project_id","query"],"additionalProperties":false});
    let recall_schema = json!({"type":"object","properties":{"project_id":{"type":"string"},"id":{"type":"string"},
        "offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":16384},"work_id":{"type":"string"}},
        "required":["project_id","id"],"additionalProperties":false});
    let list_projects_schema = json!({"type":"object","properties":{},"additionalProperties":false});
    let list_help_cards_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "status":{"type":"string","enum":["offered","accepted","returned"]},
            "limit":{"type":"integer","minimum":1,"maximum":50},
            "work_id":{"type":"string","minLength":1,"maxLength":80}
        },
        "required":["project_id"],
        "additionalProperties":false
    });
    let get_help_card_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "work_id":{"type":"string","minLength":1,"maxLength":80}
        },
        "required":["project_id","work_id"],
        "additionalProperties":false
    });
    let submit_help_evidence_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "work_id":{"type":"string","minLength":1,"maxLength":80},
            "proof":{
                "type":"object",
                "properties":{
                    "base_sha":{"type":"string","minLength":40,"maxLength":64},
                    "head_sha":{"type":"string","minLength":40,"maxLength":64},
                    "test_exit_code":{"type":"integer","minimum":0,"maximum":0},
                    "diff_stat":{
                        "type":"array",
                        "minItems":1,
                        "maxItems":100,
                        "items":{
                            "type":"object",
                            "properties":{
                                "path":{"type":"string","minLength":1,"maxLength":360},
                                "insertions":{"type":"integer","minimum":0},
                                "deletions":{"type":"integer","minimum":0}
                            },
                            "required":["path","insertions","deletions"],
                            "additionalProperties":false
                        }
                    },
                    "review":{"type":"string","enum":["pass"]},
                    "summary":{"type":"string","minLength":1,"maxLength":4096}
                },
                "required":["base_sha","head_sha","test_exit_code","diff_stat","review","summary"],
                "additionalProperties":false
            }
        },
        "required":["project_id","work_id","proof"],
        "additionalProperties":false
    });
    let list_handovers_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "limit":{"type":"integer","minimum":1,"maximum":50},
            "work_id":{"type":"string","minLength":1,"maxLength":80}
        },
        "required":["project_id"],
        "additionalProperties":false
    });
    let get_handover_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "work_id":{"type":"string","minLength":1,"maxLength":80}
        },
        "required":["project_id","work_id"],
        "additionalProperties":false
    });
    let create_handover_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "work_id":{"type":"string","minLength":1,"maxLength":80},
            "title":{"type":"string","minLength":1,"maxLength":240},
            "source_markdown":{"type":"string","minLength":1,"maxLength":65536},
            "recall_ids":{
                "type":"array",
                "maxItems":32,
                "items":{"type":"string","minLength":1,"maxLength":80}
            }
        },
        "required":["project_id","work_id","title","source_markdown"],
        "additionalProperties":false
    });
    let annotate_handover_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "work_id":{"type":"string","minLength":1,"maxLength":80},
            "op":{"type":"string","enum":["strike","comment","insert"]},
            "line_start":{"type":"integer","minimum":0,"maximum":100000},
            "line_end":{"type":"integer","minimum":0,"maximum":100000},
            "text":{"type":"string","minLength":1,"maxLength":4096}
        },
        "required":["project_id","work_id","op","line_start","line_end"],
        "additionalProperties":false
    });
    let post_pod_message_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "thread_id":{"type":"integer","minimum":1},
            "body":{"type":"string","minLength":1,"maxLength":8192},
            "work_id":{"type":"string","minLength":1,"maxLength":80},
            "request_id":{"type":"string","minLength":1,"maxLength":80}
        },
        "required":["project_id","thread_id","body"],
        "additionalProperties":false
    });
    let list_audit_calls_schema = json!({
        "type":"object",
        "properties":{
            "project_id":{"type":"string","minLength":1,"maxLength":80},
            "work_id":{"type":"string","minLength":1,"maxLength":80},
            "verdict":{"type":"string","enum":["allow","confirm","block"]},
            "limit":{"type":"integer","minimum":1,"maximum":50}
        },
        "required":["project_id"],
        "additionalProperties":false
    });
    let readonly = json!({"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false});
    let write_idempotent = json!({"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false});
    let write_append = json!({"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false});
    let all_tools = vec![
        json!({"name":"search_kb","description":"Search the authorized project's Markdown knowledge base.","inputSchema":kb_schema,"annotations":readonly}),
        json!({"name":"read_kb_tree","description":"Find sections by document heading without embeddings.","inputSchema":kb_schema,"annotations":readonly}),
        json!({"name":"recall","description":"Read a spilled blob from SQLite recall storage by id with byte pagination (max 16384 bytes).","inputSchema":recall_schema,"annotations":readonly}),
        json!({"name":"list_projects","description":"List projects authorized for the current caller along with permission level (read or write).","inputSchema":list_projects_schema,"annotations":readonly}),
        json!({"name":"list_help_cards","description":"List help gold cards visible to the caller in an authorized project with optional status filter.","inputSchema":list_help_cards_schema,"annotations":readonly}),
        json!({"name":"get_help_card","description":"Read a single help gold card visible to the caller by project_id and work_id.","inputSchema":get_help_card_schema,"annotations":readonly}),
        json!({"name":"submit_help_evidence","description":"Submit PoW verification evidence for an accepted help card assigned to the caller (enforces ProofVerifier).","inputSchema":submit_help_evidence_schema,"annotations":write_idempotent}),
        json!({"name":"list_handovers","description":"List handover summaries (work_id, title, status, updated_at, annotation counts) in an authorized project.","inputSchema":list_handovers_schema,"annotations":readonly}),
        json!({"name":"get_handover","description":"Read a handover document and its annotations by project_id and work_id (auto-spills large bodies and annotations to recall).","inputSchema":get_handover_schema,"annotations":readonly}),
        json!({"name":"create_handover","description":"Create a draft handover document in an authorized project and return a compact receipt (requires write permission and passes guard).","inputSchema":create_handover_schema,"annotations":write_idempotent}),
        json!({"name":"annotate_handover","description":"Submit a structured pending review annotation (strike, comment, or insert) on a non-finalized handover (requires bm_ member token) and return a compact receipt.","inputSchema":annotate_handover_schema,"annotations":write_append}),
        json!({"name":"post_pod_message","description":"Post a progress or status message to an existing discussion thread in an authorized project pod (requires bm_ member token).","inputSchema":post_pod_message_schema,"annotations":write_append}),
        json!({"name":"list_audit_calls","description":"Read the Calls audit timeline for an authorized project with optional work_id and verdict filters.","inputSchema":list_audit_calls_schema,"annotations":readonly}),
    ];
    let filtered: Vec<Value> = all_tools
        .into_iter()
        .filter(|tool| {
            tool["name"]
                .as_str()
                .and_then(tool_component)
                .is_none_or(|comp| app.component_enabled(comp))
        })
        .collect();
    json!({"tools": filtered})
}

fn parse_args<T: serde::de::DeserializeOwned>(
    app: &App,
    member: &str,
    action: &str,
    raw: Value,
) -> std::result::Result<T, McpErr> {
    let proj = raw
        .get("project_id")
        .and_then(Value::as_str)
        .unwrap_or("_invalid")
        .to_owned();
    serde_json::from_value(raw).map_err(|_| {
        guard::record_denied_probe(
            app,
            &proj,
            member,
            None,
            Surface::Mcp,
            action,
            "invalid_arguments",
            &[],
            "invalid_arguments",
        );
        Error::Invalid.into()
    })
}

#[allow(clippy::too_many_arguments)]
fn authorize_project(
    app: &App,
    caller: &Identity,
    member: &str,
    project_id: &str,
    required: Permission,
    action: &str,
    work_id: Option<&str>,
    raw_target: &str,
) -> std::result::Result<(), McpErr> {
    if !app.0.access.authorized(caller, project_id, Permission::Read) {
        guard::record_denied_probe(
            app,
            project_id,
            member,
            work_id,
            Surface::Mcp,
            action,
            raw_target,
            &["cross_project_denied", "cross_project_probe"],
            "cross_project_403",
        );
        return Err(Error::Forbidden.into());
    }
    if required == Permission::Write
        && !app.0.access.authorized(caller, project_id, Permission::Write)
    {
        guard::record_denied_probe(
            app,
            project_id,
            member,
            work_id,
            Surface::Mcp,
            action,
            raw_target,
            &["write_permission_denied"],
            "write_permission_403",
        );
        return Err(Error::Forbidden.into());
    }
    Ok(())
}

fn resolve_mcp_work_id(
    app: &App,
    project_id: &str,
    member: &str,
    action: &str,
    explicit: Option<&str>,
    headers: &HeaderMap,
) -> std::result::Result<Option<String>, McpErr> {
    match resolve_work_id(app, project_id, explicit, headers) {
        Ok(w) => Ok(w),
        Err(Error::Forbidden) => {
            guard::record_denied_probe(
                app,
                project_id,
                member,
                None,
                Surface::Mcp,
                action,
                "work_id",
                &["sensitive_probe"],
                "sensitive_work_id_rejected",
            );
            Err(Error::Forbidden.into())
        }
        Err(err) => {
            guard::record_denied_probe(
                app,
                project_id,
                member,
                None,
                Surface::Mcp,
                action,
                "work_id",
                &[],
                "invalid_work_id",
            );
            Err(err.into())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_mcp_guard(
    app: &App,
    member: &str,
    confirmed: bool,
    project_id: &str,
    work_id: Option<&str>,
    action: &str,
    target: &str,
    is_write_or_egress: bool,
) -> std::result::Result<GuardDecision, McpErr> {
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id,
        work_id,
        surface: Surface::Mcp,
        action,
        target,
        is_write_or_egress,
        is_read: !is_write_or_egress,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(
            project_id,
            member,
            work_id,
            Surface::Mcp,
            action,
            target,
            &decision,
            None,
        );
        return Err(McpErr::Guard(decision));
    }
    Ok(decision)
}

#[allow(clippy::too_many_arguments)]
fn finish_mcp_ok(
    app: &App,
    project_id: &str,
    member: &str,
    work_id: Option<&str>,
    action: &str,
    target: &str,
    decision: GuardDecision,
    confirmed: bool,
    detail: &str,
    result: Value,
) -> std::result::Result<Value, McpErr> {
    let mut flags = decision.risk_flags;
    if decision.verdict == Verdict::Confirm && confirmed {
        flags.push("confirmed_by_human".into());
    }
    let serialized = result.to_string();
    app.record_audit_raw(
        project_id,
        member,
        work_id,
        Surface::Mcp,
        action,
        target,
        &flags,
        Verdict::Allow,
        detail,
    )?;
    Ok(json!({
        "content": [{"type": "text", "text": serialized}],
        "structuredContent": result,
        "isError": false
    }))
}

fn pow_status_json(card: &Card) -> Value {
    match &card.proof {
        Some(proof) if card.status == CardStatus::Returned => json!({
            "verified": true,
            "state": "verified",
            "test_exit_code": proof.test_exit_code,
            "review": proof.review,
            "base_sha": proof.base_sha,
            "head_sha": proof.head_sha,
            "diff_files": proof.diff_stat.len(),
        }),
        _ => json!({
            "verified": false,
            "state": "pending",
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn require_member_token(
    app: &App,
    caller: &Identity,
    member: &str,
    project_id: &str,
    action: &str,
    work_id: Option<&str>,
    raw_target: &str,
) -> std::result::Result<(), McpErr> {
    if matches!(caller, Identity::Member(_)) {
        return Ok(());
    }
    guard::record_denied_probe(
        app,
        project_id,
        member,
        work_id,
        Surface::Mcp,
        action,
        raw_target,
        &["token_domain_denied"],
        "member_token_required",
    );
    Err(Error::Forbidden.into())
}

fn help_card_summary_json(card: &Card) -> Value {
    json!({
        "work_id": card.details.work_id,
        "thread_id": card.thread_id,
        "from_member": card.from_member,
        "to_member": card.details.to_member,
        "repo": card.details.repo,
        "branch": card.details.branch,
        "goal": card.details.goal,
        "status": card.status,
        "criteria_count": card.details.criteria.len(),
        "pow": pow_status_json(card),
    })
}

fn help_card_detail_json(card: &Card) -> Value {
    json!({
        "work_id": card.details.work_id,
        "thread_id": card.thread_id,
        "from_member": card.from_member,
        "to_member": card.details.to_member,
        "repo": card.details.repo,
        "branch": card.details.branch,
        "goal": card.details.goal,
        "prompt": card.details.prompt,
        "status": card.status,
        "criteria": card.details.criteria,
        "pow": pow_status_json(card),
        "proof": card.proof,
    })
}

async fn call(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    params: &Value,
) -> std::result::Result<Value, McpErr> {
    let member = caller.member().ok_or(Error::Forbidden)?;
    let confirmed = guard::confirmed_by_human(app, caller, headers)?;
    let Some(name) = params["name"].as_str() else {
        return Err(Error::Invalid.into());
    };
    if let Some(comp) = tool_component(name)
        && !app.component_enabled(comp)
    {
        return Err(Error::NotFound.into());
    }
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
            if name == "read_kb_tree" {
                app.follow_repository(&input.project_id).await;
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
        "list_projects" => {
            let raw_args = match params.get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(v) => v.clone(),
            };
            let _: ListProjectsArgs = parse_args(app, member, &action, raw_args)?;
            let work_id = match guard::work_id_from_headers(app, None, headers) {
                Ok(w) => w,
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        "_global",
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
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        "_global",
                        member,
                        None,
                        Surface::Mcp,
                        &action,
                        "work_id",
                        &[],
                        "invalid_work_id",
                    );
                    return Err(err.into());
                }
            };
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                "_global",
                work_id.as_deref(),
                &action,
                "_global",
                false,
            )?;
            let mut project_ids = app.0.access.projects();
            project_ids.sort_unstable();
            project_ids.dedup();
            let mut rows = Vec::new();
            for id in project_ids {
                if !app.0.access.authorized(caller, &id, Permission::Read)
                    || app.safe(Some(&id), &id).is_err()
                {
                    continue;
                }
                let permission = if app.0.access.authorized(caller, &id, Permission::Write) {
                    "write"
                } else {
                    "read"
                };
                let repos: Vec<String> = app
                    .0
                    .access
                    .project(&id)
                    .map(|cfg| {
                        cfg.repos
                            .iter()
                            .filter(|r| app.safe(Some(&id), r).is_ok())
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                rows.push(json!({
                    "project_id": id,
                    "permission": permission,
                    "repos": repos,
                }));
            }
            let detail = format!("count={}", rows.len());
            finish_mcp_ok(
                app,
                "_global",
                member,
                work_id.as_deref(),
                &action,
                "_global",
                decision,
                confirmed,
                &detail,
                json!({"member": member, "projects": rows}),
            )
        }
        "list_help_cards" => {
            let input: ListHelpCardsArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Read,
                &action,
                input.work_id.as_deref(),
                &input.project_id,
            )?;
            let work_id = resolve_mcp_work_id(
                app,
                &input.project_id,
                member,
                &action,
                input.work_id.as_deref(),
                headers,
            )?;
            if !(1..=MAX_LIST_LIMIT).contains(&input.limit) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    "invalid_limit",
                    &[],
                    "invalid_limit",
                );
                return Err(Error::Invalid.into());
            }
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                work_id.as_deref(),
                &action,
                &input.project_id,
                false,
            )?;
            let cards = help::list_cards_for_mcp(
                app,
                &input.project_id,
                member,
                input.status,
                input.limit,
            )?;
            let items: Vec<Value> = cards.iter().map(help_card_summary_json).collect();
            let detail = format!("count={}", items.len());
            finish_mcp_ok(
                app,
                &input.project_id,
                member,
                work_id.as_deref(),
                &action,
                &input.project_id,
                decision,
                confirmed,
                &detail,
                json!({"project_id": input.project_id, "cards": items}),
            )
        }
        "get_help_card" => {
            let input: GetHelpCardArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Read,
                &action,
                Some(&input.work_id),
                &input.work_id,
            )?;
            if app.safe(Some(&input.project_id), &input.work_id).is_err() {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    None,
                    Surface::Mcp,
                    &action,
                    &input.work_id,
                    &["sensitive_probe"],
                    "sensitive_work_id_rejected",
                );
                return Err(Error::Forbidden.into());
            }
            if !help::valid_work_id(&input.work_id) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    None,
                    Surface::Mcp,
                    &action,
                    "invalid_work_id",
                    &[],
                    "invalid_work_id",
                );
                return Err(Error::Invalid.into());
            }
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                Some(&input.work_id),
                &action,
                &input.work_id,
                false,
            )?;
            match help::get_card_for_mcp(app, &input.project_id, &input.work_id, member) {
                Ok(card) => {
                    let result = json!({
                        "project_id": input.project_id,
                        "card": help_card_detail_json(&card),
                    });
                    let detail = format!("bytes={}", result.to_string().len());
                    finish_mcp_ok(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        &action,
                        &input.work_id,
                        decision,
                        confirmed,
                        &detail,
                        result,
                    )
                }
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_or_policy_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &[],
                        "read_rejected",
                    );
                    Err(err.into())
                }
            }
        }
        "submit_help_evidence" => {
            let input: SubmitHelpEvidenceArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Write,
                &action,
                Some(&input.work_id),
                &input.work_id,
            )?;
            if app.safe(Some(&input.project_id), &input.work_id).is_err() {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    None,
                    Surface::Mcp,
                    &action,
                    &input.work_id,
                    &["sensitive_probe"],
                    "sensitive_work_id_rejected",
                );
                return Err(Error::Forbidden.into());
            }
            let proof_safe = (|| -> Result<()> {
                app.safe(Some(&input.project_id), &input.proof.base_sha)?;
                app.safe(Some(&input.project_id), &input.proof.head_sha)?;
                app.safe(Some(&input.project_id), &input.proof.review)?;
                app.safe(Some(&input.project_id), &input.proof.summary)?;
                for diff in &input.proof.diff_stat {
                    app.safe(Some(&input.project_id), &diff.path)?;
                }
                Ok(())
            })();
            if let Err(err) = proof_safe {
                if err == Error::Forbidden {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_rejected",
                    );
                }
                return Err(err.into());
            }
            if !help::valid_work_id(&input.work_id) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    None,
                    Surface::Mcp,
                    &action,
                    "invalid_work_id",
                    &[],
                    "invalid_work_id",
                );
                return Err(Error::Invalid.into());
            }
            if let Err(err) = help::check_proof(app, &input.project_id, &input.proof) {
                let (flags, detail): (&[&str], &str) = if err == Error::Forbidden {
                    (&["sensitive_probe"], "privacy_rejected")
                } else {
                    (&[], "invalid_proof")
                };
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    Some(&input.work_id),
                    Surface::Mcp,
                    &action,
                    &input.work_id,
                    flags,
                    detail,
                );
                return Err(err.into());
            }
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                Some(&input.work_id),
                &action,
                &input.work_id,
                true,
            )?;
            let require_confirm = decision.verdict == Verdict::Confirm;
            match help::submit_evidence_for_mcp(
                app,
                headers.clone(),
                &input.project_id,
                &input.work_id,
                member,
                input.proof,
                require_confirm,
            )
            .await
            {
                Ok(card) => finish_mcp_ok(
                    app,
                    &input.project_id,
                    member,
                    Some(&input.work_id),
                    &action,
                    &input.work_id,
                    decision,
                    confirmed,
                    "status=returned",
                    json!({
                        "project_id": input.project_id,
                        "card": help_card_detail_json(&card),
                    }),
                ),
                Err(EvidenceSubmitError::NotAssigned) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["not_assigned"],
                        "help_card_not_assigned",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(EvidenceSubmitError::Privacy) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(EvidenceSubmitError::ProofRejected) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["proof_rejected"],
                        "proof_verifier_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(EvidenceSubmitError::StateConflict) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &[],
                        "help_card_state_conflict",
                    );
                    Err(Error::Conflict.into())
                }
                Err(EvidenceSubmitError::Unavailable) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &[],
                        "proof_verifier_unavailable",
                    );
                    Err(Error::Unavailable.into())
                }
                Err(EvidenceSubmitError::Core(err)) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &[],
                        "submit_evidence_error",
                    );
                    Err(err.into())
                }
            }
        }
        "list_handovers" => {
            let input: ListHandoversArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Read,
                &action,
                input.work_id.as_deref(),
                &input.project_id,
            )?;
            let work_id = resolve_mcp_work_id(
                app,
                &input.project_id,
                member,
                &action,
                input.work_id.as_deref(),
                headers,
            )?;
            if !(1..=MAX_LIST_LIMIT).contains(&input.limit) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    "invalid_limit",
                    &[],
                    "invalid_limit",
                );
                return Err(Error::Invalid.into());
            }
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                work_id.as_deref(),
                &action,
                &input.project_id,
                false,
            )?;
            let handovers = app.list_handover_summaries_for_mcp(&input.project_id, input.limit)?;
            let detail = format!("count={}", handovers.len());
            finish_mcp_ok(
                app,
                &input.project_id,
                member,
                work_id.as_deref(),
                &action,
                &input.project_id,
                decision,
                confirmed,
                &detail,
                json!({"project_id": input.project_id, "handovers": handovers}),
            )
        }
        "get_handover" => {
            let input: GetHandoverArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Read,
                &action,
                Some(&input.work_id),
                &input.work_id,
            )?;
            if app.safe(Some(&input.project_id), &input.work_id).is_err() {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    None,
                    Surface::Mcp,
                    &action,
                    &input.work_id,
                    &["sensitive_probe"],
                    "sensitive_work_id_rejected",
                );
                return Err(Error::Forbidden.into());
            }
            if !slug(&input.work_id) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    None,
                    Surface::Mcp,
                    &action,
                    "invalid_work_id",
                    &[],
                    "invalid_work_id",
                );
                return Err(Error::Invalid.into());
            }
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                Some(&input.work_id),
                &action,
                &input.work_id,
                false,
            )?;
            match app.read_handover_for_mcp(&input.project_id, &input.work_id) {
                Ok(doc) => {
                    let detail = format!("bytes={}", doc.to_string().len());
                    finish_mcp_ok(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        &action,
                        &input.work_id,
                        decision,
                        confirmed,
                        &detail,
                        doc,
                    )
                }
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_or_policy_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &[],
                        "read_rejected",
                    );
                    Err(err.into())
                }
            }
        }
        "create_handover" => {
            let input: CreateHandoverArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Write,
                &action,
                Some(&input.work_id),
                &input.work_id,
            )?;
            let safe_check = (|| -> Result<()> {
                app.safe(Some(&input.project_id), &input.work_id)?;
                app.safe(Some(&input.project_id), &input.title)?;
                app.safe(Some(&input.project_id), &input.source_markdown)?;
                for id in &input.recall_ids {
                    app.safe(Some(&input.project_id), id)?;
                }
                Ok(())
            })();
            if let Err(err) = safe_check {
                if err == Error::Forbidden {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_rejected",
                    );
                }
                return Err(err.into());
            }
            if !slug(&input.work_id)
                || input.title.trim().is_empty()
                || input.title.len() > 240
                || input.source_markdown.trim().is_empty()
                || input.source_markdown.len() > review::MAX_SOURCE_MARKDOWN
                || input.recall_ids.len() > review::MAX_RECALL_IDS
                || input.recall_ids.iter().any(|id| !recall::valid_recall_id(id))
            {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    Some(&input.work_id),
                    Surface::Mcp,
                    &action,
                    &input.work_id,
                    &[],
                    "invalid_arguments",
                );
                return Err(Error::Invalid.into());
            }
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                Some(&input.work_id),
                &action,
                &input.work_id,
                true,
            )?;
            match app.create_handover_for_mcp(
                &input.project_id,
                member,
                &input.work_id,
                input.title,
                input.source_markdown,
                input.recall_ids,
            ) {
                Ok(doc) => {
                    let result = serde_json::to_value(&doc).map_err(|_| Error::Storage)?;
                    finish_mcp_ok(
                        app,
                        &input.project_id,
                        member,
                        Some(&doc.work_id),
                        &action,
                        &doc.work_id,
                        decision,
                        confirmed,
                        "status=draft",
                        result,
                    )
                }
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &[],
                        "create_handover_rejected",
                    );
                    Err(err.into())
                }
            }
        }
        "annotate_handover" => {
            let input: AnnotateHandoverArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Write,
                &action,
                Some(&input.work_id),
                &input.work_id,
            )?;
            require_member_token(
                app,
                caller,
                member,
                &input.project_id,
                &action,
                Some(&input.work_id),
                &input.work_id,
            )?;
            let safe_check = (|| -> Result<()> {
                app.safe(Some(&input.project_id), &input.work_id)?;
                if let Some(text) = input.text.as_deref() {
                    app.safe(Some(&input.project_id), text)?;
                }
                Ok(())
            })();
            if let Err(err) = safe_check {
                if err == Error::Forbidden {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_rejected",
                    );
                }
                return Err(err.into());
            }
            if !slug(&input.work_id) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    None,
                    Surface::Mcp,
                    &action,
                    "invalid_work_id",
                    &[],
                    "invalid_work_id",
                );
                return Err(Error::Invalid.into());
            }
            let stored_text = match input.op {
                ReviewOp::Strike => {
                    if input.line_start == 0
                        || input.line_end < input.line_start
                        || input
                            .text
                            .as_deref()
                            .is_some_and(|t| !t.trim().is_empty())
                    {
                        guard::record_denied_probe(
                            app,
                            &input.project_id,
                            member,
                            Some(&input.work_id),
                            Surface::Mcp,
                            &action,
                            &input.work_id,
                            &[],
                            "invalid_annotation",
                        );
                        return Err(Error::Invalid.into());
                    }
                    None
                }
                ReviewOp::Comment => {
                    if input.line_start == 0 || input.line_end < input.line_start {
                        guard::record_denied_probe(
                            app,
                            &input.project_id,
                            member,
                            Some(&input.work_id),
                            Surface::Mcp,
                            &action,
                            &input.work_id,
                            &[],
                            "invalid_annotation",
                        );
                        return Err(Error::Invalid.into());
                    }
                    let Some(text) = input
                        .text
                        .as_deref()
                        .filter(|t| !t.trim().is_empty() && t.len() <= review::MAX_COMMENT_TEXT)
                    else {
                        guard::record_denied_probe(
                            app,
                            &input.project_id,
                            member,
                            Some(&input.work_id),
                            Surface::Mcp,
                            &action,
                            &input.work_id,
                            &[],
                            "invalid_annotation",
                        );
                        return Err(Error::Invalid.into());
                    };
                    Some(text.to_owned())
                }
                ReviewOp::Insert => {
                    if input.line_end != input.line_start {
                        guard::record_denied_probe(
                            app,
                            &input.project_id,
                            member,
                            Some(&input.work_id),
                            Surface::Mcp,
                            &action,
                            &input.work_id,
                            &[],
                            "invalid_annotation",
                        );
                        return Err(Error::Invalid.into());
                    }
                    let Some(text) = input
                        .text
                        .as_deref()
                        .filter(|t| !t.trim().is_empty() && t.len() <= review::MAX_INSERT_TEXT)
                    else {
                        guard::record_denied_probe(
                            app,
                            &input.project_id,
                            member,
                            Some(&input.work_id),
                            Surface::Mcp,
                            &action,
                            &input.work_id,
                            &[],
                            "invalid_annotation",
                        );
                        return Err(Error::Invalid.into());
                    };
                    Some(text.to_owned())
                }
            };
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                Some(&input.work_id),
                &action,
                &input.work_id,
                true,
            )?;
            match app.annotate_handover_for_mcp(
                &input.project_id,
                member,
                &input.work_id,
                input.op,
                input.line_start,
                input.line_end,
                stored_text,
            ) {
                Ok(doc) => {
                    let result = serde_json::to_value(&doc).map_err(|_| Error::Storage)?;
                    let detail = format!("op={}", input.op.as_str());
                    finish_mcp_ok(
                        app,
                        &input.project_id,
                        member,
                        Some(&doc.work_id),
                        &action,
                        &doc.work_id,
                        decision,
                        confirmed,
                        &detail,
                        result,
                    )
                }
                Err(Error::Forbidden) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &["sensitive_probe"],
                        "privacy_rejected",
                    );
                    Err(Error::Forbidden.into())
                }
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        Some(&input.work_id),
                        Surface::Mcp,
                        &action,
                        &input.work_id,
                        &[],
                        "annotate_handover_rejected",
                    );
                    Err(err.into())
                }
            }
        }
        "post_pod_message" => {
            let input: PostPodMessageArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            let thread_target = format!("thread:{}", input.thread_id);
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Write,
                &action,
                input.work_id.as_deref(),
                &thread_target,
            )?;
            require_member_token(
                app,
                caller,
                member,
                &input.project_id,
                &action,
                input.work_id.as_deref(),
                &thread_target,
            )?;
            if let Some(req_id) = input.request_id.as_deref()
                && app.safe(Some(&input.project_id), req_id).is_err()
            {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    input.work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &thread_target,
                    &["sensitive_probe"],
                    "privacy_rejected",
                );
                return Err(Error::Forbidden.into());
            }
            if app.safe(Some(&input.project_id), &input.body).is_err() {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    input.work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &thread_target,
                    &["sensitive_probe"],
                    "privacy_rejected",
                );
                return Err(Error::Forbidden.into());
            }
            let work_id = resolve_mcp_work_id(
                app,
                &input.project_id,
                member,
                &action,
                input.work_id.as_deref(),
                headers,
            )?;
            if input.thread_id < 1 {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &thread_target,
                    &[],
                    "invalid_thread_id",
                );
                return Err(Error::Invalid.into());
            }
            if let Some(req_id) = input.request_id.as_deref()
                && !slug(req_id)
            {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &thread_target,
                    &[],
                    "invalid_request_id",
                );
                return Err(Error::Invalid.into());
            }
            if let Err(err) = chat::checked_text(app, &input.project_id, &input.body, 8_192) {
                let (flags, detail): (&[&str], &str) = if err == Error::Forbidden {
                    (&["sensitive_probe"], "privacy_rejected")
                } else {
                    (&[], "invalid_body")
                };
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    work_id.as_deref(),
                    Surface::Mcp,
                    &action,
                    &thread_target,
                    flags,
                    detail,
                );
                return Err(err.into());
            }
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                work_id.as_deref(),
                &action,
                &thread_target,
                true,
            )?;
            match chat::post_member_message(
                app,
                &input.project_id,
                input.thread_id,
                member,
                &input.body,
                input.request_id.as_deref(),
            ) {
                Ok(message) => {
                    let detail = format!("message_id={}", message.id);
                    finish_mcp_ok(
                        app,
                        &input.project_id,
                        member,
                        work_id.as_deref(),
                        &action,
                        &thread_target,
                        decision,
                        confirmed,
                        &detail,
                        json!({
                            "project_id": input.project_id,
                            "thread_id": input.thread_id,
                            "work_id": work_id,
                            "message": message,
                        }),
                    )
                }
                Err(err) => {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        work_id.as_deref(),
                        Surface::Mcp,
                        &action,
                        &thread_target,
                        &[],
                        "post_message_rejected",
                    );
                    Err(err.into())
                }
            }
        }
        "list_audit_calls" => {
            let input: ListAuditCallsArgs =
                parse_args(app, member, &action, params["arguments"].clone())?;
            authorize_project(
                app,
                caller,
                member,
                &input.project_id,
                Permission::Read,
                &action,
                input.work_id.as_deref(),
                &input.project_id,
            )?;
            if let Some(work) = input.work_id.as_deref() {
                if app.safe(Some(&input.project_id), work).is_err() {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        None,
                        Surface::Mcp,
                        &action,
                        work,
                        &["sensitive_probe"],
                        "sensitive_work_id_rejected",
                    );
                    return Err(Error::Forbidden.into());
                }
                if !slug(work) {
                    guard::record_denied_probe(
                        app,
                        &input.project_id,
                        member,
                        None,
                        Surface::Mcp,
                        &action,
                        "invalid_work_id",
                        &[],
                        "invalid_work_id",
                    );
                    return Err(Error::Invalid.into());
                }
            }
            let audit_work = match input.work_id.as_deref() {
                Some(work) => Some(work.to_owned()),
                None => resolve_mcp_work_id(app, &input.project_id, member, &action, None, headers)?,
            };
            if !(1..=MAX_LIST_LIMIT).contains(&input.limit) {
                guard::record_denied_probe(
                    app,
                    &input.project_id,
                    member,
                    audit_work.as_deref(),
                    Surface::Mcp,
                    &action,
                    "invalid_limit",
                    &[],
                    "invalid_limit",
                );
                return Err(Error::Invalid.into());
            }
            let target = input.work_id.as_deref().unwrap_or(&input.project_id);
            let decision = check_mcp_guard(
                app,
                member,
                confirmed,
                &input.project_id,
                audit_work.as_deref(),
                &action,
                target,
                false,
            )?;
            let calls = app.list_audit_events(
                &input.project_id,
                input.work_id.as_deref(),
                input.verdict,
                input.limit,
            )?;
            let detail = format!("count={}", calls.len());
            finish_mcp_ok(
                app,
                &input.project_id,
                member,
                audit_work.as_deref(),
                &action,
                target,
                decision,
                confirmed,
                &detail,
                json!({
                    "project_id": input.project_id,
                    "work_id": input.work_id,
                    "verdict": input.verdict,
                    "calls": calls,
                }),
            )
        }
        _ => {
            let proj = params["arguments"]["project_id"].as_str().unwrap_or("_invalid");
            guard::record_denied_probe(
                app,
                proj,
                member,
                None,
                Surface::Mcp,
                "tools/call:unknown",
                "unknown_tool",
                &[],
                "unknown_tool",
            );
            Err(Error::Invalid.into())
        }
    }
}

#[cfg(test)]
mod tests;

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/mcp", post(rpc))
}
