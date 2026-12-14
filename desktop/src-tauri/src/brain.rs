use crate::{
    git::{self, DiffSummary, FileStat},
    telemetry::Telemetry,
    vessel_client::private_marker,
};
use parking_lot::Mutex;
use reqwest::{Client, Url, redirect::Policy};
use ring::digest::{Context as DigestContext, SHA256};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    future::Future,
    net::IpAddr,
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::{sync::oneshot, time::timeout};

const COLD_START: Duration = Duration::from_secs(65);
const EXPLAIN_CACHE_TTL: Duration = Duration::from_secs(30);
const EXPLAIN_CACHE_MAX_ENTRIES: usize = 32;

#[derive(Clone)]
struct CachedExplain {
    cached_at: Instant,
    value: DiffExplain,
}

#[derive(Default)]
pub(crate) struct DiffExplainCache {
    entries: BTreeMap<String, CachedExplain>,
}

impl DiffExplainCache {
    fn get(&mut self, key: &str, ttl: Duration) -> Option<DiffExplain> {
        self.prune_expired(ttl);
        self.entries
            .get(key)
            .filter(|entry| entry.cached_at.elapsed() < ttl)
            .map(|entry| entry.value.clone())
    }

    fn insert(&mut self, key: String, value: DiffExplain, ttl: Duration) {
        self.prune_expired(ttl);
        if !self.entries.contains_key(&key)
            && self.entries.len() >= EXPLAIN_CACHE_MAX_ENTRIES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.cached_at)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            CachedExplain {
                cached_at: Instant::now(),
                value,
            },
        );
    }

    fn prune_expired(&mut self, ttl: Duration) {
        self.entries
            .retain(|_, entry| entry.cached_at.elapsed() < ttl);
    }
}

static DIFF_EXPLAIN_CACHE: LazyLock<Mutex<DiffExplainCache>> = LazyLock::new(Mutex::default);

#[derive(Default)]
pub struct Brain {
    active: Mutex<(u64, Option<oneshot::Sender<()>>)>,
    telemetry: Option<Telemetry>,
}

const DEFAULT_MODEL: &str = "local-model";

impl Brain {
    pub fn with_telemetry(telemetry: Telemetry) -> Self {
        Self { telemetry: Some(telemetry), ..Self::default() }
    }

    pub async fn classify(
        &self,
        ticket: u64,
        text: &str,
        local_llm_url: Option<&Url>,
    ) -> Option<Intent> {
        self.classify_for_model(ticket, text, local_llm_url, None).await
    }

    pub async fn classify_for_model(
        &self,
        ticket: u64,
        text: &str,
        local_llm_url: Option<&Url>,
        local_llm_model: Option<&str>,
    ) -> Option<Intent> {
        self.run(ticket, classify_observed(text, local_llm_url, local_llm_model, self.telemetry.as_ref()))
            .await
    }

    async fn run(&self, ticket: u64, work: impl Future<Output = Option<Intent>>) -> Option<Intent> {
        let (send, mut cancel) = oneshot::channel();
        {
            let mut active = self.active.lock();
            if ticket <= active.0 {
                return None;
            }
            *active = (ticket, Some(send));
        }
        let answer = tokio::select! {
            biased;
            _ = &mut cancel => return None,
            answer = work => answer,
        };
        let mut active = self.active.lock();
        if active.0 != ticket || active.1.take().is_none() {
            return None;
        }
        answer
    }

