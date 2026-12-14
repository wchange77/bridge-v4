//! 同级子任务只由本轮主卡在明确提交上拆出。归集只认舰艇上的有效交回。
use super::*;
use super::super::{CardState, projects};
use serde_json::json;

const CHANGED: &str = "主卡版本、轮次或权限已变化，请在原卡重新核对";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status,
    Lookup { request_id: String },
    Create {
        request_id: String,
        round: u64,
        head_sha: String,
        goal: String,
        to_member: String,
        paths: Vec<String>,
        depends_on: Vec<String>,
        required: bool,
    },
}

impl CardBoard {
    pub async fn card_children(&self, vessel: &Vessel, scope: &str, project: &str, work: &str, id: &str,
        query: Value) -> Result<Value, String> {
        let req = serde_json::from_value::<Request>(query).map_err(|_| "子任务参数无效")?;
        let session = vessel.authorized_session(project)?;
        self.check_action(scope, project, work, id)?;
        if session.launch_binding != scope { return Err(CHANGED.into()); }
        let _lane = if matches!(&req, Request::Create { .. }) { Some(self.lane(id)?) } else { None };
        let run = self.get(id).ok_or(MISSING)?;
        if run.kind != Kind::Work || run.card.task != Some(true) || !session.kernel_card(&run.card)
            || run.execution.paused || session.authorized_project(&run.card) != Some(&run.repo)
        { return Err(CHANGED.into()); }
        let client = &session.client;
        let current = || {
            if !vessel.still(&session) { return Err(CHANGED.to_owned()); }
            self.check_action(scope, project, work, id)
        };
        let receipt = |card: wire::HelpCard| async move {
            let row = client.find_card(project, &card.help.work_id).await?;
            current()?;
            let parent = row.parent.filter(|link| link.work_id == work).ok_or(CHANGED)?;
            if row.card.help != card.help { return Err(CHANGED.to_owned()); }
            Ok::<_,String>((parent, row.card))
        };
        if let Request::Lookup { request_id } = &req {
            let Some(card) = client.lookup_request(project,request_id).await? else { current()?; return Ok(Value::Null) };
            let (_, card) = receipt(card).await?;
            return Ok(json!(super::super::CardReceipt::from(card)));
        }
        let row = client.find_card(project,work).await?;
        if row.card.help != run.card { return Err(CHANGED.into()); }
        let mut recipients = Vec::new();
        let mut blocked = None;
        let mut pin = None;
        if row.parent.is_none() && row.card.status == CardState::Accepted && run.launched
            && !matches!(run.phase, Phase::Returning | Phase::Returned | Phase::Merged) {
            let state = client.execution(&run.card, None).await?;
            if state.can_write && state.phase == "active" && state.round == run.execution.round
                && state.device == run.execution.device && state.base_sha == run.base {
                match projects::recipients(&session, project, &run.card.repo).await {
                    Ok(list) => { recipients = list; pin = Some((state.round,state.head_sha)); }
                    Err(err) => blocked = Some(err),
                }
            } else {
                blocked = Some("当前设备没有稳定的主卡执行权，不能继续拆分".into());
            }
        }
        current()?;
        match req {
            Request::Status => Ok(json!({
                "scope":scope, "project":project, "work_id":work, "run_id":id, "member":session.member,
                "parent":row.parent, "phase":row.phase, "children":row.children,
                "round":pin.as_ref().map(|p| p.0), "head_sha":pin.as_ref().map(|p| &p.1),
                "recipients":recipients, "blocked":blocked
            })),
            Request::Create { request_id, round, head_sha, goal, to_member, paths, depends_on, required } => {
                if !recipients.contains(&to_member) || pin.as_ref() != Some(&(round, head_sha.clone()))
                    || depends_on.iter().any(|d| !row.children.iter().any(|c| &c.work_id == d))
                { return Err(CHANGED.into()); }
                let link = wire::ParentLink { work_id:work.into(), round, head_sha, paths, depends_on, required, agent:"codex".into() };
                // 子任务沿用主卡已锁定的验收命令，工作区范围由舰艇再次检查。
                let check = validate_criteria(&run.card.criteria, None)?;
                let card = client.create_linked_card(project, &goal, Some(&to_member), Some(check), &request_id, Some(&link)).await?;
                let (bound, card) = receipt(card).await?;
                if bound != link { return Err(CHANGED.into()); }
                session.schedule(project);
                Ok(json!(super::super::CardReceipt::from(card)))
            }
            Request::Lookup {..} => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{WORK, repo, run};

    #[tokio::test]
    async fn child_may_not_pass_or_run_tests_outside_assigned_paths() {
        let (dir, base) = repo();
        let mut child = run(WORK, dir.path(), &base, Phase::Verifying);
        child.execution.paths = vec!["src".into()];
        std::fs::write(dir.path().join("outside.txt"), "not mine").unwrap();
        let (phase, reason) = verify_run(&child).await.unwrap_err();
        assert_eq!(phase, Phase::Failed);
        assert!(reason.contains("范围"));
        child.execution.paths = vec!["outside.txt".into()];
        assert!(verify_run(&child).await.unwrap().passed);
    }

    #[test]
    fn child_requires_exact_parent_and_fixed_executor() {
        let mut link = wire::ParentLink { work_id:WORK.into(), round:1, head_sha:"a".repeat(40),
            paths: vec!["src/界面".into()], depends_on:vec![], required:true, agent:"codex".into() };
        assert!(link.valid());
        for path in ["../other","/root",".git/config","src\\file","src/","..","lib//file"] {
            link.paths[0]=path.into();
            assert!(!link.valid());
        }
        link.paths[0]="tests".into();
        link.agent = "other".into();
        assert!(!link.valid());
        link.agent = "codex".into();
        link.round = 0;
        assert!(!link.valid());
        assert!(serde_json::from_value::<Request>(json!({"action":"create","request_id":"request-01",
            "agent":"other","paths":["src"],"round":1,"head_sha":"a".repeat(40),"goal":"test",
            "to_member":"alice","depends_on":[],"required":true})).is_err());
    }
}
