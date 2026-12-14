//! Project-scoped task board and Git handback evidence.
use std::{collections::{BTreeSet, HashMap}, path::Path};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::members::registry::{Level, level, map, project_key, repo_of, valid_id, valid_project};
use crate::pow::{self, Evidence, MergeError, Policy, Repo, ReviewRecord, Reviewer, TestRecord, Tier, Verification};
use super::{db, files};

#[cfg(test)]
mod properties;

#[derive(Debug)]
pub(crate) enum Error { Denied, Invalid, Missing, Conflict, Unavailable }

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self { Self::Unavailable }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    title: String,
    worker: String,
    tester: String,
    command: Vec<String>,
    paths: Vec<String>,
    max_files: u32,
    #[serde(default)]
    tier: Tier,
    reviewers: Vec<Reviewer>,
}

impl Draft {
    fn validate(&self) -> Result<(), Error> {
        let title = self.title.trim();
        let reviewer_quorum = match self.tier {
            Tier::Strict => pow::independent_reviewers(&self.reviewers),
            Tier::Standard => self.reviewers.len() == 1
                && (self.reviewers[0].provider.is_empty()
                    || valid_id(&self.reviewers[0].provider)),
            Tier::Light => false,
        };
        if title.is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control)
            || !valid_id(&self.worker) || !valid_id(&self.tester) || self.worker == self.tester
            || !(1..=1000).contains(&self.max_files) || !pow::safe_prefixes(&self.paths)
            || !(1..=64).contains(&self.command.len()) || self.command.iter().any(|a| a.is_empty() || a.len() > 256 || a.chars().any(char::is_control))
            || !reviewer_quorum
            || self.reviewers.iter().any(|r| !valid_id(&r.member) || r.member == self.worker || r.member == self.tester)
        { return Err(Error::Invalid); }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Submission {
    Handback { head_sha: String },
    Test { head_sha: String, command_sha256: String, exit_code: i32, output_sha256: String },
    Review { head_sha: String, verdict: String, report_sha256: String },
}

#[derive(Deserialize, Serialize)]
struct Task {
    work_id: String,
    title: String,
    worker: String,
    command: Vec<String>,
    policy: Policy,
    evidence: Evidence,
    verification: Verification,
}

impl Task {
    fn valid_command(&self) -> bool {
        !self.command.is_empty() && pow::command_digest(&self.command) == self.policy.command_sha256
    }

    /// 只绑定任务与验收证据，排除会在合并后变化的分支位置和显示状态。
    fn acceptance_sha256(&self, project: &str) -> String {
        let input = (project, &self.work_id, &self.worker, &self.command, &self.policy, &self.evidence);
        vessel_intel::digest(&serde_json::to_string(&input).expect("task evidence serializes"))
    }

    fn has_members(&self, data: &Value, project: &str) -> bool {
        level(data, &self.worker, project).is_some_and(|l| l != Level::Read)
            && level(data, &self.policy.tester, project).is_some()
            && self.policy.reviewers.iter().all(|r| level(data, &r.member, project).is_some())
    }

    /// 任务板上的一行。`merged` 是已留下合并标记，或者目标分支现在就停在交回的提交上。
    fn view(&self, data: &Value, project: &str, id: &str, ready: bool, merged: bool) -> Value {
        let reviewers: Vec<&str> = self.policy.reviewers.iter().map(|r| r.member.as_str()).collect();
        let reviews: serde_json::Map<String, Value> = self.evidence.reviews.iter()
            .map(|(member, r)| (member.clone(), json!({"verdict":r.verdict,"head_sha":r.head_sha}))).collect();
        // 干活的人和审查人里，在这个项目能合并的。
        let mut can_merge: Vec<&str> = Vec::new();
        for member in std::iter::once(self.worker.as_str()).chain(reviewers.iter().copied()) {
            if !can_merge.contains(&member) && level(data, member, project).is_some_and(|l| matches!(l, Level::Merge | Level::Owner)) {
                can_merge.push(member);
            }
        }
        let mut row = json!({"work_id":self.work_id,"title":self.title,"tier":self.policy.tier,
            "worker":self.worker,"reviewers":reviewers,"reviews":reviews,"can_merge":can_merge,"merged":merged,
            "base_sha":self.policy.base_sha,"head_sha":self.evidence.head_sha,
            "command_sha256":self.policy.command_sha256, "acceptance_sha256":self.acceptance_sha256(project),
            "output_sha256":self.evidence.test.as_ref().filter(|test| test.head_sha == self.evidence.head_sha
                && test.command_sha256 == self.policy.command_sha256 && pow::sha256(&test.output_sha256)).map(|t| &t.output_sha256),
            "pow":{"ready":ready,"checks":self.verification}});
        if self.policy.tester == id {
            row["acceptance"] = json!({"command":self.command,"command_sha256":self.policy.command_sha256});
        }
        row
    }

    /// 等审查：档位不是轻档、交回了提交、验收的提交和测试都过了，回还没在这个提交上给结论的审查人。
    /// 只看记下的证据，不跑 git。
    fn waiting_reviewers(&self) -> Vec<String> {
        let head = &self.evidence.head_sha;
        if self.policy.tier == Tier::Light || head.is_empty() || !self.verification.commit || !self.verification.test {
            return Vec::new();
        }
        self.policy.reviewers.iter()
            .filter(|r| self.evidence.reviews.get(&r.member).is_none_or(|review| &review.head_sha != head))
            .map(|r| r.member.clone()).collect()
    }

    fn submit(&mut self, id: &str, submission: Submission, current_source: impl FnOnce(&str) -> Option<String>) -> Result<(&'static str, String), Error> {
        let policy = &self.policy;
        match submission {
            Submission::Handback { head_sha } if id == self.worker => {
                if !pow::oid(&head_sha) || current_source(&policy.source_ref).as_deref() != Some(&head_sha) { return Err(Error::Conflict); }
                let target = head_sha.clone();
                if self.evidence.head_sha != head_sha { self.evidence = Evidence { head_sha, ..Evidence::default() }; }
                Ok(("evidence_handback", target))
            }
            Submission::Test { head_sha, command_sha256, exit_code, output_sha256 } if id == policy.tester => {
                if !pow::oid(&head_sha) || self.evidence.head_sha != head_sha || policy.command_sha256 != command_sha256
                    || !pow::sha256(&output_sha256) { return Err(Error::Conflict); }
                let target = head_sha.clone();
                self.evidence.test = Some(TestRecord { actor:id.to_string(), head_sha, command_sha256, exit_code, output_sha256 });
                Ok(("evidence_test", target))
            }
            Submission::Review { head_sha, verdict, report_sha256 } if policy.reviewers.iter().any(|r| r.member == id) => {
                if !pow::oid(&head_sha) || self.evidence.head_sha != head_sha || !matches!(verdict.as_str(), "pass" | "fail")
                    || !pow::sha256(&report_sha256) { return Err(Error::Conflict); }
                let target = head_sha.clone();
                self.evidence.reviews.insert(id.to_string(), ReviewRecord { head_sha, verdict, report_sha256 });
                Ok(("evidence_review", target))
            }
            _ => Err(Error::Denied),
        }
    }
}

/// 一句话出卡（轻档、标准档）最多改多少个文件。
const LIGHT_MAX_FILES: u32 = 100;

/// 优先仓根套件。嵌套套件仅测 rust/ 工作区，桌面与发布验收仍须分别进行。
fn detect_command(repo: &Repo, commit: &str) -> Option<Vec<String>> {
    let names = repo.stdout(&["ls-tree", "--name-only", commit])?;
    let has = |name: &str| names.lines().any(|line| line == name);
    let argv: &[&str] = if has("Cargo.toml") { &["cargo", "test", "--locked"] }
        else if has("package.json") { &["npm", "test"] }
        else if has("pyproject.toml") || has("setup.py") { &["python3", "-B", "-m", "unittest", "discover"] }
        else if has("rust") {
            let files = repo.stdout(&["ls-tree", commit, "--", "rust/Cargo.toml", "rust/Cargo.lock"])?;
            if files.lines().count() != 2 || !files.lines().all(|line|
                line.starts_with("100644 blob ") || line.starts_with("100755 blob ")) { return None; }
            &["cargo", "test", "--locked", "--manifest-path", "rust/Cargo.toml"]
        }
        else { return None };
    Some(argv.iter().map(|arg| (*arg).to_owned()).collect())
}

pub(crate) fn initialize(path: &Path) -> Result<(), rusqlite::Error> {
    db::open(path)?.execute_batch("CREATE TABLE IF NOT EXISTS vessel_pod_tasks (
        project TEXT NOT NULL, work_id TEXT NOT NULL, document TEXT NOT NULL,
        PRIMARY KEY(project,work_id)
    );
    CREATE TABLE IF NOT EXISTS vessel_pod_receipts (
        project TEXT NOT NULL, work_id TEXT NOT NULL, document TEXT NOT NULL,
        proof TEXT NOT NULL, archived_at INTEGER NOT NULL
    )")
}

pub(crate) struct PreparedCard {
    pub project: String,
    pub work_id: String,
    pub source_ref: String,
    pub base_sha: String,
    pub repo: String,
    pub command: Vec<String>,
    pub document: String,
}

pub(crate) struct Pod<'a> {
    pub db: &'a Path,
    pub shared_root: &'a Path,
    pub git_root: &'a Path,
}

fn scope<'a>(data: &'a Value, id: &str, project: &str) -> Result<(&'a str, Level), Error> {
    let key = project_key(data, project).filter(|k| valid_project(k) && !super::paths::sensitive_component(k)).ok_or(Error::Denied)?;
    let access = level(data, id, key).ok_or(Error::Denied)?;
    Ok((key, access))
}