    pub fn cancel(&self, ticket: u64) {
        let mut active = self.active.lock();
        if ticket >= active.0 {
            *active = (ticket, None);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Orca,
    Cage,
    GitDiff,
    Manual,
}

#[derive(Deserialize)]
struct Decision {
    answers: Answers,
}

#[derive(Deserialize)]
struct Answers {
    action: Choice,
}

#[derive(Deserialize)]
struct Choice {
    choice: Intent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiffExplain {
    pub source: &'static str,
    pub risk_level: String,
    pub change_kind: String,
    pub review_focus: String,
    pub summary: String,
    pub risks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggested_tests: Vec<String>,
    pub files: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub file_list: Vec<FileStat>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum RiskLevelChoice {
    Low,
    Medium,
    High,
}

impl RiskLevelChoice {
    fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    fn label_zh(self) -> &'static str {
        match self {
            Self::Low => "低风险",
            Self::Medium => "中风险",
            Self::High => "高风险",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ChangeKindChoice {
    Feature,
    Fix,
    Refactor,
    Config,
    Security,
}

impl ChangeKindChoice {
    fn as_str(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Fix => "fix",
            Self::Refactor => "refactor",
            Self::Config => "config",
            Self::Security => "security",
        }
    }

    fn label_zh(self) -> &'static str {
        match self {
            Self::Feature => "功能新增",
            Self::Fix => "缺陷修复",
            Self::Refactor => "结构重构",
            Self::Config => "配置/文档变更",
            Self::Security => "安全/门卫加固",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ReviewFocusChoice {
    Tests,
    Boundaries,
    State,
    Deps,
}

impl ReviewFocusChoice {
    fn as_str(self) -> &'static str {
        match self {
            Self::Tests => "tests",
            Self::Boundaries => "boundaries",
            Self::State => "state",
            Self::Deps => "deps",
        }
    }

    fn label_zh(self) -> &'static str {
        match self {
            Self::Tests => "单测覆盖与回归验证",
            Self::Boundaries => "信任边界与输入权限校验",
            Self::State => "状态机流转与并发一致性",
            Self::Deps => "配置、依赖与发布约束",
        }
    }
}

#[derive(Deserialize)]
struct DiffDecision {
    answers: DiffAnswers,
}

#[derive(Deserialize)]
struct DiffAnswers {
    risk_level: TypedChoice<RiskLevelChoice>,
    change_kind: TypedChoice<ChangeKindChoice>,
    review_focus: TypedChoice<ReviewFocusChoice>,
}

#[derive(Deserialize)]
struct TypedChoice<T> {
    choice: T,
}

pub async fn explain_diff(
    summary: &DiffSummary,
    sample_lines: &[String],
    local_llm_url: Option<&Url>,
) -> DiffExplain {
    explain_diff_for_model(summary, sample_lines, local_llm_url, None).await
}

pub async fn explain_diff_for_model(
    summary: &DiffSummary,
    sample_lines: &[String],
    local_llm_url: Option<&Url>,
    local_llm_model: Option<&str>,
) -> DiffExplain {
    let Some(url) = local_llm_url.filter(|url| model_scheme_allowed(url)) else {
        return local_fallback_explain_with_samples(summary, sample_lines);
    };
    let Ok(client) = local_client(COLD_START) else {
        return local_fallback_explain_with_samples(summary, sample_lines);
    };
    explain_diff_with_model(
        &DIFF_EXPLAIN_CACHE,
        &client,
        url.as_str(),
        local_llm_model,
        summary,
        sample_lines,
        EXPLAIN_CACHE_TTL,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn explain_diff_with(
    client: &Client,
    url: &str,
    summary: &DiffSummary,
    sample_lines: &[String],
) -> DiffExplain {
    let local_cache = Mutex::new(DiffExplainCache::default());
    explain_diff_with_model(
        &local_cache,
        client,
        url,
        None,
        summary,
        sample_lines,
        EXPLAIN_CACHE_TTL,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn explain_diff_with_cache(
    cache: &Mutex<DiffExplainCache>,
    client: &Client,
    url: &str,
    summary: &DiffSummary,
    sample_lines: &[String],
    ttl: Duration,
) -> DiffExplain {
    explain_diff_with_model(cache, client, url, None, summary, sample_lines, ttl).await
}

pub(crate) async fn explain_diff_with_model(
    cache: &Mutex<DiffExplainCache>,
    client: &Client,
    url: &str,
    model: Option<&str>,
    summary: &DiffSummary,
    sample_lines: &[String],
    ttl: Duration,
) -> DiffExplain {
    // Always run redaction/sanitization BEFORE cache lookup so a secret-tainted
    // payload can never reuse a cached model classification.
    let Some(state) = sanitized_diff_state(summary, sample_lines) else {
        return local_fallback_explain_with_samples(summary, sample_lines);
    };
    let model_name = model
        .and_then(|m| parse_model_name(m).ok())
        .unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    let cache_scope = format!("{url}#{model_name}");
    let cache_key = diff_explain_cache_key(&cache_scope, summary, sample_lines);
    if !ttl.is_zero()
        && let Some(hit) = cache.lock().get(&cache_key, ttl)
    {
        return hit;
    }
    let body = serde_json::json!({
        "model": model_name,
        "state": state,
        "questions": {
            "risk_level": {
                "type": "choice",
                "criteria": {
                    "low": "常规小幅修改，未触及安全边界、数据迁移或大规模删除",
                    "medium": "中等改动，涉及核心逻辑、状态流转、配置或较多文件",
                    "high": "高风险改动，涉及安全认证门卫、数据迁移或删除超 300 行"
                },
                "instructions": "仅按风险等级归类，不输出命令或路径。"
            },
            "change_kind": {
                "type": "choice",
                "criteria": {
                    "feature": "新增功能或能力",
                    "fix": "缺陷修复或边界修补",
                    "refactor": "代码整理、重构或结构调整",
                    "config": "配置、依赖、构建或文档变更",
                    "security": "安全校验、权限门卫、凭证防护或审计加固"
                },
                "instructions": "仅按改动类别归类。"
            },
            "review_focus": {
                "type": "choice",
                "criteria": {
                    "tests": "重点核查单测覆盖与回归验证",
                    "boundaries": "重点核查信任边界、输入校验与权限隔离",
                    "state": "重点核查状态机流转、并发与持久化一致性",
                    "deps": "重点核查配置、依赖与发布关口"
                },
                "instructions": "仅按审查重点归类。"
            }
        }
    });

    let answer = retry(|| async {
        if let Ok(response) = client.post(url).json(&body).send().await
            && let Some(decision) = read_json::<DiffDecision>(response, 16_384).await
        {
            Some((
                decision.answers.risk_level.choice,
                decision.answers.change_kind.choice,
                decision.answers.review_focus.choice,
            ))
        } else {
            None
        }
    })
    .await;

    let Some((risk_choice, kind_choice, focus_choice)) = answer else {
        return local_fallback_explain_with_samples(summary, sample_lines);
    };

    let signals = analyze_static_diff(summary, sample_lines);
    let human = format!(
        "本次共改动 {} 个文件（+{} / -{} 行），本地模型判定为「{} · {}」，建议重点复核{}。",
        summary.files,
        summary.insertions,
        summary.deletions,
        kind_choice.label_zh(),
        risk_choice.label_zh(),
        focus_choice.label_zh()
    );
    let explained = DiffExplain {
        source: "karpo",
        risk_level: risk_choice.as_str().into(),
        change_kind: kind_choice.as_str().into(),
        review_focus: focus_choice.as_str().into(),
        summary: human,
        risks: signals.risks,
        suggested_tests: signals.suggested_tests,
        files: summary.files,
        insertions: summary.insertions,
        deletions: summary.deletions,
        file_list: summary.file_list.clone(),
    };
    if !ttl.is_zero() {
        cache.lock().insert(cache_key, explained.clone(), ttl);
    }
    explained
}

fn diff_explain_cache_key(url: &str, summary: &DiffSummary, sample_lines: &[String]) -> String {
    let mut ctx = DigestContext::new(&SHA256);
    ctx.update(b"bridge-brain-explain-v1\0");
    ctx.update(url.as_bytes());
    ctx.update(b"\0");
    ctx.update(&summary.files.to_le_bytes());
    ctx.update(&summary.insertions.to_le_bytes());
    ctx.update(&summary.deletions.to_le_bytes());
    for stat in &summary.file_list {
        ctx.update(stat.path.as_bytes());
        ctx.update(b"\0");
        ctx.update(&stat.insertions.to_le_bytes());
        ctx.update(&stat.deletions.to_le_bytes());
    }
    ctx.update(b"\x1e");
    for risk in &summary.risks {
        ctx.update(risk.as_bytes());
        ctx.update(b"\0");
    }
    ctx.update(b"\x1e");
    for line in sample_lines {
        ctx.update(line.as_bytes());
        ctx.update(b"\0");
    }
    hex::encode(ctx.finish().as_ref())
}

fn sanitized_diff_state(summary: &DiffSummary, sample_lines: &[String]) -> Option<String> {
    if summary.files == 0 {
        return None;
    }
    let mut file_tags = Vec::new();
    for stat in summary.file_list.iter().take(20) {
        if git::private_path(Path::new(&stat.path))
            || private_marker(&stat.path)
            || contains_secret_or_host_path(&stat.path)
        {
            return None;
        }
        let flat = stat
            .path
            .replace(['/', '\\'], ".")
            .trim_start_matches('.')
            .to_owned();
        if !shareable_hint(&flat) {
            return None;
        }
        file_tags.push(format!("{flat}(+{} -{})", stat.insertions, stat.deletions));
    }

    // Fail closed if any diff sample line contains secrets or private/absolute host paths,
    // and never transmit raw source code lines to LAN Karpo 4B (enums only need stats & risk tags).
    for line in sample_lines.iter().take(12) {
        if private_marker(line) || contains_secret_or_host_path(line) {
            return None;
        }
    }

    let risk_text = if summary.risks.is_empty() {
        "无显式静态风险".to_owned()
    } else {
        summary
            .risks
            .iter()
            .map(|r| r.replace(['/', '\\'], "·"))
            .collect::<Vec<_>>()
            .join("；")
    };

    let mut state = format!(
        "文件数 {} 新增 {} 删除 {}；涉及模块：{}；静态提示：{}",
        summary.files,
        summary.insertions,
        summary.deletions,
        file_tags.join(", "),
        risk_text
    );
    if state.len() > 1800 {
        let mut cut = 1800;
        while cut > 0 && !state.is_char_boundary(cut) {
            cut -= 1;
        }
        state.truncate(cut);
    }
    if !shareable_hint(&state) || private_marker(&state) {
        return None;
    }
    Some(state)
}

fn contains_secret_or_host_path(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "npm_",
        "pypi-",
        "hf_",
        "ya29.",
        "aiza",
        "akia",
        "asia",
        "bvl_",
        "bm_",
        "brf_",
        "sk-",
        "sk_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
        "bearer ",
        "basic ",
        "authorization:",
        "cookie:",
        "passwd",
        "secret_key",
        "access_token",
        "refresh_token",
        "client_secret",
        "private_key",
        "oauth_creds",
        "id_rsa",
        "id_ed25519",
        "-----begin",
        "password",
        "api key",
        "api_key",
        "/home/",
        "/users/",
        "/etc/",
        "/root/",
        "/var/",
        "/tmp/",
        "/private/",
        "/volumes/",
        "/srv/",
        "c:\\",
        "~/",
    ]
    .iter()
    .any(|mark| lower.contains(mark))
        || contains_jwt_token(line)
        || contains_internal_network_hint(&lower)
}

fn contains_jwt_token(text: &str) -> bool {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.')))
        .any(|token| {
            let mut parts = token.split('.');
            match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some(head), Some(payload), Some(sig), None) => {
                    head.starts_with("eyJ")
                        && head.len() >= 12
                        && payload.starts_with("eyJ")
                        && payload.len() >= 12
                        && sig.len() >= 10
                }
                _ => false,
            }
        })
}

fn contains_internal_network_hint(lower: &str) -> bool {
    if [
        ".local",
        ".internal",
        ".home.arpa",
        ".ts.net",
        ".lan",
        "localhost:",
    ]
    .iter()
    .any(|suffix| lower.contains(suffix))
    {
        return true;
    }
    lower
        .split(|ch: char| !(ch.is_ascii_hexdigit() || matches!(ch, '.' | ':')))
        .any(|raw| {
            let token = raw.trim_matches(|ch| matches!(ch, '.' | ':'));
            if token.len() < 3 {
                return false;
            }
            if token == "1" && raw.contains("::1") {
                return true;
            }
            if raw.starts_with("::1")
                || raw.starts_with("fc00:")
                || raw.starts_with("fd00:")
                || raw.starts_with("fe80:")
            {
                return true;
            }
            let candidate = token.split(':').next().unwrap_or(token);
            match candidate.parse::<IpAddr>() {
                Ok(IpAddr::V4(v4)) => {
                    let [a, b, ..] = v4.octets();
                    v4.is_private()
                        || v4.is_loopback()
                        || v4.is_link_local()
                        || (a == 100 && (64..128).contains(&b))
                }
                Ok(IpAddr::V6(v6)) => {
                    let seg0 = v6.segments()[0];
                    v6.is_loopback()
                        || (seg0 & 0xfe00) == 0xfc00
                        || (seg0 & 0xffc0) == 0xfe80
                }
                Err(_) => false,
            }
        })
}

struct StaticDiffAnalysis {
    has_lockfile: bool,
    has_acl_or_security: bool,
    has_sql: bool,
    has_unsafe: bool,
    has_large_delete: bool,
    has_config: bool,
    has_state: bool,
    risks: Vec<String>,
    suggested_tests: Vec<String>,
}

fn push_unique(list: &mut Vec<String>, item: impl Into<String>) {
    let item = item.into();
    if !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}

fn is_lockfile_path(lower: &str) -> bool {
    let base = lower.rsplit(['/', '\\']).next().unwrap_or(lower);
    matches!(
        base,
        "cargo.lock"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "poetry.lock"
            | "uv.lock"
            | "go.sum"
            | "gemfile.lock"
            | "composer.lock"
            | "flake.lock"
    )
}

fn line_has_unsafe_marker(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let body = lower
        .strip_prefix('+')
        .or_else(|| lower.strip_prefix('-'))
        .unwrap_or(&lower)
        .trim();
    if body.starts_with("//") || body.starts_with('*') || body.starts_with('#') {
        return false;
    }
    [
        "unsafe {",
        "unsafe{",
        "unsafe fn ",
        "unsafe impl",
        "unsafe trait",
        "unsafe extern",
        "mem::transmute",
        "from_raw_parts",
        "libc::",
        "windows_sys::",
    ]
    .iter()
    .any(|kw| body.contains(kw))
}

fn line_has_sql_marker(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let body = lower
        .strip_prefix('+')
        .or_else(|| lower.strip_prefix('-'))
        .unwrap_or(&lower);
    [
        "create table",
        "alter table",
        "drop table",
        "truncate table",
        "delete from",
        "insert into",
        "update ",
        "pragma ",
        "execute_batch(",
        "rusqlite::",
    ]
    .iter()
    .any(|kw| {
        if *kw == "update " {
            body.contains("update ") && body.contains(" set ")
        } else {
            body.contains(kw)
        }
    })
}

fn line_has_acl_or_perm_marker(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let body = lower
        .strip_prefix('+')
        .or_else(|| lower.strip_prefix('-'))
        .unwrap_or(&lower);
    [
        "chmod",
        "chown",
        "set_permissions",
        "0o777",
        "0o666",
        "allow_all",
        "check_acl",
        "authorize_",
        "permission",
        "deny_unknown_fields",
    ]
    .iter()
    .any(|kw| body.contains(kw))
}

fn analyze_static_diff(summary: &DiffSummary, sample_lines: &[String]) -> StaticDiffAnalysis {
    let mut risks = summary.risks.clone();
    let mut has_lockfile = false;
    let mut has_acl_or_security = summary.risks.iter().any(|r| r.contains("安全"));
    let mut has_sql = summary.risks.iter().any(|r| r.contains("迁移"));
    let mut has_unsafe = false;
    let has_large_delete = summary.deletions >= 300;
    let mut has_config = summary.risks.iter().any(|r| r.contains("配置"));
    let mut has_state = summary.risks.iter().any(|r| r.contains("状态机"));

    let mut touches_desktop_rs = false;
    let mut touches_desktop_web = false;
    let mut touches_desktop_release = false;
    let mut touches_kernel_rs = false;
    let mut touches_any_rs = false;
    let mut touches_py = false;

    for stat in &summary.file_list {
        let lower = stat.path.to_ascii_lowercase();
        if is_lockfile_path(&lower) {
            has_lockfile = true;
            has_config = true;
        }
        if [
            "acl",
            "auth",
            "perm",
            "rbac",
            "guard",
            "security",
            "capabilities/",
            "git_gate",
            "egress",
            "prisoner",
            "clean_auth",
            "local_clean",
            "policy",
            "sandbox",
            "agy",
            "secret",
            "token",
            "crypto",
        ]
        .iter()
        .any(|kw| lower.contains(kw))
        {
            has_acl_or_security = true;
        }
        if [".sql", "migrat", "schema", "sqlite", "/db/", "db.rs"]
            .iter()
            .any(|kw| lower.contains(kw))
        {
            has_sql = true;
        }
        if [
            "cargo.toml",
            "package.json",
            "tauri.conf",
            "capabilities/",
            "update.sh",
            "systemd",
            ".nft",
            ".conf",
        ]
        .iter()
        .any(|kw| lower.contains(kw))
        {
            has_config = true;
        }
        if !is_lockfile_path(&lower)
            && ["rooms", "cards", "tla", "handover", "state", "lock", "prisoner"]
                .iter()
                .any(|kw| lower.contains(kw))
        {
            has_state = true;
        }

        if lower.starts_with("desktop/src-tauri/") || lower.ends_with(".rs") {
            touches_any_rs = true;
        }
        if lower.starts_with("desktop/src-tauri/") || lower.starts_with("src/") && lower.ends_with(".rs") {
            touches_desktop_rs = true;
        }
        if lower.starts_with("rust/") {
            touches_kernel_rs = true;
        }
        if lower.starts_with("desktop/src/")
            || lower.ends_with(".ts")
            || lower.ends_with(".tsx")
            || lower.ends_with(".mjs")
            || lower.ends_with("package.json")
            || lower.ends_with("package-lock.json")
        {
            touches_desktop_web = true;
        }
        if lower.ends_with("cargo.lock")
            || lower.ends_with("cargo.toml")
            || lower.ends_with("package-lock.json")
            || lower.contains("tauri.conf")
            || lower.contains("capabilities/")
            || lower.starts_with("desktop/scripts/")
        {
            touches_desktop_release = true;
        }
        if lower.ends_with(".py") {
            touches_py = true;
        }
    }

    for line in sample_lines {
        if line_has_unsafe_marker(line) {
            has_unsafe = true;
        }
        if line_has_sql_marker(line) {
            has_sql = true;
        }
        if line_has_acl_or_perm_marker(line) {
            has_acl_or_security = true;
        }
    }

    if has_lockfile {
        push_unique(
            &mut risks,
            "触及依赖锁文件（lockfile），合并前须核查依赖变更与 --locked 可复现构建",
        );
    }
    if has_acl_or_security && !risks.iter().any(|r| r.contains("权限") || r.contains("安全")) {
        push_unique(
            &mut risks,
            "涉及权限/ACL 或安全边界改动，须逐项核验鉴权、路径边界与防越权回归",
        );
    }
    if has_sql && !risks.iter().any(|r| r.contains("SQL") || r.contains("迁移")) {
        push_unique(
            &mut risks,
            "涉及 SQL/数据库结构或查询改动，须核验参数绑定防注入、迁移兼容与回滚路径",
        );
    }
    if has_unsafe {
        push_unique(
            &mut risks,
            "包含 unsafe/FFI 改动，须核验内存安全不变式、边界校验与潜在 UB 风险",
        );
    }
    if has_large_delete && !risks.iter().any(|r| r.contains("300 行")) {
        push_unique(
            &mut risks,
            format!(
                "单次删除达 {} 行（达到 300 行大改动红线，合并前须跨家审）",
                summary.deletions
            ),
        );
    }

    let mut suggested_tests = Vec::new();
    if touches_desktop_rs {
        push_unique(
            &mut suggested_tests,
            "cd desktop/src-tauri && cargo test --locked",
        );
    }
    if touches_kernel_rs {
        push_unique(
            &mut suggested_tests,
            "cargo test --manifest-path rust/Cargo.toml --locked",
        );
    }
    if touches_desktop_web {
        push_unique(&mut suggested_tests, "cd desktop && npm test");
    }
    if touches_desktop_release || has_lockfile {
        push_unique(
            &mut suggested_tests,
            "cd desktop && node scripts/release-preflight.mjs --offline",
        );
    }
    if touches_py {
        push_unique(&mut suggested_tests, "python3 -B -m unittest discover");
    }
    if suggested_tests.is_empty() && summary.files > 0 {
        if touches_any_rs {
            push_unique(&mut suggested_tests, "cargo test --locked");
        } else {
            push_unique(
                &mut suggested_tests,
                "cd desktop/src-tauri && cargo test --locked",
            );
        }
    }
    suggested_tests.truncate(4);

    StaticDiffAnalysis {
        has_lockfile,
        has_acl_or_security,
        has_sql,
        has_unsafe,
        has_large_delete,
        has_config,
        has_state,
        risks,
        suggested_tests,
    }
}

pub fn local_fallback_explain(summary: &DiffSummary) -> DiffExplain {
    local_fallback_explain_with_samples(summary, &[])
}

pub fn local_fallback_explain_with_samples(
    summary: &DiffSummary,
    sample_lines: &[String],
) -> DiffExplain {
    if summary.files == 0 {
        return DiffExplain {
            source: "local_fallback",
            risk_level: "low".into(),
            change_kind: "refactor".into(),
            review_focus: "tests".into(),
            summary: "当前工作树无可解释的代码改动。".into(),
            risks: Vec::new(),
            suggested_tests: Vec::new(),
            files: 0,
            insertions: 0,
            deletions: 0,
            file_list: Vec::new(),
        };
    }

    let analysis = analyze_static_diff(summary, sample_lines);

    let risk_choice = if analysis.has_large_delete
        || analysis.has_acl_or_security
        || analysis.has_sql
        || analysis.has_unsafe
        || analysis.has_lockfile
    {
        RiskLevelChoice::High
    } else if !analysis.risks.is_empty()
        || summary.files >= 5
        || summary.insertions + summary.deletions >= 120
    {
        RiskLevelChoice::Medium
    } else {
        RiskLevelChoice::Low
    };

    let kind_choice = if analysis.has_acl_or_security || analysis.has_unsafe {
        ChangeKindChoice::Security
    } else if analysis.has_lockfile || analysis.has_config {
        ChangeKindChoice::Config
    } else if summary.deletions > summary.insertions.saturating_mul(2) {
        ChangeKindChoice::Refactor
    } else if summary.insertions <= 25 && summary.deletions <= 25 {
        ChangeKindChoice::Fix
    } else {
        ChangeKindChoice::Feature
    };

    let focus_choice = if analysis.has_acl_or_security || analysis.has_unsafe {
        ReviewFocusChoice::Boundaries
    } else if analysis.has_state || analysis.has_sql {
        ReviewFocusChoice::State
    } else if analysis.has_lockfile || analysis.has_config {
        ReviewFocusChoice::Deps
    } else {
        ReviewFocusChoice::Tests
    };

    let test_hint = analysis
        .suggested_tests
        .first()
        .map(|cmd| format!("建议测试命令：`{cmd}`。"))
        .unwrap_or_default();

    let summary_text = format!(
        "本次共改动 {} 个文件（+{} / -{} 行），按本地规则判定为「{} · {}」，建议重点复核{}。{}",
        summary.files,
        summary.insertions,
        summary.deletions,
        kind_choice.label_zh(),
        risk_choice.label_zh(),
        focus_choice.label_zh(),
        test_hint,
    );

    DiffExplain {
        source: "local_fallback",
        risk_level: risk_choice.as_str().into(),
        change_kind: kind_choice.as_str().into(),
        review_focus: focus_choice.as_str().into(),
        summary: summary_text,
        risks: analysis.risks,
        suggested_tests: analysis.suggested_tests,
        files: summary.files,
        insertions: summary.insertions,
        deletions: summary.deletions,
        file_list: summary.file_list.clone(),
    }
}

pub fn parse_model_url(value: &str) -> Result<Url, &'static str> {
    endpoint_url(value)
        .filter(model_scheme_allowed)
        .ok_or("本地大脑地址必须是无凭证 HTTPS，或回环、私网、Tailscale IP 的 HTTP")
}

pub(crate) fn endpoint_url(value: &str) -> Option<Url> {
    let (scheme, tail) = value.split_once("://")?;
    let authority = tail.split(['/', '?', '#']).next()?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || value.len() > 2048
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
        || authority.is_empty()
        || authority.contains('@')
    {
        return None;
    }
    let url = Url::parse(value).ok()?;
    (url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() != Some(0)
        && !host_ip(&url).is_some_and(is_forbidden_ip))
    .then_some(url)
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            v4.is_unspecified()
                || v4.octets()[0] == 0
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xffc0) == 0xfe80 // IPv6 link-local prefix
                || (seg0 & 0xfe00) == 0xfc00 // IPv6 ULA prefix
        }
    }
}

fn model_scheme_allowed(url: &Url) -> bool {
    url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() != Some(0)
        && !host_ip(url).is_some_and(is_forbidden_ip)
        && !url.query_pairs().any(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "token"
                    | "access_token"
                    | "refresh_token"
                    | "key"
                    | "api_key"
                    | "apikey"
                    | "password"
                    | "secret"
                    | "client_secret"
                    | "authorization"
            )
        })
        && (url.scheme() == "https" || url.scheme() == "http" && lan_host(url))
}

