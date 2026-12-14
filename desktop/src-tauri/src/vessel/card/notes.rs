//! 共享进展的发送记录与最近五句分开。出站前先落盘，崩溃后只查回执。
use super::*;
use crate::vessel_client::Posted;
use serde_json::json;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Outgoing {
    note: Note,
    summary: bool,
    request: String,
    round: u64,
    #[serde(default)]
    after: i64,
}

fn sha(text: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, text.as_bytes()))
}

impl Outgoing {
    fn new(run: &Run, note: Note, summary: bool) -> Self {
        let round = run.execution.round;
        let request = sha(&json!([
            run.scope, run.key(), run.card.project_id, run.card.work_id, round, summary, note.at, note.text
        ]).to_string());
        Self { note, summary, request, round, after: 0 }
    }

    fn kind(&self) -> &'static str {
        if self.summary { "summary" } else { "progress" }
    }

    fn matches(&self, note: &Note, summary: bool) -> bool {
        self.summary == summary && note.text == self.note.text && self.note.at == note.at
    }

    fn verified(&self, row: &Value, card: &Help, member: &str) -> bool {
        row["project_id"] == card.project_id && row["work_id"] == card.work_id
            && row["author"] == member && row["kind"] == self.kind()
            && row["request_id"] == self.request
            && row["text_sha256"] == sha(self.note.text.trim())
            && row["thread_id"].as_u64().is_some_and(|n| n > 0)
            && row["message_id"].as_u64().is_some_and(|n| n > 0)
            && row["source_id"].as_str().is_some_and(|id| id.len() == 64 && git::sha(id))
            && if self.round == 0 { row.get("round").is_some_and(Value::is_null) }
               else { row["round"].as_u64() == Some(self.round) }
    }
}

impl Run {
    pub(super) fn queue_note(&mut self, note: &Note, summary: bool) -> Result<(), &'static str> {
        if note.team != Share::Pending { return Ok(()); }
        let item = Outgoing::new(self, note.clone(), summary);
        if self.outbox.iter().any(|old| old.request == item.request) { return Ok(()); }
        // 单卡断线期间最多积压 24 句，留最后一格给验收说明，不挤掉未发消息。
        if self.outbox.len() >= 23 + usize::from(summary) {
            return Err("这张卡的待发消息已满，请在舰桥核对连接后再试");
        }
        self.outbox.push(item);
        Ok(())
    }

    // 旧版本的 pending 可能已发出。保留原请求号，只核对，从不把它当成一条新进度。
    fn outgoing(&self) -> Vec<Outgoing> {
        let mut rows = self.outbox.clone();
        for (note, summary) in self.progress.iter().map(|n| (n,false)).chain(self.summary.iter().map(|n| (n,true))) {
            if !note.team.unsettled() || rows.iter().any(|row| row.matches(note,summary)) { continue; }
            let mut old = Outgoing::new(self, note.clone(), summary);
            old.note.team = Share::Checking;
            old.request = format!("{}-{}-{}-{}", &old.kind()[..1], self.card.work_id, note.at, review::short_hash(&note.text));
            rows.push(old);
        }
        rows
    }

    pub(super) fn unsettled_notes(&self) -> bool {
        !self.outbox.is_empty() || self.progress.iter().chain(self.summary.iter()).any(|n| n.team.unsettled())
    }

    fn record_note(&mut self, mut item: Outgoing, state: Share, after: i64) {
        for (note, summary) in self.progress.iter_mut().map(|n| (n,false)).chain(self.summary.iter_mut().map(|n| (n,true))) {
            if note.team.unsettled() && item.matches(note,summary) { note.team = state; }
        }
        self.outbox.retain(|old| old.request != item.request);
        if state.unsettled() {
            item.note.team = state;
            item.after = after;
            self.outbox.push(item);
        }
    }
}

impl Share {
    fn unsettled(self) -> bool {
        matches!(self, Self::Pending | Self::Checking)
    }
}

impl CardBoard {
    pub async fn post_notes(&self, vessel: &Vessel) -> bool {
        let Ok(session) = vessel.session() else { return false };
        let at = now();
        let mut work = Vec::new();
        for run in self.runs.lock().values() {
            if run.kind != Kind::Work || !self.allowed(run) || !session.kernel_card(&run.card) || !run.unsettled_notes() { continue; }
            for row in run.outgoing() {
                if row.after <= at {
                    work.push((row.note.at,run.key().to_owned(),row.request));
                }
            }
        }
        // 同一秒内保持工具的原始提交顺序，避免说明抢在最后一条进展之前。
        work.sort_by_key(|row| row.0);
        let mut changed = false;
        let mut attempts = 0;
        for (_, key, request) in work {
            if attempts == 8 || !vessel.still(&session) { break; }
            let (card, row, client) = {
                let Ok(_lane) = self.lane(&key) else { continue };
                let Some(mut run) = self.get(&key) else { continue };
                let Ok(current) = vessel.authorized_session(&run.card.project_id) else { continue };
                if !Arc::ptr_eq(&session,&current) { break; }
                let Some(item) = run.outgoing().into_iter().find(|r| r.request == request && r.after <= at) else { continue };
                let Ok(client) = run.writer(&session) else { continue };
                if item.round != run.execution.round || !session.kernel_card(&run.card) {
                    run.record_note(item,Share::Unconfirmed,0);
                    changed |= self.store(&run).is_ok();
                    continue;
                }
                run.record_note(item.clone(),Share::Checking,at + RETRY_SECS);
                if self.store(&run).is_err() { continue; }
                changed |= item.note.team == Share::Pending;
                (run.card,item,client)
            };
            attempts += 1;
            let project = &card.project_id;
            let work = &card.work_id;
            let status = if row.note.team == Share::Pending {
                match client.card_note(project,work,row.kind(),&row.note.text,&request).await {
                    Ok(()) => Some(Share::Posted),
                    Err(Posted::Refused(_)) => Some(Share::Kept),
                    Err(Posted::Failed(_)) => None,
                }
            } else { None };
            if !vessel.still(&session) { break; }
            if vessel.authorized_session(project).is_err() { continue; }
            let status = match status {
                Some(status) => status,
                None => match client.note_receipt(project,work,&request).await {
                    Ok(receipt) if row.verified(&receipt,&card,&session.member) => Share::Posted,
                    Ok(_) | Err(wire::ReplyError::Status(reqwest::StatusCode::NOT_FOUND)) => Share::Unconfirmed,
                    Err(_) => continue,
                },
            };
            if !vessel.still(&session) || vessel.authorized_session(project).is_err() { break; }
            let Ok(_lane) = self.lane(&key) else { continue };
            let Some(mut run) = self.get(&key) else { continue };
            if !run.outbox.iter().any(|r| r.request == request && r.note.team == Share::Checking) { continue; }
            run.record_note(row,status,0);
            changed |= self.store(&run).is_ok();
        }
        changed
    }
}
