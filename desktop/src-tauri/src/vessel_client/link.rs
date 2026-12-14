use super::{
    ReplyError, VesselClient, branch, private_marker, project_id, receive, receive_once,
    receive_response, repo_id,
};
use crate::git;
use parking_lot::Mutex;
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

const MAX_EVENT: usize = 64 * 1024;
const RETRY_MIN: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(8);
const SERVER_RETRY_MAX_SECS: u64 = 120;

#[derive(Clone, Copy)]
struct LinkTimeouts {
    connect: Duration,
    idle: Duration,
    poll_slack: Duration,
}

pub(super) struct LinkTransport {
    http: Client,
    timeouts: LinkTimeouts,
    projects: Mutex<BTreeMap<String, ProjectRetry>>,
}

impl LinkTransport {
    pub(super) fn new() -> Result<Self, reqwest::Error> {
        let http = super::failover::client_builder()
            .connect_timeout(Duration::from_secs(4))
            .pool_max_idle_per_host(0)
            .build()?;
        Ok(Self {
            http,
            timeouts: LinkTimeouts {
                connect: Duration::from_secs(6),
                // The SSE endpoint currently sends a comment heartbeat every 15 seconds.
                idle: Duration::from_secs(30),
                poll_slack: Duration::from_secs(5),
            },
            projects: Mutex::default(),
        })
    }

    fn project<T>(&self, project: &str, f: impl FnOnce(&mut ProjectRetry) -> T) -> T {
        let mut projects = self.projects.lock();
        // Bound retry state when a client cycles through many projects.
        if !projects.contains_key(project)
            && projects.len() >= 128
            && let Some(oldest) = projects
                .iter()
                .min_by_key(|(_, retry)| retry.last_used)
                .map(|(name, _)| name.clone())
        {
            projects.remove(&oldest);
        }
        let retry = projects.entry(project.to_owned()).or_default();
        retry.last_used = Some(Instant::now());
        f(retry)
    }
}

#[derive(Default)]
struct ProjectRetry {
    stream: Retry,
    poll: Retry,
    last_used: Option<Instant>,
    server_next: Option<Instant>,
}

impl ProjectRetry {
    fn defer_server(&mut self, now: Instant, hint: Option<Duration>) {
        if let Some(delay) = hint {
            self.server_next = self.server_next.max(Some(now + delay));
        }
    }
}

#[derive(Default)]
struct Retry {
    delay: Duration,
    next: Option<Instant>,
}

impl Retry {
    fn failed(&mut self, now: Instant, hint: Option<Duration>) {
        let mut bytes = [0; 4];
        let _ = getrandom::fill(&mut bytes);
        self.schedule(now, hint, u32::from_ne_bytes(bytes));
    }

    fn schedule(&mut self, now: Instant, hint: Option<Duration>, entropy: u32) {
        self.delay = (self.delay * 2).clamp(RETRY_MIN, RETRY_MAX);
        let (start, width) = if self.delay == RETRY_MAX {
            (self.delay - self.delay / 4, self.delay / 4)
        } else {
            (self.delay, self.delay / 4)
        };
        let jitter = Duration::from_millis(
            width.as_millis() as u64 * u64::from(entropy) / u64::from(u32::MAX),
        );
        let delay = (start + jitter).max(hint.unwrap_or_default());
        self.next = Some(now + delay);
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    Unauthorized(String),
    Forbidden(String),
    Other(String),
}

impl LinkError {
    fn from_status(status: Option<StatusCode>, message: String) -> Self {
        match status {
            Some(StatusCode::UNAUTHORIZED) => Self::Unauthorized(message),
            Some(StatusCode::FORBIDDEN) => Self::Forbidden(message),
            _ => Self::Other(message),
        }
    }

    pub fn message(self) -> String {
        match self {
            Self::Unauthorized(msg) | Self::Forbidden(msg) | Self::Other(msg) => msg,
        }
    }
}

struct LinkFailure {
    message: String,
    retry_after: Option<Duration>,
    status: Option<StatusCode>,
}

impl From<&str> for LinkFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<String> for LinkFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            retry_after: None,
            status: None,
        }
    }
}

fn server_delay(response: &Response) -> Option<Duration> {
    if !matches!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE
    ) {
        return None;
    }
    let value = response.headers().get(header::RETRY_AFTER)?.to_str().ok()?;
    retry_after(value, time::OffsetDateTime::now_utc())
}

fn retry_after(value: &str, now: time::OffsetDateTime) -> Option<Duration> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        let seconds = value.parse::<u64>().unwrap_or(u64::MAX);
        return Some(Duration::from_secs(seconds.min(SERVER_RETRY_MAX_SECS)));
    }
    use time::{Date, Month, PrimitiveDateTime, Time};
    let mut parts = value.split_ascii_whitespace();
    let _weekday = parts.next()?.strip_suffix(',')?;
    let day = parts.next()?.parse().ok()?;
    let month_name = parts.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|&name| name == month_name)?;
    let month = Month::try_from((month + 1) as u8).ok()?;
    let year = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':');
    let stamp = Time::from_hms(
        clock.next()?.parse().ok()?,
        clock.next()?.parse().ok()?,
        clock.next()?.parse().ok()?,
    )
    .ok()?;
    if clock.next().is_some() || parts.next() != Some("GMT") || parts.next().is_some() {
        return None;
    }
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let target = PrimitiveDateTime::new(date, stamp).assume_utc();
    let delay = target
        .unix_timestamp()
        .saturating_sub(now.unix_timestamp())
        .max(0) as u64;
    Some(Duration::from_secs(delay.min(SERVER_RETRY_MAX_SECS)))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Help {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<bool>,
    pub project_id: String,
    pub work_id: String,
    pub repo: String,
    pub branch: String,
    pub goal: String,
    pub prompt: String,
    pub criteria: Vec<String>,
    pub to_member: String,
}

impl Help {
    pub fn validate(&self) -> bool {
        project_id(&self.project_id).is_ok()
            && git::is_work_id(&self.work_id)
            && repo_id(&self.repo)
            && branch(&self.branch)
            && git::safe_id(&self.to_member, 80)
            && public_text(&self.goal, 640)
            && public_text(&self.prompt, 8192)
            && (1..=12).contains(&self.criteria.len())
            && self.criteria.iter().all(|text| public_text(text, 640))
    }
}

fn public_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit && !text.contains('\0') && !private_marker(text)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CardState {
    Offered,
    Accepted,
    Returned,
}

#[derive(Deserialize)]
struct Card {
    task: Option<bool>,
    card_type: String,
    project_id: Option<String>,
    work_id: String,
    repo: String,
    branch: String,
    goal: String,
    prompt: String,
    criteria: Vec<String>,
    to_member: String,
    status: CardState,
    proof: Option<Value>,
}

pub struct HelpCard {
    pub help: Help,
    pub status: CardState,
}

/// 项目看板上的一张卡：谁出的，走到哪一步（待接 open、在做 doing、待验收 verify、已合并 merged）。
pub struct BoardCard {
    pub(crate) parent: Option<ParentLink>,
    pub(crate) children: Vec<Child>,
    pub(crate) phase: Option<String>,
    pub card: HelpCard,
    pub from_member: String,
    pub stage: String,
    /// 接卡人在卡的讨论里报的最新一句（第 4 步）。旧舰艇不给。
    pub progress: Option<BoardProgress>,
    /// 这张卡最新的一次审查。
    pub review: Option<BoardReview>,
}

/// 接卡人报的一句进展。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct BoardProgress {
    pub text: String,
    pub at: i64,
}

/// 一次审查：谁、审的哪个提交、通过还是要改、报告原文。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct BoardReview {
    pub reviewer: String,
    pub head_sha: String,
    pub verdict: String,
    pub text: String,
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub(crate) struct ParentLink {
    pub work_id: String,
    pub round: u64,
    pub head_sha: String,
    pub paths: Vec<String>,
    pub depends_on: Vec<String>,
    pub required: bool,
    pub agent: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Child {
    pub work_id: String,
    pub to_member: String,
    pub status: CardState,
    pub phase: String,
    pub head_sha: Option<String>,
    pub paths: Vec<String>,
    pub depends_on: Vec<String>,
    pub required: bool,
    pub agent: String,
}

impl ParentLink {
    pub(crate) fn valid(&self) -> bool {
        git::is_work_id(&self.work_id) && self.round > 0 && git::sha(&self.head_sha) &&
        group(&self.agent, &self.paths, &self.depends_on)
    }
}

fn group(agent: &str, paths: &[String], deps: &[String]) -> bool {
    agent == "codex" && (1..=32).contains(&paths.len())
        && paths.iter().collect::<std::collections::BTreeSet<_>>().len() == paths.len()
        && deps.iter().collect::<std::collections::BTreeSet<_>>().len() == deps.len()
        && paths.iter().all(|path| git::scope(path)
        && path.split('/').all(|p| !p.starts_with('.') && !p.ends_with(' ')
            && p.chars().all(|c| c.is_alphanumeric() || " -_.()".contains(c))))
        && deps.iter().all(|id| git::is_work_id(id))
}

fn phase_ok(phase: &str) -> bool {
    matches!(phase, "queued" | "running" | "failed" | "returned")
}

impl Child {
    fn valid(&self) -> bool {
        git::is_work_id(&self.work_id) && git::safe_id(&self.to_member, 80)
            && phase_ok(&self.phase) && group(&self.agent, &self.paths, &self.depends_on)
            && self.head_sha.as_deref().is_none_or(git::sha)
            && (self.phase != "returned" || self.head_sha.is_some() && self.status == CardState::Returned)
    }
}

#[derive(Deserialize)]
struct BoardRow {
    parent: Option<ParentLink>,
    phase: Option<String>,
    #[serde(default)]
    children: Vec<Child>,
    #[serde(flatten)]
    card: Card,
    from_member: String,
    stage: String,
    #[serde(default)]
    progress: Option<BoardProgress>,
    #[serde(default)]
    review: Option<BoardReview>,
}

/// 风向（第 5 步）：采集机送到舰艇的一条公开资讯。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct RadarItem {
    pub source: String,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    pub url: String,
    pub published_at: String,
}

