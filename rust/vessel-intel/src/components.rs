//! 舰艇内置组件注册与启停表。
//!
//! 启动配置可把组件硬关（`with_disabled_components`），运行中不能再打开；
//! 其余组件默认启用，并可在 SQLite `vessel_components` 表里持久切换开关。

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::{App, Database, Error, Result, acl::slug, now_sql};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentId {
    Weekly,
    Daily,
    Radar,
    Chat,
    Knowledge,
    Cards,
}

impl ComponentId {
    pub const ALL: [Self; 6] = [
        Self::Weekly,
        Self::Daily,
        Self::Radar,
        Self::Chat,
        Self::Knowledge,
        Self::Cards,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Weekly => "weekly",
            Self::Daily => "daily",
            Self::Radar => "radar",
            Self::Chat => "chat",
            Self::Knowledge => "knowledge",
            Self::Cards => "cards",
        }
    }

    const fn meta(self) -> (&'static str, &'static str, bool) {
        match self {
            Self::Weekly => (
                "周报与工作流",
                "项目周报记录、历史迁移投影与每周一自动汇总",
                true,
            ),
            Self::Daily => (
                "每日一帖",
                "每日早上 9 点在项目话题自动播报昨日进展、待审与风向",
                true,
            ),
            Self::Radar => (
                "风向雷达",
                "外部技术风向简报收件箱与项目风向视图",
                true,
            ),
            Self::Chat => (
                "讨论与助手",
                "项目话题讨论、公共助手问答与讨论产物提取",
                true,
            ),
            Self::Knowledge => (
                "知识库与召回",
                "项目文档检索、技能目录、MCP 工具与受控上下文召回",
                true,
            ),
            Self::Cards => (
                "协作卡片与交接",
                "一句话出卡、帮忙卡流转、代码审查与交接文档审批",
                true,
            ),
        }
    }
}