pub(crate) fn loopback_host(url: &Url) -> bool {
    url.host_str() == Some("localhost")
        || host_ip(url).is_some_and(|ip| match ip {
            IpAddr::V4(v4) => v4.is_loopback(),
            IpAddr::V6(v6) => v6.is_loopback(),
        })
}

pub(crate) fn lan_host(url: &Url) -> bool {
    loopback_host(url)
        || host_ip(url).is_some_and(|ip| match ip {
            IpAddr::V4(v4) => {
                let [a, b, ..] = v4.octets();
                v4.is_private() || a == 100 && (64..=127).contains(&b)
            }
            IpAddr::V6(_) => false,
        })
}

fn host_ip(url: &Url) -> Option<IpAddr> {
    url.host_str()?.trim_matches(['[', ']']).parse().ok()
}

pub fn parse_model_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty()
        || name.len() > 128
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
        || crate::vessel_client::private_marker(name)
        || crate::vessel_client::has_credential_marker(name)
    {
        return Err("本地模型名称无效或包含敏感前缀".into());
    }
    Ok(name.to_owned())
}

pub(crate) fn resolve_model_url(
    explicit: Option<&str>,
    saved: Option<&str>,
    environment: Option<&str>,
) -> Option<Url> {
    parse_model_url(explicit.or(saved).or(environment)?).ok()
}

