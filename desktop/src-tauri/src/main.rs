#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

use bridge_v4_desktop::{
    agy::{self, AgyAcpRequest, AgyDelegateResult, AgyProbe},
    brain::{self, Brain, DiffExplain, Intent},
    bundle_handover::CHECKPOINT_INTERVAL,
    card_tools::{self, ToolsState},
    cell_link,
    desk::{CageRequest, Desk, Snapshot, TestView},
    discover::{self, HostDiscovery},
    egress::{self, Egress},
    fleet,
    git::DiffWindow,
    guard::{CallAuditEvent, DEFAULT_RECALL_LIMIT, LocalGuard, LocalRecall, RecallSlice},
    local_clean::{Cleaner, Preview, Receipt, Settings as CleanSettings, UndoItem},
    local_mcp::{self, LocalMcpState},
    loopback::{ControlInfo, InstanceAcquire, Loopback, SingleInstance},
    net::{
        self, CurrentEgress, LocalNetStatus, ProxyDelayResult, ProxySelectResult,
        TailscaleHealResult, TailscaleProbeResult,
    },
    orca::{Partner, SetupItem, WorkRequest, Worktree},
    pow::{CardCheck, Suite},
    prisoner::{Provider, UPDATE_INTERVAL},
    telemetry::{Overview, Query, Telemetry},
    terminal::{Output, TerminalState, Terminals, ToolSummaryCard},
    vessel::{
        CardBoard, CardView, Connect, HealthView, HelpLaunch, HelpRunner, JoinBundle,
        ProjectCheckout, ProjectEntry, Tidied, TidyTarget, TidyView, Verdict, Vessel, View as VesselView, discover_local_join_bundle,
        parse_join_bundle,
    },
    vessel_client::{
        Catalog, HandoverAnnotation, HandoverCreate, HandoverDecision, HandoverOp, Help,
    },
};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{
    Emitter, Manager, State, WindowEvent,
    menu::Menu,
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tauri_plugin_notification::NotificationExt;

#[derive(Clone)]
struct Dirty {
    app: tauri::AppHandle,
    rev: Arc<AtomicU64>,
}

impl Dirty {
    fn new(app: tauri::AppHandle) -> Self {
        Self {
            app,
            rev: Arc::new(AtomicU64::new(0)),
        }
    }

    fn emit(&self) {
        let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.app.emit("desktop-dirty", rev);
    }
}

struct Desktop {
    desk: Arc<Desk>,
    control: ControlInfo,
    vessel: Arc<Vessel>,
    cards: Arc<CardBoard>,
    cleaner: Arc<Cleaner>,
    guard: Arc<LocalGuard>,
    recall: Arc<LocalRecall>,
    brain: Brain,
    telemetry: Telemetry,
    dirty: Dirty,
    instance: SingleInstance,
}

fn show_main_window(app: &tauri::AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    });
}

#[tauri::command]
fn terminal_list(state: State<Desktop>) -> Vec<TerminalState> {
    state.desk.terminals.states()
}

#[tauri::command]
fn terminal_read(state: State<Desktop>, id: u32, offset: usize) -> Result<Output, String> {
    state.desk.terminals.output(id, offset)
}

