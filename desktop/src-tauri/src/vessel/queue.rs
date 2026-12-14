//! 单卡只读入口与各项目的读取范围。任务板窗口缺少一行，不能据此声称卡片不存在。
use super::*;

#[derive(Clone, Debug, Serialize)]
pub(super) struct Source {
    project: String,
    checked_at: Option<i64>,
    available: bool,
    complete: bool,
    reason: Option<String>,
}

impl Inbox {
    pub(super) fn source(&self, id: &str) -> Source {
        let mut s = self.sources.get(id).cloned().unwrap_or_else(|| Source {
            project: id.into(), checked_at: None, available: false, complete: false,
            reason: Some("正在核对待办".into()),
        });
        if !self.online.contains(id) {
            s.available = false;
            s.complete = false;
            s.reason = Some("收件箱未连接，已有结果仅供查看".into());
        }
        let age = s.checked_at.map(|at| time::OffsetDateTime::now_utc().unix_timestamp().saturating_sub(at));
        if s.available && age.is_none_or(|n| !(0..=360).contains(&n)) {
            s.available = false;
            s.complete = false;
            s.reason = Some("上次核实已过期，等项目刷新后再操作".into());
        }
        if self.partial.contains(id) { s.complete = false; }
        if !s.complete && s.reason.is_none() {
            s.reason = Some("仅读取了部分记录，可按工作号查找".into());
        }
        s
    }

    pub(super) fn record_source(&mut self, id: &str, available: bool, complete: bool, reason: Option<String>) -> bool {
        let old = self.sources.get(id);
        let changed = old.is_none_or(|v| (v.available, v.complete, &v.reason) != (available, complete, &reason));
        let checked_at = if available {
            Some(time::OffsetDateTime::now_utc().unix_timestamp())
        } else { old.and_then(|s| s.checked_at) };
        self.sources.insert(id.into(), Source {
            project: id.into(), available, complete, checked_at, reason,
        });
        changed
    }
}

impl Session {
    pub(super) fn mark_online(&self, project: &str, complete: bool) -> bool {
        let mut inbox = self.inbox.lock();
        if inbox.auth_expired || inbox.revoked_projects.contains(project) { return false; }
        let changed = if complete { inbox.partial.remove(project) } else { inbox.partial.insert(project.into()) };
        inbox.online.insert(project.into()) || changed
    }

    pub(super) fn schedule(&self, project: &str) {
        if self.projects.contains_key(project) && self.inbox.lock().dirty.insert(project.to_owned()) {
            self.team_now.notify_one();
        }
    }

    pub(super) fn take_projects(&self, all: bool) -> BTreeSet<String> {
        let mut inbox = self.inbox.lock();
        let mut ids = std::mem::take(&mut inbox.dirty);
        if all { ids.extend(self.projects.keys().cloned()); }
        ids.retain(|id| !inbox.auth_expired && !inbox.revoked_projects.contains(id));
        ids
    }
}

#[derive(Serialize)]
pub struct TaskLookup {
    project: String,
    work_id: String,
    goal: String,
    from_member: String,
    to_member: String,
    stage: String,
    task: Option<bool>,
    progress: Option<wire::BoardProgress>,
    head_sha: Option<String>,
    merged: Option<bool>,
}

impl Vessel {
    pub async fn task_lookup(&self, project: &str, work: &str, scope: &str) -> Result<TaskLookup, String> {
        let unavailable = "该卡不可查看，请检查项目、工作号及授权";
        let session = self.dispatch_session(project, scope).await.map_err(|_| unavailable)?;
        let row = session.client.find_card(project, work).await.map_err(|_| unavailable)?;
        let card = row.card.help;
        let task = if session.client.has_member_token() && card.task != Some(false) {
            session.client.task_for_work(project, work).await.ok().and_then(|pod|
                wire::board_tasks(&pod).into_iter().find(|t| t.work_id == work && t.worker == card.to_member))
        } else { None };
        if !self.entries(&session).await?.iter().any(|p| p.project_id == project && p.repo == card.repo) {
            return Err(unavailable.into());
        }
        Ok(TaskLookup {
            project: project.into(), work_id: work.into(), goal: card.goal,
            from_member: row.from_member, to_member: card.to_member, stage: row.stage,
            task: card.task.or_else(|| task.is_some().then_some(true)), progress: row.progress,
            head_sha: task.as_ref().map(|t| t.head_sha.clone()).filter(|h| git::sha(h)),
            merged: task.map(|t| t.merged),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_stale_source_preserves_its_time_and_does_not_disable_the_other_project() {
        let mut inbox = Inbox::default();
        for project in ["alpha", "beta"] {
            inbox.online.insert(project.into());
            assert!(inbox.record_source(project, true, true, None));
            assert!(!inbox.record_source(project, true, true, None));
        }
        let before = inbox.source("alpha").checked_at;
        inbox.record_source("alpha", false, false, Some("超时".into()));
        assert_eq!(inbox.source("alpha").checked_at, before);
        assert!(!inbox.source("alpha").available);
        assert!(inbox.source("beta").available);
        assert!(inbox.source("beta").complete);
        inbox.partial.insert("beta".into());
        assert!(!inbox.source("beta").complete);
        assert!(inbox.source("beta").available);
    }
}