fn decode<T: serde::de::DeserializeOwned>(doc: &str) -> Result<T, Error> {
    serde_json::from_str(doc).map_err(|_| Error::Unavailable)
}

fn encode(task: &Task) -> Result<String, Error> {
    serde_json::to_string(task).map_err(|_| Error::Unavailable)
}

pub(crate) fn scope_child(pending: &mut vessel_intel::PendingPodTask, paths: &[String], base: &str) -> Result<(), Error> {
    if !pow::safe_prefixes(paths) || paths.iter().any(|path| path.split('/').any(super::paths::sensitive_component)) {
        return Err(Error::Invalid);
    }
    let mut task: Task = decode(&pending.document)?;
    if task.policy.base_sha != base { return Err(Error::Conflict); }
    task.policy.paths = paths.to_vec();
    pending.document = encode(&task)?;
    Ok(())
}

fn get(conn: &Connection, project: &str, work: &str) -> Result<Task, Error> {
    if !pow::valid_work_id(work) { return Err(Error::Invalid); }
    let doc: Option<String> = conn.query_row("SELECT document FROM vessel_pod_tasks WHERE project=?1 AND work_id=?2",
        params![project, work], |r| r.get(0)).optional()?;
    decode(&doc.ok_or(Error::Missing)?)
}

/// 在修改任务证据前归档旧交回。归档、重开和任务修改必须在同一写事务内。
fn archive_return(tx: &rusqlite::Transaction<'_>, project: &str, work: &str) -> Result<(), Error> {
    let has_help: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='help_cards')", [], |r| r.get(0),
    )?;
    if !has_help { return Ok(()); }
    vessel_intel::check_child_reopen(tx, project, work).map_err(child_error)?;
    let archived = tx.execute(
        "INSERT INTO vessel_pod_receipts(project,work_id,document,proof,archived_at)
         SELECT t.project,t.work_id,t.document,h.proof,unixepoch()
         FROM vessel_pod_tasks t JOIN help_cards h ON h.project_id=t.project AND h.work_id=t.work_id
         WHERE t.project=?1 AND t.work_id=?2 AND h.status='returned'",
        params![project, work],
    )?;
    if archived != 0 {
        tx.execute(
            "UPDATE help_cards SET status='accepted', proof=NULL WHERE project_id=?1 AND work_id=?2 AND status='returned'",
            params![project, work],
        )?;
    }
    Ok(())
}

fn child_error(error: vessel_intel::Error) -> Error {
    match error {
        vessel_intel::Error::Conflict => Error::Conflict,
        vessel_intel::Error::Forbidden => Error::Denied,
        _ => Error::Unavailable,
    }
}

fn execution(
    tx: &rusqlite::Transaction<'_>, headers: &http::HeaderMap, project: &str, work: &str, id: &str,
) -> Result<(), Error> {
    vessel_intel::check_pod_execution(tx, headers, project, work, id).map_err(child_error)
}

// 标记只用来排队。真正显示已合并，仍须核对任务的交回提交。
const TASK_PAGE: &str = "SELECT document FROM vessel_pod_tasks WHERE project=?1
    ORDER BY work_id IN (SELECT value FROM json_each(?4)), work_id DESC LIMIT ?2 OFFSET ?3";

