//! 本机工作号不唯一。按登录范围、项目、角色找执行记录，所有后续动作只认这一轮的 run_id。
use super::*;

const CHANGED: &str = "成员、设备、项目或执行轮次已变化，请重新打开这张卡";

impl Run {
    pub(super) fn key(&self) -> &str {
        if self.run_id.is_empty() { &self.card.work_id } else { &self.run_id }
    }

    fn matches(&self, session: &Session) -> bool {
        if self.scope != session.launch_binding || self.run_id.is_empty() || self.card.task == Some(false) {
            return false;
        }
        let Some((repo, Some(path))) = session.projects.get(&self.card.project_id) else { return false };
        if repo != &self.card.repo || path != &self.repo { return false; }
        match self.kind {
            Kind::Work => self.card.to_member == session.member,
            Kind::Review => self.review.as_ref().is_some_and(|review|
                review.reviewer == session.member && review.head_sha == self.base &&
                review.reviewer != self.card.to_member),
        }
    }
}

impl Vessel {
    pub(in crate::vessel) fn live_project(&self, project: &str, scope: &str) -> Result<Arc<Session>, String> {
        let session = self.authorized_session(project)?;
        if session.launch_binding != scope || !session.inbox.lock().online.contains(project) {
            return Err(CHANGED.into());
        }
        Ok(session)
    }
}

impl CardBoard {
    pub fn for_vessel(dir: &Path, vessel: Arc<Vessel>) -> Self {
        Self::load_state(dir, Some(vessel))
    }

    pub(super) fn allowed(&self, run: &Run) -> bool {
        let Some(vessel) = &self.vessel else { return cfg!(test) };
        vessel.authorized_session(&run.card.project_id).is_ok_and(|s| {
            let inbox = s.inbox.lock();
            run.matches(&s) && (inbox.online.contains(&run.card.project_id)
                || inbox.interrupted.contains(&run.card.project_id))
        })
    }

    pub(super) fn owned(&self, project: &str, work: &str) -> Option<Run> {
        self.runs.lock().values().filter(|r|
            r.card.project_id == project && r.card.work_id == work && self.allowed(r)
        ).max_by_key(|r| r.execution.round).cloned()
    }

    /// 旧记录只有工作号，无法证明属于哪个设备。保留原件，禁止自动认领或再起一份。
    pub(super) fn new_run_id(&self, help: &Help) -> Result<String, String> {
        if self.runs.lock().values().any(|r| r.scope.is_empty()
            && r.card.project_id == help.project_id && r.card.work_id == help.work_id)
        {
            return Err("本机有未绑定身份的旧卡，请先在原项目核对工作树".into());
        }
        crate::random_token::<16>().map_err(|_| "无法生成执行编号".into())
    }

    pub fn check_action(&self, scope: &str, project: &str, work: &str, run_id: &str) -> Result<(), String> {
        if let Some(vessel) = &self.vessel { vessel.live_project(project, scope)?; }
        self.get(run_id).filter(|r| !r.execution.paused && !scope.is_empty() && r.scope == scope && r.run_id == run_id
            && r.card.project_id == project && r.card.work_id == work)
            .map(|_| ()).ok_or_else(|| CHANGED.into())
    }
}