impl RadarItem {
    /// 只认 https 的链接；拒绝控制符、空白和 URL 内嵌凭证，并规范化保存；标题不空；摘要太长就截短。
    fn fit(mut self) -> Option<Self> {
        if self.url.is_empty()
            || self.url.len() > 2048
            || self
                .url
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return None;
        }
        let url = reqwest::Url::parse(&self.url).ok()?;
        let normalized = url.to_string();
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || normalized.len() > 2048
            || !shown_text(&self.title, 600)
        {
            return None;
        }
        self.url = normalized;
        if self.summary.contains('\0') {
            self.summary.clear();
        }
        if self.summary.len() > 600 {
            let mut end = 600;
            while !self.summary.is_char_boundary(end) {
                end -= 1;
            }
            self.summary.truncate(end);
        }
        Some(self)
    }
}

/// 舰艇给的讨论文字：不空、不带空字符、不超长；超了就不要。
fn shown_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit && !text.contains('\0')
}

const STAGES: [&str; 4] = ["open", "doing", "verify", "merged"];
/// 审查报告最长多少字节：舰艇的讨论一条最多 8 KB，前面还要加一行结论。
pub const REPORT_LIMIT: usize = 8000;

/// 往舰艇写讨论、交审查的结果：舰艇明说不收（不用再试），还是这次没写成（断线、舰艇忙，下次再试）。
#[derive(Debug, PartialEq, Eq)]
pub enum Posted {
    Refused(String),
    Failed(String),
}

impl Posted {
    fn from_reply(error: ReplyError) -> Self {
        match error {
            ReplyError::Status(status) => match status.as_u16() {
                400 => Self::Refused("舰艇说内容格式不对或太长".into()),
                403 => Self::Refused(
                    "舰艇不收：里面可能有不能外送的内容（私密路径、地址、密钥或别的项目名），或你没有这张卡的权限".into(),
                ),
                404 => Self::Refused("舰艇上没有这张卡".into()),
                409 => Self::Refused("卡变了：又交回了新的提交，或同一个请求号写过别的内容".into()),
                _ => Self::Failed(ReplyError::Status(status).message()),
            },
            ReplyError::GuardConfirm { .. } => Self::Refused(error.message()),
            other => Self::Failed(other.message()),
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Refused(text) | Self::Failed(text) => text,
        }
    }
}

fn check_request_id(request_id: &str) -> Result<(), String> {
    if !(8..=64).contains(&request_id.len())
        || !request_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("出卡请求号无效".into());
    }
    Ok(())
}

impl Card {
    fn confirms(&self, request: &Value) -> bool {
        self.proof.as_ref().is_some_and(|proof| {
            ["head_sha", "base_sha", "command_sha256", "output_sha256", "test_exit_code"]
                .iter().all(|key| proof[*key] == request[*key])
        })
    }

