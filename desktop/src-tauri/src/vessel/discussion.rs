//! 只访问同一项目同一张卡的已共享摘要。追问只由界面明确提交，不携带门卫确认。
use super::{Session, Vessel, git, wire};
use crate::bundle_handover::secrets;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, LazyLock},
    time::Duration,
};

const DENIED: &str = "discussion_denied";
const WAIT: &str = "discussion_unavailable";
const CHANGED: &str = "discussion_changed";
const INVALID: &str = "discussion_invalid";
const GUARD: &str = "discussion_guard";
const MAX_ID: u64 = 9_007_199_254_740_991;

fn sha(value: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, value.as_bytes()))
}

fn hex_id(value: &str, n: usize) -> bool {
    value.len() == n && value.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn shareable(text: &str) -> bool {
    static LOCAL: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(
            r#"(?im-u)(?:[a-z]:[\\/]|\\\\|file:/{2}|(?:^|[\s=+\-:'"\[(])/(?:[^\s/*][^\s/]*/|[a-z0-9_.-]+\b))"#,
        )
        .unwrap()
    });
    !text.trim().is_empty()
        && !wire::private_marker(text)
        && !secrets::contains_credential(text.as_bytes())
        && secrets::redact_text(text) == text
        && !text.contains(char::REPLACEMENT_CHARACTER)
        && !text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        && !LOCAL.is_match(text.as_bytes())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Query {
    Read { offset: u32, thread_id: Option<u64>, source_id: Option<String> },
    Ask { offset: u32, thread_id: u64, target_id: String, target_sha256: String, request_id: String, text: String },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    source_id: String,
    work_id: String,
    kind: String,
    #[serde(deserialize_with = "Option::deserialize")]
    at: Option<u64>,
    summary: String,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Page {
    project_id: String,
    work_id: String,
    thread_id: u64,
    member_id: String,
    sources: Vec<Source>,
    #[serde(deserialize_with = "Option::deserialize")]
    next_offset: Option<u32>,
}

impl Page {
    fn validate(
        &mut self,
        project: &str,
        work: &str,
        member: &str,
        thread: Option<u64>,
        offset: u32,
    ) -> Result<(), String> {
        if self.project_id != project
            || self.work_id != work
            || self.member_id != member
            || !(1..=MAX_ID).contains(&self.thread_id)
            || thread.is_some_and(|id| id != self.thread_id)
            || self.next_offset.is_some_and(|n| offset.checked_add(100) != Some(n))
            || self.sources.len() > 103
        {
            return Err(DENIED.into());
        }
        let mut ids = BTreeSet::new();
        let mut heads = BTreeSet::new();
        for source in &self.sources {
            let kind = source.kind.as_str();
            let relation = match kind {
                "goal" | "receipt" | "handover" => offset == 0 && heads.insert(kind) && source.target_id.is_none(),
                "summary" | "progress" => source.target_id.is_none(),
                "followup" => {
                    source.target_id.as_deref().is_some_and(|id| hex_id(id, 64) && id != source.source_id)
                }
                _ => false,
            };
            if !relation
                || source.work_id != work
                || !ids.insert(&source.source_id)
                || !hex_id(&source.source_id, 64)
                || source.at.map_or(kind != "receipt", |at| !(1..=253402300799).contains(&at))
                || source.summary.chars().count() > 320
                || sha(&source.summary) != source.sha256
            {
                return Err(DENIED.into());
            }
        }
        if self.sources.len() - heads.len() > 100 {
            return Err(DENIED.into());
        }
        self.sources.retain(|source| shareable(&source.summary));
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ack {
    ok: bool,
    message_id: u64,
    source_id: String,
}

fn failure(error: wire::ReplyError) -> String {
    use wire::ReplyError::*;
    match error {
        GuardConfirm { .. } => GUARD,
        Status(code) => match code.as_u16() {
            401 | 403 | 404 => DENIED,
            409 => CHANGED,
            400 | 422 => INVALID,
            _ => WAIT,
        },
        _ => WAIT,
    }
    .into()
}

struct Target<'a> {
    vessel: &'a Vessel,
    session: Arc<Session>,
    project: &'a str,
    work: &'a str,
    route: String,
}

impl Target<'_> {
    fn current(&self) -> Result<(), String> {
        if self.vessel.still(&self.session) {
            let inbox = self.session.inbox.lock();
            if !inbox.auth_expired && !inbox.revoked_projects.contains(self.project) {
                return Ok(());
            }
        }
        Err(DENIED.into())
    }

    async fn authorized(&self) -> Result<(), String> {
        self.current()?;
        let entries = self.vessel.entries(&self.session).await.map_err(|_| WAIT)?;
        self.current()?;
        if !entries.iter().any(|row| row.project_id == self.project) {
            return Err(DENIED.into());
        }
        Ok(())
    }

    // 旧来源被新消息挤到下一页时，按精确来源号继续查找，绝不按摘要或话题猜测。
    async fn read(
        &self,
        mut offset: u32,
        thread: Option<u64>,
        source: Option<&str>,
    ) -> Result<(Page, u32), String> {
        if !offset.is_multiple_of(100)
            || thread.is_some_and(|id| !(1..=MAX_ID).contains(&id))
            || source.is_some_and(|id| thread.is_none() || !hex_id(id, 64))
        {
            return Err(INVALID.into());
        }
        loop {
            self.current()?;
            let request = self
                .session
                .client
                .intel_member(Method::GET, &format!("{}?offset={offset}", self.route))
                .map_err(|_| DENIED)?;
            let mut page: Page = wire::receive_once(request).await.map_err(failure)?;
            self.current()?;
            page.validate(self.project, self.work, &self.session.member, thread, offset)?;
            if source.is_none_or(|id| page.sources.iter().any(|s| s.source_id == id)) {
                return Ok((page, offset));
            }
            offset = page.next_offset.ok_or(CHANGED)?;
        }
    }

    async fn resolve(&self, query: Query) -> Result<Value, String> {
        self.authorized().await?;
        let mut confirmed = Value::Null;
        let (page, offset) = match query {
            Query::Read { offset, thread_id, source_id } => {
                self.read(offset, thread_id, source_id.as_deref()).await?
            }
            Query::Ask { offset, thread_id, target_id, target_sha256, request_id, text } => {
                if !hex_id(&request_id, 32) || !hex_id(&target_sha256, 64) || text.len() > 8192 || !shareable(&text)
                {
                    return Err(INVALID.into());
                }
                let (before, _) = self.read(offset, Some(thread_id), Some(&target_id)).await?;
                if !before.sources.iter().any(|s| s.source_id == target_id && s.sha256 == target_sha256) {
                    return Err(CHANGED.into());
                }
                self.authorized().await?;
                let body = json!({"expected_member":self.session.member,"thread_id":thread_id,"request_id":request_id,
                    "text":text,"target_id":target_id,"target_sha256":target_sha256});
                let request = self.session.client.intel_member(Method::POST, &self.route).map_err(|_| DENIED)?;
                let ack: Ack = wire::receive_once(request.json(&body)).await.map_err(failure)?;
                if !ack.ok || !(1..=MAX_ID).contains(&ack.message_id) || !hex_id(&ack.source_id, 64) {
                    return Err(WAIT.into());
                }
                // 服务端回执很短。回查原卡并按服务端算法核对全文、作者、话题和引用版本，不能只看消息号。
                let (page, position) = self
                    .read(0, Some(thread_id), Some(&ack.source_id))
                    .await
                    .map_err(|code| if code == CHANGED { WAIT.into() } else { code })?;
                let posted = page.sources.iter().find(|s| s.source_id == ack.source_id).ok_or(WAIT)?;
                let revision =
                    json!([thread_id, ack.message_id, self.session.member, null, target_id, target_sha256]);
                let expected =
                    sha(&json!([self.project, self.work, "followup", revision, posted.at, sha(&text)]).to_string());
                if posted.kind != "followup"
                    || posted.target_id.as_ref() != Some(&target_id)
                    || posted.source_id != expected
                    || posted.summary != text.trim().chars().take(320).collect::<String>()
                {
                    return Err(WAIT.into());
                }
                confirmed = json!({"message_id":ack.message_id,"source_id":ack.source_id,
                    "target_id":target_id,"request_id":request_id});
                (page, position)
            }
        };
        self.authorized().await?;
        Ok(json!({"scope":self.session.launch_binding,"project":page.project_id,"work_id":page.work_id,
            "member_id":page.member_id,"thread_id":page.thread_id,"offset":offset,"next_offset":page.next_offset,
            "sources":page.sources,"confirmed":confirmed}))
    }
}

impl Vessel {
    pub async fn card_discussion(
        &self,
        scope: &str,
        project: &str,
        work: &str,
        query: Value,
    ) -> Result<Value, String> {
        let session = self.session().map_err(|_| DENIED)?;
        if scope.is_empty()
            || session.launch_binding != scope
            || wire::project_id(project).is_err()
            || !git::is_work_id(work)
            || !session.client.has_member_token()
            || !git::safe_id(&session.member, 80)
            || wire::private_marker(&session.member)
        {
            return Err(DENIED.into());
        }
        let query: Query = serde_json::from_value(query).map_err(|_| INVALID)?;
        let target = Target {
            vessel: self,
            session,
            project,
            work,
            route: format!("/v1/projects/{project}/cards/{work}/discussion"),
        };
        tokio::time::timeout(Duration::from_secs(30), target.resolve(query)).await.map_err(|_| WAIT)?
    }
}

#[cfg(test)]
#[path = "discussion_tests.rs"]
mod tests;