impl Pod<'_> {
    fn repo(&self, data: &Value, project: &str) -> Option<Repo> {
        let name = repo_of(data, project);
        if !valid_project(name) || super::paths::sensitive_component(name) { return None; }
        Repo::open(&self.git_root.join(format!("{name}.git")))
    }

    /// 这张卡在任务板上有了动静（交回的证据、审查结论、合并）：马上告诉要动手的人（第 4 步真机：之前要等 5 分钟）。
    /// 干活的、验收的、审查的，加上这个项目里能合并的；出卡人、接卡人由智力中枢按卡补上。
    /// 告诉不到不影响这次的结果：舰桥 5 分钟还会自己取一次。
    fn announce(&self, data: &Value, project: &str, task: &Task) {
        let mergers = map(&data["members"]).map(|(id, _)| id.as_str())
            .filter(|id| level(data, id, project).is_some_and(|l| matches!(l, Level::Merge | Level::Owner)));
        let members: Vec<&str> = [task.worker.as_str(), task.policy.tester.as_str()].into_iter()
            .chain(task.policy.reviewers.iter().map(|r| r.member.as_str()))
            .chain(mergers)
            .collect();
        let _ = vessel_intel::announce_task_change(self.db, project, &members, &task.work_id);
    }

    pub(crate) fn projects(&self, data: &Value, id: &str) -> Value {
        let projects: Vec<_> = map(&data["projects"]).filter_map(|(key, _)| {
            let (_, access) = scope(data, id, key).ok()?;
            Some(json!({"project_id":key,"access":access.name()}))
        }).collect();
        // 声明支持按登录成员核对回复。每个项目能否发言仍按该项目的 access 和实时授权判断。
        json!({"ok":true, "member_id":id, "can_reply_as_member":true,
            "owner":data["members"][id]["role"] == "owner", "projects":projects})
    }

    pub(crate) fn view(&self, data: &Value, id: &str, requested: &str, work: Option<&str>, offset: u32) -> Result<Value, Error> {
        let (project, access) = scope(data, id, requested)?;
        let repo = self.repo(data, project);
        let target = repo.as_ref().and_then(Repo::default_ref);
        let mut branches = repo.as_ref().and_then(|g| g.stdout(&["for-each-ref", "--count=201", "--sort=-committerdate",
            "--format=%(refname)%09%(objectname)%09%(committerdate:unix)", "refs/heads"])).unwrap_or_default()
            .lines().filter_map(|row| {
                let mut parts = row.split('\t');
                let (reference, head, at) = (parts.next()?, parts.next()?, parts.next()?.parse::<u64>().ok()?);
                pow::oid(head).then(|| json!({"ref":reference,"head_sha":head,"at":at}))
            }).collect::<Vec<_>>();
        let truncated = branches.len() > 200;
        branches.truncate(200);
        let handbacks: Vec<_> = branches.iter().filter_map(|b| {
            let branch = b["ref"].as_str()?.strip_prefix("refs/heads/handback/")?;
            let (member, work) = branch.split_once('/')?;
            Some(json!({"member":member,"ref":b["ref"],"head_sha":b["head_sha"],"at":b["at"],
                "work_id":pow::valid_work_id(work).then_some(work)}))
        }).collect();
        let meta = files::metadata(self.shared_root, project, "");
        let files = match meta {
            Ok(v) => {
                let entries = v["entries"].as_array().ok_or(Error::Unavailable)?;
                let bytes = entries.iter().filter_map(|v| v["size"].as_u64())
                    .try_fold(0_u64, u64::checked_add).ok_or(Error::Unavailable)?;
                json!({"status":"ok","entries":entries.len(),"bytes":bytes})
            }
            Err(files::Error::Missing) => json!({"status":"missing","entries":0,"bytes":0}),
            Err(_) => json!({"status":"unknown","entries":null,"bytes":null}),
        };
        let merged_heads = repo.as_ref().map(|g| pow::merged_heads(g, project)).unwrap_or_default();
        let db = db::open(self.db)?;
        let limit = if work.is_some() { 1 } else { 100 };
        let mut page = if let Some(work) = work {
            match get(&db, project, work) {
                Ok(task) if task.work_id == work => vec![task],
                Ok(_) => return Err(Error::Unavailable),
                Err(Error::Missing) => Vec::new(),
                Err(err) => return Err(err),
            }
        } else {
            let markers = serde_json::to_string(&merged_heads.keys().collect::<Vec<_>>()).map_err(|_| Error::Unavailable)?;
            let mut list = db.prepare(TASK_PAGE)?;
            let docs = list.query_map(params![project, limit+1, offset, markers], |r| r.get::<_, String>(0))?;
            docs.map(|doc| decode::<Task>(&doc?)).collect::<Result<Vec<_>, Error>>()?
        };
        let next = (page.len() > limit as usize).then(|| i64::from(offset) + limit);
        page.truncate(limit as usize);
        let mut branch_heads: HashMap<_, _> = branches.iter().filter_map(|b| {
            Some((b["ref"].as_str()?.to_owned(), b["head_sha"].as_str()?.to_owned()))
        }).collect();
        // 投影外的目标分支和交回分支一次补齐，只接受选中任务引用的直接提交，不逐卡启动 git。
        if truncated {
            let missing: BTreeSet<_> = page.iter().filter(|task| !task.evidence.head_sha.is_empty())
                .flat_map(|task| std::iter::once(task.policy.target_ref.as_str())
                    .chain(task.verification.pass().then_some(task.policy.source_ref.as_str())))
                .filter(|r| !branch_heads.contains_key(*r) && r.starts_with("refs/heads/") && crate::git_gate::receive::valid_ref(r))
                .collect();
            if !missing.is_empty() {
                let mut args = vec!["for-each-ref", "--format=%(refname)%09%(objectname)%09%(objecttype)%09%(symref)"];
                args.extend(missing.iter().copied());
                for row in repo.as_ref().and_then(|g| g.stdout(&args)).unwrap_or_default().lines() {
                    let mut fields = row.split('\t');
                    if let (Some(name), Some(sha), Some("commit"), Some("")) = (fields.next(), fields.next(), fields.next(), fields.next())
                        && missing.contains(name) && pow::oid(sha) {
                        branch_heads.insert(name.to_owned(), sha.to_owned());
                    }
                }
            }
        }
        let head_of = |reference: &str| branch_heads.get(reference).map(String::as_str);
        let mut tasks = Vec::new();
        for task in page {
            let head = task.evidence.head_sha.as_str();
            let target_head = head_of(&task.policy.target_ref);
            // 已经留下合并标记，或者目标分支现在就停在交回的提交上：合并过了。
            let merged = !head.is_empty()
                && (merged_heads.get(&task.work_id).map(String::as_str) == Some(head)
                    || target_head == Some(head));
            let ready = task.verification.pass() && task.valid_command() && task.has_members(data, project)
                && target_head.is_some_and(|now| now == task.policy.base_sha || now == head)
                && head_of(&task.policy.source_ref) == Some(head);
            let mut row = task.view(data, project, id, ready, merged);
            // 验收通过仍可交回；子卡不得单独合并，父卡必须先取得全部必要回执。
            if ready && !merged && vessel_intel::check_children_for_merge(&db, project, &task.work_id, head).is_err() {
                row["merge_blocked"] = json!(true);
            }
            tasks.push(row);
        }
        Ok(json!({"ok":true,"member_id":id,"project":{"project_id":project,"access":access.name(),"default_ref":target,"git_missing":repo.is_none()},
            "branches":branches,"branches_truncated":truncated,"handbacks":handbacks,"files":files,"tasks":tasks,
            "task_page":{"work_id":work,"offset":offset,"limit":limit,"complete":next.is_none(),"next_offset":next}}))
    }

    pub(crate) fn create(&self, data: &Value, id: &str, requested: &str, body: Value) -> Result<Value, Error> {
        let (project, access) = scope(data, id, requested)?;
        if !matches!(access, Level::Merge | Level::Owner) { return Err(Error::Denied); }
        let draft: Draft = serde_json::from_value(body).map_err(|_| Error::Invalid)?;
        draft.validate()?;
        let repo = self.repo(data, project).ok_or(Error::Missing)?;
        let target_ref = repo.default_ref().ok_or(Error::Missing)?;
        let base_sha = repo.head(&target_ref).ok_or(Error::Missing)?;
        let mut task = Task { work_id:String::new(), title:draft.title.trim().to_string(), worker:draft.worker,
            evidence:Evidence::default(), verification:Verification::default(),
            policy:Policy { base_sha, source_ref:String::new(), target_ref, tester:draft.tester,
                command_sha256:pow::command_digest(&draft.command), paths:draft.paths, max_files:draft.max_files,
                reviewers:draft.reviewers, tier:draft.tier },
            command:draft.command };
        if !task.has_members(data, project) { return Err(Error::Denied); }
        self.store(project, id, &mut task, "task_create")?;
        Ok(json!({"ok":true,"work_id":task.work_id,"source_ref":task.policy.source_ref,
            "target_ref":task.policy.target_ref,"base_sha":task.policy.base_sha}))
    }

    /// 准备一张待与 help_cards 同事务原子落库的舱任务（不在本阶段写库，避免提交前对外可见或留孤儿任务）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_card(&self, data: &Value, id: &str, requested: &str, worker: &str, title: &str,
        command: Option<Vec<String>>, reviewer: Option<&str>, privacy: &vessel_intel::Privacy) -> Result<PreparedCard, Error> {
        let (project, mut task, repo_name) = self.build_card(data, id, requested, worker, title, command, reviewer, privacy)?;
        let db = db::open(self.db)?;
        for _ in 0..16 {
            task.work_id = pow::fresh_work_id();
            task.policy.source_ref = format!("refs/heads/handback/{}/{}", task.worker, task.work_id);
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM vessel_pod_tasks WHERE project=?1 AND work_id=?2)",
                params![project, task.work_id],
                |r| r.get(0),
            )?;
            if !exists {
                let document = encode(&task)?;
                return Ok(PreparedCard {
                    project,
                    work_id: task.work_id,
                    source_ref: task.policy.source_ref,
                    base_sha: task.policy.base_sha,
                    repo: repo_name,
                    command: task.command,
                    document,
                });
            }
        }
        Err(Error::Conflict)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_card(&self, data: &Value, id: &str, requested: &str, worker: &str, title: &str,
        command: Option<Vec<String>>, reviewer: Option<&str>, privacy: &vessel_intel::Privacy) -> Result<(String, Task, String), Error> {
        let (project, access) = scope(data, id, requested)?;
        if access == Level::Read || !valid_id(worker) { return Err(Error::Denied); }
        if reviewer.is_some_and(|member| !valid_id(member) || member == worker) { return Err(Error::Invalid); }
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control) { return Err(Error::Invalid); }
        let foreign = super::intel_bridge::other_project_labels(data, Some(project));
        if privacy.check(title, &foreign).is_err() { return Err(Error::Denied); }
        let repo = self.repo(data, project).ok_or(Error::Missing)?;
        let target_ref = repo.default_ref().ok_or(Error::Missing)?;
        let base_sha = repo.head(&target_ref).ok_or(Error::Missing)?;
        let command = match command { Some(argv) => argv, None => detect_command(&repo, &base_sha).ok_or(Error::Missing)? };
        if !(1..=12).contains(&command.len())
            || command.iter().any(|a| a.trim().is_empty() || a.len() > 256 || a.chars().any(char::is_control))
        { return Err(Error::Invalid); }
        if command.iter().any(|a| privacy.check(a, &foreign).is_err()) { return Err(Error::Denied); }
        let (tier, reviewers) = match reviewer {
            Some(member) => (Tier::Standard, vec![Reviewer { member:member.to_owned(), provider:String::new() }]),
            None => (Tier::Light, Vec::new()),
        };
        let task = Task { work_id:String::new(), title:title.to_string(), worker:worker.to_string(),
            evidence:Evidence::default(), verification:Verification::default(),
            policy:Policy { base_sha, source_ref:String::new(), target_ref, tester:worker.to_string(),
                command_sha256:pow::command_digest(&command), paths:Vec::new(), max_files:LIGHT_MAX_FILES,
                reviewers, tier },
            command };
        if !task.has_members(data, project) { return Err(Error::Denied); }
        Ok((project.to_owned(), task, repo_of(data, project).to_owned()))
    }

    /// 一句话出卡：锁定基线和验收命令，范围是整个仓库，接卡人自己跑验收。
    /// 给了审查人是标准档（他在交回的提交上审一次），没给是轻档（不要审查）。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_card(&self, data: &Value, id: &str, requested: &str, worker: &str, title: &str,
        command: Option<Vec<String>>, reviewer: Option<&str>, privacy: &vessel_intel::Privacy) -> Result<Value, Error> {
        let (project, mut task, repo_name) = self.build_card(data, id, requested, worker, title, command, reviewer, privacy)?;
        self.store(&project, id, &mut task, "card_create")?;
        Ok(json!({"ok":true,"work_id":task.work_id,"source_ref":task.policy.source_ref,"target_ref":task.policy.target_ref,
            "base_sha":task.policy.base_sha,"repo":repo_name,"command":task.command}))
    }

    /// 看板用：这张卡的任务有没有合并过。
    pub(crate) fn merged(&self, data: &Value, requested: &str, work: &str) -> bool {
        let Some(project) = project_key(data, requested) else { return false };
        pow::valid_work_id(work) && self.repo(data, project).is_some_and(|repo| pow::merged(&repo, project, work).is_some())
    }

    pub(crate) fn merged_work_ids(&self, data: &Value, requested: &str) -> BTreeSet<String> {
        let Some(project) = project_key(data, requested) else { return BTreeSet::new() };
        self.repo(data, project).map(|repo| pow::merged_heads(&repo, project).into_keys().collect()).unwrap_or_default()
    }

    /// 每日一帖用：这个项目里等审查的任务和还没审的人，按工作号排。读不到就当没有。
    pub(crate) fn waiting_reviews(&self, data: &Value, requested: &str) -> Vec<(String, Vec<String>)> {
        let Some(project) = project_key(data, requested) else { return Vec::new() };
        let listed = || -> Result<Vec<(String, Vec<String>)>, Error> {
            let db = db::open(self.db)?;
            let mut list = db.prepare("SELECT document FROM vessel_pod_tasks WHERE project=?1 ORDER BY work_id")?;
            let docs = list.query_map([project], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(docs.iter().filter_map(|doc| decode::<Task>(doc).ok()).filter_map(|task| {
                let waiting = task.waiting_reviewers();
                (!waiting.is_empty()).then_some((task.work_id, waiting))
            }).collect())
        };
        listed().unwrap_or_default()
    }

    fn store(&self, project: &str, id: &str, task: &mut Task, action: &str) -> Result<(), Error> {
        let db = db::open(self.db)?;
        for _ in 0..16 {
            task.work_id = pow::fresh_work_id();
            task.policy.source_ref = format!("refs/heads/handback/{}/{}", task.worker, task.work_id);
            let inserted = db.execute("INSERT INTO vessel_pod_tasks(project,work_id,document) VALUES (?1,?2,?3)
                ON CONFLICT(project,work_id) DO NOTHING", params![project, task.work_id, encode(task)?])?;
            if inserted == 1 {
                let _ = vessel_intel::guard::record_pod_event(self.db, project, id, &task.work_id, action,
                    &task.policy.source_ref);
                return Ok(());
            }
        }
        Err(Error::Conflict)
    }

    #[cfg(test)]
    pub(crate) fn evidence(&self, data: &Value, id: &str, requested: &str, work: &str, body: Value) -> Result<Value, Error> {
        self.evidence_from(data, id, requested, work, body, &http::HeaderMap::new())
    }

    pub(crate) fn evidence_from(&self, data: &Value, id: &str, requested: &str, work: &str, body: Value,
        headers: &http::HeaderMap) -> Result<Value, Error> {
        self.submit_evidence(data, id, requested, work, body, false, headers)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn review_card(&self, data: &Value, reviewer: &str, requested: &str, work: &str, head_sha: &str,
        verdict: &str, report_sha256: &str, is_link: bool) -> Result<(), Error> {
        let body = json!({"type":"review","head_sha":head_sha,"verdict":verdict,"report_sha256":report_sha256});
        self.submit_evidence(data, reviewer, requested, work, body, is_link, &http::HeaderMap::new()).map(drop)
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_evidence(&self, data: &Value, id: &str, requested: &str, work: &str, body: Value, is_link: bool,
        headers: &http::HeaderMap) -> Result<Value, Error> {
        let (project, _) = scope(data, id, requested)?;
        let mut db = db::open(self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = get(&tx, project, work)?;
        if !task.has_members(data, project) { return Err(Error::Denied); }
        if is_link && task.policy.tier != Tier::Standard { return Err(Error::Denied); }
        let submission: Submission = serde_json::from_value(body).map_err(|_| Error::Invalid)?;
        if !matches!(submission, Submission::Review { .. }) && id == task.worker {
            execution(&tx, headers, project, work, id)?;
        }
        let repo = self.repo(data, project).ok_or(Error::Missing)?;
        if pow::merged(&repo, project, work).is_some() { return Err(Error::Conflict); }
        let prior = task.acceptance_sha256(project);
        let (audit_action, audit_target) = task.submit(id, submission, |reference| repo.head(reference))?;
        if task.acceptance_sha256(project) != prior { archive_return(&tx, project, work)?; }
        task.verification = pow::verify(&repo, &task.policy, &task.evidence);
        tx.execute("UPDATE vessel_pod_tasks SET document=?1 WHERE project=?2 AND work_id=?3", params![encode(&task)?, project, work])?;
        tx.commit()?;
        let _ = vessel_intel::guard::record_pod_event(self.db, project, id, work, audit_action, &audit_target);
        self.announce(data, project, &task);
        Ok(json!({"ok":true,"work_id":work}))
    }

    #[cfg(test)]
    pub(crate) fn rebase(&self, data: &Value, id: &str, requested: &str, work: &str) -> Result<Value, Error> {
        self.rebase_from(data, id, requested, work, &http::HeaderMap::new())
    }

    /// 主线在这张卡交回之前往前走了：把锁定的基线换成现在的主线头，旧的证据作废，等舰桥在新主线上重验再交
    /// （用户 12-04 定：自动在新主线上重验）。只有干这张卡的人能换；严格档、已合并的不能换；主线只能是往前走。
    pub(crate) fn rebase_from(&self, data: &Value, id: &str, requested: &str, work: &str,
        headers: &http::HeaderMap) -> Result<Value, Error> {
        let (project, _) = scope(data, id, requested)?;
        let mut db = db::open(self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = get(&tx, project, work)?;
        if !task.has_members(data, project) || task.worker != id { return Err(Error::Denied); }
        execution(&tx, headers, project, work, id)?;
        if task.policy.tier == Tier::Strict { return Err(Error::Conflict); }
        let repo = self.repo(data, project).ok_or(Error::Missing)?;
        if pow::merged(&repo, project, work).is_some() { return Err(Error::Conflict); }
        let target = repo.head(&task.policy.target_ref).ok_or(Error::Missing)?;
        if !task.evidence.head_sha.is_empty() && repo.ancestry(&task.evidence.head_sha, &target) {
            return Err(Error::Conflict);
        }
        if target == task.policy.base_sha {
            return Ok(json!({"ok":true,"work_id":work,"base_sha":target,"changed":false}));
        }
        if !repo.ancestry(&task.policy.base_sha, &target) { return Err(Error::Conflict); }
        archive_return(&tx, project, work)?;
        task.policy.base_sha.clone_from(&target);
        task.evidence = Evidence::default();
        task.verification = Verification::default();
        tx.execute("UPDATE vessel_pod_tasks SET document=?1 WHERE project=?2 AND work_id=?3", params![encode(&task)?, project, work])?;
        tx.commit()?;
        let _ = vessel_intel::guard::record_pod_event(self.db, project, id, work, "rebase", &target);
        Ok(json!({"ok":true,"work_id":work,"base_sha":target,"changed":true}))
    }

    pub(crate) fn merge(&self, data: &Value, id: &str, requested: &str, body: Value) -> Result<Value, Error> {
        let (project, access) = scope(data, id, requested)?;
        if !matches!(access, Level::Merge | Level::Owner) { return Err(Error::Denied); }
        let work = body["work_id"].as_str().filter(|s| pow::valid_work_id(s)).ok_or(Error::Invalid)?;
        let expected_head = body["head_sha"].as_str().filter(|s| pow::oid(s)).ok_or(Error::Invalid)?;
        // member_write 已锁住成员、证据和变基写入，Git 的 update-ref 还会原子核对源和目标。
        let db = db::open(self.db)?;
        let task = get(&db, project, work)?;
        if !task.has_members(data, project) { return Err(Error::Denied); }
        vessel_intel::check_children_for_merge(&db, project, work, expected_head).map_err(child_error)?;
        if task.work_id != work || task.evidence.head_sha != expected_head || !task.valid_command() {
            return Err(Error::Conflict);
        }
        let acceptance = task.acceptance_sha256(project);
        match (body.get("base_sha"), body.get("acceptance_sha256")) {
            (None, None) => {} // 旧客户端仍以完整提交和服务端验收规则为准。
            (Some(Value::String(base)), Some(Value::String(hash))) if pow::oid(base) && pow::sha256(hash) => {
                if base != &task.policy.base_sha || hash != &acceptance { return Err(Error::Conflict); }
            }
            _ => return Err(Error::Invalid),
        }
        let decision = vessel_intel::guard::check_pod_merge(self.db, project, id, work, expected_head)
            .map_err(|_| Error::Unavailable)?;
        if decision.verdict != vessel_intel::guard::Verdict::Allow {
            return Err(Error::Denied);
        }
        let repo = self.repo(data, project).ok_or(Error::Missing)?;
        let merged = pow::merge(&repo, project, work, &task.policy, &task.evidence, expected_head).map_err(|e| match e {
            MergeError::HeadChanged | MergeError::Unverified => Error::Conflict,
            MergeError::Git => Error::Unavailable,
        })?;
        self.announce(data, project, &task);
        Ok(json!({"ok":true,"work_id":work,"head_sha":merged,"merged_sha":merged,
            "base_sha":task.policy.base_sha,"acceptance_sha256":acceptance}))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{git_gate::receive::server_git, proc, sign};

    #[test]
    fn task_pages_keep_unmerged_work_ahead_of_recent_history() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE vessel_pod_tasks(
            project TEXT, work_id TEXT, document TEXT, PRIMARY KEY(project,work_id))").unwrap();
        let work = |i: usize| format!("wk-20261204-0100-{i:04x}");
        for n in 1..=201 {
            db.execute("INSERT INTO vessel_pod_tasks VALUES ('alpha',?1,?1),('other',?1,'foreign')", [work(n)]).unwrap();
            if !matches!(n, 100 | 101 | 200 | 201) { continue; }
            let markers = serde_json::to_string(&(3..=n).map(work).collect::<Vec<_>>()).unwrap();
            let mut stmt = db.prepare(TASK_PAGE).unwrap();
            let selected = stmt.query_map(params!["alpha", 101, 0, markers], |r| r.get::<_, String>(0)).unwrap()
                .collect::<rusqlite::Result<Vec<_>>>().unwrap();
            let expected: Vec<_> = [2, 1].into_iter().chain((3..=n).rev()).take(101).map(work).collect();
            assert_eq!(selected, expected);
            let tail = stmt.query_map(params!["alpha", 101, 100, markers], |r| r.get::<_, String>(0)).unwrap()
                .collect::<rusqlite::Result<Vec<_>>>().unwrap();
            assert_eq!(tail, (3..=n).rev().skip(98).take(101).map(work).collect::<Vec<_>>());
            let open = stmt.query_map(params!["alpha", 101, 0, "[]"], |r| r.get::<_, String>(0)).unwrap()
                .collect::<rusqlite::Result<Vec<_>>>().unwrap();
            assert_eq!(open, (1..=n).rev().take(101).map(work).collect::<Vec<_>>());
        }
    }

    #[test]
    fn task_drafts_lock_the_requested_review_quorum() {
        let mut draft = json!({"title":"demo","worker":"alice","tester":"runner","command":["true"],
            "paths":["src"],"max_files":1,
            "reviewers":[{"member":"one","provider":"openai"},{"member":"two","provider":"google"}]});
        let read = |doc: &Value| serde_json::from_value::<Draft>(doc.clone()).unwrap();
        assert_eq!(read(&draft).tier, Tier::Strict);
        assert!(read(&draft).validate().is_ok());
        draft["tester"] = json!("alice");
        assert!(read(&draft).validate().is_err());
        draft["tester"] = json!("runner");
        draft["reviewers"].as_array_mut().unwrap().pop();
        assert!(read(&draft).validate().is_err());
        draft["tier"] = json!("standard");
        assert_eq!(read(&draft).tier, Tier::Standard);
        assert!(read(&draft).validate().is_ok());
        draft["tester"] = json!("alice");
        assert!(read(&draft).validate().is_err());
    }

    #[test]
    fn standard_draft_rejects_invalid_reviewer_providers() {
        let mut draft: Draft = serde_json::from_value(json!({
            "title":"demo","tier":"standard","worker":"alice","tester":"runner","command":["true"],
            "paths":["src"],"max_files":1,"reviewers":[{"member":"bob","provider":""}],
        })).unwrap();
        assert!(draft.validate().is_ok());
        draft.reviewers[0].provider = "google".into();
        assert!(draft.validate().is_ok());
        for provider in ["google\r\n".into(), "a".repeat(33)] {
            draft.reviewers[0].provider = provider;
            assert!(matches!(draft.validate(), Err(Error::Invalid)));
        }
    }

    #[test]
    fn light_cards_lock_base_command_and_whole_repo_for_the_worker() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-light-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let blob = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let tree = git(&["mktree"], format!("100644 blob {blob}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &tree, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        let active = json!({"role":"member","status":"active"});
        let registry = json!({"projects":{"alpha":{}}, "members":{"alice":active, "bob":active, "reader":active},
            "grants":{"alice":{"alpha":"handback"}, "bob":{"alpha":"handback"}, "reader":{"alpha":"ro"}}});
        let privacy = vessel_intel::Privacy::default();
        let pod = Pod { db:&db, shared_root:&root, git_root:&root };
        let made = pod.create_card(&registry, "alice", "alpha", "alice", "  把导出按钮挪到右上角 ", None, None, &privacy).unwrap();
        let work = made["work_id"].as_str().unwrap();
        assert!(pow::valid_work_id(work));
        assert_eq!(made["base_sha"], base.as_str());
        assert_eq!(made["source_ref"], format!("refs/heads/handback/alice/{work}"));
        assert_eq!(made["repo"], "alpha");
        assert_eq!(made["command"], json!(["cargo", "test", "--locked"]));
        let task = get(&Connection::open(&db).unwrap(), "alpha", work).unwrap();
        assert_eq!(task.title, "把导出按钮挪到右上角");
        assert_eq!((task.policy.tier, task.policy.tester.as_str(), task.policy.paths.len()), (Tier::Light, "alice", 0));
        assert!(task.policy.reviewers.is_empty() && task.verification.reviews_required);
        let light = pod.view(&registry, "alice", "alpha", None, 0).unwrap()["tasks"][0].clone();
        assert_eq!((&light["tier"], &light["worker"], &light["reviewers"], &light["reviews"], &light["can_merge"]),
            (&json!("light"), &json!("alice"), &json!([]), &json!({}), &json!([])));
        // 给别人出卡：任务锁给接卡人，由他自己验收。
        let given = pod.create_card(&registry, "alice", "alpha", "bob", "修一下", Some(vec!["make".into(), "check".into()]), None, &privacy)
            .unwrap();
        assert!(given["source_ref"].as_str().unwrap().starts_with("refs/heads/handback/bob/"));
        assert_eq!(given["command"], json!(["make", "check"]));
        // 只读成员不能出卡，也不能被派活；命令要能跑。
        assert!(matches!(pod.create_card(&registry, "reader", "alpha", "reader", "x", None, None, &privacy), Err(Error::Denied)));
        assert!(matches!(pod.create_card(&registry, "alice", "alpha", "reader", "x", None, None, &privacy), Err(Error::Denied)));
        assert!(matches!(pod.create_card(&registry, "alice", "alpha", "alice", " ", None, None, &privacy), Err(Error::Invalid)));
        assert!(matches!(pod.create_card(&registry, "alice", "alpha", "alice", "x", Some(vec![String::new()]), None, &privacy),
            Err(Error::Invalid)));
        let empty = git(&["mktree"], b"");
        let bare = git(&["commit-tree", &empty, "-p", &base, "-m", "no suite"], b"");
        git(&["update-ref", "refs/heads/main", &bare], b"");
        assert!(matches!(pod.create_card(&registry, "alice", "alpha", "alice", "x", None, None, &privacy), Err(Error::Missing)));

        let nested = |files: &str, marker: &str| {
            let inner = git(&["mktree"], files.as_bytes());
            let top = git(&["mktree"], format!("{marker}040000 tree {inner}\trust\n").as_bytes());
            git(&["commit-tree", &top, "-m", "rust workspace"], b"")
        };
        let files = format!("100644 blob {blob}\tCargo.lock\n100644 blob {blob}\tCargo.toml\n");
        let workspace = nested(&files, "");
        git(&["update-ref", "refs/heads/main", &workspace], b"");
        let made = pod.create_card(&registry, "alice", "alpha", "alice", "只测 Rust 工作区", None, None, &privacy).unwrap();
        assert_eq!(made["command"], json!(["cargo", "test", "--locked", "--manifest-path", "rust/Cargo.toml"]));
        let source = Repo::open(&repo).unwrap();
        for (name, command) in [("Cargo.toml", "cargo"), ("package.json", "npm"), ("setup.py", "python3"), ("pyproject.toml", "python3")] {
            let sha = nested(&files, &format!("100644 blob {blob}\t{name}\n"));
            assert_eq!(detect_command(&source, &sha).unwrap()[0], command);
        }
        for invalid in [format!("100644 blob {blob}\tCargo.toml\n"), files.replacen("100644", "120000", 1),
            files.replace(&format!("100644 blob {blob}\tCargo.toml"), &format!("040000 tree {empty}\tCargo.toml"))] {
            assert_eq!(detect_command(&source, &nested(&invalid, "")), None);
        }
    }

    #[test]
    fn standard_cards_are_reviewed_once_by_the_issuer_and_rows_show_who_and_where() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-standard-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let blob = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let tree = git(&["mktree"], format!("100644 blob {blob}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &tree, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        // 智力中枢的表也建上：任务板有了动静，内核往它的推送里记一条。
        drop(vessel_intel::Database::open(&db).unwrap());
        let active = json!({"role":"member","status":"active"});
        let registry = json!({"projects":{"alpha":{}}, "members":{"alice":active, "bob":active, "carol":active},
            "grants":{"alice":{"alpha":"merge"}, "bob":{"alpha":"handback"}, "carol":{"alpha":"ro"}}});
        let privacy = vessel_intel::Privacy::default();
        let pod = Pod { db:&db, shared_root:&root, git_root:&root };

        // 给别人出卡带上审查人：标准档，接卡人自己跑验收，审查人审一次，范围是整个仓库。
        let made = pod.create_card(&registry, "alice", "alpha", "bob", "修登录页", None, Some("alice"), &privacy).unwrap();
        let work = made["work_id"].as_str().unwrap().to_owned();
        let task = get(&Connection::open(&db).unwrap(), "alpha", &work).unwrap();
        assert_eq!((task.policy.tier, task.policy.tester.as_str(), task.policy.paths.len()), (Tier::Standard, "bob", 0));
        let named: Vec<_> = task.policy.reviewers.iter().map(|r| (r.member.as_str(), r.provider.as_str())).collect();
        assert_eq!(named, [("alice", "")]);
        // 审查人不能是接卡人，要是合法的成员标识，还要在这个项目里。
        assert!(matches!(pod.create_card(&registry, "alice", "alpha", "bob", "x", None, Some("bob"), &privacy), Err(Error::Invalid)));
        assert!(matches!(pod.create_card(&registry, "alice", "alpha", "bob", "x", None, Some("Not An Id"), &privacy), Err(Error::Invalid)));
        assert!(matches!(pod.create_card(&registry, "alice", "alpha", "bob", "x", None, Some("dave"), &privacy), Err(Error::Denied)));

        let row = |registry: &Value| pod.view(registry, "alice", "alpha", None, 0).unwrap()["tasks"][0].clone();
        let fresh = row(&registry);
        assert_eq!(fresh["tier"], "standard");
        assert_eq!((&fresh["worker"], &fresh["reviewers"], &fresh["reviews"]), (&json!("bob"), &json!(["alice"]), &json!({})));
        assert_eq!((&fresh["can_merge"], &fresh["merged"]), (&json!(["alice"]), &json!(false)));
        // 能合并的按这个项目的级别算：接卡人成了所有者也算上，只读的不算。
        let mut owner = registry.clone();
        owner["members"]["bob"]["role"] = json!("owner");
        owner["grants"]["alice"]["alpha"] = json!("handback");
        assert_eq!(row(&owner)["can_merge"], json!(["bob"]));

        // bob 交回、自己跑验收；还要 alice 在交回的提交上说通过。
        let fixed = git(&["hash-object", "-w", "--stdin"], b"[package]\nname = \"alpha\"\n");
        let fixed_tree = git(&["mktree"], format!("100644 blob {fixed}\tCargo.toml\n").as_bytes());
        let head = git(&["commit-tree", &fixed_tree, "-p", &base, "-m", "fix"], b"");
        git(&["update-ref", &format!("refs/heads/handback/bob/{work}"), &head], b"");
        let submit = |who: &str, body: Value| pod.evidence(&registry, who, "alpha", &work, body);
        submit("bob", json!({"type":"handback","head_sha":head})).unwrap();
        submit("bob", json!({"type":"test","head_sha":head,"command_sha256":task.policy.command_sha256,
            "exit_code":0,"output_sha256":"a".repeat(64)})).unwrap();
        // 交回、验收各告诉一次要动手的人：bob 干活、验收，alice 审查、能合并；只读的 carol 不告诉。
        let told = || -> Vec<String> {
            Connection::open(&db).unwrap()
                .prepare("SELECT member_id FROM link_events WHERE project_id='alpha' AND kind='help-updated' AND reference=?1 ORDER BY member_id,seq")
                .unwrap().query_map([&work], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(told(), ["alice", "alice", "bob", "bob"]);
        let waiting = row(&registry);
        assert_eq!((&waiting["pow"]["ready"], &waiting["pow"]["checks"]["blind_reviews"]), (&json!(false), &json!(false)));
        let review = |at: &str, verdict: &str| json!({"type":"review","head_sha":at,"verdict":verdict,"report_sha256":"b".repeat(64)});
        // 别人审不了；不是交回的那个提交审不了。
        assert!(matches!(submit("carol", review(&head, "pass")), Err(Error::Denied)));
        assert!(matches!(submit("alice", review(&base, "pass")), Err(Error::Conflict)));
        submit("alice", review(&head, "fail")).unwrap();
        let failed = row(&registry);
        assert_eq!(failed["reviews"], json!({"alice":{"verdict":"fail","head_sha":head}}));
        assert_eq!(failed["pow"]["ready"], false);
        submit("alice", review(&head, "pass")).unwrap();
        let passed = row(&registry);
        assert_eq!(passed["reviews"], json!({"alice":{"verdict":"pass","head_sha":head}}));
        assert_eq!((&passed["pow"]["ready"], &passed["merged"]), (&json!(true), &json!(false)));
        // alice 合并：目标分支走到交回的提交上，已合并。审查两次、合并一次，也都告诉了。
        let confirm = |r: &Value| json!({"work_id":work, "head_sha":r["head_sha"], "base_sha":r["base_sha"],
            "acceptance_sha256":r["acceptance_sha256"]});
        assert_eq!(passed["command_sha256"], task.policy.command_sha256);
        assert_eq!(passed["output_sha256"], "a".repeat(64));
        assert_ne!(passed["acceptance_sha256"], failed["acceptance_sha256"]);
        assert!(matches!(pod.merge(&registry, "alice", "alpha", confirm(&failed)), Err(Error::Conflict)));
        assert!(matches!(pod.merge(&owner, "alice", "alpha", confirm(&passed)), Err(Error::Denied)));
        let mut stale = confirm(&passed);
        stale["base_sha"] = json!("3".repeat(40));
        assert!(matches!(pod.merge(&registry, "alice", "alpha", stale), Err(Error::Conflict)));
        let incomplete = json!({"work_id":work, "head_sha":head, "base_sha":base});
        assert!(matches!(pod.merge(&registry, "alice", "alpha", incomplete), Err(Error::Invalid)));
        assert_eq!(git(&["rev-parse","main"], b""), base);
        let result = pod.merge(&registry, "alice", "alpha", confirm(&passed)).unwrap();
        assert_eq!(result["base_sha"], base);
        assert_eq!(result["acceptance_sha256"], passed["acceptance_sha256"]);
        let merged = row(&registry);
        assert_eq!(merged["merged"], true);
        assert_eq!(confirm(&merged), confirm(&passed));
        assert_eq!(told(), [["alice"; 5], ["bob"; 5]].concat());
        assert_eq!(pod.merge(&registry, "alice", "alpha", confirm(&passed)).unwrap(), result);
        assert!(matches!(pod.merge(&registry, "alice", "alpha", confirm(&failed)), Err(Error::Conflict)));
    }

    #[test]
    fn rebase_follows_main_forward_for_the_worker_only() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-rebase-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let blob = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let tree = git(&["mktree"], format!("100644 blob {blob}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &tree, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        let active = json!({"role":"member","status":"active"});
        let registry = json!({"projects":{"alpha":{}}, "members":{"alice":active, "bob":active},
            "grants":{"alice":{"alpha":"handback"}, "bob":{"alpha":"merge"}}});
        let privacy = vessel_intel::Privacy::default();
        let pod = Pod { db:&db, shared_root:&root, git_root:&root };
        let made = pod.create_card(&registry, "alice", "alpha", "alice", "补一条测试", None, None, &privacy).unwrap();
        let work = made["work_id"].as_str().unwrap();

        // 主线没动：什么都不换。
        assert_eq!(pod.rebase(&registry, "alice", "alpha", work).unwrap()["changed"], false);
        // 别人的卡换不了。
        assert!(matches!(pod.rebase(&registry, "bob", "alpha", work), Err(Error::Denied)));

        // 主线往前走了一步：基线跟上，旧证据作废。
        let mut task = get(&Connection::open(&db).unwrap(), "alpha", work).unwrap();
        task.evidence.head_sha = "2".repeat(40);
        Connection::open(&db).unwrap().execute("UPDATE vessel_pod_tasks SET document=?1 WHERE project='alpha' AND work_id=?2",
            params![encode(&task).unwrap(), work]).unwrap();
        let ahead = git(&["commit-tree", &tree, "-p", &base, "-m", "someone else merged"], b"");
        git(&["update-ref", "refs/heads/main", &ahead], b"");
        let moved = pod.rebase(&registry, "alice", "alpha", work).unwrap();
        assert_eq!((moved["changed"].clone(), moved["base_sha"].clone()), (json!(true), json!(ahead)));
        let task = get(&Connection::open(&db).unwrap(), "alpha", work).unwrap();
        assert_eq!(task.policy.base_sha, ahead);
        assert!(task.evidence.head_sha.is_empty());

        // 主线被改写（新头不包含原来的基线）：不换。
        let rewritten = git(&["commit-tree", &tree, "-m", "rewritten history"], b"");
        git(&["update-ref", "refs/heads/main", &rewritten], b"");
        assert!(matches!(pod.rebase(&registry, "alice", "alpha", work), Err(Error::Conflict)));

        // 合并过的卡不能换。
        git(&["update-ref", "refs/heads/main", &ahead], b"");
        git(&["update-ref", &pow::merged_ref("alpha", work), &ahead], b"");
        assert!(matches!(pod.rebase(&registry, "alice", "alpha", work), Err(Error::Conflict)));
    }

    #[test]
    fn ready_tasks_use_refs_outside_the_200_branch_projection() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-refs-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8], second: u8| {
            let at = format!("2001-01-01T00:00:{second:02}+00:00");
            let result = proc::run_input(server_git().current_dir(&repo)
                .env("GIT_AUTHOR_DATE", &at).env("GIT_COMMITTER_DATE", &at)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"", 0);
        let tree = git(&["mktree"], b"", 0);
        let base = git(&["commit-tree", &tree, "-m", "base"], b"", 1);
        let blob = git(&["hash-object", "-w", "--stdin"], b"fix", 2);
        let changed_tree = git(&["mktree"], format!("100644 blob {blob}\tfile\n").as_bytes(), 2);
        let head = git(&["commit-tree", &changed_tree, "-p", &base, "-m", "handback"], b"", 2);
        let later = git(&["commit-tree", &changed_tree, "-p", &head, "-m", "later"], b"", 3);
        let work_id = "wk-20261201-2059-acde";
        let source_ref = format!("refs/heads/handback/alice/{work_id}");
        let target_ref = "refs/heads/main";
        let mut updates = format!("create {target_ref} {base}\ncreate {source_ref} {head}\n");
        for n in 0..248 {
            use std::fmt::Write;
            writeln!(updates, "create refs/heads/later-{n:03} {later}").unwrap();
        }
        git(&["update-ref", "--stdin"], updates.as_bytes(), 3);
        assert_eq!(git(&["for-each-ref", "refs/heads"], b"", 3).lines().count(), 250);

        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        let command = vec!["check".into()];
        let command_sha256 = pow::command_digest(&command);
        let mut task = Task {
            work_id: work_id.into(),
            title: "Verified task".into(),
            command,
            worker: "alice".into(),
            policy: Policy {
                base_sha: base, source_ref: source_ref.clone(), target_ref: target_ref.into(),
                tester: "tester".into(), command_sha256: command_sha256.clone(), paths: vec!["file".into()],
                max_files: 1, reviewers: vec![
                    Reviewer { member: "review-a".into(), provider: "openai".into() },
                    Reviewer { member: "review-b".into(), provider: "anthropic".into() },
                ], tier: Tier::Strict,
            },
            evidence: Evidence {
                head_sha: head.clone(),
                test: Some(TestRecord { actor:"tester".into(), head_sha:head.clone(), command_sha256,
                    exit_code:0, output_sha256:"a".repeat(64) }),
                reviews: ["review-a", "review-b"].into_iter().map(|id| (id.into(), ReviewRecord {
                    head_sha:head.clone(), verdict:"pass".into(), report_sha256:"b".repeat(64),
                })).collect(),
            },
            verification: Verification::default(),
        };
        task.verification = pow::verify(&Repo::open(&repo).unwrap(), &task.policy, &task.evidence);
        assert!(task.verification.pass());
        Connection::open(&db).unwrap().execute("INSERT INTO vessel_pod_tasks VALUES ('alpha',?1,?2)",
            params![work_id, encode(&task).unwrap()]).unwrap();
        let active = json!({"role":"member","status":"active"});
        let registry = json!({"projects":{"alpha":{}}, "members":{
            "alice":{"role":"owner","status":"active"}, "tester":active, "review-a":active, "review-b":active
        }, "grants":{"tester":{"alpha":"ro"}, "review-a":{"alpha":"ro"}, "review-b":{"alpha":"ro"}}});
        let pod = Pod { db:&db, shared_root:&root, git_root:&root };
        let view = pod.view(&registry, "alice", "alpha", None, 0).unwrap();
        let branches = view["branches"].as_array().unwrap();
        assert_eq!(branches.len(), 200);
        assert_eq!(view["branches_truncated"], true);
        assert!(branches.iter().all(|row| row["ref"] != source_ref && row["ref"] != target_ref));
        assert_eq!(view["tasks"][0]["pow"]["ready"], true);
        assert_eq!((&view["tasks"][0]["merged"], &view["tasks"][0]["can_merge"]), (&json!(false), &json!(["alice"])));
        assert_eq!(view["tasks"][0]["reviewers"], json!(["review-a", "review-b"]));

        git(&["update-ref", target_ref, &later], b"", 3);
        assert_eq!(pod.view(&registry, "alice", "alpha", None, 0).unwrap()["tasks"][0]["pow"]["ready"], false);
        git(&["update-ref", target_ref, &head], b"", 3);
        let merged = pod.view(&registry, "alice", "alpha", None, 0).unwrap();
        assert_eq!((&merged["tasks"][0]["pow"]["ready"], &merged["tasks"][0]["merged"]), (&json!(true), &json!(true)));
        git(&["update-ref", "-d", &source_ref], b"", 3);
        assert_eq!(pod.view(&registry, "alice", "alpha", None, 0).unwrap()["tasks"][0]["pow"]["ready"], false);
    }

    #[test]
    fn waiting_reviews_come_from_the_recorded_evidence_without_git() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-waiting-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        let (head, older) = ("2".repeat(40), "3".repeat(40));
        // 交回了、接卡人自己的验收也过了，审查人还没审。各用例在这上面改档位和证据。
        let task = |work: &str, tier: Tier, reviewers: &[&str]| Task {
            work_id: work.into(), title: "x".into(), worker: "bob".into(), command: vec!["check".into()],
            policy: Policy { base_sha: "1".repeat(40), source_ref: format!("refs/heads/handback/bob/{work}"),
                target_ref: "refs/heads/main".into(), tester: "bob".into(), command_sha256: "c".repeat(64),
                paths: Vec::new(), max_files: LIGHT_MAX_FILES, tier,
                reviewers: reviewers.iter().map(|m| Reviewer { member: (*m).into(), provider: String::new() }).collect() },
            evidence: Evidence { head_sha: head.clone(), ..Evidence::default() },
            verification: Verification { commit: true, test: true, ..Verification::default() },
        };
        let review = |at: &str, verdict: &str| ReviewRecord { head_sha: at.into(), verdict: verdict.into(), report_sha256: "b".repeat(64) };
        let waiting = task("wk-20261204-0900-0001", Tier::Standard, &["alice"]);
        // 轻档不要审查。
        let light = task("wk-20261204-0900-0002", Tier::Light, &[]);
        // 还没交回。
        let mut fresh = task("wk-20261204-0900-0003", Tier::Standard, &["alice"]);
        fresh.evidence.head_sha.clear();
        fresh.verification = Verification::default();
        // 交回了，验收的测试还没过；提交没过（比如基线不是祖先）也一样。
        let mut untested = task("wk-20261204-0900-0004", Tier::Standard, &["alice"]);
        untested.verification.test = false;
        let mut unrelated = task("wk-20261204-0900-0005", Tier::Standard, &["alice"]);
        unrelated.verification.commit = false;
        // 在这个提交上给过结论了：通过、要改都算。
        let mut passed = task("wk-20261204-0900-0006", Tier::Standard, &["alice"]);
        passed.evidence.reviews.insert("alice".into(), review(&head, "pass"));
        let mut failed = task("wk-20261204-0900-0007", Tier::Standard, &["alice"]);
        failed.evidence.reviews.insert("alice".into(), review(&head, "fail"));
        // 审的是上一次交回的提交：还在等。
        let mut stale = task("wk-20261204-0900-0008", Tier::Standard, &["alice"]);
        stale.evidence.reviews.insert("alice".into(), review(&older, "pass"));
        // 严格档两位，一位审过了：等另一位。
        let mut strict = task("wk-20261204-0900-0009", Tier::Strict, &["carol", "dave"]);
        strict.evidence.reviews.insert("carol".into(), review(&head, "pass"));
        let other = task("wk-20261204-0900-000a", Tier::Standard, &["alice"]);
        let conn = Connection::open(&db).unwrap();
        for (project, task) in [("alpha", &waiting), ("alpha", &light), ("alpha", &fresh), ("alpha", &untested),
            ("alpha", &unrelated), ("alpha", &passed), ("alpha", &failed), ("alpha", &stale), ("alpha", &strict), ("beta", &other)] {
            conn.execute("INSERT INTO vessel_pod_tasks VALUES (?1,?2,?3)", params![project, task.work_id, encode(task).unwrap()]).unwrap();
        }
        // 读不出来的任务跳过，不挡别的。
        conn.execute("INSERT INTO vessel_pod_tasks VALUES ('alpha','wk-20261204-0900-000b','{')", []).unwrap();
        let registry = json!({"projects":{"alpha":{},"beta":{}}, "members":{}, "grants":{}});
        // 仓库不在也照样算：不跑 git。
        let pod = Pod { db:&db, shared_root:&root, git_root:&root.join("missing") };
        let named = |work: &str, who: &[&str]| (work.to_owned(), who.iter().map(|m| (*m).to_owned()).collect::<Vec<_>>());
        assert_eq!(pod.waiting_reviews(&registry, "alpha"), vec![named("wk-20261204-0900-0001", &["alice"]),
            named("wk-20261204-0900-0008", &["alice"]), named("wk-20261204-0900-0009", &["dave"])]);
        assert_eq!(pod.waiting_reviews(&registry, "Beta"), vec![named("wk-20261204-0900-000a", &["alice"])]);
        assert!(pod.waiting_reviews(&registry, "gamma").is_empty());
    }

    #[test]
    fn create_card_rejects_whitespace_and_private_or_cross_project_title_or_command() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-card-priv-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let blob = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let tree = git(&["mktree"], format!("100644 blob {blob}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &tree, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        let active = json!({"role":"member","status":"active"});
        let registry = json!({
            "projects": {"alpha": {}, "beta": {}},
            "members": {"alice": active},
            "grants": {"alice": {"alpha": "handback"}}
        });
        let privacy = vessel_intel::Privacy::new(vec![vessel_intel::digest("sealed-secret")]);
        let pod = Pod { db: &db, shared_root: &root, git_root: &root };

        assert!(matches!(
            pod.create_card(&registry, "alice", "alpha", "alice", "修测试", Some(vec!["   ".into()]), None, &privacy),
            Err(Error::Invalid)
        ));
        assert!(matches!(
            pod.create_card(&registry, "alice", "alpha", "alice", "修测试", Some(vec!["echo".into(), "a\nb".into()]), None, &privacy),
            Err(Error::Invalid)
        ));
        for bad_cmd in [
            vec!["cat".into(), ["/", "home", "/alice/.env"].concat()],
            vec!["cargo".into(), "test".into(), "beta".into()],
            vec!["echo".into(), "sealed-secret".into()],
        ] {
            assert!(
                matches!(pod.create_card(&registry, "alice", "alpha", "alice", "修测试", Some(bad_cmd), None, &privacy), Err(Error::Denied))
            );
        }
        for bad_title in ["贴一段私密日志", "顺便改下 beta", "涉及 sealed-secret"] {
            assert!(
                matches!(pod.create_card(&registry, "alice", "alpha", "alice", bad_title, None, None, &privacy), Err(Error::Denied))
            );
        }
        let rows: i64 = Connection::open(&db).unwrap()
            .query_row("SELECT count(*) FROM vessel_pod_tasks", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn pod_view_keeps_earlier_merged_card_true_after_later_card_advances_main() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-multi-merge-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let b0 = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let t0 = git(&["mktree"], format!("100644 blob {b0}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &t0, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        drop(vessel_intel::Database::open(&db).unwrap());
        let registry = json!({
            "projects": {"alpha": {}},
            "members": {"alice": {"role": "owner", "status": "active"}},
            "grants": {}
        });
        let privacy = vessel_intel::Privacy::default();
        let pod = Pod { db: &db, shared_root: &root, git_root: &root };

        // 卡片 C1 合并到 H1。
        let c1 = pod.create_card(&registry, "alice", "alpha", "alice", "第一张卡", None, None, &privacy).unwrap();
        let w1 = c1["work_id"].as_str().unwrap().to_owned();
        let cmd_sha = get(&Connection::open(&db).unwrap(), "alpha", &w1).unwrap().policy.command_sha256;
        let b1 = git(&["hash-object", "-w", "--stdin"], b"[package]\nname = \"c1\"\n");
        let t1 = git(&["mktree"], format!("100644 blob {b1}\tCargo.toml\n").as_bytes());
        let h1 = git(&["commit-tree", &t1, "-p", &base, "-m", "c1"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{w1}"), &h1], b"");
        pod.evidence(&registry, "alice", "alpha", &w1, json!({"type":"handback","head_sha":h1})).unwrap();
        pod.evidence(&registry, "alice", "alpha", &w1, json!({"type":"test","head_sha":h1,"command_sha256":cmd_sha,
            "exit_code":0,"output_sha256":"a".repeat(64)})).unwrap();
        pod.merge(&registry, "alice", "alpha", json!({"work_id":w1,"head_sha":h1})).unwrap();

        // 卡片 C2 随后合并，把 main 推进到 H2。
        let c2 = pod.create_card(&registry, "alice", "alpha", "alice", "第二张卡", None, None, &privacy).unwrap();
        let w2 = c2["work_id"].as_str().unwrap().to_owned();
        let b2 = git(&["hash-object", "-w", "--stdin"], b"[package]\nname = \"c2\"\n");
        let t2 = git(&["mktree"], format!("100644 blob {b2}\tCargo.toml\n").as_bytes());
        let h2 = git(&["commit-tree", &t2, "-p", &h1, "-m", "c2"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{w2}"), &h2], b"");
        pod.evidence(&registry, "alice", "alpha", &w2, json!({"type":"handback","head_sha":h2})).unwrap();
        pod.evidence(&registry, "alice", "alpha", &w2, json!({"type":"test","head_sha":h2,"command_sha256":cmd_sha,
            "exit_code":0,"output_sha256":"b".repeat(64)})).unwrap();
        pod.merge(&registry, "alice", "alpha", json!({"work_id":w2,"head_sha":h2})).unwrap();

        // main 已经停在 H2，但 Pod::view 必须仍然把 C1 和 C2 都报成 merged: true。
        let view = pod.view(&registry, "alice", "alpha", None, 0).unwrap();
        let tasks = view["tasks"].as_array().unwrap();
        let row = |w: &str| tasks.iter().find(|r| r["work_id"] == w).unwrap().clone();
        assert_eq!(row(&w1)["head_sha"], h1);
        assert_eq!(row(&w1)["merged"], true);
        assert_eq!(row(&w2)["head_sha"], h2);
        assert_eq!(row(&w2)["merged"], true);
    }

    #[test]
    fn link_review_is_rejected_on_strict_task_and_allowed_on_standard_task() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-link-review-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let b0 = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let t0 = git(&["mktree"], format!("100644 blob {b0}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &t0, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        drop(vessel_intel::Database::open(&db).unwrap());
        let active = json!({"role":"member","status":"active"});
        let registry = json!({
            "projects": {"alpha": {}},
            "members": {"owner": {"role":"owner","status":"active"}, "bob": active, "tester": active, "rev1": active, "rev2": active},
            "grants": {"bob": {"alpha": "handback"}, "tester": {"alpha": "ro"}, "rev1": {"alpha": "ro"}, "rev2": {"alpha": "ro"}}
        });
        let pod = Pod { db: &db, shared_root: &root, git_root: &root };

        // 严格档任务：bvl_（is_link=true）审必须被拒且不落任何证据；bm_（is_link=false）可审。
        let strict = pod.create(&registry, "owner", "alpha", json!({
            "title": "严格档任务", "worker": "bob", "tester": "tester",
            "command": ["cargo", "test"], "paths": ["Cargo.toml"], "max_files": 2,
            "reviewers": [{"member": "rev1", "provider": "openai"}, {"member": "rev2", "provider": "anthropic"}]
        })).unwrap();
        let strict_w = strict["work_id"].as_str().unwrap().to_owned();
        let b1 = git(&["hash-object", "-w", "--stdin"], b"[package]\nname = \"strict\"\n");
        let t1 = git(&["mktree"], format!("100644 blob {b1}\tCargo.toml\n").as_bytes());
        let h1 = git(&["commit-tree", &t1, "-p", &base, "-m", "strict fix"], b"");
        git(&["update-ref", &format!("refs/heads/handback/bob/{strict_w}"), &h1], b"");
        pod.evidence(&registry, "bob", "alpha", &strict_w, json!({"type":"handback","head_sha":h1})).unwrap();

        assert!(matches!(
            pod.review_card(&registry, "rev1", "alpha", &strict_w, &h1, "pass", &"a".repeat(64), true),
            Err(Error::Denied)
        ));
        assert!(get(&Connection::open(&db).unwrap(), "alpha", &strict_w).unwrap().evidence.reviews.is_empty());
        pod.review_card(&registry, "rev1", "alpha", &strict_w, &h1, "pass", &"a".repeat(64), false).unwrap();
        assert_eq!(get(&Connection::open(&db).unwrap(), "alpha", &strict_w).unwrap().evidence.reviews["rev1"].verdict, "pass");

        let explicit = pod.create(&registry, "owner", "alpha", json!({
            "title": "标准档任务", "tier": "standard", "worker": "bob", "tester": "tester",
            "command": ["cargo", "test"], "paths": ["Cargo.toml"], "max_files": 2,
            "reviewers": [{"member": "rev1", "provider": "openai"}]
        })).unwrap();
        let saved = get(&Connection::open(&db).unwrap(), "alpha", explicit["work_id"].as_str().unwrap()).unwrap();
        assert_eq!(saved.policy.tier, Tier::Standard);
        assert_eq!(saved.policy.reviewers.len(), 1);

        // 标准档卡片：bvl_（is_link=true）可正常审。
        let privacy = vessel_intel::Privacy::default();
        let std_card = pod.create_card(&registry, "owner", "alpha", "bob", "标准档卡片", None, Some("owner"), &privacy).unwrap();
        let std_w = std_card["work_id"].as_str().unwrap().to_owned();
        git(&["update-ref", &format!("refs/heads/handback/bob/{std_w}"), &h1], b"");
        pod.evidence(&registry, "bob", "alpha", &std_w, json!({"type":"handback","head_sha":h1})).unwrap();
        pod.review_card(&registry, "owner", "alpha", &std_w, &h1, "pass", &"b".repeat(64), true).unwrap();
        assert_eq!(get(&Connection::open(&db).unwrap(), "alpha", &std_w).unwrap().evidence.reviews["owner"].verdict, "pass");
    }

    #[test]
    fn rebase_blocks_strict_and_preupgrade_merged_and_resets_returned_help_card() {
        let root = crate::platform::preferred_tmp_dir().join(format!("pod-rebase-fixes-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let repo = root.join("alpha.git");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo)
                .args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let b0 = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let t0 = git(&["mktree"], format!("100644 blob {b0}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &t0, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");
        let db = root.join("vessel.db");
        initialize(&db).unwrap();
        drop(vessel_intel::Database::open(&db).unwrap());
        let active = json!({"role":"member","status":"active"});
        let registry = json!({
            "projects": {"alpha": {}},
            "members": {"owner": {"role":"owner","status":"active"}, "alice": active, "tester": active, "rev1": active, "rev2": active},
            "grants": {"alice": {"alpha": "handback"}, "tester": {"alpha": "ro"}, "rev1": {"alpha": "ro"}, "rev2": {"alpha": "ro"}}
        });
        let privacy = vessel_intel::Privacy::default();
        let pod = Pod { db: &db, shared_root: &root, git_root: &root };

        // (a) 严格档任务不能 rebase（即使 main 往前走了，也回 Conflict 且证据不被清空）。
        let strict = pod.create(&registry, "owner", "alpha", json!({
            "title": "严格档不可变基", "worker": "alice", "tester": "tester",
            "command": ["cargo", "test"], "paths": ["Cargo.toml"], "max_files": 2,
            "reviewers": [{"member": "rev1", "provider": "openai"}, {"member": "rev2", "provider": "anthropic"}]
        })).unwrap();
        let strict_w = strict["work_id"].as_str().unwrap().to_owned();
        let h_strict = git(&["commit-tree", &t0, "-p", &base, "-m", "strict work"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{strict_w}"), &h_strict], b"");
        pod.evidence(&registry, "alice", "alpha", &strict_w, json!({"type":"handback","head_sha":h_strict})).unwrap();
        let main1 = git(&["commit-tree", &t0, "-p", &base, "-m", "main1"], b"");
        git(&["update-ref", "refs/heads/main", &main1], b"");
        assert!(matches!(pod.rebase(&registry, "alice", "alpha", &strict_w), Err(Error::Conflict)));
        let strict_after = get(&Connection::open(&db).unwrap(), "alpha", &strict_w).unwrap();
        assert_eq!((strict_after.policy.base_sha, strict_after.evidence.head_sha), (base.clone(), h_strict));

        // (b) 预升级已合并任务（没有 refs/vessel/merged/，但 evidence.head_sha 已是 main 祖先）：回 Conflict。
        let pre = pod.create_card(&registry, "alice", "alpha", "alice", "预升级合并卡", None, None, &privacy).unwrap();
        let pre_w = pre["work_id"].as_str().unwrap().to_owned();
        let h_pre = git(&["commit-tree", &t0, "-p", &main1, "-m", "pre-upgrade merged"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{pre_w}"), &h_pre], b"");
        pod.evidence(&registry, "alice", "alpha", &pre_w, json!({"type":"handback","head_sha":h_pre})).unwrap();
        let main2 = git(&["commit-tree", &t0, "-p", &h_pre, "-m", "later commit after pre-upgrade merge"], b"");
        git(&["update-ref", "refs/heads/main", &main2], b"");
        assert!(matches!(pod.rebase(&registry, "alice", "alpha", &pre_w), Err(Error::Conflict)));

        // (c) 轻档已交回卡（help_cards.status='returned'）：rebase 同一事务内重置 help_cards 为 accepted / proof=NULL。
        let card = pod.create_card(&registry, "alice", "alpha", "alice", "已交回等待变基", None, None, &privacy).unwrap();
        let card_w = card["work_id"].as_str().unwrap().to_owned();
        let h_old = git(&["commit-tree", &t0, "-p", &main2, "-m", "sibling work"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{card_w}"), &h_old], b"");
        pod.evidence(&registry, "alice", "alpha", &card_w, json!({"type":"handback","head_sha":h_old})).unwrap();
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute(
                "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at) VALUES ('alpha',1,'T','alice',?1,1)",
                params![card_w],
            ).unwrap();
            conn.execute(
                "INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,proof,created_at)
                 VALUES ('alpha',?1,1,'alice','alice','{}','returned','{\"head_sha\":\"old\"}',1)",
                params![card_w],
            ).unwrap();
        }
        let main3 = git(&["commit-tree", &t0, "-p", &main2, "-m", "other card merged"], b"");
        git(&["update-ref", "refs/heads/main", &main3], b"");
        let rebased = pod.rebase(&registry, "alice", "alpha", &card_w).unwrap();
        assert_eq!((&rebased["changed"], &rebased["base_sha"]), (&json!(true), &json!(main3)));
        let task_after = get(&Connection::open(&db).unwrap(), "alpha", &card_w).unwrap();
        assert_eq!(task_after.policy.base_sha, main3);
        assert!(task_after.evidence.head_sha.is_empty());
        let (status, proof): (String, Option<String>) = Connection::open(&db).unwrap().query_row(
            "SELECT status, proof FROM help_cards WHERE project_id='alpha' AND work_id=?1",
            params![card_w],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!((status.as_str(), proof), ("accepted", None));
    }
}