    fn scoped(self, project: &str) -> Result<HelpCard, String> {
        if self
            .project_id
            .as_deref()
            .is_some_and(|actual| actual != project)
        {
            return Err("舰艇金卡所属项目不匹配".into());
        }
        let help = Help {
            task: self.task,
            project_id: project.into(),
            work_id: self.work_id,
            repo: self.repo,
            branch: self.branch,
            goal: self.goal,
            prompt: self.prompt,
            criteria: self.criteria,
            to_member: self.to_member,
        };
        if self.card_type != "vessel-help" || !help.validate() {
            return Err("帮忙金卡格式或公开范围无效".into());
        }
        Ok(HelpCard {
            help,
            status: self.status,
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct LinkEvent {
    pub seq: u64,
    pub kind: String,
    pub reference: String,
}

impl LinkEvent {
    pub fn refreshes_help(&self) -> bool {
        self.kind.starts_with("help-")
    }
}

#[derive(Default)]
pub struct LinkCursor(u64);

impl LinkCursor {
    pub fn after(&self) -> u64 {
        self.0
    }

    pub fn consume<'a>(&mut self, batch: &'a [LinkEvent]) -> &'a [LinkEvent] {
        // Both transports validate ordering against their own request cursor.
        let fresh = &batch[batch.partition_point(|event| event.seq <= self.0)..];
        if let Some(last) = fresh.last() {
            self.0 = last.seq;
        }
        fresh
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CallAuditReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    pub surface: String,
    pub action: String,
    pub target: String,
    #[serde(default)]
    pub risk_flags: Vec<String>,
    pub verdict: String,
    #[serde(default)]
    pub detail: String,
}

impl CallAuditReport {
    fn validate(&self) -> Result<(), String> {
        if let Some(work_id) = &self.work_id
            && !git::is_work_id(work_id)
        {
            return Err("审计事件工作编号无效".into());
        }
        if self.surface != "clean" || !git::safe_id(&self.action, 64) {
            return Err("审计事件模块须为 clean 且动作名合法".into());
        }
        if !matches!(self.verdict.as_str(), "allow" | "confirm" | "block") {
            return Err("审计事件判定值无效".into());
        }
        if self.target.trim().is_empty()
            || self.target.len() > 200
            || self.target.contains('\0')
            || private_marker(&self.target)
            || self.detail.len() > 512
            || self.detail.contains('\0')
            || private_marker(&self.detail)
            || self.risk_flags.len() > 16
            || self
                .risk_flags
                .iter()
                .any(|flag| !git::safe_id(flag, 64) || private_marker(flag))
        {
            return Err("审计事件内容超限或含受保护标记".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProofDiff {
    pub path: String,
    pub insertions: u32,
    pub deletions: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelpProof {
    pub base_sha: String,
    pub head_sha: String,
    pub test_exit_code: i32,
    pub diff_stat: Vec<ProofDiff>,
    pub review: String,
    pub summary: String,
}

impl HelpProof {
    fn valid(&self) -> bool {
        git::sha(&self.base_sha)
            && git::sha(&self.head_sha)
            && self.head_sha.len() == self.base_sha.len()
            && self.head_sha != self.base_sha
            && self.test_exit_code == 0
            && self.review == "pass"
            && public_text(&self.summary, 4096)
            && crate::brain::shareable_hint(&self.summary)
            && (1..=100).contains(&self.diff_stat.len())
            && self
                .diff_stat
                .iter()
                .all(|file| git::scope(&file.path) && !private_marker(&file.path))
            && self
                .diff_stat
                .iter()
                .map(|entry| &entry.path)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == self.diff_stat.len()
    }
}

impl VesselClient {
    fn link_request(&self, route: &str) -> RequestBuilder {
        match self.transport.route_with(&self.link.http, &self.intel) {
            Some((client, url)) => {
                Self::request_on_origin(client, Method::GET, url, route, &self.token)
            }
            None => self.link.http.request(Method::GET, ""),
        }
    }

    pub async fn poll(
        &self,
        project: &str,
        after: u64,
        wait: u16,
    ) -> Result<Vec<LinkEvent>, String> {
        self.poll_with_status(project, after, wait)
            .await
            .map_err(LinkError::message)
    }

    pub async fn poll_with_status(
        &self,
        project: &str,
        after: u64,
        wait: u16,
    ) -> Result<Vec<LinkEvent>, LinkError> {
        project_id(project).map_err(LinkError::Other)?;
        while let Some(next) = self
            .link
            .project(project, |p| p.poll.next.max(p.server_next))
            .filter(|next| *next > Instant::now())
        {
            sleep_until(next).await;
        }
        let wait = u64::from(wait.min(25));
        let result = async {
            let response = self
                .link_request(&format!("/v1/projects/{project}/link"))
                .query(&[("after", after), ("wait", wait)])
                .timeout(Duration::from_secs(wait) + self.link.timeouts.poll_slack)
                .send()
                .await
                .map_err(|_| ReplyError::Transport.message())?;
            let retry_after = server_delay(&response);
            let mut events: Vec<LinkEvent> =
                receive_response(response)
                    .await
                    .map_err(|error| {
                        let status = match &error {
                            ReplyError::Status(code) => Some(*code),
                            ReplyError::GuardConfirm { .. } => Some(StatusCode::CONFLICT),
                            _ => None,
                        };
                        LinkFailure {
                            message: error.message(),
                            retry_after,
                            status,
                        }
                    })?;
            validate_batch(&events)?;
            let replayed = events.partition_point(|event| event.seq <= after);
            events.drain(..replayed);
            Ok::<_, LinkFailure>(events)
        }
        .await;
        self.link.project(project, |p| match &result {
            Ok(events) => {
                p.poll.reset();
                if events.is_empty() && wait > 0 {
                    p.poll.next = Some(Instant::now() + RETRY_MIN);
                }
            }
            Err(error) => {
                let now = Instant::now();
                p.defer_server(now, error.retry_after);
                p.poll.failed(now, error.retry_after);
            }
        });
        result.map_err(|error| LinkError::from_status(error.status, error.message))
    }

    pub async fn stream(
        &self,
        project: &str,
        after: u64,
        receive_batch: impl FnMut(&[LinkEvent]) -> bool,
    ) -> Result<(), String> {
        self.stream_with_status(project, after, receive_batch)
            .await
            .map_err(LinkError::message)
    }

    pub async fn stream_with_status(
        &self,
        project: &str,
        after: u64,
        receive_batch: impl FnMut(&[LinkEvent]) -> bool,
    ) -> Result<(), LinkError> {
        project_id(project).map_err(LinkError::Other)?;
        if self
            .link
            .project(project, |p| p.stream.next.max(p.server_next))
            .is_some_and(|next| next > Instant::now())
        {
            // The caller can long-poll while the SSE endpoint is cooling down.
            return Err(LinkError::Other("舰艇 SSE 正在等待重连".into()));
        }
        let result = self.stream_once(project, after, receive_batch).await;
        self.link.project(project, |p| match &result {
            Ok(()) => p.stream.reset(),
            Err(error) => {
                let now = Instant::now();
                p.defer_server(now, error.retry_after);
                p.stream.failed(now, error.retry_after);
            }
        });
        result.map_err(|error| LinkError::from_status(error.status, error.message))
    }

    async fn stream_once(
        &self,
        project: &str,
        after: u64,
        mut receive_batch: impl FnMut(&[LinkEvent]) -> bool,
    ) -> Result<(), LinkFailure> {
        let mut response = timeout(
            self.link.timeouts.connect,
            self.link_request(&format!("/v1/projects/{project}/link/events"))
                .header(header::ACCEPT, "text/event-stream")
                .header("Last-Event-ID", after)
                .send(),
        )
        .await
        .map_err(|_| "舰艇 SSE 握手超时")?
        .map_err(|_| "舰艇 SSE 未连接")?;
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok());
        let status = response.status();
        if !status.is_success()
            || !mime.is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/event-stream"))
            })
        {
            return Err(LinkFailure {
                message: format!("舰艇 SSE 端点不可用（HTTP {}）", status.as_u16()),
                retry_after: server_delay(&response),
                status: (!status.is_success()).then_some(status),
            });
        }
        let mut parser = Sse {
            cursor: after,
            ..Sse::default()
        };
        let idle = self.link.timeouts.idle;
        let connected = Instant::now();
        let mut idle_by = connected + idle;
        let mut frame_by = None;
        let mut stable = false;
        loop {
            let read_by = frame_by.map_or(idle_by, |frame: Instant| frame.min(idle_by));
            let chunk = timeout_at(read_by, response.chunk())
                .await
                .map_err(|_| "舰艇 SSE 心跳超时或单帧读取超时")?
                .map_err(|_| "舰艇 SSE 已断开")?
                .ok_or("舰艇 SSE 流已结束")?;
            let now = Instant::now();
            if now >= read_by {
                return Err("舰艇 SSE 心跳超时或单帧读取超时".into());
            }
            if !parser.feed(&chunk, &mut receive_batch)? {
                return Ok(());
            }
            if parser.has_partial_frame() {
                if parser.finished_event {
                    // The chunk completed the earlier event and began another.
                    frame_by = Some(now + idle);
                } else {
                    frame_by.get_or_insert(now + idle);
                }
            } else {
                frame_by = None;
            }
            if parser.activity {
                idle_by = now + idle;
                if !stable && now.duration_since(connected) >= idle {
                    self.link.project(project, |p| p.stream.reset());
                    stable = true;
                }
            }
        }
    }

    pub async fn help(&self, project: &str) -> Result<Vec<HelpCard>, String> {
        self.help_with_status(project)
            .await
            .map_err(LinkError::message)
    }

    pub async fn help_with_status(&self, project: &str) -> Result<Vec<HelpCard>, LinkError> {
        self.help_pages(project).await.map(|(rows, _)| rows)
    }

    pub(crate) async fn help_pages(&self, project: &str) -> Result<(Vec<HelpCard>, bool), LinkError> {
        let (rows, complete) = self.project_pages(project, "help", 100).await?;
        let count = rows.len();
        let cards: Vec<_> = rows.into_iter().filter_map(|row| {
            serde_json::from_value::<Card>(row).ok()?.scoped(project).ok()
        }).collect();
        let complete = complete && count == cards.len();
        Ok((cards, complete))
    }

    pub(crate) async fn board_pages(&self, project: &str) -> Result<(Vec<BoardCard>, bool), LinkError> {
        let (rows, complete) = self.project_pages(project, "cards", 200).await?;
        let count = rows.len();
        let cards: Vec<_> = rows.into_iter().filter_map(|row| Self::board_row(project, row)).collect();
        let complete = complete && count == cards.len();
        Ok((cards, complete))
    }

    /// 一句话出卡。`to_member` 为空时出给自己。`check` 为空时由舰艇按仓库认验收命令。
    /// 带请求号：舰艇对同一个号只出一张卡，所以断线或「正在出」时拿同一个号重试，不会出两张。
    pub async fn create_card(
        &self,
        project: &str,
        goal: &str,
        to_member: Option<&str>,
        check: Option<crate::pow::CardCheck>,
        request_id: &str,
    ) -> Result<HelpCard, String> {
        self.create_linked_card(project,goal,to_member,check,request_id,None).await
    }

    pub(crate) async fn create_linked_card(
        &self, project: &str, goal: &str, to_member: Option<&str>,
        check: Option<crate::pow::CardCheck>, request_id: &str, parent: Option<&ParentLink>,
    ) -> Result<HelpCard, String> {
        project_id(project)?;
        let goal = goal.trim();
        if !public_text(goal, 640) || goal.chars().count() > 160 {
            return Err("卡的目标为空、太长或含私密内容".into());
        }
        check_request_id(request_id)?;
        let mut body = json!({ "goal": goal, "request_id": request_id });
        if let Some(parent) = parent {
            if !parent.valid() { return Err("子任务路径、依赖或主卡版本无效".into()); }
            body["parent"] = json!(parent);
        }
        if let Some(member) = to_member {
            if !git::safe_id(member, 80) {
                return Err("接卡成员标识无效".into());
            }
            body["to_member"] = json!(member);
        }
        if let Some(check) = check {
            body["command"] = json!(check.argv());
        }
        let route = format!("/v1/projects/{project}/cards");
        let mut attempt = 0u64;
        let card: Card = loop {
            attempt += 1;
            match receive_once(self.intel(Method::POST, &route).json(&body)).await {
                Ok(card) => break card,
                Err(ReplyError::Status(StatusCode::NOT_FOUND)) if check.is_none() => {
                    return Err("舰艇找不到仓库、默认分支或验收入口（HTTP 404）。请检查托管仓，或在「舰艇项目 → 分派任务」选择验收方式。".into());
                }
                Err(ReplyError::Status(StatusCode::FORBIDDEN)) if to_member.is_some() => {
                    return Err("舰艇拒绝派卡（HTTP 403）。请确认你有派卡权限，对方有这个项目的交回权限。".into());
                }
                Err(ReplyError::Transport | ReplyError::Status(reqwest::StatusCode::CONFLICT))
                    if attempt < 3 && !self.has_failover() =>
                {
                    tokio::time::sleep(Duration::from_millis(400 * attempt)).await;
                }
                Err(error) => return Err(error.message()),
            }
        };
        let card = card.scoped(project)?;
        if card.help.goal != goal || to_member.is_some_and(|to| card.help.to_member != to) {
            return Err("回执中的目标或收件人与原请求不符，请核对原卡".into());
        }
        if check.is_some_and(|preset| card.help.criteria != preset.argv()) {
            return Err("舰艇返回的验收命令与选择不符。请先在项目舱核对这张卡，避免重复出卡。".into());
        }
        Ok(card)
    }

    /// 只读核对。404 也可能是旧舰艇不支持此接口，不据此换号创建。
    pub async fn lookup_request(&self, project: &str, request: &str) -> Result<Option<HelpCard>, String> {
        project_id(project)?;
        check_request_id(request)?;
        let route = format!("/v1/projects/{project}/card-requests/{request}");
        match receive_once::<Card>(self.intel(Method::GET, &route)).await {
            Ok(card) => card.scoped(project).map(Some),
            Err(ReplyError::Status(StatusCode::NOT_FOUND)) => Ok(None),
            Err(ReplyError::Status(StatusCode::CONFLICT)) => Err("舰艇仍在处理这次请求，请稍后核对".into()),
            Err(error) => Err(error.message()),
        }
    }

    /// 项目看板。格式不对或越出公开范围的卡跳过，不让一张坏卡挡住整个看板。
    pub async fn cards(&self, project: &str) -> Result<Vec<BoardCard>, String> {
        project_id(project)?;
        let rows: Vec<Value> = receive_once(self.intel(Method::GET, &format!("/v1/projects/{project}/cards")))
            .await
            .map_err(ReplyError::message)?;
        Ok(rows
            .into_iter()
            .take(200)
            .filter_map(|row| Self::board_row(project, row))
            .collect())
    }

    fn board_row(project: &str, row: Value) -> Option<BoardCard> {
        let row = serde_json::from_value::<BoardRow>(row).ok()?;
        if !STAGES.contains(&row.stage.as_str()) || !git::safe_id(&row.from_member, 80) {
            return None;
        }
        if row.parent.as_ref().is_some_and(|p| !p.valid() || !row.children.is_empty()
            || !row.phase.as_deref().is_some_and(phase_ok)) || !row.children.iter().all(Child::valid) {
            return None;
        }
        Some(BoardCard {
            parent: row.parent,
            children: row.children,
            phase: row.phase,
            card: row.card.scoped(project).ok()?,
            from_member: row.from_member,
            stage: row.stage,
            progress: row.progress.filter(|note| shown_text(&note.text, 8192)),
            review: row.review.filter(|review| {
                git::safe_id(&review.reviewer, 80)
                    && git::sha(&review.head_sha)
                    && matches!(review.verdict.as_str(), "pass" | "fail")
                    && shown_text(&review.text, 8192)
            }),
        })
    }

    pub async fn find_card(&self, project: &str, work: &str) -> Result<BoardCard, String> {
        project_id(project)?;
        if !git::is_work_id(work) { return Err("工作号无效".into()); }
        let route = format!("/v1/projects/{project}/cards/{work}");
        let row = receive_once(self.intel(Method::GET, &route)).await
            .map_err(|_| "无法核对这张卡，请检查权限和舰艇版本")?;
        Self::board_row(project, row).filter(|r| r.card.help.work_id == work)
            .ok_or_else(|| "舰艇回执与所查任务不一致".into())
    }

    /// 风向的最新几条（第 5 步）。不是 https 的链接、格式不对的跳过。
    pub async fn radar_digest(&self, limit: u8) -> Result<Vec<RadarItem>, String> {
        #[derive(Deserialize)]
        struct Digest {
            items: Vec<Value>,
        }
        let digest: Digest = receive_once(
            self.intel(Method::GET, "/v1/radar/digest")
                .query(&[("limit", limit.clamp(1, 10))]),
        )
        .await
        .map_err(ReplyError::message)?;
        Ok(digest
            .items
            .into_iter()
            .filter_map(|item| serde_json::from_value::<RadarItem>(item).ok()?.fit())
            .take(10)
            .collect())
    }

    /// 交审查：结论和报告进卡的讨论，舰艇按这次交回的提交记审查证据（第 4 步）。
    /// 舰艇不收（报告里有不能外送的内容、你不是审查人、提交变了）回 `Refused`，别的错误回 `Failed`。
    pub async fn review_card(
        &self,
        project: &str,
        work_id: &str,
        head_sha: &str,
        verdict: &str,
        report: &str,
    ) -> Result<(), Posted> {
        project_id(project).map_err(Posted::Failed)?;
        if !git::is_work_id(work_id) || !git::sha(head_sha) || !matches!(verdict, "pass" | "fail") {
            return Err(Posted::Failed("审查的卡、提交或结论无效".into()));
        }
        if report.trim().is_empty() || report.len() > REPORT_LIMIT || report.contains('\0') {
            return Err(Posted::Refused("审查报告为空或太长".into()));
        }
        if private_marker(report) {
            return Err(Posted::Refused("含本机敏感内容，已留在本地".into()));
        }
        let body = json!({ "head_sha": head_sha, "verdict": verdict, "report": report });
        let route = format!("/v1/projects/{project}/cards/{work_id}/review");
        receive_once::<Value>(self.intel(Method::POST, &route).json(&body))
            .await
            .map(|_| ())
            .map_err(Posted::from_reply)
    }

    pub(crate) async fn note_receipt(&self, project: &str, work: &str, id: &str) -> Result<Value, ReplyError> {
        if project_id(project).is_err() || !git::is_work_id(work) || !(8..=64).contains(&id.len())
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'-' | b'_'))
        { return Err(ReplyError::Invalid); }
        let route = format!("/v1/projects/{project}/cards/{work}/notes?request_id={id}");
        receive_once(self.intel(Method::GET, &route)).await
    }

    /// 智能体报的进展、交的说明进卡的讨论。发送结果不明时只能按原号找回执。
    pub async fn card_note(
        &self,
        project: &str,
        work_id: &str,
        kind: &str,
        text: &str,
        request_id: &str,
    ) -> Result<(), Posted> {
        project_id(project).map_err(Posted::Failed)?;
        if !git::is_work_id(work_id)
            || !matches!(kind, "progress" | "summary")
            || !(8..=64).contains(&request_id.len())
            || !request_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(Posted::Failed("讨论的卡、种类或请求号无效".into()));
        }
        if !shown_text(text, 2000) {
            return Err(Posted::Refused("这句话为空或太长".into()));
        }
        if private_marker(text) {
            return Err(Posted::Refused("含本机敏感内容，已留在本地".into()));
        }
        let body = json!({ "kind": kind, "text": text, "request_id": request_id });
        let route = format!("/v1/projects/{project}/cards/{work_id}/notes");
        let ack: Value = receive_once(self.intel(Method::POST, &route).json(&body))
            .await
            .map_err(Posted::from_reply)?;
        if ack["ok"] != true || !ack["message_id"].as_u64().is_some_and(|id| id > 0) {
            return Err(Posted::Failed("消息回执待核对".into()));
        }
        Ok(())
    }

    pub async fn accept(&self, help: &Help) -> Result<(), String> {
        self.accept_confirmed(help, false).await
    }

    pub async fn accept_confirmed(&self, help: &Help, confirm_guard: bool) -> Result<(), String> {
        self.help_action(help, "accept", &json!({}), CardState::Accepted, confirm_guard)
            .await
    }

    pub(crate) async fn launch_worker(&self, help: &Help, launch_key: &str) -> Result<(), String> {
        if launch_key.len() != 32 || !launch_key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("启动请求编号无效".into());
        }
        self.help_action(help, "launch", &json!({"launch_key":launch_key, "agent":"codex"}),
            CardState::Accepted, false).await
    }

    pub async fn launch(&self, help: &Help, launch_key: &str) -> Result<(), String> {
        self.launch_confirmed(help, launch_key, false).await
    }

    pub async fn launch_confirmed(
        &self,
        help: &Help,
        launch_key: &str,
        confirm_guard: bool,
    ) -> Result<(), String> {
        if launch_key.len() != 32 || !launch_key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("启动请求标识无效".into());
        }
        self.help_action(
            help,
            "launch",
            &json!({"launch_key":launch_key}),
            CardState::Accepted,
            confirm_guard,
        )
        .await
    }