pub fn parse_component_id(s: &str) -> Option<ComponentId> {
    match s {
        "weekly" => Some(ComponentId::Weekly),
        "daily" => Some(ComponentId::Daily),
        "radar" => Some(ComponentId::Radar),
        "chat" => Some(ComponentId::Chat),
        "knowledge" => Some(ComponentId::Knowledge),
        "cards" => Some(ComponentId::Cards),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ComponentInfo {
    pub id: ComponentId,
    pub name: &'static str,
    pub description: &'static str,
    pub enabled: bool,
    pub locked_off: bool,
    pub default_enabled: bool,
}

pub(crate) fn load_states(database: &Database) -> Result<BTreeMap<ComponentId, bool>> {
    let mut stored = BTreeMap::new();
    let db = database.lock()?;
    let mut stmt = db.prepare("SELECT id, enabled FROM vessel_components")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (id, enabled) = row?;
        if let Some(component) = parse_component_id(&id) {
            stored.insert(component, enabled != 0);
        }
    }
    Ok(stored)
}

impl App {
    /// 启动时硬关指定组件；硬关后运行时无法重新打开。
    pub fn with_disabled_components(mut self, disabled: &[ComponentId]) -> Result<Self> {
        let core = Arc::get_mut(&mut self.0).ok_or(Error::Invalid)?;
        core.disabled_components.extend(disabled.iter().copied());
        Ok(self)
    }

    /// 综合启动硬关与内存缓存（持久化于 `vessel_components`）判断组件是否启用（默认 `true`）。
    pub fn component_enabled(&self, id: ComponentId) -> bool {
        if self.0.disabled_components.contains(&id) {
            return false;
        }
        let (_, _, default_enabled) = id.meta();
        let Ok(states) = self.0.component_states.read() else {
            return false;
        };
        states.get(&id).copied().unwrap_or(default_enabled)
    }

    /// 列出全部内置组件及其当前开关状态。
    pub fn list_components(&self) -> Result<Vec<ComponentInfo>> {
        let states = self.0.component_states.read().map_err(|_| Error::Storage)?;
        Ok(ComponentId::ALL
            .into_iter()
            .map(|id| {
                let (name, description, default_enabled) = id.meta();
                let locked_off = self.0.disabled_components.contains(&id);
                let enabled = if locked_off {
                    false
                } else {
                    states.get(&id).copied().unwrap_or(default_enabled)
                };
                ComponentInfo {
                    id,
                    name,
                    description,
                    enabled,
                    locked_off,
                    default_enabled,
                }
            })
            .collect())
    }

    /// 切换组件运行开关并持久化到 `vessel_components` 与内存缓存；对启动硬关组件设 `enabled=true` 返回 `Error::Conflict`。
    pub fn set_component_enabled(
        &self,
        id: ComponentId,
        enabled: bool,
        actor: &str,
    ) -> Result<Vec<ComponentInfo>> {
        if !slug(actor) {
            return Err(Error::Invalid);
        }
        self.safe(None, actor)?;
        if enabled && self.0.disabled_components.contains(&id) {
            return Err(Error::Conflict);
        }
        {
            let db = self.0.database.lock()?;
            db.execute(
                "INSERT INTO vessel_components(id, enabled, updated_at, updated_by)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                     enabled=excluded.enabled,
                     updated_at=excluded.updated_at,
                     updated_by=excluded.updated_by",
                params![id.as_str(), i64::from(enabled), now_sql(), actor],
            )?;
            let mut states = self.0.component_states.write().map_err(|_| Error::Storage)?;
            states.insert(id, enabled);
        }
        self.list_components()
    }
}

pub(crate) async fn gate(
    State((app, component)): State<(App, ComponentId)>,
    request: Request,
    next: Next,
) -> Response {
    if !app.component_enabled(component) {
        return Error::NotFound.into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;
    use crate::{AccessConfig, Database, Outbound, router};

    const ALICE: &str = concat!("bm_", "comp_fixture_alice_member_0123456789a");

    fn fixture(disabled: &[ComponentId]) -> App {
        let cfg: AccessConfig = serde_json::from_value(json!({
            "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] } },
            "grants": { "alice": { "alpha": "write" } },
            "tokens": [{ "kind": "member", "member": "alice", "sha256": crate::digest(ALICE) }]
        }))
        .unwrap();
        App::new(Database::memory().unwrap(), cfg, Outbound::default())
            .unwrap()
            .with_disabled_components(disabled)
            .unwrap()
    }

    async fn status(app: &App, method: &str, uri: &str, body: Option<serde_json::Value>) -> (u16, axum::http::HeaderMap) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {ALICE}"))
            .header("x-bridge", "1")
            .header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
            .unwrap();
        let resp = router(app.clone()).oneshot(req).await.unwrap();
        (resp.status().as_u16(), resp.headers().clone())
    }

    #[test]
    fn parse_component_id_matches_snake_case_exact() {
        for (raw, expected) in [
            ("weekly", Some(ComponentId::Weekly)),
            ("daily", Some(ComponentId::Daily)),
            ("radar", Some(ComponentId::Radar)),
            ("chat", Some(ComponentId::Chat)),
            ("knowledge", Some(ComponentId::Knowledge)),
            ("cards", Some(ComponentId::Cards)),
            ("WEEKLY", None),
            ("core", None),
            ("", None),
            ("weekly ", None),
        ] {
            assert_eq!(parse_component_id(raw), expected, "{raw}");
        }
        assert_eq!(serde_json::to_string(&ComponentId::Knowledge).unwrap(), "\"knowledge\"");
        assert_eq!(serde_json::from_str::<ComponentId>("\"weekly\"").unwrap(), ComponentId::Weekly);
    }

    #[test]
    fn runtime_toggle_and_hard_disabled_conflict() {
        let app = fixture(&[ComponentId::Radar]);
        let list = app.list_components().unwrap();
        assert_eq!(list.len(), 6);
        let radar = list.iter().find(|c| c.id == ComponentId::Radar).unwrap();
        assert!(!radar.enabled);
        assert!(radar.locked_off);
        assert!(radar.default_enabled);
        assert!(!app.component_enabled(ComponentId::Radar));
        assert!(app.component_enabled(ComponentId::Weekly));

        // 硬关组件不能在运行时重新打开。
        assert_eq!(app.set_component_enabled(ComponentId::Radar, true, "alice"), Err(Error::Conflict));
        assert!(!app.component_enabled(ComponentId::Radar));
        // 对硬关组件再次设 false 保持幂等通过。
        let after_off = app.set_component_enabled(ComponentId::Radar, false, "alice").unwrap();
        assert!(!after_off.iter().find(|c| c.id == ComponentId::Radar).unwrap().enabled);

        // 非硬关组件可以运行时开关并持久化。
        let toggled = app.set_component_enabled(ComponentId::Weekly, false, "alice").unwrap();
        let weekly = toggled.iter().find(|c| c.id == ComponentId::Weekly).unwrap();
        assert!(!weekly.enabled);
        assert!(!weekly.locked_off);
        assert!(!app.component_enabled(ComponentId::Weekly));

        let restored = app.set_component_enabled(ComponentId::Weekly, true, "alice").unwrap();
        assert!(restored.iter().find(|c| c.id == ComponentId::Weekly).unwrap().enabled);
        assert!(app.component_enabled(ComponentId::Weekly));

        // 非法操作者被拒绝。
        assert_eq!(app.set_component_enabled(ComponentId::Weekly, false, ""), Err(Error::Invalid));
        assert_eq!(app.set_component_enabled(ComponentId::Weekly, false, "bad actor"), Err(Error::Invalid));
    }

    #[tokio::test]
    async fn disabled_components_return_404_while_core_routes_stay_up() {
        let app = fixture(&[]);
        // 初始全部启用：路由正常到达处理器（非 404）。
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/weekly", None).await.0, 200);
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/radar", None).await.0, 200);
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/threads", None).await.0, 200);
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/cards", None).await.0, 200);
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/help", None).await.0, 200);
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/handovers", None).await.0, 200);
        assert_eq!(
            status(&app, "POST", "/mcp", Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))).await.0,
            200
        );

        // 关闭全部 6 个组件。
        for comp in ComponentId::ALL {
            app.set_component_enabled(comp, false, "alice").unwrap();
        }
        // 所有组件路由组均直接回 404，且仍带安全响应头。
        for (method, uri, body) in [
            ("GET", "/v1/projects/alpha/weekly", None),
            ("POST", "/v1/projects/alpha/weekly/rollup", Some(json!({}))),
            ("GET", "/v1/projects/alpha/radar", None),
            ("GET", "/v1/radar/digest", None),
            ("GET", "/v1/projects/alpha/threads", None),
            ("POST", "/v1/projects/alpha/threads/1/bot", Some(json!({"provider":"karpo"}))),
            ("POST", "/mcp", Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search_kb","arguments":{"project_id":"alpha","query":"x"}}}))),
            ("POST", "/mcp", Some(json!({"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"vessel://kb/alpha"}}))),
            ("GET", "/v1/projects/alpha/recall/rc-0123456789abcdef", None),
            ("GET", "/v1/projects/alpha/cards", None),
            ("GET", "/v1/projects/alpha/help", None),
            ("GET", "/v1/projects/alpha/handovers", None),
        ] {
            let (code, headers) = status(&app, method, uri, body).await;
            assert_eq!(code, 404, "{method} {uri}");
            assert_eq!(headers.get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
            assert_eq!(headers.get("x-content-type-options").and_then(|v| v.to_str().ok()), Some("nosniff"));
        }

        // 核心通道（link / guard audit / mcp 核心目录）不受组件开关影响。
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/link?after=0&wait=0", None).await.0, 200);
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/audit/calls", None).await.0, 200);
        assert_eq!(
            status(&app, "POST", "/mcp", Some(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))).await.0,
            200
        );

        // 重新打开 Weekly，周报路由立即恢复 200。
        app.set_component_enabled(ComponentId::Weekly, true, "alice").unwrap();
        assert_eq!(status(&app, "GET", "/v1/projects/alpha/weekly", None).await.0, 200);
    }

    #[tokio::test]
    async fn mcp_enforces_disabled_radar_cards_and_chat_components() {
        use http_body_util::BodyExt;

        let app = fixture(&[ComponentId::Radar, ComponentId::Cards, ComponentId::Chat]);
        let mcp = |payload: serde_json::Value| {
            let app = app.clone();
            async move {
                let req = Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("authorization", format!("Bearer {ALICE}"))
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap();
                let resp = router(app).oneshot(req).await.unwrap();
                let code = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (code, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default())
            }
        };

        // resources/list 隐藏已关的 radar；templates/list 隐藏已关的 handover。
        let (code, res_list) = mcp(json!({"jsonrpc":"2.0","id":1,"method":"resources/list"})).await;
        assert_eq!(code, 200);
        let uris: Vec<&str> = res_list["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["uri"].as_str())
            .collect();
        assert!(!uris.iter().any(|u| u.starts_with("vessel://radar/")));
        assert!(uris.iter().any(|u| u.starts_with("vessel://kb/")));

        let (code, tmpl) = mcp(json!({"jsonrpc":"2.0","id":2,"method":"resources/templates/list"})).await;
        assert_eq!(code, 200);
        let tmpl_uris: Vec<&str> = tmpl["result"]["resourceTemplates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["uriTemplate"].as_str())
            .collect();
        assert!(!tmpl_uris.iter().any(|u| u.starts_with("vessel://handover/")));

        // tools/list 隐藏 Cards 与 Chat 工具，保留 Knowledge / Core 工具。
        let (code, tlist) = mcp(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).await;
        assert_eq!(code, 200);
        let names: Vec<&str> = tlist["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for hidden in [
            "list_help_cards",
            "get_help_card",
            "submit_help_evidence",
            "list_handovers",
            "get_handover",
            "create_handover",
            "annotate_handover",
            "post_pod_message",
        ] {
            assert!(!names.contains(&hidden), "expected {hidden} hidden");
        }
        assert!(names.contains(&"search_kb"));
        assert!(names.contains(&"list_projects"));
        assert!(names.contains(&"list_audit_calls"));

        // resources/read 与 tools/call 直接请求被关闭组件资源/工具回 404。
        assert_eq!(
            mcp(json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"vessel://radar/alpha"}})).await.0,
            404
        );
        assert_eq!(
            mcp(json!({"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"vessel://handover/alpha/wk-20261204-0100-abcd"}})).await.0,
            404
        );
        for tool in ["list_help_cards", "list_handovers", "create_handover", "post_pod_message"] {
            assert_eq!(
                mcp(json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":tool,"arguments":{"project_id":"alpha"}}})).await.0,
                404,
                "{tool}"
            );
        }
        // Knowledge 工具仍正常可用。
        assert_eq!(
            mcp(json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_projects","arguments":{}}})).await.0,
            200
        );
    }

    #[tokio::test]
    async fn mcp_hard_disabled_knowledge_hides_and_blocks_kb_skills_recall_without_breaking_cards() {
        use http_body_util::BodyExt;

        let app = fixture(&[ComponentId::Knowledge]);
        let mcp = |payload: serde_json::Value| {
            let app = app.clone();
            async move {
                let req = Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("authorization", format!("Bearer {ALICE}"))
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap();
                let resp = router(app).oneshot(req).await.unwrap();
                let code = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (code, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default())
            }
        };

        // resources/list 隐藏 kb/kb-docs/skills，保留 radar。
        let (code, res_list) = mcp(json!({"jsonrpc":"2.0","id":1,"method":"resources/list"})).await;
        assert_eq!(code, 200);
        let uris: Vec<&str> = res_list["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["uri"].as_str())
            .collect();
        assert!(!uris.iter().any(|u| u.starts_with("vessel://kb/") || u.starts_with("vessel://kb-docs/") || u.starts_with("vessel://skills/")));
        assert!(uris.iter().any(|u| u.starts_with("vessel://radar/")));

        // resources/templates/list 隐藏 kb/skills/recall，保留 handover。
        let (code, tmpl) = mcp(json!({"jsonrpc":"2.0","id":2,"method":"resources/templates/list"})).await;
        assert_eq!(code, 200);
        let tmpl_uris: Vec<&str> = tmpl["result"]["resourceTemplates"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["uriTemplate"].as_str())
            .collect();
        assert_eq!(tmpl_uris, vec!["vessel://handover/{project_id}/{work_id}"]);

        // tools/list 隐藏 search_kb/read_kb_tree/recall，保留 Cards/Chat/Core 工具。
        let (code, tlist) = mcp(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).await;
        assert_eq!(code, 200);
        let names: Vec<&str> = tlist["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for hidden in ["search_kb", "read_kb_tree", "recall"] {
            assert!(!names.contains(&hidden), "{hidden} should be hidden");
        }
        assert!(names.contains(&"list_help_cards"));
        assert!(names.contains(&"list_handovers"));
        assert!(names.contains(&"post_pod_message"));
        assert!(names.contains(&"list_projects"));

        // resources/read 与 tools/call 访问 Knowledge 全部回 404。
        for uri in [
            "vessel://kb/alpha",
            "vessel://kb-docs/alpha",
            "vessel://skills/alpha/skills.lock",
            "vessel://recall/alpha/rc-0123456789abcdef",
        ] {
            assert_eq!(
                mcp(json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":uri}})).await.0,
                404,
                "{uri}"
            );
        }
        for (tool, args) in [
            ("search_kb", json!({"project_id":"alpha","query":"doc"})),
            ("read_kb_tree", json!({"project_id":"alpha","query":"doc"})),
            ("recall", json!({"project_id":"alpha","id":"rc-0123456789abcdef"})),
        ] {
            assert_eq!(
                mcp(json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":tool,"arguments":args}})).await.0,
                404,
                "{tool}"
            );
        }

        // 关闭 Knowledge 绝不误伤 Cards MCP！
        assert_eq!(
            mcp(json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"list_help_cards","arguments":{"project_id":"alpha"}}})).await.0,
            200
        );
        assert_eq!(
            mcp(json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_handovers","arguments":{"project_id":"alpha"}}})).await.0,
            200
        );
    }

    #[test]
    fn component_toggles_persist_into_memory_cache_across_reopen() {
        let dir = std::env::temp_dir().join(format!("vessel-comp-reopen-{}-{}", std::process::id(), now_sql()));
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let db_path = dir.join("vessel.db");
        let make_app = || {
            let cfg: AccessConfig = serde_json::from_value(json!({
                "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] } },
                "grants": { "alice": { "alpha": "write" } },
                "tokens": []
            }))
            .unwrap();
            App::new(Database::open(&db_path).unwrap(), cfg, Outbound::default()).unwrap()
        };

        // 全部 6 个组件先持久化关闭，重开后均保持关闭。
        let first = make_app();
        for comp in ComponentId::ALL {
            first.set_component_enabled(comp, false, "alice").unwrap();
            assert!(!first.component_enabled(comp));
        }
        drop(first);

        let second = make_app();
        for comp in ComponentId::ALL {
            assert!(!second.component_enabled(comp), "{comp:?} should stay disabled after reopen");
        }
        // 重新开启其中 3 个，再重开验证精确状态持久一致。
        for comp in [ComponentId::Radar, ComponentId::Cards, ComponentId::Knowledge] {
            second.set_component_enabled(comp, true, "alice").unwrap();
        }
        drop(second);

        let third = make_app();
        assert!(!third.component_enabled(ComponentId::Weekly));
        assert!(!third.component_enabled(ComponentId::Daily));
        assert!(!third.component_enabled(ComponentId::Chat));
        assert!(third.component_enabled(ComponentId::Radar));
        assert!(third.component_enabled(ComponentId::Cards));
        assert!(third.component_enabled(ComponentId::Knowledge));
    }
}