#[tauri::command]
async fn terminal_input(state: State<'_, Desktop>, id: u32, input: String) -> Result<(), String> {
    let terminals = state.desk.terminals.clone();
    tauri::async_runtime::spawn_blocking(move || terminals.input(id, input.as_bytes()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn terminal_resize(state: State<Desktop>, id: u32, cols: u16, rows: u16) -> Result<(), String> {
    state.desk.terminals.resize(id, cols, rows)
}

#[tauri::command]
async fn terminal_stop(state: State<'_, Desktop>, id: Option<u32>) -> Result<(), String> {
    state.desk.stop(id, false).await;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
fn local_control(state: State<Desktop>) -> ControlInfo {
    state.control.clone()
}

#[tauri::command(rename_all = "snake_case")]
async fn telemetry_overview(
    state: State<'_, Desktop>,
    start_ms: i64,
    end_ms: i64,
    tz_offset_minutes: i32,
    year_days: u16,
) -> Result<Option<Overview>, String> {
    let query = Query { start_ms, end_ms, tz_offset_minutes, year_days };
    Ok(state.telemetry.overview(query).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn classify_intent(
    state: State<'_, Desktop>,
    ticket: u64,
    text: String,
    local_llm_url: Option<String>,
    local_llm_model: Option<String>,
) -> Result<Option<Intent>, String> {
    let url = model_url(&state, local_llm_url.as_deref())?;
    let model = model_name(&state, local_llm_model.as_deref())?;
    Ok(state
        .brain
        .classify_for_model(ticket, &text, url.as_ref(), model.as_deref())
        .await)
}

fn model_url(state: &Desktop, explicit: Option<&str>) -> Result<Option<reqwest::Url>, String> {
    match explicit.map(str::trim).filter(|raw| !raw.is_empty()) {
        Some(raw) => {
            let parsed = brain::parse_model_url(raw)?;
            if !bridge_v4_desktop::vessel_client::portable_bundle_url(raw, &parsed) {
                return Err("本地模型地址不得包含查询、片段或凭证".into());
            }
            Ok(Some(parsed))
        }
        None => Ok(state
            .desk
            .local_llm_url(state.vessel.local_llm_url().as_deref())
            .filter(|url| {
                bridge_v4_desktop::vessel_client::portable_bundle_url(url.as_str(), url)
            })),
    }
}

fn model_name(state: &Desktop, explicit: Option<&str>) -> Result<Option<String>, String> {
    match explicit.map(str::trim).filter(|raw| !raw.is_empty()) {
        Some(name) => Ok(Some(brain::parse_model_name(name)?)),
        None => Ok(state
            .desk
            .local_llm_model(state.vessel.local_llm_model().as_deref())),
    }
}

#[tauri::command]
fn cancel_intent(state: State<Desktop>, ticket: u64) {
    state.brain.cancel(ticket);
}

#[tauri::command]
async fn local_git_diff(
    state: State<'_, Desktop>,
    repo: String,
    id: Option<u32>,
) -> Result<String, String> {
    let dir = id
        .and_then(|id| state.desk.work_path(id))
        .unwrap_or_else(|| PathBuf::from(repo));
    bridge_v4_desktop::git::working_diff(&dir).await
}

#[tauri::command]
async fn local_git_diff_window(
    state: State<'_, Desktop>,
    repo: String,
    id: Option<u32>,
    start: usize,
    limit: usize,
    force: Option<bool>,
) -> Result<DiffWindow, String> {
    let dir = id
        .and_then(|id| state.desk.work_path(id))
        .unwrap_or_else(|| PathBuf::from(repo));
    bridge_v4_desktop::git::working_diff_window(&dir, start, limit, force.unwrap_or(false)).await
}

#[tauri::command(rename_all = "snake_case")]
async fn explain_local_diff(
    state: State<'_, Desktop>,
    repo: String,
    id: Option<u32>,
    local_llm_url: Option<String>,
    local_llm_model: Option<String>,
) -> Result<DiffExplain, String> {
    let url = model_url(&state, local_llm_url.as_deref())?;
    let model = model_name(&state, local_llm_model.as_deref())?;
    let dir = id
        .and_then(|id| state.desk.work_path(id))
        .unwrap_or_else(|| PathBuf::from(repo));
    let (summary, samples) = bridge_v4_desktop::git::working_diff_with_summary(&dir).await?;
    Ok(brain::explain_diff_for_model(&summary, &samples, url.as_ref(), model.as_deref()).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn terminal_tool_summary(
    state: State<'_, Desktop>,
    repo: String,
    id: Option<u32>,
) -> Result<ToolSummaryCard, String> {
    let dir = id
        .and_then(|id| state.desk.work_path(id))
        .unwrap_or_else(|| PathBuf::from(&repo));
    let diff_summary = if dir.as_os_str().is_empty() {
        bridge_v4_desktop::git::DiffSummary::default()
    } else {
        bridge_v4_desktop::git::working_diff_summary(&dir).await?
    };
    let (tail, test_view) = if let Some(terminal_id) = id {
        let tail = state
            .desk
            .terminals
            .transcript_tail_text(terminal_id, 16 * 1024)
            .unwrap_or_default();
        let test_view = state.desk.evidence(terminal_id).map(|(_, view)| view);
        (tail, test_view)
    } else {
        (String::new(), None)
    };
    Ok(bridge_v4_desktop::terminal::extract_tool_summary(
        id,
        &tail,
        &diff_summary,
        test_view.as_ref(),
    ))
}

#[tauri::command(rename_all = "snake_case")]
async fn host_auto_discover(
    state: State<'_, Desktop>,
    extra_roots: Option<Vec<String>>,
) -> Result<HostDiscovery, String> {
    let mut roots = state.vessel.project_paths();
    if let Some(extra) = extra_roots {
        for raw in extra.into_iter().take(16) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !trimmed.contains('\0') {
                roots.push(PathBuf::from(trimmed));
            }
        }
    }
    Ok(discover::discover_host(Some(roots)).await)
}

#[tauri::command(rename_all = "snake_case")]
async fn agy_probe() -> AgyProbe {
    agy::probe().await
}

#[tauri::command(rename_all = "snake_case")]
async fn agy_acp_start(
    state: State<'_, Desktop>,
    repo: PathBuf,
    base: String,
    prompt: Option<String>,
    suite: Suite,
    scopes: Option<Vec<String>>,
) -> Result<Vec<Worktree>, String> {
    let result = agy::start_acp_shell(
        &state.desk,
        AgyAcpRequest {
            repo,
            base,
            prompt: prompt.unwrap_or_default(),
            suite,
            scopes: scopes.unwrap_or_default(),
        },
    )
    .await?;
    state.dirty.emit();
    Ok(result)
}

#[tauri::command(rename_all = "snake_case")]
async fn agy_delegate(
    state: State<'_, Desktop>,
    repo: PathBuf,
    prompt: String,
    work_id: Option<String>,
) -> Result<AgyDelegateResult, String> {
    let target = repo
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let outcome = agy::delegate(state.desk.state_dir(), &repo, &prompt, work_id.as_deref()).await;
    match &outcome {
        Ok(result) => {
            state.guard.record_event(
                "agy",
                "agy_delegate",
                work_id.as_deref(),
                &target,
                vec![],
                "allow",
                &format!(
                    "exit={:?} bytes={} spilled={}",
                    result.exit_code, result.total_bytes, result.truncated
                ),
            );
        }
        Err(err) => {
            state.guard.record_event(
                "agy",
                "agy_delegate",
                work_id.as_deref(),
                &target,
                vec!["agy_delegate_rejected".into()],
                "block",
                err,
            );
        }
    }
    state.dirty.emit();
    outcome
}

#[tauri::command]
fn desktop_snapshot(state: State<Desktop>) -> Snapshot {
    state.desk.snapshot()
}

#[tauri::command]
async fn orca_start(
    state: State<'_, Desktop>,
    request: WorkRequest,
) -> Result<Vec<Worktree>, String> {
    let result = state.desk.orca_start(request).await?;
    state.dirty.emit();
    Ok(result)
}

#[tauri::command]
async fn orca_resume(state: State<'_, Desktop>, id: String) -> Result<Vec<Worktree>, String> {
    let result = state.desk.orca_resume(&id).await?;
    state.dirty.emit();
    Ok(result)
}

#[tauri::command]
async fn cage_start(state: State<'_, Desktop>, request: CageRequest) -> Result<u32, String> {
    let result = state.desk.cage_start(request).await?;
    state.dirty.emit();
    Ok(result)
}

#[tauri::command]
async fn cage_update(state: State<'_, Desktop>, version: String) -> Result<(), String> {
    state.desk.upgrade(&version).await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
async fn prison_recover(
    state: State<'_, Desktop>,
    confirmed_stopped: bool,
    slot: Option<bridge_v4_desktop::prisoner::Recovery>,
) -> Result<(), String> {
    if !confirmed_stopped {
        return Err("请确认原隔离环境已停机".into());
    }
    state.desk.recover(slot.as_ref()).await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
fn runner_code(state: State<Desktop>, provider: Provider, fixed: Egress) -> Result<String, String> {
    let code = state.desk.prison.issue(provider, fixed, Instant::now())?;
    state.dirty.emit();
    Ok(code)
}

#[tauri::command]
async fn runner_start(
    state: State<'_, Desktop>,
    id: String,
    repo: PathBuf,
    reference: String,
    suite: bridge_v4_desktop::pow::Suite,
) -> Result<(), String> {
    state
        .desk
        .start_external(&id, repo, &reference, suite)
        .await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
fn runner_stop(state: State<Desktop>, id: String) {
    state.desk.prison.stop(Some(&id), None);
    state.dirty.emit();
}

#[tauri::command]
async fn cage_quota(state: State<'_, Desktop>) -> Result<(), String> {
    state.desk.stop(None, true).await;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
async fn take_handover(
    state: State<'_, Desktop>,
    partner: Partner,
) -> Result<Vec<Worktree>, String> {
    let result = state.desk.handover(partner).await?;
    state.dirty.emit();
    Ok(result)
}

#[tauri::command]
async fn verify_work(state: State<'_, Desktop>, id: u32) -> Result<TestView, String> {
    let result = state.desk.verify(id).await?;
    state.dirty.emit();
    Ok(result)
}

#[tauri::command]
fn cage_release() -> Result<(), String> {
    let manifest: serde_json::Value = serde_json::from_str(include_str!("../../cage-release.json"))
        .map_err(|_| "Cage 发布清单损坏")?;
    let release = manifest["release"].as_str().ok_or("Cage 发布地址缺失")?;
    open_url(release).map_err(|_| "无法打开 Cage 官方发布页".into())
}

/// 浏览器只打开当前舰艇的固定页面，任务页须带上原登录范围。
#[tauri::command(rename_all = "snake_case")]
fn vessel_open_web(
    state: State<Desktop>,
    project: Option<String>,
    page: Option<String>,
    work_id: Option<String>,
    scope: Option<String>,
) -> Result<(), String> {
    let url = match (page.as_deref(), project.as_deref(), work_id.as_deref(), scope.as_deref()) {
        (Some("devices"), None, None, None) => state.vessel.devices_page()?,
        (None, project, None, None) => state.vessel.web_page(project)?,
        (Some("card"), Some(project), Some(work), Some(scope)) => {
            state.vessel.card_page(project, work, scope)?
        }
        _ => return Err("没有这个舰艇网页".into()),
    };
    open_url(&url).map_err(|_| "无法打开舰艇网页".into())
}

fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    let (program, args) = ("xdg-open", [url]);
    #[cfg(target_os = "macos")]
    let (program, args) = ("open", [url]);
    #[cfg(windows)]
    let (program, args) = ("rundll32.exe", ["url.dll,FileProtocolHandler", url]);
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map(|_| ())
}

fn vessel_notify(app: tauri::AppHandle, dirty: Dirty) -> impl Fn(bool) + Send + Sync + 'static {
    move |gold| {
        dirty.emit();
        if gold {
            let _ = app.emit("vessel-gold", ());
            let _ = app
                .notification()
                .builder()
                .title("舰桥 · 等你拍板")
                .body("舰艇有一件事等你查看")
                .show();
        }
    }
}

#[tauri::command]
async fn vessel_projects(state: State<'_, Desktop>) -> Result<Vec<ProjectEntry>, String> {
    state.vessel.available_projects().await
}

#[tauri::command]
async fn vessel_template_catalog(
    state: State<'_, Desktop>, project: String, scope: String,
) -> Result<serde_json::Value,String> {
    state.vessel.template_catalog(&project,&scope).await
}

#[tauri::command]
async fn vessel_project_readiness(
    state: State<'_, Desktop>, project: String, repo: String,
) -> Result<bridge_v4_desktop::vessel::Readiness, String> {
    state.vessel.project_readiness(&project, &repo, &state.desk).await
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_task_lookup(
    state: State<'_, Desktop>, project: String, work_id: String, scope: String,
) -> Result<bridge_v4_desktop::vessel::TaskLookup, String> {
    state.vessel.task_lookup(&project, &work_id, &scope).await
}

#[tauri::command]
async fn vessel_pull_project(
    app: tauri::AppHandle,
    state: State<'_, Desktop>,
    project: String,
    repo: String,
    path: PathBuf,
) -> Result<ProjectCheckout, String> {
    let result = state.vessel.pull_project(
        &project, &repo, &path, state.cleaner.clone(), vessel_notify(app, state.dirty.clone()),
    ).await?;
    state.dirty.emit();
    Ok(result)
}

#[tauri::command]
async fn vessel_connect(
    app: tauri::AppHandle,
    state: State<'_, Desktop>,
    request: Connect,
) -> Result<(), String> {
    state.vessel
        .connect(request, state.cleaner.clone(), vessel_notify(app, state.dirty.clone()))
        .await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
fn vessel_local_join_bundle(state: State<Desktop>) -> Option<JoinBundle> {
    discover_local_join_bundle(state.vessel.reads_user_config())
}

#[tauri::command]
fn vessel_disconnect(state: State<Desktop>) {
    state.vessel.disconnect();
    state.dirty.emit();
}

#[tauri::command(rename_all = "snake_case")]
fn vessel_parse_join_bundle(raw_json: String) -> Result<JoinBundle, String> {
    parse_join_bundle(&raw_json)
}

#[tauri::command]
fn vessel_snapshot(state: State<Desktop>) -> VesselView {
    let mut view = state.vessel.view();
    view.local_llm_url = state
        .desk
        .local_llm_url(state.vessel.local_llm_url().as_deref())
        .map(|url| url.to_string());
    view.local_llm_model = state
        .desk
        .local_llm_model(state.vessel.local_llm_model().as_deref());
    view
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_accept(
    state: State<'_, Desktop>,
    expected: Help,
    runner: HelpRunner,
    suite: bridge_v4_desktop::pow::Suite,
    confirm_guard: Option<bool>,
) -> Result<HelpLaunch, String> {
    let launch = state
        .vessel
        .accept_confirmed(
            &state.desk,
            &expected,
            runner,
            suite,
            confirm_guard.unwrap_or(false),
        )
        .await?;
    state.dirty.emit();
    Ok(launch)
}

#[tauri::command]
fn vessel_evidence(state: State<Desktop>, id: u32) -> Option<(TestView, bool)> {
    state
        .vessel
        .evidence(&state.desk, id)
        .map(|(_, view, authorized)| (view, authorized))
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_proof(
    state: State<'_, Desktop>,
    id: u32,
    prepare: bool,
    confirm_guard: Option<bool>,
) -> Result<(), String> {
    state
        .vessel
        .send_proof_confirmed(&state.desk, id, prepare, confirm_guard.unwrap_or(false))
        .await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_catalog(
    state: State<'_, Desktop>,
    kind: Catalog,
    project: String,
    query: String,
    confirm_guard: Option<bool>,
) -> Result<serde_json::Value, String> {
    let result = state
        .vessel
        .read_catalog_confirmed(kind, &project, &query, confirm_guard.unwrap_or(false))
        .await;
    state.guard.record_event(
        "vessel_mcp",
        "vessel_mcp",
        None,
        &project,
        vec![],
        if result.is_ok() { "allow" } else { "block" },
        if result.is_ok() {
            "只读智力中枢读取成功"
        } else {
            "只读智力中枢读取被拒或失败"
        },
    );
    result
}

#[tauri::command(rename_all = "snake_case")]
fn local_recall(
    state: State<Desktop>,
    id: String,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<RecallSlice, String> {
    state
        .recall
        .recall(&id, offset.unwrap_or(0), limit.unwrap_or(DEFAULT_RECALL_LIMIT))
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_recall(
    state: State<'_, Desktop>,
    project: String,
    id: String,
    offset: Option<usize>,
    limit: Option<usize>,
    confirm_guard: Option<bool>,
) -> Result<serde_json::Value, String> {
    state
        .vessel
        .recall_confirmed(
            &project,
            &id,
            offset.unwrap_or(0),
            limit.unwrap_or(DEFAULT_RECALL_LIMIT),
            confirm_guard.unwrap_or(false),
        )
        .await
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_handover_list(
    state: State<'_, Desktop>,
    project: String,
) -> Result<serde_json::Value, String> {
    state.vessel.handover_list(&project).await
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_handover_get(
    state: State<'_, Desktop>,
    project: String,
    work_id: String,
) -> Result<serde_json::Value, String> {
    state.vessel.handover_get(&project, &work_id).await
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_handover_create(
    state: State<'_, Desktop>,
    project: String,
    work_id: String,
    title: String,
    source_markdown: String,
    recall_ids: Option<Vec<String>>,
    confirm_guard: Option<bool>,
) -> Result<serde_json::Value, String> {
    let res = state
        .vessel
        .handover_create_confirmed(
            &project,
            &HandoverCreate {
                work_id: work_id.clone(),
                title,
                source_markdown,
                recall_ids,
            },
            confirm_guard.unwrap_or(false),
        )
        .await;
    state.guard.record_event(
        "handover",
        "handover",
        Some(&work_id),
        &project,
        vec![],
        if res.is_ok() { "allow" } else { "block" },
        "handover_create",
    );
    state.dirty.emit();
    res
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_handover_annotate(
    state: State<'_, Desktop>,
    project: String,
    work_id: String,
    op: HandoverOp,
    line_start: usize,
    line_end: usize,
    text: Option<String>,
    confirm_guard: Option<bool>,
) -> Result<serde_json::Value, String> {
    let res = state
        .vessel
        .handover_annotate_confirmed(
            &project,
            &work_id,
            &HandoverAnnotation {
                op,
                line_start,
                line_end,
                text,
            },
            confirm_guard.unwrap_or(false),
        )
        .await;
    state.guard.record_event(
        "handover",
        "handover",
        Some(&work_id),
        &project,
        vec![],
        if res.is_ok() { "allow" } else { "block" },
        "handover_annotate",
    );
    state.dirty.emit();
    res
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_handover_decide(
    state: State<'_, Desktop>,
    project: String,
    work_id: String,
    decisions: Vec<HandoverDecision>,
    confirm_guard: Option<bool>,
) -> Result<serde_json::Value, String> {
    let res = state
        .vessel
        .handover_decide_confirmed(&project, &work_id, &decisions, confirm_guard.unwrap_or(false))
        .await;
    state.guard.record_event(
        "handover",
        "handover",
        Some(&work_id),
        &project,
        vec![],
        if res.is_ok() { "allow" } else { "block" },
        "handover_decide",
    );
    state.dirty.emit();
    res
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_handover_finalize(
    state: State<'_, Desktop>,
    project: String,
    work_id: String,
    confirm_guard: Option<bool>,
) -> Result<serde_json::Value, String> {
    let res = state
        .vessel
        .handover_finalize_confirmed(&project, &work_id, confirm_guard.unwrap_or(false))
        .await;
    state.guard.record_event(
        "handover",
        "handover",
        Some(&work_id),
        &project,
        vec![],
        if res.is_ok() { "allow" } else { "block" },
        "handover_finalize",
    );
    state.dirty.emit();
    res
}

#[tauri::command(rename_all = "snake_case")]
async fn vessel_calls_timeline(
    state: State<'_, Desktop>,
    project: String,
    work_id: Option<String>,
    limit: Option<usize>,
) -> Result<serde_json::Value, String> {
    state
        .vessel
        .calls_timeline(&project, work_id.as_deref(), limit)
        .await
}

#[tauri::command(rename_all = "snake_case")]
fn local_calls_timeline(
    state: State<Desktop>,
    work_id: Option<String>,
    limit: Option<usize>,
) -> Vec<CallAuditEvent> {
    state
        .guard
        .timeline(work_id.as_deref(), limit.unwrap_or(100))
}

#[tauri::command]
fn vessel_health(state: State<Desktop>) -> HealthView {
    state.vessel.health()
}

#[tauri::command]
async fn vessel_health_set(state: State<'_, Desktop>, enabled: bool) -> Result<(), String> {
    state.vessel.set_health(enabled).await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
async fn vessel_alert_ack(state: State<'_, Desktop>, id: String) -> Result<(), String> {
    state.vessel.ack_alert(&id).await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
fn clean_settings(state: State<Desktop>) -> CleanSettings {
    state.cleaner.settings()
}

#[tauri::command]
async fn clean_configure(state: State<'_, Desktop>, settings: CleanSettings) -> Result<(), String> {
    state
        .vessel
        .configure_clean(state.cleaner.clone(), settings)
        .await?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command]
async fn clean_preview(state: State<'_, Desktop>, id: String) -> Result<Preview, String> {
    let (vessel, cleaner) = (state.vessel.clone(), state.cleaner.clone());
    let preview = tauri::async_runtime::spawn_blocking(move || vessel.preview_clean(&cleaner, &id))
        .await
        .map_err(|_| "清理预检未完成")??;
    state.dirty.emit();
    Ok(preview)
}

#[tauri::command]
fn clean_cancel(state: State<Desktop>, ticket: String) {
    state.cleaner.cancel(&ticket);
    state.dirty.emit();
}

#[tauri::command(rename_all = "snake_case")]
async fn clean_execute(
    state: State<'_, Desktop>,
    ticket: String,
    confirm_guard: Option<bool>,
) -> Result<Receipt, String> {
    let receipt = state
        .vessel
        .finish_clean_confirmed(&state.cleaner, &ticket, confirm_guard.unwrap_or(false))
        .await?;
    state.dirty.emit();
    Ok(receipt)
}

#[tauri::command]
async fn clean_history(state: State<'_, Desktop>) -> Result<Vec<UndoItem>, String> {
    let cleaner = state.cleaner.clone();
    tauri::async_runtime::spawn_blocking(move || cleaner.undoable())
        .await
        .map_err(|_| "本机清理记录不可读")?
}

#[tauri::command]
async fn clean_undo(state: State<'_, Desktop>, key: String) -> Result<Receipt, String> {
    let cleaner = state.cleaner.clone();
    let receipt = tauri::async_runtime::spawn_blocking(move || cleaner.undo(&key))
        .await
        .map_err(|_| "恢复操作未完成")??;
    state.dirty.emit();
    Ok(receipt)
}

#[tauri::command]
async fn local_net_status(state: State<'_, Desktop>) -> Result<LocalNetStatus, String> {
    Ok(net::local_net_status(state.desk.agentd_url().as_ref()).await)
}

#[tauri::command]
async fn local_net_egress(
    state: State<'_, Desktop>,
    port: Option<u16>,
) -> Result<CurrentEgress, String> {
    net::local_net_egress(port, state.desk.agentd_url().as_ref()).await
}

#[tauri::command]
async fn local_proxy_delay(
    state: State<'_, Desktop>,
    group: String,
) -> Result<ProxyDelayResult, String> {
    net::local_proxy_delay(&group, state.desk.agentd_url().as_ref()).await
}

#[tauri::command]
async fn local_proxy_select(
    state: State<'_, Desktop>,
    group: String,
    name: String,
    confirm_egress: bool,
) -> Result<ProxySelectResult, String> {
    net::local_proxy_select(
        &group,
        &name,
        confirm_egress,
        state.desk.agentd_url().as_ref(),
    )
    .await
}

#[tauri::command]
async fn local_tailscale_probe(
    state: State<'_, Desktop>,
    kind: String,
    target: Option<String>,
) -> Result<TailscaleProbeResult, String> {
    net::local_tailscale_probe(&kind, target.as_deref(), state.desk.agentd_url().as_ref()).await
}

#[tauri::command]
async fn local_tailscale_heal(
    state: State<'_, Desktop>,
    action: String,
) -> Result<TailscaleHealResult, String> {
    net::local_tailscale_heal(&action, state.desk.agentd_url().as_ref()).await
}

#[tauri::command]
fn cards_view(state: State<Desktop>) -> Vec<CardView> {
    state.cards.views()
}

#[tauri::command(rename_all = "snake_case")]
async fn card_create(
    state: State<'_, Desktop>,
    project: String,
    goal: String,
    agent: Option<String>,
    check: Option<CardCheck>,
    request_id: String,
    scope: String,
) -> Result<CardView, String> {
    let agent = agent.unwrap_or_else(|| "codex".into());
    let result = state
        .cards
        .create(&state.vessel, &state.desk, &project, &goal, &agent, check, &request_id, &scope)
        .await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
async fn card_accept(
    state: State<'_, Desktop>, project: String, work_id: String, scope: String,
) -> Result<(), String> {
    let result = state.vessel.accept_card(&project, &work_id, &scope).await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
async fn card_discussion(
    state: State<'_, Desktop>, scope: String, project: String, work_id: String, query: serde_json::Value,
) -> Result<serde_json::Value, String> {
    state.vessel.card_discussion(&scope, &project, &work_id, query).await
}

#[tauri::command(rename_all = "snake_case")]
async fn card_children(
    state: State<'_, Desktop>, scope: String, project: String, work_id: String, run_id: String, query: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let write = query["action"] == "create";
    let result = state.cards.card_children(&state.vessel, &scope, &project, &work_id, &run_id, query).await;
    if write { state.dirty.emit(); }
    result
}

#[tauri::command(rename_all = "snake_case")]
async fn card_artifacts(
    state: State<'_, Desktop>, scope: String, project: String, work_id: String, run_id: String, query: serde_json::Value,
) -> Result<serde_json::Value, String> {
    state.cards.card_artifacts(&scope, &project, &work_id, &run_id, query).await
}

#[tauri::command(rename_all = "snake_case")]
async fn card_inspect(
    state: State<'_, Desktop>, scope: String, project: String, work_id: String, run_id: String, query: serde_json::Value,
) -> Result<serde_json::Value, String> {
    state.cards.card_inspect(&scope, &project, &work_id, &run_id, query).await
}

#[tauri::command(rename_all = "snake_case")]
async fn card_execution(
    state: State<'_, Desktop>, project: String, work_id: String, scope: String, query: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let result = state.cards.card_execution(&state.vessel, &state.desk, &scope, &project, &work_id, query).await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
async fn card_start(
    state: State<'_, Desktop>,
    project: String,
    work_id: String,
    scope: String,
    agent: Option<String>,
) -> Result<CardView, String> {
    let agent = agent.unwrap_or_else(|| "codex".into());
    let result = state
        .cards
        .start(&state.vessel, &state.desk, &project, &work_id, &agent, &scope)
        .await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
async fn card_hand_back(
    state: State<'_, Desktop>, work_id: String, project: String, scope: String, run_id: String,
    pin: bridge_v4_desktop::vessel::ReturnPin, include_merge: bool,
) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let result = state.cards.hand_back(&state.vessel, &run_id, &pin, include_merge).await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
fn card_hot_handover(
    state: State<'_, Desktop>,
    work_id: String, project: String, scope: String, run_id: String,
    budget_chars: Option<usize>,
) -> Result<bridge_v4_desktop::vessel::HotHandover, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    state.cards.hot_handover(&run_id, budget_chars)
}

/// 审别人交回的卡（第 4 步）：在 Orca 里起你的智能体只读地审一遍。
#[tauri::command(rename_all = "snake_case")]
async fn card_review_start(
    state: State<'_, Desktop>,
    project: String,
    work_id: String,
    scope: String,
) -> Result<CardView, String> {
    let result = state
        .cards
        .start_review(&state.vessel, &state.desk, &project, &work_id, "codex", &scope)
        .await;
    state.dirty.emit();
    result
}

/// 交审查：通过或要改；`brief` 只交结论（舰艇不收报告时）；`note` 是点「要改」时你补的一句。
#[tauri::command(rename_all = "snake_case")]
async fn card_review_submit(
    state: State<'_, Desktop>,
    work_id: String, project: String, scope: String, run_id: String,
    verdict: String,
    brief: Option<bool>,
    note: Option<String>,
) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let verdict = match verdict.as_str() {
        "pass" => Verdict::Pass,
        "fail" => Verdict::Fail,
        _ => return Err("结论只能是通过或要改".into()),
    };
    let result = state
        .cards
        .submit_review(&state.vessel, &run_id, verdict, brief.unwrap_or(false), note.as_deref())
        .await;
    state.dirty.emit();
    result
}

/// 人工核验通过要提交锁定的 SHA 和人工填写的依据。
#[tauri::command(rename_all = "snake_case")]
async fn card_review_manual_pass(
    state: State<'_, Desktop>, work_id: String, project: String, scope: String, run_id: String, head_sha: String, statement: String,
) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let result = state.cards.submit_manual_review_pass(&state.vessel, &run_id, &head_sha, &statement).await;
    state.dirty.emit();
    result
}

/// 用完的 Orca 工作树（第 5 步）：能清的、留着的和原因。
#[tauri::command]
fn card_tidy_view(state: State<Desktop>) -> TidyView {
    state.cards.tidy_view()
}

/// 清理用完的工作树：每棵删之前再核一遍，不带 --force。
#[tauri::command]
async fn card_tidy(state: State<'_, Desktop>, targets: Vec<TidyTarget>) -> Result<Tidied, String> {
    let result = state.cards.tidy(&state.desk, &targets).await;
    state.dirty.emit();
    result
}

/// 在浏览器里打开风向的一条：只认现在风向里的 https 链接。
#[tauri::command]
fn vessel_open_link(state: State<Desktop>, url: String) -> Result<(), String> {
    if !url.starts_with("https://") || !state.vessel.radar_link(&url) {
        return Err("只能打开风向里的链接".into());
    }
    open_url(&url).map_err(|_| "无法打开这个链接".into())
}

/// 出卡给别人：对方在「等你拍板」里接，本机不开工。
#[tauri::command(rename_all = "snake_case")]
async fn card_give(
    state: State<'_, Desktop>,
    project: String,
    goal: String,
    to_member: String,
    check: Option<CardCheck>,
    request_id: String,
    scope: String,
) -> Result<bridge_v4_desktop::vessel::CardReceipt, String> {
    let result = state.vessel.give_card(&project, &goal, &to_member, check, &request_id, &scope).await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
async fn card_give_lookup(
    state: State<'_, Desktop>, project: String, request_id: String, scope: String,
) -> Result<Option<bridge_v4_desktop::vessel::CardReceipt>, String> {
    state.vessel.card_lookup(&project, &request_id, &scope).await
}

/// 「合并」卡：测试和审查都过了，合进主线。
#[tauri::command(rename_all = "snake_case")]
async fn card_merge(
    state: State<'_, Desktop>, project: String, work_id: String, scope: String,
    head_sha: String, base_sha: String, acceptance_sha256: String,
) -> Result<(), String> {
    let pin = bridge_v4_desktop::vessel_client::MergePin { work_id, head_sha, base_sha, acceptance_sha256 };
    let result = state.vessel.merge_card(&project, &scope, &pin).await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
async fn card_nudge(
    state: State<'_, Desktop>,
    work_id: String, project: String, scope: String, run_id: String,
    text: Option<String>,
) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let result = state.cards.nudge(&state.desk, &run_id, text).await;
    state.dirty.emit();
    result
}

#[tauri::command(rename_all = "snake_case")]
fn card_verify(state: State<Desktop>, work_id: String, project: String, scope: String, run_id: String) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let view = state.cards.verify(&run_id)?;
    state.dirty.emit();
    Ok(view)
}

#[tauri::command(rename_all = "snake_case")]
fn card_retry(state: State<Desktop>, work_id: String, project: String, scope: String, run_id: String) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let view = state.cards.retry(&run_id)?;
    state.dirty.emit();
    Ok(view)
}

#[tauri::command(rename_all = "snake_case")]
fn card_seen(state: State<Desktop>, work_id: String, project: String, scope: String, run_id: String) -> Result<(), String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    state.cards.seen(&run_id)?;
    state.dirty.emit();
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn card_open_orca(
    state: State<'_, Desktop>, work_id: Option<String>, scope: Option<String>,
    project: Option<String>, run_id: Option<String>,
) -> Result<(), String> {
    let worktree = if let Some(work) = work_id {
        let id = run_id.ok_or("请重新打开原卡")?;
        state.cards.check_action(&scope.unwrap_or_default(), &project.unwrap_or_default(), &work, &id)?;
        Some(state.cards.original_worktree(&id).await?)
    } else { None };
    state
        .desk
        .orca
        .show(state.desk.state_dir(), worktree.as_deref())
        .await
}

#[tauri::command]
async fn orca_setup_view(state: State<'_, Desktop>) -> Result<Vec<SetupItem>, String> {
    let repos = state.vessel.project_paths();
    let mut items = state.desk.orca.setup_view(state.desk.state_dir(), &repos).await;
    items.push(tools_item().await);
    Ok(items)
}

#[tauri::command]
async fn orca_set_up(state: State<'_, Desktop>) -> Result<Vec<SetupItem>, String> {
    let repos = state.vessel.project_paths();
    let mut items = state.desk.orca.set_up(state.desk.state_dir(), &repos).await;
    items.push(tools_item().await);
    state.dirty.emit();
    Ok(items)
}

/// 「舰桥的工具」这一项：Codex 里装没装好。「一键配好」不替你装，要你点它自己的按钮。
async fn tools_item() -> SetupItem {
    match card_tools::shim() {
        Some(exe) => card_tools::codex_item(&exe).await,
        None => SetupItem {
            key: "tools".into(),
            ok: false,
            text: "找不到舰桥程序自己的路径".into(),
            fix: false,
        },
    }
}

/// 你点了「装进 Codex」：用 Codex 自己的命令在它的设置里加一条 bridge。
#[tauri::command]
async fn card_tools_install() -> Result<SetupItem, String> {
    let exe = card_tools::shim().ok_or("找不到舰桥程序自己的路径")?;
    card_tools::codex_install(&exe).await
}

/// 你回答智能体经工具问你的话。
#[tauri::command(rename_all = "snake_case")]
async fn card_answer(
    state: State<'_, Desktop>,
    work_id: String, project: String, scope: String, run_id: String,
    ask: u32,
    text: String,
) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let result = state.cards.answer(&state.desk, &run_id, ask, &text).await;
    state.dirty.emit();
    result
}

/// 智能体想出的卡：出，或不出。
#[tauri::command(rename_all = "snake_case")]
async fn card_decide(
    state: State<'_, Desktop>,
    work_id: String, project: String, scope: String, run_id: String,
    ask: u32,
    approve: bool,
) -> Result<CardView, String> {
    state.cards.check_action(&scope, &project, &work_id, &run_id)?;
    let result = state
        .cards
        .decide(&state.vessel, &state.desk, &run_id, ask, approve)
        .await;
    state.dirty.emit();
    result
}

/// 卡的两条循环：每 5 秒看一眼 Orca，每 2 秒做验收和交回。有卡新等你时发一次通知。
fn card_loops(
    app: tauri::AppHandle,
    cards: Arc<CardBoard>,
    vessel: Arc<Vessel>,
    desk: Arc<Desk>,
    dirty: Dirty,
) {
    let told = Arc::new(parking_lot::Mutex::new(waiting_for_you(&cards)));
    let (watch_cards, watch_vessel, watch_dirty, watch_app, watch_told) = (
        cards.clone(),
        vessel.clone(),
        dirty.clone(),
        app.clone(),
        told.clone(),
    );
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let mut moved = watch_cards.watch(&watch_vessel, &desk).await;
            // 第 4 步：交回了的卡跟着舰艇的任务板走（审查要改、接着合、别人合了）；进展和说明进卡的讨论。
            moved |= watch_cards.sync_team(&watch_vessel);
            moved |= watch_cards.post_notes(&watch_vessel).await;
            // 第 5 步：用完的工作树五分钟核一遍，卡合并了、审查交了提前核。
            moved |= watch_cards.tidy_scan(&desk).await;
            if moved {
                watch_dirty.emit();
                tell(&watch_app, &watch_cards, &watch_told);
            }
            // 额度的三种提醒（快用完、用完、恢复），各只一次。
            for text in watch_cards.take_notices() {
                let _ = watch_app.notification().builder().title("舰桥 · 额度").body(text).show();
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if cards.work(&vessel).await {
                dirty.emit();
                tell(&app, &cards, &told);
            }
        }
    });
}

fn waiting_for_you(cards: &CardBoard) -> BTreeSet<String> {
    cards
        .views()
        .into_iter()
        .flat_map(|view| view.notification_keys())
        .collect()
}

fn tell(app: &tauri::AppHandle, cards: &CardBoard, told: &parking_lot::Mutex<BTreeSet<String>>) {
    let now = waiting_for_you(cards);
    let mut told = told.lock();
    if now.difference(&told).next().is_some() {
        let _ = app
            .notification()
            .builder()
            .title("舰桥 · 等你拍板")
            .body("有一张卡等你看")
            .show();
    }
    *told = now;
}

fn background(desk: Arc<Desk>, dirty: Dirty) {
    let update = desk.clone();
    let update_dirty = dirty.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            if update.refresh_cage().await {
                update_dirty.emit();
            }
            tokio::time::sleep(UPDATE_INTERVAL).await;
        }
    });
    let audit = desk.clone();
    let audit_dirty = dirty.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if audit.monitor().await {
                audit_dirty.emit();
            }
        }
    });
    let guard = desk.clone();
    let guard_dirty = dirty.clone();
    tauri::async_runtime::spawn(async move {
        let mut probes = tokio::time::interval(egress::PROBE_PERIOD);
        probes.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            probes.tick().await;
            if guard.audit_egress().await {
                guard_dirty.emit();
            }
        }
    });
    let cells = desk.clone();
    let cells_dirty = dirty.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if cells.external_checkpoints(false).await {
                cells_dirty.emit();
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(CHECKPOINT_INTERVAL).await;
            let saved = desk.save_checkpoint(false).await;
            let external = desk.external_checkpoints(true).await;
            if saved || external {
                dirty.emit();
            }
        }
    });
}

fn main() {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--fleet-probe") {
        let args = std::env::args_os().skip(2).collect::<Vec<_>>();
        let result = match args.as_slice() {
            [batch] => tauri::async_runtime::block_on(fleet::probe(batch.to_str().unwrap_or(""))),
            _ => Err("请提供本次四机实测批号"),
        };
        match result {
            Ok(data) => println!("{data}"),
            Err(error) => { eprintln!("{error}"); std::process::exit(1); }
        }
        return;
    }
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--vessel-projects") {
        let result = tauri::async_runtime::block_on(local_mcp::list_vessel_projects());
        match result {
            Ok(list) => println!("{list}"),
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(1);
            }
        }
        return;
    }
    // Codex 起舰桥的工具时，舰桥只当标准输入输出上的小程序用，不开窗口。
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == card_tools::SHIM_FLAG)
    {
        std::process::exit(card_tools::run_stdio());
    }
    let fleet_start = fleet::start();
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            terminal_list,
            terminal_read,
            terminal_input,
            terminal_resize,
            terminal_stop,
            local_control,
            telemetry_overview,
            classify_intent,
            cancel_intent,
            local_git_diff,
            local_git_diff_window,
            explain_local_diff,
            terminal_tool_summary,
            host_auto_discover,
            agy_probe,
            agy_acp_start,
            agy_delegate,
            desktop_snapshot,
            orca_start,
            orca_resume,
            cage_start,
            cage_update,
            prison_recover,
            runner_code,
            runner_start,
            runner_stop,
            cage_quota,
            take_handover,
            verify_work,
            cage_release,
            vessel_connect,
            vessel_projects,
            vessel_project_readiness,
            vessel_template_catalog,
            vessel_task_lookup,
            vessel_pull_project,
            vessel_local_join_bundle,
            vessel_parse_join_bundle,
            vessel_disconnect,
            vessel_snapshot,
            vessel_accept,
            vessel_evidence,
            vessel_proof,
            vessel_catalog,
            local_recall,
            vessel_recall,
            vessel_handover_list,
            vessel_handover_get,
            vessel_handover_create,
            vessel_handover_annotate,
            vessel_handover_decide,
            vessel_handover_finalize,
            vessel_calls_timeline,
            local_calls_timeline,
            vessel_health,
            vessel_health_set,
            vessel_alert_ack,
            clean_settings,
            clean_configure,
            clean_preview,
            clean_cancel,
            clean_execute,
            clean_history,
            clean_undo,
            local_net_status,
            local_net_egress,
            local_proxy_delay,
            local_proxy_select,
            local_tailscale_probe,
            local_tailscale_heal,
            cards_view,
            card_create,
            card_accept,
            card_start,
            card_execution,
            card_inspect,
            card_artifacts,
            card_children,
            card_discussion,
            card_hand_back,
            card_hot_handover,
            card_nudge,
            card_review_start,
            card_review_submit,
            card_review_manual_pass,
            card_merge,
            card_give,
            card_give_lookup,
            card_tidy_view,
            card_tidy,
            vessel_open_link,
            card_verify,
            card_retry,
            card_seen,
            card_open_orca,
            orca_setup_view,
            orca_set_up,
            vessel_open_web,
            card_answer,
            card_decide,
            card_tools_install
        ])
        .setup(move |app| {
            let dirty = Dirty::new(app.handle().clone());
            let handle = app.handle().clone();
            let state_dirty = dirty.clone();
            let output_handle = app.handle().clone();
            let terminals = Arc::new(
                Terminals::new(move |status| {
                    let _ = handle.emit("terminal-state", status);
                    state_dirty.emit();
                })
                .with_output(move |chunk| {
                    let _ = output_handle.emit("terminal-output", chunk);
                }),
            );
            let user_dir = app.path().app_local_data_dir()?;
            let isolated = std::env::var_os("BRIDGE_DESKTOP_STATE_DIR")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute());
            let state_dir = isolated.clone().unwrap_or_else(|| user_dir.clone());
            let instance = match SingleInstance::acquire(&state_dir)? {
                InstanceAcquire::Primary(guard) => guard,
                InstanceAcquire::WokeExisting => {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.hide();
                    }
                    std::process::exit(0);
                }
                InstanceAcquire::LockedUnreachable => {
                    return Err(
                        std::io::Error::other("另一份舰桥已在运行，可从系统托盘打开").into(),
                    );
                }
            };
            let show_handle = app.handle().clone();
            let loopback = Loopback::bind()?.with_show(move || show_main_window(&show_handle));
            instance.publish(&loopback.info)?;
            // 监区的锁也跟着状态目录走：隔离的测试版能和你日常用的舰桥同时开（真机 P1-3）。
            let prison_dir = state_dir.join("prison");
            let guard = Arc::new(LocalGuard::open(&state_dir).map_err(std::io::Error::other)?);
            let recall = Arc::new(LocalRecall::open(&state_dir).map_err(std::io::Error::other)?);
            let cleaner = Arc::new(
                Cleaner::open_with_guard(state_dir.join("clean"), guard.clone())
                    .map_err(std::io::Error::other)?,
            );
            let vessel = Arc::new(if isolated.is_some() {
                Vessel::open_isolated(&state_dir)
            } else {
                Vessel::open(&state_dir)
            });
            let telemetry = Telemetry::open(&state_dir);
            let cards = Arc::new(CardBoard::for_vessel(&state_dir, vessel.clone()));
            cards.serve_tools(&loopback.info.address);
            let notice = app.handle().clone();
            let notice_dirty = dirty.clone();
            let desk = Arc::new(
                Desk::open(
                    state_dir,
                    &prison_dir,
                    terminals.clone(),
                    loopback.info.address.clone(),
                    move |message| {
                        let _ = notice.emit("desk-notice", message);
                        notice_dirty.emit();
                        let _ = notice
                            .notification()
                            .builder()
                            .title("舰桥 · 人工确认")
                            .body(message)
                            .show();
                    },
                )
                .map_err(std::io::Error::other)?,
            );
            app.manage(Desktop {
                control: loopback.info.clone(),
                desk: desk.clone(),
                vessel: vessel.clone(),
                cards: cards.clone(),
                cleaner: cleaner.clone(),
                guard: guard.clone(),
                recall: recall.clone(),
                brain: Brain::with_telemetry(telemetry.clone()),
                telemetry,
                dirty: dirty.clone(),
                instance,
            });
            background(desk.clone(), dirty.clone());
            card_loops(
                app.handle().clone(),
                cards.clone(),
                vessel.clone(),
                desk.clone(),
                dirty.clone(),
            );
            let auto_vessel = vessel.clone();
            let auto_cleaner = cleaner.clone();
            let auto_dirty = dirty.clone();
            let auto_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let _ = auto_vessel
                    .auto_connect(auto_cleaner, vessel_notify(auto_app, auto_dirty))
                    .await;
            });
            let mcp_dirty = dirty.clone();
            let tools_dirty = dirty.clone();
            let extra = cell_link::router(
                loopback.info.address.clone(),
                desk.prison.clone(),
                desk.orca.clone(),
            )
            .merge(fleet::router(fleet_start, loopback.info.clone(), vessel.clone()))
            .merge(local_mcp::router(LocalMcpState {
                info: loopback.info.clone(),
                desk: desk.clone(),
                vessel: vessel.clone(),
                guard: guard.clone(),
                extra_roots: Vec::new(),
                on_dirty: Arc::new(move || mcp_dirty.emit()),
            }))
            .merge(card_tools::router(ToolsState {
                cards: cards.clone(),
                vessel: vessel.clone(),
                on_dirty: Arc::new(move || tools_dirty.emit()),
            }));
            let handle = app.handle().clone();
            let stop_dirty = dirty.clone();
            tauri::async_runtime::spawn(async move {
                if loopback
                    .serve_with(terminals, extra, move |id| {
                        let desk = desk.clone();
                        let dirty = stop_dirty.clone();
                        desk.signal_stop(id);
                        tauri::async_runtime::spawn(async move {
                            desk.stop(id, false).await;
                            dirty.emit();
                        });
                    })
                    .await
                    .is_err()
                {
                    let _ = handle
                        .notification()
                        .builder()
                        .title("舰桥")
                        .body("本机控制端点已停止")
                        .show();
                }
            });
            let menu = Menu::with_items(
                app,
                &[
                    &tauri::menu::MenuItem::with_id(app, "show", "打开舰桥", true, None::<&str>)?,
                    &tauri::menu::MenuItem::with_id(app, "quit", "退出舰桥", true, None::<&str>)?,
                ],
            )?;
            let mut tray = TrayIconBuilder::with_id("bridge")
                .menu(&menu)
                .tooltip("舰桥");
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    show_main_window(tray.app_handle());
                }
            })
            .on_menu_event(|app, event| match event.id().as_ref() {
                "show" => show_main_window(app),
                "quit" => {
                    let desk = app.state::<Desktop>().desk.clone();
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(75), desk.stop(None, false))
                                .await;
                        handle.exit(0);
                    });
                }
                _ => {}
            })
            .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to initialize Bridge desktop")
        .run(|app, event| match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => show_main_window(app),
            tauri::RunEvent::Exit => {
                let state = app.state::<Desktop>();
                state.instance.clear();
                state.desk.signal_stop(None);
            }
            _ => {}
        });
}