    pub(crate) async fn submit_locked(
        &self, help: &Help, proof: &HelpProof, command: &str, output: &str,
    ) -> Result<(), String> {
        if !proof.valid() || [command, output].iter().any(|sha| sha.len() != 64 || !git::sha(sha)) {
            return Err("验收证据格式或公开范围无效".into());
        }
        let mut body = json!(proof);
        body["command_sha256"] = json!(command);
        body["output_sha256"] = json!(output);
        if !help.validate() || help.task == Some(false) { return Err("这张卡不能提交验收".into()); }
        // 写入后断线时，先按项目和工作号找回本版回执，避免重发。
        let route = format!("/v1/projects/{}/cards/{}", help.project_id, help.work_id);
        let receipt: Card = receive(self.intel(Method::GET, &route)).await?;
        let matches = receipt.confirms(&body);
        let previous = receipt.scoped(&help.project_id)?;
        if previous.help != *help { return Err("卡片信息已变化，须重新核对".into()); }
        if previous.status == CardState::Returned {
            if matches { return Ok(()); }
            return Err("舰艇上的回执属于其他版本，未重复交回".into());
        }
        if previous.status != CardState::Accepted { return Err("这张卡尚未接单".into()); }
        self.help_action(help, "return", &body, CardState::Returned, false).await
    }

    pub async fn submit_pow(&self, help: &Help, proof: &HelpProof) -> Result<(), String> {
        self.submit_pow_confirmed(help, proof, false).await
    }

    pub async fn submit_pow_confirmed(
        &self,
        help: &Help,
        proof: &HelpProof,
        confirm_guard: bool,
    ) -> Result<(), String> {
        if !proof.valid() {
            return Err("验收证据格式或公开范围无效".into());
        }
        self.help_action(help, "return", proof, CardState::Returned, confirm_guard)
            .await
    }

