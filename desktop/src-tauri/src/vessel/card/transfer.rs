//! 先拉到同一提交，再由原机停写交出。新机仅用自己的新轮次、新启动记录。
use super::*;
use super::super::projects::{clean_branch, gate_url, run as gate};
use serde_json::json;
use wire::ExecutionInfo;

const MOVED: &str = "执行设备、工作树或提交已变化，请刷新交接状态";
const STOP: &str = "请先停止原任务，处理待答、许可和未送达进度，再确认停写";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: String,
    seen: Option<Value>,
    #[serde(default)]
    stopped: bool,
}

fn source_ok(run: &Run, state: &ExecutionInfo) -> bool {
    run.kind == Kind::Work && run.launched && run.card.work_id == state.work_id
        && run.card.project_id == state.project_id && run.card.to_member == state.member
        && run.execution.round == state.round && run.execution.device == state.device
        && state.owner_device == state.device && run.base == state.base_sha
}

fn stopped(run: &Run, rows: &[AgentRow], path: &Path) -> Result<(), String> {
    if rows.len() >= 200 || orca::agent_for(rows, run.worktree_id.as_deref(), path).is_some()
        || run.asks.iter().any(Ask::open) || run.execution.permission || undelivered(run)
        || run.unsettled_notes()
        || run.step.is_some() || run.receipt
        || !matches!(run.phase, Phase::Waiting | Phase::Working | Phase::Failed | Phase::Ready | Phase::Broken)
    { return Err(STOP.into()); }
    Ok(())
}

/// 拉取只写对象库。既不切分支，也不更新用户工作区或 FETCH_HEAD。
async fn preload(repo: &Path, remote: &str, branch: &str, base: &str, head: &str) -> Result<(), String> {
    if !wire::branch(branch) || !git::sha(base) || !git::sha(head) { return Err(MOVED.into()); }
    clean_branch(repo, remote).await?;
    let reference = format!("refs/heads/{branch}");
    let tip = gate(repo, &["ls-remote", "--exit-code", "--refs", "--", remote, &reference], MOVED).await?;
    let tip = tip.trim_end().strip_suffix(&format!("\t{reference}")).filter(|s| git::sha(s)).ok_or(MOVED)?;
    if head != base && tip != head { return Err(MOVED.into()); }
    gate(repo, &["fetch", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules",
        "--", remote, &reference], "指定提交未能拉取").await?;
    if git::resolve(repo, head).await? != head || git::resolve(repo, tip).await? != tip
        || head != base && !git::ancestor(repo, base, head).await
        || head != tip && !git::ancestor(repo, head, tip).await
    { return Err("提交与原任务基线不符，未接手".into()); }
    clean_branch(repo, remote).await?;
    Ok(())
}

async fn publish(repo: &Path, path: &Path, remote: &str, branch: &str, base: &str, commit: &str) -> Result<(), String> {
    if !branch.starts_with("handback/") || !wire::branch(branch)
        || gate(repo, &["remote", "get-url", "--push", "--all", "origin"], MOVED).await? != remote
        || gate(repo, &["remote", "get-url", "--all", "origin"], MOVED).await? != remote
    { return Err("项目不是从当前舰艇门卫拉取的，未推送".into()); }
    scan_push_objects(path, base, commit).await?;
    pow::require_head(path, commit).await?;
    gate(repo, &["push", "--no-verify", "--no-follow-tags", "--recurse-submodules=no",
        "--", remote, &format!("{commit}:refs/heads/{branch}")], "交接提交未推送，保留本机执行权").await?;
    Ok(())
}

fn validate_change(req: &Request, seen: &Value, state: &ExecutionInfo, local: Option<&Run>) -> Result<(), String> {
    if req.seen.as_ref() != Some(seen) { return Err(MOVED.into()); }
    let owner = state.device == state.owner_device;
    let this = local.is_some_and(|r| source_ok(r, state));
    let target = state.target_device.as_ref() == Some(&state.device);
    let fresh = state.target_sha.as_ref() == Some(&state.head_sha);
    let paused = local.is_some_and(|r| r.execution.paused);
    let valid = match req.action.as_str() {
        "prepare" => !owner && state.phase == "active",
        "claim" => !owner && state.phase == "released" && target && fresh,
        "cancel" => this && matches!(state.phase.as_str(), "released" | "prepared"),
        "resume" => this && paused && state.can_write && state.phase == "active",
        "recover" => owner && !this && state.round > 1 && state.can_write && state.phase == "active",
        "retry" => this && paused && state.phase == "failed",
        "release" => this && state.can_write && state.phase == "prepared" && fresh && req.stopped,
        "publish" | "fail" => this && state.can_write && state.phase == "active" && !paused && req.stopped,
        _ => false,
    };
    if !valid { return Err("当前设备或轮次不能执行此操作，请核对停写和交接状态".into()); }
    Ok(())
}