pub(crate) fn resolve_model_name(
    explicit: Option<&str>,
    saved: Option<&str>,
    environment: Option<&str>,
) -> Option<String> {
    parse_model_name(explicit.or(saved).or(environment)?).ok()
}

fn offline_intent(text: &str) -> Intent {
    match text
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(['.', '。', '!', '！'])
    {
        "git diff" | "diff" | "差异" | "查看差异" | "查看 git 差异" | "只读查看当前 git 差异" => {
            Intent::GitDiff
        }
        "orca" | "start orca" | "启动 orca" => Intent::Orca,
        "cage" | "start cage" | "启动 cage" => Intent::Cage,
        _ => Intent::Manual,
    }
}

pub async fn classify(text: &str, local_llm_url: Option<&Url>) -> Option<Intent> {
    classify_for_model(text, local_llm_url, None).await
}

pub async fn classify_for_model(
    text: &str,
    local_llm_url: Option<&Url>,
    local_llm_model: Option<&str>,
) -> Option<Intent> {
    classify_observed(text, local_llm_url, local_llm_model, None).await
}

async fn classify_observed(
    text: &str,
    local_llm_url: Option<&Url>,
    local_llm_model: Option<&str>,
    telemetry: Option<&Telemetry>,
) -> Option<Intent> {
    let text = text.trim();
    if text.is_empty() || text.len() > 2048 {
        return None;
    }
    if let Some(url) = local_llm_url.filter(|url| model_scheme_allowed(url))
        && shareable_hint(text)
        && let Ok(client) = local_client(COLD_START)
    {
        let call = telemetry.map(Telemetry::start_call);
        let answer = classify_with_model(&client, url.as_str(), local_llm_model, text).await;
        if let Some(call) = call {
            call.finish(answer.is_some());
        }
        if answer.is_some() {
            return answer;
        }
    }
    Some(offline_intent(text))
}