    pub async fn recall(
        &self,
        project: &str,
        id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value, String> {
        self.recall_confirmed(project, id, offset, limit, false)
            .await
    }

    pub async fn recall_confirmed(
        &self,
        project: &str,
        id: &str,
        offset: usize,
        limit: usize,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        project_id(project)?;
        if !git::safe_id(id, 80) || private_marker(id) {
            return Err("召回编号格式无效".into());
        }
        let clamped_limit = if limit == 0 {
            16 * 1024
        } else {
            limit.min(16 * 1024)
        };
        let route = format!("/v1/projects/{project}/recall/{id}");
        let request = if confirm_guard {
            self.intel_member(Method::GET, &route)
                .map_err(|_| {
                    "多步门卫需要人工确认，请先在「连接舰艇 → 高级选项」补充 bm_ 成员令牌后再确认重试"
                        .to_owned()
                })?
                .header("X-Bridge-Confirm", "1")
        } else {
            self.intel(Method::GET, &route)
        };
        receive(request.query(&[("offset", offset), ("limit", clamped_limit)])).await
    }

    pub async fn calls_timeline(
        &self,
        project: &str,
        work_id: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Value, String> {
        project_id(project)?;
        if let Some(wid) = work_id
            && !git::is_work_id(wid)
        {
            return Err("审计查询工作编号无效".into());
        }
        let clamped_limit = limit.unwrap_or(100).clamp(1, 500);
        let mut req = self
            .intel(Method::GET, &format!("/v1/projects/{project}/audit/calls"))
            .query(&[("limit", clamped_limit)]);
        if let Some(wid) = work_id {
            req = req.query(&[("work_id", wid)]);
        }
        receive(req).await
    }

    pub async fn report_call_audit(
        &self,
        project: &str,
        event: &CallAuditReport,
    ) -> Result<Value, String> {
        project_id(project)?;
        event.validate()?;
        receive(
            self.intel(Method::POST, &format!("/v1/projects/{project}/audit/calls"))
                .json(event),
        )
        .await
    }

    async fn help_action(
        &self,
        help: &Help,
        action: &str,
        body: &impl Serialize,
        status: CardState,
        confirm_guard: bool,
    ) -> Result<(), String> {
        if !help.validate() {
            return Err("帮忙金卡格式无效".into());
        }
        let route = format!(
            "/v1/projects/{}/help/{}/{action}",
            help.project_id, help.work_id
        );
        let build = || -> Result<RequestBuilder, String> {
            let request = self.intel(Method::POST, &route).json(body);
            if confirm_guard {
                self.with_bvl_confirm(request)
            } else {
                Ok(request)
            }
        };
        let response: Card = match receive_once(build()?).await {
            Err(ReplyError::Transport) if matches!(action, "launch" | "return") => {
                receive(build()?).await?
            }
            result => result.map_err(ReplyError::message)?,
        };
        if action == "return" {
            let request = json!(body);
            if request.get("command_sha256").is_some() && !response.confirms(&request) {
                return Err("舰艇未确认本次提交的测试回执，请核对后重试".into());
            }
        }
        let card = response.scoped(&help.project_id)?;
        if card.help != *help || card.status != status {
            return Err("舰艇回执与金卡不符".into());
        }
        Ok(())
    }
}

fn validate_batch(batch: &[LinkEvent]) -> Result<(), String> {
    let mut cursor = 0;
    if batch.len() > 50
        || batch.iter().any(|event| {
            let invalid =
                event.seq <= cursor || event.reference.len() > 128 || event.kind.len() > 64;
            cursor = event.seq;
            invalid
        })
    {
        return Err("舰艇事件次序或数量无效".into());
    }
    Ok(())
}

#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    data: Vec<u8>,
    id: Option<u64>,
    cursor: u64,
    link: bool,
    activity: bool,
    finished_event: bool,
}

impl Sse {
    fn has_partial_frame(&self) -> bool {
        !self.line.is_empty() || !self.data.is_empty() || self.id.is_some() || self.link
    }

    fn feed(
        &mut self,
        chunk: &[u8],
        receive_batch: &mut impl FnMut(&[LinkEvent]) -> bool,
    ) -> Result<bool, String> {
        self.activity = false;
        self.finished_event = false;
        for &byte in chunk {
            if byte == b'\n' {
                let mut line = std::mem::take(&mut self.line);
                let parsed = self.parse(line.strip_suffix(b"\r").unwrap_or(&line), receive_batch);
                line.clear();
                self.line = line;
                if !parsed? {
                    return Ok(false);
                }
            } else {
                if self.line.len() >= MAX_EVENT {
                    return Err("舰艇 SSE 行超过上限".into());
                }
                self.line.push(byte);
            }
        }
        Ok(true)
    }

    fn parse(
        &mut self,
        line: &[u8],
        receive_batch: &mut impl FnMut(&[LinkEvent]) -> bool,
    ) -> Result<bool, String> {
        if line.is_empty() {
            let id = self.id.take();
            if std::mem::take(&mut self.link) {
                self.finished_event = true;
                let batch: Vec<LinkEvent> =
                    serde_json::from_slice(&self.data).map_err(|_| "舰艇 SSE 数据格式无效")?;
                self.data.clear();
                validate_batch(&batch)?;
                let last = batch.last().ok_or("舰艇 SSE 批次为空")?;
                if id != Some(last.seq) {
                    return Err("舰艇 SSE 批次编号不匹配".into());
                }
                self.activity = true;
                let fresh = &batch[batch.partition_point(|event| event.seq <= self.cursor)..];
                if !fresh.is_empty() {
                    self.cursor = last.seq;
                    return Ok(receive_batch(fresh));
                }
            }
            self.data.clear();
        } else if line.starts_with(b":") {
            self.activity = true;
        } else if let Some(value) = field(line, b"event:") {
            self.link = value == b"vessel-link";
        } else if let Some(value) = field(line, b"id:") {
            self.id = std::str::from_utf8(value)
                .ok()
                .filter(|value| value.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|value| value.parse().ok());
        } else if let Some(value) = field(line, b"data:") {
            let separator = usize::from(!self.data.is_empty());
            let size = self.data.len() + separator + value.len();
            if size > MAX_EVENT {
                return Err("舰艇 SSE 事件超过上限".into());
            }
            if size > self.data.capacity() {
                self.data
                    .reserve_exact(size.next_power_of_two().min(MAX_EVENT) - self.data.len());
            }
            if separator != 0 {
                self.data.push(b'\n');
            }
            self.data.extend_from_slice(value);
        }
        Ok(true)
    }
}

fn field<'a>(line: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    let value = line.strip_prefix(prefix)?;
    Some(value.strip_prefix(b" ").unwrap_or(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_sse_checks_batch_order_and_last_id() {
        let frame = b": alive\r\nevent: vessel-link\r\nid: 9\r\ndata: [{\"seq\":8,\"kind\":\"help-offered\",\"reference\":\"task\"},\r\ndata: {\"seq\":9,\"kind\":\"help-accepted\",\"reference\":\"task\"}]\r\n\r\n";
        let mut parser = Sse {
            cursor: 7,
            ..Sse::default()
        };
        let mut events = Vec::new();
        for chunk in frame.chunks(3) {
            parser
                .feed(chunk, &mut |batch| {
                    events.extend(batch.iter().map(|event| event.seq));
                    true
                })
                .unwrap();
        }
        assert_eq!(events, [8, 9]);
        assert!(
            parser
                .feed(frame, &mut |_| panic!("replay must not be delivered"))
                .unwrap()
        );
        let shifted = String::from_utf8_lossy(frame).replace("id: 9", "id: 10");
        assert!(
            Sse {
                cursor: 7,
                ..Sse::default()
            }
            .feed(shifted.as_bytes(), &mut |_| {
                panic!("invalid cursor must not be delivered")
            })
            .is_err()
        );
    }
}

#[cfg(test)]
mod loopback_tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::oneshot,
    };

    fn client(listener: &TcpListener) -> VesselClient {
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let mut client = VesselClient::new(&endpoint, format!("bvl_{}", "A".repeat(43))).unwrap();
        let link = std::sync::Arc::get_mut(&mut client.link).unwrap();
        link.timeouts = LinkTimeouts {
            connect: Duration::from_secs(3),
            idle: Duration::from_millis(400),
            poll_slack: Duration::from_secs(2),
        };
        client
    }

    async fn request(listener: &TcpListener) -> (TcpStream, String) {
        request_with_wait(listener, Duration::from_secs(5)).await
    }