impl CardBoard {
    pub async fn card_execution(&self, vessel: &Vessel, desk: &Desk, scope: &str, project: &str,
        work: &str, query: Value) -> Result<Value, String> {
        let req: Request = serde_json::from_value(query).map_err(|_| "交接参数无效")?;
        let session = vessel.authorized_session(project)?;
        let client = &session.client;
        if session.launch_binding != scope || !client.has_member_token() { return Err(MOVED.into()); }
        let _starting = self.lane(&format!("start:{project}:{work}"))?;
        let id = self.owned(project, work).map(|r| r.run_id);
        let _lane = id.as_deref().map(|key| self.lane(key)).transpose()?;
        let mut current = id.as_deref().and_then(|key| self.get(key));
        let row = client.find_card(project, work).await?;
        let help = row.card.help;
        if row.card.status != super::super::CardState::Accepted || help.task != Some(true)
            || !session.kernel_card(&help) || current.as_ref().is_some_and(|r| r.kind != Kind::Work || r.card != help)
        { return Err("仅能交接本人已接单、尚未交回的工程任务".into()); }
        let path = session.authorized_project(&help).ok_or("请先在本机拉取和绑定该项目")?;
        let who = client.whoami().await?;
        let state = client.execution(&help, None).await?;
        if who.member != session.member || client.help_binding(&who) != scope
            || who.device != state.device || !vessel.still(&session)
        { return Err(MOVED.into()); }
        let local = current.as_ref().filter(|r| source_ok(r, &state));
        let tree = match local {
            Some(r) if r.worktree.is_some() => self.original_worktree(r.key()).await.ok(),
            _ => None,
        };
        let local_sha = match tree.as_ref() {
            Some(dir) => git::resolve(dir,"HEAD").await.ok(),
            None => None,
        };
        let snapshot = json!({"child":row.parent.is_some(),"state":state,"local_sha":local_sha,"local_id":local.map(Run::key),
            "paused":local.is_some_and(|r| r.execution.paused)});
        if !vessel.still(&session) { return Err(MOVED.into()); }
        if req.action == "status" { return Ok(snapshot); }
        validate_change(&req, &snapshot, &state, current.as_ref())?;
        if matches!(req.action.as_str(), "fail" | "retry") && row.parent.is_none() {
            return Err("只能对同级子任务报告失败或重新排队".into());
        }
        let remote = gate_url(&session, &help.repo)?;
        let round = state.round;
        let head = &state.head_sha;
        let action = req.action.as_str();
        if matches!(action, "prepare" | "claim" | "recover" | "retry") {
            self.refuse_when_spent("codex")?;
            desk.orca.card_ready(desk.state_dir(), "codex").await?;
            let repo = git::project_root(path).await?;
            let locked = locked_task(&session, &help).await?;
            if locked.base != state.base_sha { return Err(MOVED.into()); }
            let branch = if head == &locked.base { locked.default_ref.strip_prefix("refs/heads/").ok_or(MOVED)? }
                else { &help.branch };
            preload(&repo, &remote, branch, &locked.base, head).await?;
            if !vessel.still(&session) || client.execution(&help, None).await? != state {
                return Err(MOVED.into());
            }
            if let Some(r) = current.as_mut().filter(|r| !r.execution.paused) {
                if r.launched || r.execution.dispatched || r.worktree.is_some() { return Err(MOVED.into()); }
                r.execution.paused = true;
                self.store(r)?;
            }
            let new_id = self.new_run_id(&help)?;
            let _new = self.lane(&new_id)?;
            let next = if action == "recover" { round } else { round + 1 };
            let mut claim = LaunchRecord::open(&desk.help_launch_dir().join(format!("round-{next}")), &help, scope)?;
            let key = claim.key().to_owned();
            let mut body = json!({"action":action,"round":round,"head_sha":head,"launch_key":key});
            if action == "claim" { body["transfer_id"] = json!(state.transfer_id); }
            if !vessel.still(&session) { return Err(MOVED.into()); }
            if action == "prepare" {
                let ok = client.execution(&help, Some(body)).await?;
                if ok.target_device.as_ref() != Some(&who.device) || ok.target_sha.as_ref() != Some(head)
                    || ok.phase != "prepared" || ok.round != round { return Err(MOVED.into()); }
                return Ok(Value::Null);
            }
            let ok = if action == "recover" { state.clone() } else { client.execution(&help, Some(body)).await? };
            if !ok.can_write || ok.round != next || ok.head_sha != *head || ok.owner_device != who.device
                || ok.phase != "active" || !vessel.still(&session) { return Err(MOVED.into()); }
            // 回执丢失时也须用本机原记录再次核实同一把启动钥匙，绝不凭设备名接管。
            client.for_execution(next, Some(&key))?.launch_worker(&help, &key).await?;
            let mut run = Run::worker(&session, new_id, help, repo, locked.base, "codex");
            run.execution = Execution { accepted: true, device: who.device, round: next,
                round_base: Some(head.clone()), ..Execution::default() };
            run.launched = true;
            run.launch_key = Some(key);
            self.store(&run)?;
            claim.consume()?;
            self.launch(vessel, desk, &session, run).await?;
            return Ok(Value::Null);
        }

        let mut run = current.ok_or(MOVED)?;
        if action == "cancel" {
            let ok = client.execution(&help, Some(json!({"action":action,"round":round,"head_sha":state.target_sha,
                "transfer_id":state.transfer_id,"target_device":state.target_device}))).await?;
            if !ok.can_write || ok.phase != "active" || !source_ok(&run,&ok) { return Err(MOVED.into()); }
            // 已经停写的原端不自动复工。再点恢复时重核执行权。
            return Ok(Value::Null);
        }
        let tree = tree.ok_or("未找到原工作树，未变更执行权")?;
        let commit = local_sha.as_deref().ok_or(MOVED)?;
        // 报失败只停写并保留旧工作树，不推送、丢弃或重置本机尚未完成的改动。
        if action != "fail" { pow::require_head(&tree, commit).await?; }
        if action == "resume" {
            if client.execution(&help, None).await? != state || !vessel.still(&session) { return Err(MOVED.into()); }
            run.execution.paused = false;
            run.note = Some("已撤回交接，原工作树保留，请在 Orca 核对后继续".into());
            self.store(&run)?;
            self.arm(&run);
            return Ok(Value::Null);
        }
        stopped(&run, &desk.orca.agents(desk.state_dir()).await?, &tree)?;
        if !vessel.still(&session) { return Err(MOVED.into()); }
        if action == "publish" {
            publish(&run.repo, &tree, &remote, &help.branch, head, commit).await?;
            if client.execution(&help, None).await?.head_sha != commit { return Err(MOVED.into()); }
            return Ok(Value::Null);
        }
        if action != "fail" && commit != head { return Err("请先把当前提交存入交接分支，再由新机申请接手".into()); }
        let mut body = json!({"action":action,"round":round,"head_sha":head,"stopped":true});
        if action == "release" {
            body["transfer_id"] = json!(state.transfer_id);
            body["target_device"] = json!(state.target_device);
            body["clean"] = json!(true);
        }
        // 掉线也不自动复工。即便在响应回来之前崩溃，原端重启仍然只读。
        run.execution.paused = true;
        run.approval = None;
        run.merge_approval = None;
        run.include_merge = false;
        run.note = Some("本机已停写，请核对执行设备和轮次".into());
        self.store(&run)?;
        self.keys.lock().remove(run.key());
        if action != "fail" { pow::require_head(&tree, head).await?; }
        if !vessel.still(&session) { return Err(MOVED.into()); }
        let ok = client.execution(&help, Some(body)).await?;
        if ok.round != round || ok.can_write || ok.phase != (if action=="fail" { "failed" } else { "released" })
        { return Err(MOVED.into()); }
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{WORK, git, repo, row, run};

    fn first(base: &str) -> ExecutionInfo {
        ExecutionInfo { project_id: "alpha".into(), work_id: WORK.into(), member: "alice".into(),
            role:"worker".into(),device:"old".into(),owner_device:"old".into(),round:1,phase:"active".into(),
            base_sha:base.into(),head_sha:base.into(),target_device:None,target_sha:None,transfer_id:None,
            can_write:true,updated_at:10 }
    }

    #[test]
    fn transfer_needs_original_stop_and_exact_target() {
        let base="c".repeat(40);
        let dir = tempfile::tempdir().unwrap();
        let mut source = run(WORK, dir.path(), &base, Phase::Waiting);
        source.execution.round=1;
        source.execution.device="old".into();
        let mut s = first(&base);
        let seen = json!({"a":1});
        let can = |action:&str,stopped:bool,state:&ExecutionInfo,local:Option<&Run>| {
            validate_change(&Request{action:action.into(),seen:Some(seen.clone()),stopped},&seen,state,local).is_ok()
        };
        assert!(!can("prepare",false,&s,Some(&source)));
        assert!(!can("claim",true,&s,None));
        s.device="new".into(); s.can_write=false;
        assert!(can("prepare",false,&s,None));
        s.phase="prepared".into(); s.target_device=Some("new".into()); s.target_sha=Some(base.clone());
        s.transfer_id=Some("b".repeat(32));
        assert!(!can("claim",true,&s,None)); // 原机失联不能强行接管
        s.device="old".into(); s.can_write=true;
        assert!(!can("release",false,&s,Some(&source)));
        assert!(can("release",true,&s,Some(&source)));
        assert!(can("cancel",false,&s,Some(&source)));
        assert!(validate_change(&Request{action:"release".into(),seen:Some(json!({"a":2})),stopped:true},
            &seen,&s,Some(&source)).is_err());
        s.phase="released".into(); s.can_write=false; s.device="other".into();
        assert!(!can("claim",true,&s,None));
        s.device="new".into();
        assert!(can("claim",false,&s,None));
        s.head_sha="a".repeat(40);
        assert!(!can("claim",false,&s,None));
    }

    #[test]
    fn transfer_pause_survives_restart_and_consumes_no_other_device_permission() {
        let (dir,base)=repo();
        let mut source = run(WORK, dir.path(), &base, Phase::Waiting);
        let data=tempfile::tempdir().unwrap();
        source.scope="d".repeat(64); source.run_id="a".repeat(32);
        source.execution.round=1; source.execution.device="old".into();
        assert!(stopped(&source,&[],dir.path()).is_ok());
        for phase in ["working","done","unknown","waiting"] {
            assert!(stopped(&source,&[row(dir.path(),phase,20,None)],dir.path()).is_err());
        }
        source.execution.permission=true;
        assert!(stopped(&source,&[],dir.path()).is_err());
        source.execution.permission=false; source.execution.paused=true;
        CardBoard::open(data.path()).store(&source).unwrap();
        let board=CardBoard::open(data.path());
        assert!(board.views()[0].paused);
        assert!(board.check_action(&source.scope,"alpha",WORK,&source.run_id).is_err());
        let mut next=source.clone();
        next.run_id="b".repeat(32); next.execution.round=3; next.execution.paused=false;
        board.store(&next).unwrap();
        assert_eq!(board.views().len(),1);
        assert_eq!(board.views()[0].round,3);
        assert_eq!(board.owned("alpha",WORK).unwrap().run_id,next.run_id);
        assert!(board.check_action(&source.scope,"alpha",WORK,&source.run_id).is_err());
    }

    #[tokio::test]
    async fn transfer_preloads_verified_git_object_without_touching_work_or_switching() {
        let (src,base)=repo();
        let origin=tempfile::tempdir().unwrap();
        let url=reqwest::Url::from_directory_path(origin.path()).unwrap().to_string();
        git(origin.path(), &["init","-q","--bare","-b","work"]);
        git(src.path(), &["remote","add","origin",&url]);
        git(src.path(), &["push","-qu","origin","work"]);
        let dst=tempfile::tempdir().unwrap();
        gate(dst.path(), &["clone","--quiet","--no-recurse-submodules","--",&url,"."], MOVED).await.unwrap();
        preload(dst.path(),&url,"work",&base,&base).await.unwrap();
        std::fs::write(src.path().join("added.txt"),"checkpoint").unwrap();
        git(src.path(), &["add","added.txt"]); git(src.path(), &["commit","-qm","next"]);
        let head=git(src.path(), &["rev-parse","HEAD"]);
        let branch=format!("handback/alice/{WORK}");
        assert!(preload(dst.path(),&url,&branch,&base,&head).await.is_err());
        publish(src.path(),src.path(),&url,&branch,&base,&head).await.unwrap();
        std::fs::write(dst.path().join("local.txt"),"do not lose").unwrap();
        assert!(preload(dst.path(),&url,&branch,&base,&head).await.is_err());
        assert_eq!(std::fs::read(dst.path().join("local.txt")).unwrap(),b"do not lose");
        let clean=tempfile::tempdir().unwrap();
        gate(clean.path(), &["clone","--quiet","--no-recurse-submodules","--",&url,"."], MOVED).await.unwrap();
        let newfile=src.path().join("added.txt");
        std::fs::write(&newfile,"later").unwrap();
        assert!(publish(src.path(),src.path(),&url,&branch,&base,&head).await.is_err());
        git(src.path(), &["commit","-qam","later"]);
        let last=git(src.path(), &["rev-parse","HEAD"]);
        publish(src.path(),src.path(),&url,&branch,&head,&last).await.unwrap();
        assert!(preload(clean.path(),&url,&branch,&base,&head).await.is_err());
        assert!(preload(clean.path(),&url,"../invalid",&base,&last).await.is_err());
        preload(clean.path(),&url,&branch,&base,&last).await.unwrap();
        assert_eq!(git(clean.path(), &["rev-parse","HEAD"]),base);
        assert_eq!(git(clean.path(), &["rev-parse","--abbrev-ref","HEAD"]),"work");
        assert!(!clean.path().join("added.txt").exists());
        assert!(git::ancestor(clean.path(),&base,&last).await);
    }
}