pub fn local_client(timeout: Duration) -> Result<Client, reqwest::Error> {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(timeout)
        .build()
}

pub async fn read_json<T: DeserializeOwned>(
    response: reqwest::Response,
    limit: usize,
) -> Option<T> {
    read_json_checked(response, limit).await.ok()
}

pub(crate) enum JsonError {
    Transport,
    Invalid,
}

pub(crate) async fn read_json_checked<T: DeserializeOwned>(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<T, JsonError> {
    if !response.status().is_success()
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Err(JsonError::Invalid);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| JsonError::Transport)? {
        if body.len() + chunk.len() > limit {
            return Err(JsonError::Invalid);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| JsonError::Invalid)
}

#[cfg(test)]
async fn classify_with(client: &Client, url: &str, text: &str) -> Option<Intent> {
    classify_with_model(client, url, None, text).await
}

async fn classify_with_model(
    client: &Client,
    url: &str,
    model: Option<&str>,
    text: &str,
) -> Option<Intent> {
    let text = text.trim();
    if text.is_empty() || text.len() > 2048 || !shareable_hint(text) {
        return None;
    }
    let model_name = model
        .and_then(|m| parse_model_name(m).ok())
        .unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    let body = serde_json::json!({
        "model": model_name,
        "state": text,
        "questions": {"action": {
            "type": "choice",
            "criteria": {
                "orca": "在本机使用 Orca 和开放项目独立工作树",
                "cage": "在本机显式使用隔离的 Claude Cage",
                "git_diff": "只读查看本机 Git 差异",
                "manual": "行动不明确或需要机主手动选择"
            },
            "instructions": "只给操作归类，不能生成命令、路径、凭证或参数。"
        }}
    });
    retry(|| async {
        if let Ok(response) = client.post(url).json(&body).send().await
            && let Some(decision) = read_json::<Decision>(response, 8192).await
        {
            Some(decision.answers.action.choice)
        } else {
            None
        }
    })
    .await
}

async fn retry<T, F: Future<Output = Option<T>>>(mut attempt: impl FnMut() -> F) -> Option<T> {
    for _ in 0..2 {
        if let Ok(Some(answer)) = timeout(COLD_START, attempt()).await {
            return Some(answer);
        }
    }
    None
}

pub(crate) fn shareable_hint(text: &str) -> bool {
    let value = text.to_ascii_lowercase();
    !value.contains(['/', '\\'])
        && ![
            "■■",
            "台下",
            "私有仓",
            ".env",
            "oauth",
            "api key",
            "api_key",
            "cookie",
            "bearer ",
            "basic ",
            "authorization:",
            "sk-",
            "sk_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "glpat-",
            "npm_",
            "pypi-",
            "hf_",
            "ya29.",
            "aiza",
            "akia",
            "asia",
            "xoxb-",
            "xoxp-",
            "xoxa-",
            "xoxr-",
            "xoxs-",
            "bvl_",
            "bm_",
            "brf_",
            "password",
            "passwd",
            "secret_key",
            "access_token",
            "refresh_token",
            "client_secret",
            "private_key",
            "-----begin",
        ]
        .iter()
        .any(|mark| value.contains(mark))
        && !contains_jwt_token(text)
        && !contains_internal_network_hint(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn validates_model_addresses_and_resolves_configuration_in_order() {
        use std::net::{Ipv4Addr, Ipv6Addr};

        for octets in [
            [127, 2, 3, 4],
            [10, 1, 2, 3],
            [172, 16, 0, 1],
            [172, 31, 0, 1],
            [192, 168, 0, 1],
            [100, 64, 0, 1],
            [100, 127, 255, 254],
        ] {
            let ip = Ipv4Addr::from(octets);
            assert!(parse_model_url(&format!("http://{ip}/decide")).is_ok());
        }
        for octets in [
            [172, 15, 0, 1],
            [172, 32, 0, 1],
            [100, 63, 255, 254],
            [100, 128, 0, 1],
            [169, 254, 0, 1],
            [0, 0, 0, 0],
            [192, 0, 2, 1],
        ] {
            let ip = Ipv4Addr::from(octets);
            assert!(parse_model_url(&format!("http://{ip}/decide")).is_err());
        }
        let url = |scheme: &str, host: &str| format!("{scheme}://{host}");
        let manual = url("https", "model.example.invalid/api?model=small");
        let saved = url("http", "localhost/api");
        let loopback = Ipv6Addr::LOCALHOST;
        let environment = format!("http://[{loopback}]/v1/systemone");
        assert!(parse_model_url(&environment).is_ok());
        let ula = Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1);
        assert!(parse_model_url(&format!("http://[{ula}]")).is_err());
        assert!(parse_model_url(&format!("https://[{ula}]")).is_err());
        let link_local_v6 = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
        let fd_ula = Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1);
        let multicast_v6 = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
        let mapped_meta = Ipv4Addr::new(169, 254, 169, 254).to_ipv6_mapped();
        let mapped_unspec = Ipv4Addr::UNSPECIFIED.to_ipv6_mapped();
        let mapped_lan = Ipv4Addr::new(10, 0, 0, 1).to_ipv6_mapped();
        for forbidden_url in [
            url("https", &format!("{}/latest", Ipv4Addr::new(169, 254, 169, 254))),
            url("https", &format!("[{link_local_v6}]/v1")),
            url("https", &format!("[{fd_ula}]/v1")),
            url("https", &format!("{}/v1", Ipv4Addr::UNSPECIFIED)),
            url("https", &format!("[{}]/v1", Ipv6Addr::UNSPECIFIED)),
            url("https", &format!("{}/v1", Ipv4Addr::new(224, 0, 0, 1))),
            url("https", &format!("{}/v1", Ipv4Addr::BROADCAST)),
            url("https", &format!("[{multicast_v6}]/v1")),
            url("https", &format!("[{mapped_meta}]/v1")),
            url("https", &format!("[{mapped_unspec}]/v1")),
            url("https", "model.example.invalid:0/v1"),
            url("http", "localhost:0/v1"),
            url("http", &format!("[{mapped_lan}]:8009/v1")),
        ] {
            assert!(
                parse_model_url(&forbidden_url).is_err(),
                "must reject {forbidden_url}"
            );
        }
        for ok_name in [
            "qwen-asia",
            "qwen-asia-7b",
            "task-4b",
            "disk-tool",
            "desk_ui",
            "flask_api",
        ] {
            assert_eq!(parse_model_name(ok_name).unwrap(), ok_name);
        }
        for bad_name in [
            format!("{}{}", "AKIA", "IOSFODNN7EXAMPLE"),
            format!("{}{}", "ASIA", "0123456789ABCDEF"),
            format!("{}{}", "sk-", "secret1234"),
            format!("{}{}", "gho_", "fixture"),
            format!("{}{}", "bvl_", "fixture"),
        ] {
            assert!(parse_model_name(&bad_name).is_err(), "must reject {bad_name}");
        }
        for authority in [
            "user:pass@localhost",
            "user@localhost",
            "@localhost",
            "localhost.evil.invalid",
            "example.invalid",
            "localhost:65536",
            "",
            "localhost\\ignored",
        ] {
            assert!(parse_model_url(&url("http", authority)).is_err());
        }
        assert!(parse_model_url(&url("https", "user@model.example.invalid")).is_err());
        assert!(parse_model_url(&url("ftp", "localhost")).is_err());
        assert!(parse_model_url("https:/model.example.invalid").is_err());
        assert!(parse_model_url("https:///model.example.invalid").is_err());
        for (given, stored, env, expected) in [
            (
                Some(&manual),
                Some(&saved),
                Some(&environment),
                Some(&manual),
            ),
            (None, Some(&saved), Some(&environment), Some(&saved)),
            (None, None, Some(&environment), Some(&environment)),
            (None, None, None, None),
            (Some(&String::new()), Some(&saved), Some(&environment), None),
        ] {
            assert_eq!(
                resolve_model_url(
                    given.map(String::as_str),
                    stored.map(String::as_str),
                    env.map(String::as_str)
                ),
                expected.map(|s| parse_model_url(s).unwrap())
            );
        }
    }

    #[tokio::test]
    async fn unconfigured_brain_uses_offline_diff_and_exact_shortcuts() {
        let summary = DiffSummary {
            files: 1,
            insertions: 1,
            ..DiffSummary::default()
        };
        assert_eq!(
            explain_diff(&summary, &[], None).await.source,
            "local_fallback"
        );
        let brain = Brain::default();
        for (index, (text, expected)) in [
            ("  Git Diff  ", Intent::GitDiff),
            ("启动 Orca", Intent::Orca),
            ("启动 Cage", Intent::Cage),
            ("不要启动 Cage", Intent::Manual),
            ("检查一下", Intent::Manual),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                brain.classify(index as u64 + 1, text, None).await,
                Some(expected)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cold_start_waits_65_seconds_before_retrying_and_can_succeed() {
        let started = tokio::time::Instant::now();
        let mut calls = 0;
        let result = retry(|| {
            calls += 1;
            let first = calls == 1;
            async move {
                if first {
                    std::future::pending().await
                } else {
                    Some(Intent::GitDiff)
                }
            }
        })
        .await;
        assert_eq!(result, Some(Intent::GitDiff));
        assert_eq!(calls, 2);
        assert_eq!(started.elapsed(), Duration::from_secs(65));
    }

    #[tokio::test(start_paused = true)]
    async fn two_cold_start_timeouts_end_without_a_third_call() {
        let started = tokio::time::Instant::now();
        let mut calls = 0;
        assert_eq!(
            retry(|| {
                calls += 1;
                std::future::pending::<Option<Intent>>()
            })
            .await,
            None
        );
        assert_eq!(calls, 2);
        assert_eq!(started.elapsed(), Duration::from_secs(130));
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_drops_the_late_answer_and_does_not_retry() {
        let brain = Brain::default();
        let request_sent = tokio::sync::Notify::new();
        let (send_answer, receive_answer) = oneshot::channel();
        let mut answer = Some(receive_answer);
        let mut calls = 0;
        let operation = brain.run(
            5,
            retry(|| {
                calls += 1;
                request_sent.notify_one();
                let answer = answer.take();
                async { answer.expect("canceled requests must not retry").await.ok() }
            }),
        );
        let cancel = async {
            request_sent.notified().await;
            brain.cancel(5);
        };
        assert_eq!(tokio::join!(operation, cancel).0, None);
        assert!(send_answer.send(Intent::Orca).is_err());
        assert_eq!(calls, 1);
        assert_eq!(
            brain
                .run(5, async { panic!("canceled ticket was reused") })
                .await,
            None
        );
        assert_eq!(
            brain.run(6, async { Some(Intent::Manual) }).await,
            Some(Intent::Manual)
        );
    }

    #[tokio::test]
    #[ignore = "opt-in LAN Karpo smoke; check the on-demand proxy is stopped first"]
    async fn real_karpo_classification() {
        let url =
            parse_model_url(&std::env::var("BRIDGE_BRAIN_URL").expect("set BRIDGE_BRAIN_URL"))
                .unwrap();
        assert_eq!(
            classify_with(
                &local_client(COLD_START).unwrap(),
                url.as_str(),
                "只读查看当前 Git 差异"
            )
            .await,
            Some(Intent::GitDiff)
        );
    }

    #[tokio::test]
    async fn retries_once_and_accepts_only_the_choice_contract() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = Router::new().route("/", post(move |Json(request): Json<serde_json::Value>| async move {
            assert_eq!(request["questions"]["action"]["type"], "choice");
            if count.fetch_add(1, Ordering::Relaxed) == 0 {
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            } else {
                Json(serde_json::json!({"answers":{"action":{"choice":"git_diff","command":"arbitrary"}}})).into_response()
            }
        }));
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
        let client = local_client(Duration::from_secs(2)).unwrap();
        assert_eq!(
            classify_with(&client, &url, "看改动").await,
            Some(Intent::GitDiff)
        );
        assert_eq!(classify_with(&client, &url, "查看 ~/.ssh").await, None);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let state = tempfile::tempdir().unwrap();
        let telemetry = Telemetry::open(state.path());
        let brain = Brain::with_telemetry(telemetry.clone());
        assert_eq!(
            brain.classify(1, "看改动", Some(&Url::parse(&url).unwrap())).await,
            Some(Intent::GitDiff)
        );
        assert_eq!(brain.classify(2, "看改动", None).await, Some(Intent::Manual));
        let now = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
        let overview = telemetry.overview(crate::telemetry::Query {
            start_ms: now - 60_000, end_ms: now + 60_000, tz_offset_minutes: 0, year_days: 366,
        }).await.unwrap();
        let overview = serde_json::to_value(overview).unwrap();
        assert_eq!(overview["range"]["completed_calls"], 1);
        assert_eq!(overview["range"]["total_calls"], 1);
        assert_eq!(overview["usage_available"], false);
        task.abort();
        assert_eq!(classify_with(&client, &url, "看改动").await, None);
    }

    #[tokio::test]
    async fn explain_diff_calls_karpo_with_retry_guards_secrets_and_falls_back_offline() {
        let calls = Arc::new(AtomicUsize::new(0));
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let count = calls.clone();
        let captured_in = captured.clone();
        let app = Router::new().route(
            "/",
            post(move |Json(request): Json<serde_json::Value>| async move {
                let raw_body = request.to_string();
                captured_in.lock().push(raw_body);
                let state_str = request["state"].as_str().unwrap();
                assert!(!state_str.contains('/'));
                assert!(!state_str.contains('\\'));
                assert!(!state_str.contains("validate_bounds"));
                assert_eq!(request["questions"]["risk_level"]["type"], "choice");
                assert_eq!(request["questions"]["change_kind"]["type"], "choice");
                assert_eq!(request["questions"]["review_focus"]["type"], "choice");
                if count.fetch_add(1, Ordering::Relaxed) == 0 {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    Json(serde_json::json!({
                        "answers": {
                            "risk_level": {"choice": "high"},
                            "change_kind": {"choice": "security"},
                            "review_focus": {"choice": "boundaries"}
                        }
                    }))
                    .into_response()
                }
            }),
        );
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
        let client = local_client(Duration::from_secs(2)).unwrap();

        let summary = DiffSummary {
            files: 1,
            insertions: 18,
            deletions: 4,
            file_list: vec![FileStat {
                path: "src/guard.rs".into(),
                insertions: 18,
                deletions: 4,
            }],
            risks: vec!["涉及安全·认证·门卫逻辑，请重点核验边界校验与权限隔离".into()],
        };
        let explained =
            explain_diff_with(&client, &url, &summary, &["+validate_bounds();".into()]).await;
        assert_eq!(explained.source, "karpo");
        assert_eq!(explained.risk_level, "high");
        assert_eq!(explained.change_kind, "security");
        assert_eq!(explained.review_focus, "boundaries");
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        for body in captured.lock().iter() {
            assert!(!body.contains("validate_bounds"), "raw diff source leaked in HTTP body");
            assert!(!body.contains("/home/"), "host path leaked in HTTP body");
            assert!(!body.contains("C:\\\\"), "windows path leaked in HTTP body");
        }

        // Secret sample OR token/host-path in file_list must be blocked before any network call.
        let secret_explained = explain_diff_with(
            &client,
            &url,
            &summary,
            &["+const TOKEN = \"sk-secret1234\";".into()],
        )
        .await;
        assert_eq!(secret_explained.source, "local_fallback");
        assert_eq!(secret_explained.risk_level, "high");
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        for bad_path in ["src/github_pat_leak.rs", "/home/dev/project/a.rs", "src/access_token.rs"] {
            let bad_summary = DiffSummary {
                files: 1,
                insertions: 2,
                deletions: 0,
                file_list: vec![FileStat {
                    path: bad_path.into(),
                    insertions: 2,
                    deletions: 0,
                }],
                risks: vec![],
            };
            let fallback = explain_diff_with(&client, &url, &bad_summary, &[]).await;
            assert_eq!(fallback.source, "local_fallback", "bad path {bad_path} must not hit Karpo");
            assert_eq!(calls.load(Ordering::Relaxed), 2);
        }

        // Offline server falls back gracefully with accurate local heuristics.
        task.abort();
        let offline =
            explain_diff_with(&client, &url, &summary, &["+validate_bounds();".into()]).await;
        assert_eq!(offline.source, "local_fallback");
        assert_eq!(offline.risk_level, "high");
        assert_eq!(offline.change_kind, "security");
        assert_eq!(offline.review_focus, "boundaries");
        assert!(offline.summary.contains("1 个文件"));
    }

    #[test]
    fn offline_static_diff_engine_detects_lockfile_acl_sql_unsafe_and_large_deletions() {
        // 1) Lockfile change -> high risk, deps focus, locked + preflight suggested tests
        let lock_summary = DiffSummary {
            files: 1,
            insertions: 12,
            deletions: 4,
            file_list: vec![FileStat {
                path: "desktop/src-tauri/Cargo.lock".into(),
                insertions: 12,
                deletions: 4,
            }],
            risks: vec![],
        };
        let lock_explain = local_fallback_explain_with_samples(&lock_summary, &[]);
        assert_eq!(lock_explain.source, "local_fallback");
        assert_eq!(lock_explain.risk_level, "high");
        assert_eq!(lock_explain.change_kind, "config");
        assert_eq!(lock_explain.review_focus, "deps");
        assert!(lock_explain.risks.iter().any(|r| r.contains("lockfile")));
        assert!(
            lock_explain
                .suggested_tests
                .iter()
                .any(|c| c.contains("cargo test --locked"))
        );
        assert!(
            lock_explain
                .suggested_tests
                .iter()
                .any(|c| c.contains("release-preflight.mjs --offline"))
        );
        assert!(lock_explain.summary.contains("建议测试命令"));

        // 2) Permissions / ACL change via path and sample lines
        let acl_summary = DiffSummary {
            files: 1,
            insertions: 15,
            deletions: 3,
            file_list: vec![FileStat {
                path: "rust/vessel-intel/src/acl.rs".into(),
                insertions: 15,
                deletions: 3,
            }],
            risks: vec![],
        };
        let acl_explain =
            local_fallback_explain_with_samples(&acl_summary, &["+std::fs::set_permissions(p, m);".into()]);
        assert_eq!(acl_explain.risk_level, "high");
        assert_eq!(acl_explain.change_kind, "security");
        assert_eq!(acl_explain.review_focus, "boundaries");
        assert!(acl_explain.risks.iter().any(|r| r.contains("权限/ACL")));
        assert!(
            acl_explain
                .suggested_tests
                .iter()
                .any(|c| c.contains("rust/Cargo.toml --locked"))
        );

        // 3) SQL query / migration detection from sample lines even in non-.sql file
        let sql_summary = DiffSummary {
            files: 1,
            insertions: 10,
            deletions: 2,
            file_list: vec![FileStat {
                path: "desktop/src-tauri/src/store.rs".into(),
                insertions: 10,
                deletions: 2,
            }],
            risks: vec![],
        };
        let sql_explain = local_fallback_explain_with_samples(
            &sql_summary,
            &["+conn.execute_batch(\"ALTER TABLE audit ADD COLUMN tag TEXT;\")?;".into()],
        );
        assert_eq!(sql_explain.risk_level, "high");
        assert_eq!(sql_explain.review_focus, "state");
        assert!(sql_explain.risks.iter().any(|r| r.contains("SQL")));

        // 4) unsafe / FFI detection from sample lines (and raw sample code must not leak!)
        let unsafe_summary = DiffSummary {
            files: 1,
            insertions: 8,
            deletions: 1,
            file_list: vec![FileStat {
                path: "desktop/src-tauri/src/health.rs".into(),
                insertions: 8,
                deletions: 1,
            }],
            risks: vec![],
        };
        let unsafe_explain = local_fallback_explain_with_samples(
            &unsafe_summary,
            &["+let ptr = unsafe { libc::statvfs(raw_secret_var, out) };".into()],
        );
        assert_eq!(unsafe_explain.risk_level, "high");
        assert_eq!(unsafe_explain.change_kind, "security");
        assert_eq!(unsafe_explain.review_focus, "boundaries");
        assert!(unsafe_explain.risks.iter().any(|r| r.contains("unsafe")));
        assert!(!unsafe_explain.summary.contains("raw_secret_var"));
        assert!(
            !unsafe_explain
                .risks
                .iter()
                .any(|r| r.contains("raw_secret_var"))
        );

        // 5) Large deletion (> 300 lines)
        let del_summary = DiffSummary {
            files: 2,
            insertions: 5,
            deletions: 350,
            file_list: vec![FileStat {
                path: "desktop/src/panel.ts".into(),
                insertions: 5,
                deletions: 350,
            }],
            risks: vec![],
        };
        let del_explain = local_fallback_explain_with_samples(&del_summary, &[]);
        assert_eq!(del_explain.risk_level, "high");
        assert_eq!(del_explain.change_kind, "refactor");
        assert!(del_explain.risks.iter().any(|r| r.contains("350 行")));
        assert!(
            del_explain
                .suggested_tests
                .iter()
                .any(|c| c.contains("npm test"))
        );
    }

    #[tokio::test]
    async fn explain_diff_cache_deduplicates_model_calls_expires_and_never_bypasses_redaction() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = Router::new().route(
            "/",
            post(move || {
                let count = count.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({
                        "answers": {
                            "risk_level": {"choice": "low"},
                            "change_kind": {"choice": "fix"},
                            "review_focus": {"choice": "tests"}
                        }
                    }))
                }
            }),
        );
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
        let client = local_client(Duration::from_secs(2)).unwrap();
        let cache = Mutex::new(DiffExplainCache::default());

        let summary = DiffSummary {
            files: 1,
            insertions: 4,
            deletions: 2,
            file_list: vec![FileStat {
                path: "desktop/src-tauri/src/git.rs".into(),
                insertions: 4,
                deletions: 2,
            }],
            risks: vec![],
        };
        let samples = vec!["+let ok = true;".into()];

        let first = explain_diff_with_cache(
            &cache,
            &client,
            &url,
            &summary,
            &samples,
            Duration::from_millis(80),
        )
        .await;
        assert_eq!(first.source, "karpo");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Identical diff within TTL hits memory cache without calling Karpo again.
        let second = explain_diff_with_cache(
            &cache,
            &client,
            &url,
            &summary,
            &samples,
            Duration::from_millis(80),
        )
        .await;
        assert_eq!(second, first);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Secret/internal-IP regression: redaction runs BEFORE cache and blocks outbound call.
        for tainted in [
            "+const JWT = \"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c\";",
            "+const LAN = \"10.0.0.10\";",
            "+const TS = \"100.88.12.34\";",
            "+const V6 = \"fd00::1\";",
            "+const HOST = \"box.internal\";",
            "+const TOK = \"glpat-abcdef0123456789\";",
            "+const GTOK = \"ya29.a0AfH6SMC_example_token\";",
        ] {
            let blocked = explain_diff_with_cache(
                &cache,
                &client,
                &url,
                &summary,
                &[tainted.into()],
                Duration::from_secs(30),
            )
            .await;
            assert_eq!(blocked.source, "local_fallback", "must block: {tainted}");
            assert_eq!(calls.load(Ordering::SeqCst), 1, "must not hit Karpo: {tainted}");
        }

        // Different diff summary misses cache and refreshes from Karpo.
        let mut changed = summary.clone();
        changed.insertions = 9;
        let third = explain_diff_with_cache(
            &cache,
            &client,
            &url,
            &changed,
            &samples,
            Duration::from_millis(80),
        )
        .await;
        assert_eq!(third.source, "karpo");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // After TTL expires, original diff re-queries Karpo.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let refreshed = explain_diff_with_cache(
            &cache,
            &client,
            &url,
            &summary,
            &samples,
            Duration::from_millis(80),
        )
        .await;
        assert_eq!(refreshed.source, "karpo");
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // Offline fallback is never cached so a subsequent online server recovers immediately.
        task.abort();
        let mut offline_summary = summary.clone();
        offline_summary.insertions = 19;
        let offline = explain_diff_with_cache(
            &cache,
            &client,
            &url,
            &offline_summary,
            &samples,
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(offline.source, "local_fallback");
        assert!(
            cache
                .lock()
                .get(
                    &diff_explain_cache_key(&url, &offline_summary, &samples),
                    Duration::from_secs(30)
                )
                .is_none()
        );
    }
}