    async fn request_with_wait(listener: &TcpListener, wait: Duration) -> (TcpStream, String) {
        let (mut socket, _) = timeout(wait, listener.accept()).await.unwrap().unwrap();
        socket.set_nodelay(true).unwrap();
        let headers = timeout(Duration::from_secs(3), async {
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                assert!(headers.len() < 4096);
                headers.push(socket.read_u8().await.unwrap());
            }
            String::from_utf8(headers).unwrap().to_ascii_lowercase()
        })
        .await
        .unwrap();
        assert!(headers.contains("\r\nx-bridge: 1\r\n"));
        assert!(headers.contains("\r\nauthorization: bearer bvl_"));
        (socket, headers)
    }

    async fn sse(socket: &mut TcpStream, seqs: &[u64]) {
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: ping\r\n\r\n").await.unwrap();
        let data: Vec<_> = seqs
            .iter()
            .map(|seq| {
                json!({
                    "seq": seq, "kind": "help-offered", "reference": "fixture",
                })
            })
            .collect();
        let frame = format!(
            "event: vessel-link\r\nid: {}\r\ndata: {}\r\n\r\n",
            seqs.last().unwrap(),
            json!(data)
        );
        for chunk in frame.as_bytes().chunks(7) {
            socket.write_all(chunk).await.unwrap();
        }
    }

    async fn disconnected(socket: &mut TcpStream) {
        let mut byte = [0; 1];
        assert_eq!(
            timeout(Duration::from_secs(3), socket.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }

    async fn reply_json(socket: &mut TcpStream, status: &str, body: &Value) {
        let body = body.to_string();
        socket
            .write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn one_sentence_cards_post_only_the_goal_and_read_back_the_board() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(&listener);
        let work = "wk-20261204-0100-0001";
        let card = json!({"card_type":"vessel-help","thread_id":3,"from_member":"alice","work_id":work,
            "repo":"demo","branch":format!("handback/alice/{work}"),"goal":"把导出按钮挪到右上角",
            "prompt":"把导出按钮挪到右上角","criteria":["cargo","test","--locked"],"to_member":"alice",
            "status":"accepted","proof":null});
        let server = async {
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with("post /v1/projects/demo/cards http/1.1"), "{headers}");
            let length: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            let sent = json!({"goal":"把导出按钮挪到右上角","request_id":"req-0001-abcd"});
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), sent);
            // 第一次碰上「正在出」，拿同一个号重试。
            reply_json(&mut socket, "409 Conflict", &json!({"error":"conflict"})).await;
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with("post /v1/projects/demo/cards http/1.1"), "{headers}");
            let length: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), sent);
            reply_json(&mut socket, "201 Created", &card).await;
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with("get /v1/projects/demo/cards http/1.1"), "{headers}");
            let mut row = card.clone();
            row["stage"] = json!("doing");
            let mut odd = row.clone();
            odd["stage"] = json!("lost");
            reply_json(&mut socket, "200 OK", &json!([row, odd, {"card_type":"vessel-help","work_id":"bad"}])).await;
        };
        let calls = async {
            let made = client
                .create_card("demo", " 把导出按钮挪到右上角 ", None, None, "req-0001-abcd")
                .await
                .unwrap();
            let board = client.cards("demo").await.unwrap();
            (made, board)
        };
        let ((), (made, board)) = tokio::join!(server, calls);
        assert_eq!((made.help.work_id.as_str(), made.status), (work, CardState::Accepted));
        assert_eq!(made.help.criteria, ["cargo", "test", "--locked"]);
        assert_eq!(board.len(), 1);
        assert_eq!((board[0].stage.as_str(), board[0].from_member.as_str()), ("doing", "alice"));
        assert!(client.create_card("demo", "   ", None, None, "req-0002-abcd").await.is_err());
        assert!(client.create_card("demo", "x", Some("Bad Name"), None, "req-0003-abcd").await.is_err());
        assert!(client.create_card("demo", "x", None, None, "short").await.is_err());
    }

    /// 读一个 POST 的请求体。
    async fn posted(socket: &mut TcpStream, headers: &str) -> Value {
        let length: usize = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut body = vec![0; length];
        socket.read_exact(&mut body).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[test]
    fn radar_items_keep_only_https_links_and_short_summaries() {
        let item = |url: &str, summary: String| RadarItem {
            source: "feed".into(),
            id: "1".into(),
            title: "标题".into(),
            summary,
            url: url.into(),
            published_at: "2026-12-04T01:00:00Z".into(),
        };
        let link = format!("https://{}/a", "news.example");
        assert!(item(&link, String::new()).fit().is_some());
        assert!(item(&format!("http://{}/a", "news.example"), String::new()).fit().is_none());
        assert!(item("javascript:alert(1)", String::new()).fit().is_none());
        assert!(item("https://", String::new()).fit().is_none());
        assert!(item(&format!(" https://{}/a", "news.example"), String::new()).fit().is_none());
        assert!(item(&format!("https://{}/a\nb", "news.example"), String::new()).fit().is_none());
        assert!(item(&format!("https://{}/a\tb", "news.example"), String::new()).fit().is_none());
        assert!(item(&format!("https://{}@{}/a", "user", "news.example"), String::new()).fit().is_none());
        assert!(item(&format!("https://{}@{}/a", "user:pass", "news.example"), String::new()).fit().is_none());
        let upper = item(&format!("https://{}/a", "NEWS.EXAMPLE"), String::new()).fit().unwrap();
        assert_eq!(upper.url, link);
        let long = item(&link, "长".repeat(300)).fit().unwrap();
        assert!(long.summary.len() <= 600 && long.summary.chars().all(|ch| ch == '长'));
        let mut untitled = item(&link, String::new());
        untitled.title = "  ".into();
        assert!(untitled.fit().is_none());
    }

    #[tokio::test]
    async fn reviews_and_notes_say_whether_the_vessel_refused() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let client = client(&listener);
        let work = "wk-20261204-0100-0002";
        let head = "1".repeat(40);
        let server = async {
            let route = format!("post /v1/projects/demo/cards/{work}/review http/1.1");
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with(&route), "{headers}");
            assert!(headers.contains("\r\nx-bridge: 1\r\n"), "{headers}");
            assert_eq!(posted(&mut socket, &headers).await,
                json!({"head_sha": "1".repeat(40), "verdict": "fail", "report": "文件名没转义\n结论：要改"}));
            reply_json(&mut socket, "200 OK", &json!({"ok":true})).await;
            // 报告里有舰艇不收的内容：明说不收，不用再试。
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with(&route), "{headers}");
            posted(&mut socket, &headers).await;
            reply_json(&mut socket, "403 Forbidden", &json!({"error":"forbidden"})).await;
            let route = format!("post /v1/projects/demo/cards/{work}/notes http/1.1");
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with(&route), "{headers}");
            assert_eq!(posted(&mut socket, &headers).await,
                json!({"kind":"progress","text":"先把 Tab 理了一遍","request_id":"p-0001-abcdef"}));
            reply_json(&mut socket, "201 Created", &json!({"ok":true,"message_id":7})).await;
            // 舰艇忙：这次没写成，下次再发。
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with(&route), "{headers}");
            posted(&mut socket, &headers).await;
            reply_json(&mut socket, "503 Service Unavailable", &json!({"error":"busy"})).await;
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with("get /v1/projects/demo/cards http/1.1"), "{headers}");
            let row = |verdict: &str| json!({"card_type":"vessel-help","thread_id":4,"from_member":"bob","work_id":work,
                "repo":"demo","branch":format!("handback/alice/{work}"),"goal":"把导出按钮挪到右上角",
                "prompt":"把导出按钮挪到右上角","criteria":["npm","test"],"to_member":"alice",
                "status":"returned","proof":null,"stage":"verify",
                "progress":{"text":"进展：加了转义","at":300},
                "review":{"reviewer":"bob","head_sha":"1".repeat(40),"verdict":verdict,"text":"结论：要改","at":400}});
            reply_json(&mut socket, "200 OK", &json!([row("fail"), row("maybe")])).await;
        };
        let calls = async {
            let first = client.review_card("demo", work, &head, "fail", "文件名没转义\n结论：要改").await;
            let second = client.review_card("demo", work, &head, "fail", "带私密内容的报告").await;
            let note = client.card_note("demo", work, "progress", "先把 Tab 理了一遍", "p-0001-abcdef").await;
            let busy = client.card_note("demo", work, "progress", "再发一次", "p-0002-abcdef").await;
            let board = client.cards("demo").await.unwrap();
            (first, second, note, busy, board)
        };
        let ((), (first, second, note, busy, board)) = tokio::join!(server, calls);
        assert_eq!(first, Ok(()));
        assert!(matches!(second, Err(Posted::Refused(ref why)) if why.contains("不能外送")), "{second:?}");
        assert_eq!(note, Ok(()));
        assert!(matches!(busy, Err(Posted::Failed(_))), "{busy:?}");
        assert_eq!(board[0].progress.as_ref().map(|note| note.text.as_str()), Some("进展：加了转义"));
        assert_eq!(board[0].review.as_ref().map(|review| review.verdict.as_str()), Some("fail"));
        // 结论认不出的审查不要。
        assert_eq!(board[1].review, None);
        // 本机先挡掉的：结论、提交、请求号不对，报告为空。
        assert!(matches!(client.review_card("demo", work, &head, "maybe", "x").await, Err(Posted::Failed(_))));
        assert!(matches!(client.review_card("demo", work, "abc", "pass", "x").await, Err(Posted::Failed(_))));
        assert!(matches!(client.review_card("demo", work, &head, "pass", "  ").await, Err(Posted::Refused(_))));
        assert!(matches!(client.card_note("demo", work, "progress", "x", "short").await, Err(Posted::Failed(_))));
        assert!(matches!(client.card_note("demo", work, "chat", "x", "p-0003-abcdef").await, Err(Posted::Failed(_))));
        assert_eq!(Posted::Failed("断线".into()).message(), "断线");
    }

    #[tokio::test]
    async fn card_note_and_review_card_block_sensitive_text_locally_with_zero_http() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let client = client(&listener);
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        let server = tokio::spawn(async move {
            while listener.accept().await.is_ok() {
                seen.fetch_add(1, Ordering::SeqCst);
            }
        });
        let work = "wk-20261204-0100-0007";
        let head = "1".repeat(40);
        let tok_probe = format!("导出用 bvl_{}", "a".repeat(40));
        let pem_probe = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let path_probe = ["读了 /", "home", "/alice/.ssh/id_ed25519"].concat();
        let key_probe = ["发现 sk", "-live-secret-value-12345"].concat();
        let private_probe = ["private-", "repo", " 私有仓路径"].concat();
        for sensitive in [
            path_probe.as_str(),
            tok_probe.as_str(),
            key_probe.as_str(),
            private_probe.as_str(),
            pem_probe.as_str(),
        ] {
            let note = client
                .card_note("demo", work, "progress", sensitive, "p-0009-abcdef")
                .await;
            assert_eq!(
                note,
                Err(Posted::Refused("含本机敏感内容，已留在本地".into())),
                "{sensitive}"
            );
            let review = client
                .review_card("demo", work, &head, "fail", sensitive)
                .await;
            assert_eq!(
                review,
                Err(Posted::Refused("含本机敏感内容，已留在本地".into())),
                "{sensitive}"
            );
        }
        tokio::task::yield_now().await;
        assert_eq!(hits.load(Ordering::SeqCst), 0, "敏感文本不得发往网络");
        server.abort();
    }

    #[tokio::test]
    async fn half_open_sse_and_dropped_poll_resume_with_one_delivery_per_sequence() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(&listener);
        let server = tokio::spawn(async move {
            let (mut socket, headers) = request(&listener).await;
            assert!(headers.starts_with("get /v1/projects/demo/link/events http/1.1"));
            assert!(headers.contains("\r\nlast-event-id: 0\r\n"));
            sse(&mut socket, &[2]).await;
            // The TCP connection stays open while an incomplete SSE record produces no heartbeat.
            socket
                .write_all(b"event: vessel-link\r\nid: 3\r\ndata: [{")
                .await
                .unwrap();
            disconnected(&mut socket).await;

            let (mut lost, headers) = request(&listener).await;
            assert!(headers.starts_with("get /v1/projects/demo/link?after=2&wait=0 "));
            lost.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 180\r\n\r\n[").await.unwrap();
            drop(lost);

            let (mut replacement, headers) = request(&listener).await;
            assert!(headers.starts_with("get /v1/projects/demo/link?after=2&wait=0 "));
            let replay = b"[{\"seq\":2,\"kind\":\"help-offered\",\"reference\":\"fixture\"},{\"seq\":3,\"kind\":\"help-offered\",\"reference\":\"fixture\"}]";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                replay.len()
            );
            replacement.write_all(head.as_bytes()).await.unwrap();
            replacement.write_all(replay).await.unwrap();

            let (mut socket, headers) = request(&listener).await;
            assert!(headers.contains("\r\nlast-event-id: 3\r\n"));
            sse(&mut socket, &[3, 4]).await;
            disconnected(&mut socket).await;
        });

        let mut cursor = LinkCursor::default();
        let mut seen = Vec::new();
        let lost = client
            .stream("demo", cursor.after(), |batch| {
                seen.extend(cursor.consume(batch).iter().map(|event| event.seq));
                true
            })
            .await
            .unwrap_err();
        assert!(lost.contains("心跳超时"), "{lost}");
        assert_eq!(cursor.after(), 2);
        assert!(
            client
                .stream("demo", cursor.after(), |_| panic!(
                    "cooldown cannot deliver events"
                ))
                .await
                .unwrap_err()
                .contains("等待重连")
        );

        assert!(client.poll("demo", cursor.after(), 0).await.is_err());
        let ready = client.link.project("demo", |p| p.poll.next.unwrap());
        let returned = client.poll("demo", cursor.after(), 0).await.unwrap();
        assert!(Instant::now() >= ready);
        assert_eq!(
            returned.iter().map(|event| event.seq).collect::<Vec<_>>(),
            [3]
        );
        seen.extend(cursor.consume(&returned).iter().map(|event| event.seq));
        if let Some(next) = client.link.project("demo", |p| p.stream.next) {
            sleep_until(next).await;
        }
        client
            .stream("demo", cursor.after(), |batch| {
                seen.extend(cursor.consume(batch).iter().map(|event| event.seq));
                false
            })
            .await
            .unwrap();
        assert_eq!(seen, [2, 3, 4]);
        assert_eq!(cursor.after(), 4);
        assert!(
            client
                .link
                .project("demo", |p| p.stream.next.is_none() && p.poll.next.is_none())
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn cancelling_an_idle_stream_closes_the_loopback_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = client(&listener);
        std::sync::Arc::get_mut(&mut client.link)
            .unwrap()
            .timeouts
            .idle = Duration::from_secs(5);
        let (first_tx, first_rx) = oneshot::channel();
        let mut first_tx = Some(first_tx);
        let work = tokio::spawn(async move {
            client
                .stream("demo", 0, move |_| {
                    first_tx.take().unwrap().send(()).unwrap();
                    true
                })
                .await
        });
        let (mut socket, _) = request(&listener).await;
        sse(&mut socket, &[1]).await;
        timeout(Duration::from_secs(3), first_rx)
            .await
            .unwrap()
            .unwrap();
        work.abort();
        assert!(work.await.unwrap_err().is_cancelled());
        disconnected(&mut socket).await;
    }

    #[test]
    fn retry_doubles_caps_and_resets_after_success() {
        let initial = Instant::now();
        for noise in [0, 1, 0x8000_0000, u32::MAX] {
            let mut retry = Retry::default();
            for ms in [250, 500, 1_000, 2_000, 4_000, 8_000, 8_000] {
                retry.schedule(initial, None, noise);
                assert_eq!(retry.delay, Duration::from_millis(ms));
                let (start, width) = if ms == 8_000 {
                    (6_000, 2_000)
                } else {
                    (ms, ms / 4)
                };
                let expected = start + width * u64::from(noise) / u64::from(u32::MAX);
                assert_eq!(
                    retry.next.unwrap() - initial,
                    Duration::from_millis(expected)
                );
            }
            retry.reset();
            assert!(retry.next.is_none());
            retry.schedule(initial, Some(Duration::from_secs(10)), noise);
            assert_eq!(retry.next.unwrap() - initial, Duration::from_secs(10));
        }
        let original = time::OffsetDateTime::from_unix_timestamp(784111777).unwrap();
        assert_eq!(
            retry_after(
                "Sun, 06 Nov 1994 08:49:37 GMT",
                original - time::Duration::seconds(9)
            ),
            Some(Duration::from_secs(9))
        );
        assert_eq!(
            retry_after("9009999999999999999999", original),
            Some(Duration::from_secs(120))
        );
        assert_eq!(retry_after("-1", original), None);
    }

    #[tokio::test]
    async fn honors_retry_after_on_429_502_and_503_on_both_transports() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(&listener);
        let server = tokio::spawn(async move {
            for status in [429, 502, 503, 429, 502, 503] {
                let (mut socket, _) = request(&listener).await;
                let head = format!(
                    "HTTP/1.1 {status} Retry\r\nRetry-After: 10\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                socket.write_all(head.as_bytes()).await.unwrap();
            }
        });
        for status in [429, 502, 503] {
            let project = format!("sse-{status}");
            let started = Instant::now();
            assert!(
                client
                    .stream(&project, 0, |_| false)
                    .await
                    .unwrap_err()
                    .contains(&status.to_string())
            );
            let retry = client.link.project(&project, |p| p.stream.next.unwrap());
            assert!(retry >= started + Duration::from_secs(10));
            assert!(retry <= Instant::now() + Duration::from_secs(10));
            assert!(
                client
                    .stream(&project, 0, |_| false)
                    .await
                    .unwrap_err()
                    .contains("等待重连")
            );
        }
        for status in [429, 502, 503] {
            let project = format!("poll-{status}");
            let started = Instant::now();
            assert!(
                client
                    .poll(&project, 0, 0)
                    .await
                    .unwrap_err()
                    .contains(&status.to_string())
            );
            let retry = client.link.project(&project, |p| p.poll.next.unwrap());
            assert!(retry >= started + Duration::from_secs(10));
            assert!(retry <= Instant::now() + Duration::from_secs(10));
        }
        server.await.unwrap();
        eprintln!(
            "vessel-retry-after codes=429,502,503 checked_transports=sse,poll server_delay_secs=10"
        );
    }

    #[tokio::test]
    async fn server_cooldown_fences_sse_and_poll_for_the_same_project() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(&listener);
        let server = tokio::spawn(async move {
            for path in [
                "/v1/projects/shared-sse/link/events",
                "/v1/projects/shared-poll/link?after=0&wait=0",
            ] {
                let (mut socket, headers) = request(&listener).await;
                assert!(headers.starts_with(&format!("get {path} ")));
                socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 10\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            }
        });
        assert!(
            client
                .stream("shared-sse", 0, |_| false)
                .await
                .unwrap_err()
                .contains("429")
        );
        assert!(
            timeout(Duration::from_millis(40), client.poll("shared-sse", 0, 0))
                .await
                .is_err()
        );
        assert!(
            client
                .poll("shared-poll", 0, 0)
                .await
                .unwrap_err()
                .contains("429")
        );
        assert!(
            client
                .stream("shared-poll", 0, |_| false)
                .await
                .unwrap_err()
                .contains("等待重连")
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn poll_waits_for_a_cooldown_extended_while_it_sleeps() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(&listener);
        let project = "shared-poll";
        let now = Instant::now();
        client.link.project(project, |retry| {
            retry.defer_server(now, Some(Duration::from_millis(200)));
        });

        let poll = client.poll(project, 0, 0);
        tokio::pin!(poll);
        std::future::poll_fn(|cx| {
            assert!(poll.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        client.link.project(project, |retry| {
            retry.defer_server(Instant::now(), Some(Duration::from_secs(10)));
        });

        let observation = Duration::from_millis(600);
        let (result, connection) = tokio::join!(
            timeout(observation, poll),
            timeout(observation, listener.accept()),
        );
        assert!(result.is_err(), "the poll must still be waiting");
        assert!(
            connection.is_err(),
            "the poll connected before the extended cooldown"
        );
    }

    const SSE_HEADERS: &[u8] =
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn malformed_and_stalled_sse_never_advance_a_committed_cursor() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = client(&listener);
        let timeouts = &mut std::sync::Arc::get_mut(&mut client.link).unwrap().timeouts;
        // Leave time for the loopback server to run alongside the native stress tests.
        timeouts.connect = Duration::from_secs(2);
        timeouts.idle = Duration::from_millis(220);
        let (commit_tx, commit_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut bare, _) = request(&listener).await;
            disconnected(&mut bare).await; // TCP connects, HTTP headers never appear.

            let (mut silent, _) = request(&listener).await;
            silent.write_all(SSE_HEADERS).await.unwrap();
            disconnected(&mut silent).await;

            let (mut drip, _) = request(&listener).await;
            drip.write_all(SSE_HEADERS).await.unwrap();
            for &byte in b"event: vessel-link\r\nid: 11\r\n" {
                if drip.write_u8(byte).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
            // The client should already have closed this response before completing its line.
            let _ = drip.read(&mut [0]).await;

            let (mut truncated, _) = request(&listener).await;
            truncated.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n100\r\nevent: vessel-link\r\nid: 11\r\ndata: [").await.unwrap();
            drop(truncated);

            let (mut huge, _) = request(&listener).await;
            huge.write_all(SSE_HEADERS).await.unwrap();
            huge.write_all(&vec![b'x'; MAX_EVENT + 1]).await.unwrap();
            disconnected(&mut huge).await;

            let (mut duplicate, _) = request(&listener).await;
            sse(&mut duplicate, &[11, 11]).await;
            disconnected(&mut duplicate).await;

            let (mut reordered, _) = request(&listener).await;
            sse(&mut reordered, &[12, 11]).await;
            disconnected(&mut reordered).await;

            let (mut reset, headers) = request(&listener).await;
            assert!(headers.contains("\r\nlast-event-id: 10\r\n"));
            sse(&mut reset, &[10, 11]).await;
            commit_rx.await.unwrap();
            reset
                .write_all(b"event: vessel-link\r\nid: 12\r\ndata: [")
                .await
                .unwrap();
            reset.set_zero_linger().unwrap();
            drop(reset);
        });

        for (project, error) in [
            ("no-header", "握手超时"),
            ("silence", "心跳超时"),
            ("drip", "超时"),
            ("chunk-truncated", "已断开"),
            ("large", "超过上限"),
            ("duplicate", "次序"),
            ("reordered", "次序"),
        ] {
            let problem = client
                .stream(project, 10, |_| panic!("partial event advanced the cursor"))
                .await
                .unwrap_err();
            assert!(problem.contains(error), "{project}: {problem}");
        }
        let mut cursor = LinkCursor(10);
        let mut confirmed = Some(commit_tx);
        let mut accepted = Vec::new();
        assert!(
            client
                .stream("reset", 10, |events| {
                    accepted.extend(cursor.consume(events).iter().map(|entry| entry.seq));
                    confirmed.take().unwrap().send(()).unwrap();
                    true
                })
                .await
                .is_err()
        );
        assert_eq!(accepted, [11]);
        assert_eq!(cursor.after(), 11);
        server.await.unwrap();

        let mut parser = Sse::default();
        let first = format!("data: {}\n", "x".repeat(MAX_EVENT / 2 + 5));
        let second = format!("data: {}\n", "y".repeat(MAX_EVENT / 2 + 5));
        assert!(parser.feed(first.as_bytes(), &mut |_| false).unwrap());
        assert!(parser.feed(second.as_bytes(), &mut |_| false).is_err());
        assert!(parser.line.capacity() <= MAX_EVENT);
        assert!(parser.data.capacity() <= MAX_EVENT);
        eprintln!(
            "vessel-sse connect_timeout=1 idle_timeout=1 byte_drip_timeout=1 truncated_chunks=1 oversized_line=1 oversized_event=1 duplicate_id=1 reordered_id=1 reset_after_commit=1 last_committed=11"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn five_hundred_flaps_keep_one_cursor_and_leave_no_live_tasks() {
        const FLAPS: u64 = 500;
        let started = std::time::Instant::now();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(&listener);
        let (ack_tx, mut ack_rx) = tokio::sync::mpsc::unbounded_channel();
        // Keep the virtual clock explicit while the real sockets are in flight.
        let clock_anchor = tokio::spawn(async move {
            loop {
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "loopback traffic stalled"
                );
                tokio::task::yield_now().await;
            }
        });
        let server = tokio::spawn(async move {
            let mut sent = 0;
            // The next dial is intentionally delayed by up to the production retry cap.
            let accept_wait = RETRY_MAX + Duration::from_secs(5);
            for round in 1..=FLAPS {
                let (mut socket, headers) = request_with_wait(&listener, accept_wait).await;
                assert!(headers.contains(&format!("\r\nlast-event-id: {sent}\r\n")));
                if round % 10 == 0 {
                    let next = sent + 1;
                    if sent != 0 {
                        sse(&mut socket, &[sent, next]).await;
                    } else {
                        sse(&mut socket, &[next]).await;
                    }
                    assert_eq!(ack_rx.recv().await, Some(next));
                    sent = next;
                } else {
                    socket.write_all(SSE_HEADERS).await.unwrap();
                    socket
                        .write_all(b"event: vessel-link\r\nid: ")
                        .await
                        .unwrap();
                }
                socket.set_zero_linger().unwrap();
            }
            let (mut socket, headers) = request_with_wait(&listener, accept_wait).await;
            assert!(headers.contains(&format!("\r\nlast-event-id: {sent}\r\n")));
            sse(&mut socket, &[sent, sent + 1]).await;
            disconnected(&mut socket).await;
            FLAPS + 1
        });

        let mut cursor = LinkCursor::default();
        let mut delivered = Vec::new();
        let mut backoff_ms = 0;
        for round in 1..=FLAPS {
            assert!(
                client
                    .stream("flaps", cursor.after(), |batch| {
                        for event in cursor.consume(batch) {
                            delivered.push(event.seq);
                            ack_tx.send(event.seq).unwrap();
                        }
                        true
                    })
                    .await
                    .is_err()
            );
            assert_eq!(cursor.after(), round / 10);
            let now = Instant::now();
            let (next, nominal) = client
                .link
                .project("flaps", |p| (p.stream.next.unwrap(), p.stream.delay));
            let expected = Duration::from_millis(250 * (1u64 << (round - 1).min(5)));
            assert_eq!(nominal, expected);
            let minimum = if nominal == RETRY_MAX {
                nominal - nominal / 4
            } else {
                nominal
            };
            assert!((minimum..=(nominal + nominal / 4).min(RETRY_MAX)).contains(&(next - now)));
            assert!(
                client
                    .stream("flaps", cursor.after(), |_| false)
                    .await
                    .unwrap_err()
                    .contains("等待重连")
            );
            backoff_ms += (next - now).as_millis();
            tokio::time::advance(next - now).await;
        }
        client
            .stream("flaps", cursor.after(), |batch| {
                delivered.extend(cursor.consume(batch).iter().map(|event| event.seq));
                false
            })
            .await
            .unwrap();
        assert_eq!(cursor.after(), FLAPS / 10 + 1);
        assert!(delivered.into_iter().eq(1..=cursor.after()));
        assert_eq!(server.await.unwrap(), FLAPS + 1);
        clock_anchor.abort();
        assert!(clock_anchor.await.unwrap_err().is_cancelled());
        eprintln!(
            "vessel-flaps resets={FLAPS} sockets_closed={} unique_sequences={} missing=0 duplicate=0 fixture_tasks_remaining=0 virtual_retry_ms={backoff_ms} wall_ms={}",
            FLAPS + 1,
            cursor.after(),
            started.elapsed().as_millis()
        );
    }
}
