pub(crate) mod secrets;

use crate::{git, process::capture, vessel_client::private_marker};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

pub const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(15 * 60);
const BUNDLE_LIMIT: usize = 50 * 1024 * 1024;
pub const CHECKPOINT_QUOTA_BYTES: u64 = 200 * 1024 * 1024;
pub const MAX_BUNDLE_FILES: usize = 32;
const MAX_REVIEW_MARKS: usize = 256;
const MAX_COMMENT_BYTES: usize = 2048;
const MAX_INSERT_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewOp {
    Strike,
    Comment,
    Insert,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewDecision {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewMark {
    pub id: String,
    pub round: u32,
    pub op: ReviewOp,
    pub line_start: usize,
    pub line_end: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub author: String,
    pub decision: ReviewDecision,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewConflict {
    OverlappingStrike {
        first_id: String,
        second_id: String,
        start: usize,
        end: usize,
    },
    InsertInsideStruckRange {
        insert_id: String,
        strike_id: String,
        anchor: usize,
    },
    DuplicateMarkId {
        id: String,
    },
    ConflictingMarkMutation {
        id: String,
    },
    OutOfBounds {
        id: String,
    },
    InvalidPayload {
        id: String,
    },
    SensitiveContent {
        id: String,
    },
    TooManyMarks {
        count: usize,
        limit: usize,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinalizeStats {
    pub applied_strikes: usize,
    pub applied_inserts: usize,
    pub stripped_comments: usize,
    pub stripped_pending: usize,
    pub stripped_rejected: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinalizedHandover {
    pub markdown: String,
    pub sha256: String,
    pub stats: FinalizeStats,
}

pub fn redact_handover_text(text: &str) -> String {
    secrets::redact_text(text)
}

fn normalized_lines(source: &str) -> Vec<&str> {
    if source.is_empty() {
        return Vec::new();
    }
    source
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

pub fn merge_review_rounds(rounds: &[&[ReviewMark]]) -> Result<Vec<ReviewMark>, Vec<ReviewConflict>> {
    let mut merged: BTreeMap<String, ReviewMark> = BTreeMap::new();
    let mut conflicts = Vec::new();
    for round_marks in rounds {
        let mut seen_in_round = BTreeSet::new();
        for mark in *round_marks {
            if !seen_in_round.insert(mark.id.as_str()) {
                conflicts.push(ReviewConflict::DuplicateMarkId {
                    id: mark.id.clone(),
                });
                continue;
            }
            match merged.get_mut(&mark.id) {
                None => {
                    merged.insert(mark.id.clone(), mark.clone());
                }
                Some(existing) => {
                    let immutable_differs = existing.op != mark.op
                        || existing.line_start != mark.line_start
                        || existing.line_end != mark.line_end
                        || existing.text != mark.text
                        || existing.author != mark.author;
                    if immutable_differs {
                        conflicts.push(ReviewConflict::ConflictingMarkMutation {
                            id: mark.id.clone(),
                        });
                        continue;
                    }
                    let incoming_order = (mark.round, mark.created_at);
                    let existing_order = (existing.round, existing.created_at);
                    if incoming_order > existing_order {
                        existing.decision = mark.decision;
                        existing.round = mark.round;
                        existing.created_at = mark.created_at;
                    } else if incoming_order == existing_order && existing.decision != mark.decision
                    {
                        match (existing.decision, mark.decision) {
                            (ReviewDecision::Pending, decision) => {
                                existing.decision = decision;
                            }
                            (_, ReviewDecision::Pending) => {}
                            _ => {
                                conflicts.push(ReviewConflict::ConflictingMarkMutation {
                                    id: mark.id.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    if merged.len() > MAX_REVIEW_MARKS {
        conflicts.push(ReviewConflict::TooManyMarks {
            count: merged.len(),
            limit: MAX_REVIEW_MARKS,
        });
    }
    if !conflicts.is_empty() {
        return Err(conflicts);
    }
    let mut ordered: Vec<ReviewMark> = merged.into_values().collect();
    ordered.sort_by(|a, b| {
        (a.round, a.created_at, a.id.as_str()).cmp(&(b.round, b.created_at, b.id.as_str()))
    });
    Ok(ordered)
}

pub fn detect_review_conflicts(source: &str, marks: &[ReviewMark]) -> Vec<ReviewConflict> {
    let mut conflicts = Vec::new();
    let lines = normalized_lines(source);
    let total_lines = lines.len();

    if marks.len() > MAX_REVIEW_MARKS {
        conflicts.push(ReviewConflict::TooManyMarks {
            count: marks.len(),
            limit: MAX_REVIEW_MARKS,
        });
    }
    if secrets::contains_credential(source.as_bytes())
        || secrets::contains_internal_address(source)
        || private_marker(source)
    {
        conflicts.push(ReviewConflict::SensitiveContent {
            id: "source_markdown".into(),
        });
    }

    let mut seen_ids = BTreeSet::new();
    let mut accepted_strikes: Vec<(&str, usize, usize)> = Vec::new();
    let mut accepted_inserts: Vec<(&str, usize)> = Vec::new();

    for mark in marks {
        if !git::safe_id(&mark.id, 80) || !git::safe_id(&mark.author, 64) {
            conflicts.push(ReviewConflict::InvalidPayload {
                id: mark.id.clone(),
            });
            continue;
        }
        if !seen_ids.insert(mark.id.as_str()) {
            conflicts.push(ReviewConflict::DuplicateMarkId {
                id: mark.id.clone(),
            });
            continue;
        }
        match mark.op {
            ReviewOp::Strike => {
                if total_lines == 0
                    || mark.line_start == 0
                    || mark.line_end < mark.line_start
                    || mark.line_end > total_lines
                {
                    conflicts.push(ReviewConflict::OutOfBounds {
                        id: mark.id.clone(),
                    });
                    continue;
                }
                if mark
                    .text
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                {
                    conflicts.push(ReviewConflict::InvalidPayload {
                        id: mark.id.clone(),
                    });
                    continue;
                }
                if mark.decision == ReviewDecision::Accepted {
                    accepted_strikes.push((mark.id.as_str(), mark.line_start, mark.line_end));
                }
            }
            ReviewOp::Comment => {
                if total_lines == 0
                    || mark.line_start == 0
                    || mark.line_end < mark.line_start
                    || mark.line_end > total_lines
                {
                    conflicts.push(ReviewConflict::OutOfBounds {
                        id: mark.id.clone(),
                    });
                    continue;
                }
                let Some(text) = mark.text.as_deref().filter(|v| !v.trim().is_empty()) else {
                    conflicts.push(ReviewConflict::InvalidPayload {
                        id: mark.id.clone(),
                    });
                    continue;
                };
                if text.len() > MAX_COMMENT_BYTES || text.contains('\0') {
                    conflicts.push(ReviewConflict::InvalidPayload {
                        id: mark.id.clone(),
                    });
                    continue;
                }
                if secrets::contains_credential(text.as_bytes())
                    || secrets::contains_internal_address(text)
                    || private_marker(text)
                {
                    conflicts.push(ReviewConflict::SensitiveContent {
                        id: mark.id.clone(),
                    });
                    continue;
                }
            }
            ReviewOp::Insert => {
                if mark.line_start > total_lines || mark.line_end != mark.line_start {
                    conflicts.push(ReviewConflict::OutOfBounds {
                        id: mark.id.clone(),
                    });
                    continue;
                }
                let Some(text) = mark.text.as_deref().filter(|v| !v.trim().is_empty()) else {
                    conflicts.push(ReviewConflict::InvalidPayload {
                        id: mark.id.clone(),
                    });
                    continue;
                };
                if text.len() > MAX_INSERT_BYTES || text.contains('\0') {
                    conflicts.push(ReviewConflict::InvalidPayload {
                        id: mark.id.clone(),
                    });
                    continue;
                }
                if secrets::contains_credential(text.as_bytes())
                    || secrets::contains_internal_address(text)
                    || private_marker(text)
                {
                    conflicts.push(ReviewConflict::SensitiveContent {
                        id: mark.id.clone(),
                    });
                    continue;
                }
                if mark.decision == ReviewDecision::Accepted {
                    accepted_inserts.push((mark.id.as_str(), mark.line_start));
                }
            }
        }
    }

    accepted_strikes.sort_by(|a, b| (a.1, a.2, a.0).cmp(&(b.1, b.2, b.0)));
    let mut active: Option<(&str, usize)> = None;
    for &(strike_id, start, end) in &accepted_strikes {
        if let Some((first_id, first_end)) = active {
            if first_end >= start {
                conflicts.push(ReviewConflict::OverlappingStrike {
                    first_id: first_id.to_owned(),
                    second_id: strike_id.to_owned(),
                    start,
                    end: first_end.min(end),
                });
            }
            if end > first_end {
                active = Some((strike_id, end));
            }
        } else {
            active = Some((strike_id, end));
        }
    }

    // Inserting at `anchor == strike_end` cleanly replaces the struck span; inserting
    // strictly inside a multi-line strike (`strike_start <= anchor < strike_end`) splits
    // a deleted range and is flagged as a structural conflict.
    for (insert_id, anchor) in accepted_inserts {
        for &(strike_id, start, end) in &accepted_strikes {
            if anchor >= start && anchor < end {
                conflicts.push(ReviewConflict::InsertInsideStruckRange {
                    insert_id: insert_id.to_owned(),
                    strike_id: strike_id.to_owned(),
                    anchor,
                });
            }
        }
    }

    conflicts
}

pub fn strip_and_finalize(
    source: &str,
    marks: &[ReviewMark],
) -> Result<FinalizedHandover, Vec<ReviewConflict>> {
    let conflicts = detect_review_conflicts(source, marks);
    if !conflicts.is_empty() {
        return Err(conflicts);
    }

    let lines = normalized_lines(source);
    let total_lines = lines.len();
    let mut struck = vec![false; total_lines];
    let mut inserts: BTreeMap<usize, Vec<&ReviewMark>> = BTreeMap::new();
    let mut stats = FinalizeStats::default();

    for mark in marks {
        match (mark.op, mark.decision) {
            (ReviewOp::Comment, _) => {
                stats.stripped_comments += 1;
            }
            (_, ReviewDecision::Pending) => {
                stats.stripped_pending += 1;
            }
            (_, ReviewDecision::Rejected) => {
                stats.stripped_rejected += 1;
            }
            (ReviewOp::Strike, ReviewDecision::Accepted) => {
                stats.applied_strikes += 1;
                for flag in &mut struck[(mark.line_start - 1)..mark.line_end] {
                    *flag = true;
                }
            }
            (ReviewOp::Insert, ReviewDecision::Accepted) => {
                stats.applied_inserts += 1;
                inserts.entry(mark.line_start).or_default().push(mark);
            }
        }
    }

    for list in inserts.values_mut() {
        list.sort_by(|a, b| {
            (a.round, a.created_at, a.id.as_str()).cmp(&(b.round, b.created_at, b.id.as_str()))
        });
    }

    let mut out = Vec::with_capacity(total_lines + stats.applied_inserts);
    if let Some(top) = inserts.get(&0) {
        for mark in top {
            if let Some(text) = &mark.text {
                out.push(text.clone());
            }
        }
    }
    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        if !struck[idx] {
            out.push((*line).to_owned());
        }
        if let Some(after) = inserts.get(&line_no) {
            for mark in after {
                if let Some(text) = &mark.text {
                    out.push(text.clone());
                }
            }
        }
    }

    let markdown = out.join("\n");
    let sha256 = hex::encode(digest(&SHA256, markdown.as_bytes()).as_ref());
    Ok(FinalizedHandover {
        markdown,
        sha256,
        stats,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct Checkpoint {
    pub head: String,
    pub file: PathBuf,
}

impl Checkpoint {
    pub(crate) async fn refresh(
        &mut self,
        repo: &Path,
        dir: &Path,
        base: &str,
    ) -> Result<(), String> {
        *self = checkpoint(repo, dir, base, Some(self)).await?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    EgressLost,
    Interrupted,
    Quota,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Handover {
    pub work_id: String,
    pub base: String,
    pub verified_head: Option<String>,
    pub reason: Reason,
}

impl Handover {
    pub fn new(
        work_id: &str,
        base: &str,
        saved: Option<&Checkpoint>,
        reason: Reason,
    ) -> Result<Self, String> {
        if !git::is_work_id(work_id)
            || !git::sha(base)
            || saved.is_some_and(|item| !git::sha(&item.head))
        {
            return Err("交接标识不合法".into());
        }
        Ok(Self {
            work_id: work_id.into(),
            base: base.into(),
            verified_head: saved.map(|item| item.head.clone()),
            reason,
        })
    }

    pub fn task_prompt(&self) -> String {
        let head = self.verified_head.as_deref().unwrap_or(&self.base);
        format!(
            "继续本机交接单 {}。从已验证提交 {} 检查当前差异并向机主确认后续目标。执行锁定验收测试。只在当前工作分支提交。",
            self.work_id, head
        )
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| "无法创建交接单")?;
        serde_json::to_writer_pretty(&mut file, self).map_err(|_| "无法写交接单")?;
        file.as_file().sync_all().map_err(|_| "无法同步交接单")?;
        file.persist(dir.join("handover.json"))
            .map_err(|_| "无法保存交接单")?;
        Ok(())
    }
}

pub(crate) async fn verify_sensitive_history(
    repo: &Path,
    head: &str,
    old: Option<&str>,
) -> Result<(), String> {
    let range = old.map_or_else(|| head.to_owned(), |old| format!("{old}..{head}"));
    let names = git::git_text(
        repo,
        &[
            "log",
            "--full-history",
            "-m",
            "--format=",
            "--no-renames",
            "--name-only",
            "-z",
            &range,
            "--",
        ],
        16 * 1024 * 1024,
    )
    .await?;
    if names.split_terminator('\0').any(|raw| {
        let trimmed = raw.trim_start_matches('\n');
        !trimmed.is_empty()
            && (git::private_path(Path::new(trimmed))
                || secrets::contains_credential(trimmed.as_bytes()))
    }) {
        return Err("历史含凭证或私有路径，拒绝制作 bundle".into());
    }
    Ok(())
}

async fn bundle_intact(repo: &Path, bundle: &Path, expected_head: &str) -> bool {
    let Some(name) = bundle.to_str() else {
        return false;
    };
    if !bundle.is_file() {
        return false;
    }
    let Ok(refs) = git::git_text(repo, &["bundle", "list-heads", name], 4096).await else {
        return false;
    };
    if refs.trim() != format!("{expected_head} HEAD") {
        return false;
    }
    git::git_text(repo, &["bundle", "verify", name], 4096)
        .await
        .is_ok()
}

async fn verify_repo_intact(verify_git: &Path, base: &str, head: &str) -> bool {
    if !verify_git.is_dir() || !git::ancestor(verify_git, base, head).await {
        return false;
    }
    matches!(
        capture(
            git::command(verify_git).args(["fsck", "--strict", "--no-dangling", head]),
            Duration::from_secs(75),
            32768,
        )
        .await,
        Ok((status, _)) if status.success()
    )
}

async fn build_verified_temp_bundle(
    repo: &Path,
    dir: &Path,
    head: &str,
    exclusion: Option<&str>,
    max_bundle_bytes: usize,
) -> Result<(tempfile::NamedTempFile, u64), String> {
    let mut args = vec!["bundle", "create", "-", "HEAD"];
    let exclude_arg = exclusion.map(|old| format!("^{old}"));
    args.extend(exclude_arg.as_deref());
    let (status, pack) = capture(
        git::command(repo).args(args),
        Duration::from_secs(75),
        max_bundle_bytes,
    )
    .await?;
    if !status.success() {
        return Err("无法生成 Git bundle".into());
    }
    let byte_len = pack.len() as u64;
    let mut temporary =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "无法创建 bundle 临时文件")?;
    temporary
        .write_all(&pack)
        .and_then(|_| temporary.as_file().sync_all())
        .map_err(|_| "无法写 bundle")?;
    drop(pack);
    let name = temporary.path().to_str().ok_or("Bundle 目录编码无效")?;
    let refs = git::git_text(repo, &["bundle", "list-heads", name], 4096).await?;
    if refs.trim() != format!("{head} HEAD") {
        return Err("Bundle 创建期间 HEAD 已改变".into());
    }
    git::git_text(repo, &["bundle", "verify", name], 4096).await?;
    Ok((temporary, byte_len))
}

async fn fetch_and_fsck(
    fsck_repo: &Path,
    bundle_name: &str,
    ancestor_ref: &str,
    head: &str,
) -> Result<(), String> {
    std::fs::create_dir_all(fsck_repo).map_err(|_| "无法建立独立校验目录")?;
    git::git_text(fsck_repo, &["init", "--bare", "--quiet"], 4096).await?;
    git::git_text(
        fsck_repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "-c",
            "fetch.fsckObjects=true",
            "fetch",
            "--quiet",
            "--no-tags",
            bundle_name,
            "HEAD:refs/heads/checkpoint",
        ],
        4096,
    )
    .await?;
    if !git::ancestor(fsck_repo, ancestor_ref, head).await {
        return Err("独立 Bundle 祖先链核验失败".into());
    }
    let (status, _) = capture(
        git::command(fsck_repo).args(["fsck", "--strict", "--no-dangling", head]),
        Duration::from_secs(75),
        32768,
    )
    .await?;
    if !status.success() {
        return Err("独立 Bundle fsck 失败".into());
    }
    Ok(())
}

fn replace_verify_repo(target: &Path, rebuilt: &Path) -> Result<(), String> {
    let parent = target.parent().ok_or("独立校验目录无效")?;
    let stale = parent.join(format!(
        "verify.corrupt.{}",
        crate::random_token::<6>().map_err(|_| "无法生成自愈目录编号")?
    ));
    let had_target = target.exists();
    if had_target {
        std::fs::rename(target, &stale).map_err(|_| "无法隔离损坏的校验目录")?;
    }
    if let Err(_) = std::fs::rename(rebuilt, target) {
        if had_target {
            let _ = std::fs::rename(&stale, target);
        }
        return Err("无法启用自愈后的校验目录".into());
    }
    if had_target {
        let _ = std::fs::remove_dir_all(&stale);
    }
    Ok(())
}

fn bundle_inventory(dir: &Path, exclude: &Path) -> Result<(Vec<PathBuf>, u64), String> {
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    for entry in std::fs::read_dir(dir).map_err(|_| "无法读取检查点目录")? {
        let entry = entry.map_err(|_| "无法遍历检查点目录")?;
        let path = entry.path();
        if path == exclude {
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) == Some("bundle")
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            total_bytes = total_bytes.saturating_add(meta.len());
            files.push(path);
        }
    }
    Ok((files, total_bytes))
}

pub async fn checkpoint(
    repo: &Path,
    dir: &Path,
    base: &str,
    previous: Option<&Checkpoint>,
) -> Result<Checkpoint, String> {
    checkpoint_with_quota(
        repo,
        dir,
        base,
        previous,
        CHECKPOINT_QUOTA_BYTES,
        MAX_BUNDLE_FILES,
    )
    .await
}

pub(crate) async fn checkpoint_with_quota(
    repo: &Path,
    dir: &Path,
    base: &str,
    previous: Option<&Checkpoint>,
    max_dir_bytes: u64,
    max_bundle_files: usize,
) -> Result<Checkpoint, String> {
    if max_dir_bytes == 0 || max_bundle_files == 0 {
        return Err("检查点目录配额配置无效".into());
    }
    let head = git::resolve(repo, "HEAD").await?;
    let old = previous.map(|saved| saved.head.as_str());
    if !git::ancestor(repo, old.unwrap_or(base), &head).await {
        return Err("Bundle 提交祖先链已断开".into());
    }
    let fsck_repo = dir.join("verify.git");
    let mut healing_same_head = false;
    if let Some(saved) = previous.filter(|saved| saved.head == head) {
        if bundle_intact(repo, &saved.file, &head).await
            && verify_repo_intact(&fsck_repo, base, &head).await
        {
            return Ok(saved.clone());
        }
        // Saved bundle or verify.git was corrupted or deleted on disk: self-heal below.
        healing_same_head = true;
    }

    let scan_old = if healing_same_head { None } else { old };
    verify_sensitive_history(repo, &head, scan_old).await?;
    secrets::scan(repo, &head, scan_old)
        .await?
        .record("checkpoint");

    let bundle_cap = BUNDLE_LIMIT.min(usize::try_from(max_dir_bytes).unwrap_or(BUNDLE_LIMIT));
    let mut consolidated_full = healing_same_head || old.is_none();
    let (mut temporary, mut byte_len) = build_verified_temp_bundle(
        repo,
        dir,
        &head,
        if consolidated_full { None } else { old },
        bundle_cap,
    )
    .await
    .map_err(|err| {
        if err.contains("超过上限") {
            "单次检查点 bundle 超过配额上限".into()
        } else {
            err
        }
    })?;
    if byte_len > max_dir_bytes {
        return Err("单次检查点 bundle 超过配额上限".into());
    }

    let name = temporary.path().to_str().ok_or("Bundle 目录编码无效")?.to_owned();
    let verify_result = fetch_and_fsck(&fsck_repo, &name, old.unwrap_or(base), &head).await;
    if verify_result.is_err() {
        // Self-heal corrupted `verify.git` or broken incremental chain from the
        // verified source repository by building a full bundle into a fresh bare repo.
        verify_sensitive_history(repo, &head, None).await?;
        secrets::scan(repo, &head, None)
            .await?
            .record("checkpoint-self-heal");
        let (healed_tmp, healed_len) =
            build_verified_temp_bundle(repo, dir, &head, None, bundle_cap)
                .await
                .map_err(|err| {
                    if err.contains("超过上限") {
                        "单次检查点 bundle 超过配额上限".into()
                    } else {
                        err
                    }
                })?;
        if healed_len > max_dir_bytes {
            return Err("单次检查点 bundle 超过配额上限".into());
        }
        let rebuild_dir = tempfile::Builder::new()
            .prefix("verify-rebuild-")
            .tempdir_in(dir)
            .map_err(|_| "无法建立自愈校验目录")?;
        let healed_name = healed_tmp.path().to_str().ok_or("Bundle 目录编码无效")?;
        fetch_and_fsck(rebuild_dir.path(), healed_name, base, &head).await?;
        let rebuild_path = rebuild_dir.keep();
        replace_verify_repo(&fsck_repo, &rebuild_path)?;
        temporary = healed_tmp;
        byte_len = healed_len;
        consolidated_full = true;
    }

    let file = dir.join(format!("{head}.bundle"));
    let (existing_bundles, existing_bytes) = bundle_inventory(dir, &file)?;
    let over_quota = existing_bytes.saturating_add(byte_len) > max_dir_bytes
        || existing_bundles.len().saturating_add(1) > max_bundle_files;
    let mut prune_old_bundles = false;

    if over_quota {
        if !consolidated_full {
            // Consolidate into a single self-contained full bundle before pruning superseded
            // increments so recovery remains complete even if interrupted.
            verify_sensitive_history(repo, &head, None).await?;
            secrets::scan(repo, &head, None)
                .await?
                .record("checkpoint-compact");
            let (full_tmp, full_len) =
                build_verified_temp_bundle(repo, dir, &head, None, bundle_cap)
                    .await
                    .map_err(|_| "检查点目录配额已满，拒绝继续写入 bundle".to_owned())?;
            if full_len > max_dir_bytes {
                return Err("检查点目录配额已满，拒绝继续写入 bundle".into());
            }
            let full_name = full_tmp.path().to_str().ok_or("Bundle 目录编码无效")?;
            fetch_and_fsck(&fsck_repo, full_name, base, &head).await?;
            temporary = full_tmp;
            byte_len = full_len;
        }
        if byte_len > max_dir_bytes {
            return Err("检查点目录配额已满，拒绝继续写入 bundle".into());
        }
        prune_old_bundles = true;
    }

    if healing_same_head && file.exists() {
        temporary
            .persist(&file)
            .map_err(|_| "无法覆盖修复损坏的 bundle")?;
    } else {
        temporary
            .persist_noclobber(&file)
            .map_err(|_| "无法发布校验后的 bundle")?;
    }

    if prune_old_bundles {
        for stale in existing_bundles {
            let _ = std::fs::remove_file(stale);
        }
    }

    Ok(Checkpoint { head, file })
}

pub async fn seed(source: &Path, dir: &Path, base: &str) -> Result<(PathBuf, Checkpoint), String> {
    // Seed from a stable local commit. The scratch repo has no remotes or inherited hooks.
    let source_head = git::resolve(source, "HEAD").await?;
    if source_head != base {
        return Err("Cage 只接收机主当前检出的基准提交".into());
    }
    let saved = checkpoint(source, dir, base, None).await?;
    let scratch = dir.join("workspace");
    std::fs::create_dir(&scratch).map_err(|_| "无法建立 Cage 独立项目目录")?;
    git::git_text(
        &scratch,
        &["init", "--quiet", "--initial-branch=bridge-cage"],
        4096,
    )
    .await?;
    let bundle = saved.file.to_str().ok_or("Bundle 路径编码无效")?;
    git::git_text(
        &scratch,
        &[
            "-c",
            "protocol.file.allow=always",
            "fetch",
            "--quiet",
            "--no-tags",
            bundle,
            "HEAD:refs/heads/bridge-cage",
        ],
        4096,
    )
    .await?;
    git::git_text(
        &scratch,
        &[
            "-c",
            "core.hooksPath=",
            "reset",
            "--hard",
            "refs/heads/bridge-cage",
        ],
        4096,
    )
    .await?;
    Ok((scratch, saved))
}

pub async fn bring_back(source: &Path, dir: &Path, note: &Handover) -> Result<String, String> {
    let head = note
        .verified_head
        .as_ref()
        .ok_or("没有已验证的 Cage 检查点")?;
    let verified = dir.join("verify.git");
    if !git::ancestor(&verified, &note.base, head).await {
        return Err("交接提交不在已验证祖先链中".into());
    }
    git::git_text(
        &verified,
        &["fsck", "--strict", "--no-dangling", head],
        32768,
    )
    .await?;
    // A durable handover may come from a version that only checked filenames.
    verify_sensitive_history(&verified, head, None).await?;
    secrets::scan(&verified, head, None)
        .await?
        .record("handover-rescan");
    let branch = format!("refs/heads/bridge-handover/{}", note.work_id);
    let local = verified.to_str().ok_or("校验目录编码无效")?;
    let refspec = format!("{head}:{branch}");
    git::git_text(
        source,
        &[
            "-c",
            "protocol.file.allow=always",
            "-c",
            "fetch.fsckObjects=true",
            "fetch",
            "--quiet",
            "--no-tags",
            local,
            &refspec,
        ],
        4096,
    )
    .await?;
    Ok(branch)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn commit(root: &Path, text: &str) -> String {
        std::fs::write(root.join("public.txt"), text).unwrap();
        commit_fixture(root, text).await
    }

    async fn commit_fixture(root: &Path, message: &str) -> String {
        git::git_text(root, &["add", "public.txt"], 4096)
            .await
            .unwrap();
        git::git_text(
            root,
            &[
                "-c",
                "user.name=Bridge",
                "-c",
                "user.email=bridge@example.test",
                "commit",
                "-qm",
                message,
            ],
            4096,
        )
        .await
        .unwrap();
        git::resolve(root, "HEAD").await.unwrap()
    }

    #[tokio::test]
    async fn verifies_full_incremental_and_rejects_rewritten_history() {
        let repo = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        git::git_text(repo.path(), &["init", "--quiet"], 4096)
            .await
            .unwrap();
        let base = commit(repo.path(), "base").await;
        let initial = checkpoint(repo.path(), store.path(), &base, None)
            .await
            .unwrap();
        let next = commit(repo.path(), "next").await;
        let mut increment = checkpoint(repo.path(), store.path(), &base, Some(&initial))
            .await
            .unwrap();
        assert_eq!(increment.head, next);
        let note = Handover::new(
            "wk-20261201-2100-abcd",
            &base,
            Some(&increment),
            Reason::Quota,
        )
        .unwrap();
        note.save(store.path()).unwrap();
        git::git_text(repo.path(), &["reset", "--hard", &base], 4096)
            .await
            .unwrap();
        let broken = commit(repo.path(), "diverged").await;
        assert!(
            increment
                .refresh(repo.path(), store.path(), &base)
                .await
                .is_err()
        );
        assert_eq!(increment.head, next);
        assert!(!store.path().join(format!("{broken}.bundle")).exists());
        let dest = tempfile::tempdir().unwrap();
        git::git_text(dest.path(), &["init", "--quiet"], 4096)
            .await
            .unwrap();
        let recovered = bring_back(dest.path(), store.path(), &note).await.unwrap();
        assert_eq!(
            recovered,
            "refs/heads/bridge-handover/wk-20261201-2100-abcd"
        );
        assert_eq!(git::resolve(dest.path(), &recovered).await.unwrap(), next);
        let replay = tempfile::tempdir().unwrap();
        git::git_text(replay.path(), &["init", "--bare", "--quiet"], 4096)
            .await
            .unwrap();
        for archive in [&initial.file, &increment.file] {
            git::git_text(
                replay.path(),
                &[
                    "fetch",
                    "--no-tags",
                    archive.to_str().unwrap(),
                    "HEAD:refs/heads/recovery",
                ],
                4096,
            )
            .await
            .unwrap();
        }
        assert_eq!(
            git::resolve(replay.path(), "refs/heads/recovery")
                .await
                .unwrap(),
            next
        );
        let scan = secrets::scan(replay.path(), &next, Some(&base))
            .await
            .unwrap();
        assert_eq!(scan.objects, 3);
        scan.record("fallback-increment-replay");
        let mut serialized = serde_json::to_value(&note).unwrap();
        serialized["reason"] = "arbitrary string".into();
        assert!(serde_json::from_value::<Handover>(serialized).is_err());
        let other = store.path().join(".env");
        let cloned = Checkpoint {
            head: next,
            file: other,
        };
        let data = serde_json::to_string(
            &Handover::new(
                "wk-20261201-2100-abcd",
                &base,
                Some(&cloned),
                Reason::EgressLost,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(!data.contains(".env") && !data.contains(repo.path().to_str().unwrap()));
    }

    #[tokio::test]
    async fn an_increment_cannot_carry_a_secret_in_an_ordinary_file_or_deleted_history() {
        let repo = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        git::git_text(repo.path(), &["init", "--quiet"], 4096)
            .await
            .unwrap();
        let base = commit(repo.path(), "base").await;
        let mut saved = checkpoint(repo.path(), store.path(), &base, None)
            .await
            .unwrap();
        let synthetic = ["TOKEN", " = ", "synthetic-r3-example-01234"].concat();
        std::fs::write(repo.path().join("public.txt"), synthetic).unwrap();
        let secret_head = commit_fixture(repo.path(), "fixture update").await;
        let cleansed_head = commit(repo.path(), "replace example").await;
        let error = saved
            .refresh(repo.path(), store.path(), &base)
            .await
            .unwrap_err();
        assert!(error.contains("历史正文") && !error.contains("synthetic-r3"));
        assert_eq!(saved.head, base);
        for head in [secret_head, cleansed_head] {
            assert!(!store.path().join(format!("{head}.bundle")).exists());
        }
        assert_eq!(
            git::resolve(&store.path().join("verify.git"), "refs/heads/checkpoint")
                .await
                .unwrap(),
            base
        );
    }

    #[tokio::test]
    async fn handover_rescan_refuses_a_legacy_increment_with_a_secret() {
        let repo = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        git::git_text(repo.path(), &["init", "--quiet"], 4096)
            .await
            .unwrap();
        let base = commit(repo.path(), "base").await;
        checkpoint(repo.path(), store.path(), &base, None)
            .await
            .unwrap();
        std::fs::write(
            repo.path().join("public.txt"),
            ["API_TOKEN", " = ", "fixture-payload-r4-00123"].concat(),
        )
        .unwrap();
        let head = commit_fixture(repo.path(), "old archive").await;
        let archive = store.path().join("legacy.bundle");
        let name = archive.to_str().unwrap();
        git::git_text(
            repo.path(),
            &["bundle", "create", name, "HEAD", &format!("^{base}")],
            4096,
        )
        .await
        .unwrap();
        let verified = store.path().join("verify.git");
        git::git_text(
            &verified,
            &["fetch", name, "HEAD:refs/heads/checkpoint"],
            4096,
        )
        .await
        .unwrap();
        let saved = Checkpoint {
            head,
            file: archive,
        };
        let note = Handover::new(
            "wk-20261201-2100-abcd",
            &base,
            Some(&saved),
            Reason::Interrupted,
        )
        .unwrap();
        let dest = tempfile::tempdir().unwrap();
        git::git_text(dest.path(), &["init", "--quiet"], 4096)
            .await
            .unwrap();
        let error = bring_back(dest.path(), store.path(), &note)
            .await
            .unwrap_err();
        assert!(error.contains("历史正文") && !error.contains("fixture-payload"));
        assert!(
            git::resolve(
                dest.path(),
                "refs/heads/bridge-handover/wk-20261201-2100-abcd"
            )
            .await
            .is_err()
        );
    }

    fn make_mark(
        id: &str,
        round: u32,
        op: ReviewOp,
        line_start: usize,
        line_end: usize,
        text: Option<&str>,
        decision: ReviewDecision,
        created_at: i64,
    ) -> ReviewMark {
        ReviewMark {
            id: id.into(),
            round,
            op,
            line_start,
            line_end,
            text: text.map(str::to_owned),
            author: "reviewer".into(),
            decision,
            created_at,
        }
    }

    #[test]
    fn batonbox_three_action_conflicts_multi_round_stability_and_one_click_strip() {
        let source = "# 交接单\r\n旧方案A\r\n旧方案B\r\n保留验收\r\n收尾";

        // Overlapping strikes & insert strictly inside a multi-line strike must be rejected.
        let conflicting = vec![
            make_mark("m1", 1, ReviewOp::Strike, 2, 3, None, ReviewDecision::Accepted, 10),
            make_mark("m2", 1, ReviewOp::Strike, 3, 4, None, ReviewDecision::Accepted, 11),
            make_mark(
                "m3",
                1,
                ReviewOp::Insert,
                2,
                2,
                Some("插在删除区间内部"),
                ReviewDecision::Accepted,
                12,
            ),
        ];
        let errs = strip_and_finalize(source, &conflicting).unwrap_err();
        assert!(errs.iter().any(|e| matches!(
            e,
            ReviewConflict::OverlappingStrike {
                first_id,
                second_id,
                ..
            } if first_id == "m1" && second_id == "m2"
        )));
        assert!(errs.iter().any(|e| matches!(
            e,
            ReviewConflict::InsertInsideStruckRange {
                insert_id,
                strike_id,
                anchor: 2,
            } if insert_id == "m3" && strike_id == "m1"
        )));

        // Multi-round merge: round 1 drafts pending marks + comment; round 2 accepts/rejects
        // and adds a second insert at the same replacement anchor; permutation yields same SHA-256.
        let r1 = vec![
            make_mark("s1", 1, ReviewOp::Strike, 2, 3, None, ReviewDecision::Pending, 100),
            make_mark("c1", 1, ReviewOp::Comment, 4, 4, Some("请核对单测"), ReviewDecision::Accepted, 101),
            make_mark("i1", 1, ReviewOp::Insert, 3, 3, Some("新方案一"), ReviewDecision::Pending, 102),
            make_mark("r1", 1, ReviewOp::Insert, 5, 5, Some("将被驳回的补充"), ReviewDecision::Pending, 103),
            make_mark("p1", 1, ReviewOp::Insert, 0, 0, Some("仍待定的头部"), ReviewDecision::Pending, 104),
        ];
        let r2 = vec![
            make_mark("s1", 2, ReviewOp::Strike, 2, 3, None, ReviewDecision::Accepted, 200),
            make_mark("i1", 2, ReviewOp::Insert, 3, 3, Some("新方案一"), ReviewDecision::Accepted, 201),
            make_mark("r1", 2, ReviewOp::Insert, 5, 5, Some("将被驳回的补充"), ReviewDecision::Rejected, 202),
            make_mark("i2", 2, ReviewOp::Insert, 3, 3, Some("新方案二"), ReviewDecision::Accepted, 203),
        ];
        let merged_forward = merge_review_rounds(&[&r1, &r2]).unwrap();
        let merged_reversed = merge_review_rounds(&[&r2, &r1]).unwrap();
        assert_eq!(merged_forward, merged_reversed);

        let finalized_a = strip_and_finalize(source, &merged_forward).unwrap();
        let mut shuffled = merged_forward.clone();
        shuffled.reverse();
        let finalized_b = strip_and_finalize(source, &shuffled).unwrap();
        assert_eq!(finalized_a, finalized_b);
        assert_eq!(
            finalized_a.markdown,
            "# 交接单\n新方案一\n新方案二\n保留验收\n收尾"
        );
        assert_eq!(
            finalized_a.stats,
            FinalizeStats {
                applied_strikes: 1,
                applied_inserts: 2,
                stripped_comments: 1,
                stripped_pending: 1,
                stripped_rejected: 1,
            }
        );

        // Idempotent second strip with zero marks preserves exact markdown and SHA-256.
        let idempotent = strip_and_finalize(&finalized_a.markdown, &[]).unwrap();
        assert_eq!(idempotent.markdown, finalized_a.markdown);
        assert_eq!(idempotent.sha256, finalized_a.sha256);

        // Mutating an existing mark's payload across rounds is rejected.
        let tampered_r2 = vec![make_mark(
            "i1",
            2,
            ReviewOp::Insert,
            3,
            3,
            Some("篡改正文"),
            ReviewDecision::Accepted,
            205,
        )];
        let tamper_err = merge_review_rounds(&[&r1, &tampered_r2]).unwrap_err();
        assert!(tamper_err.iter().any(|e| matches!(
            e,
            ReviewConflict::ConflictingMarkMutation { id } if id == "i1"
        )));

        // Nested strikes inside a wide span report all overlapping pairs, not just adjacent ones.
        let wide_doc = "L1\nL2\nL3\nL4\nL5\nL6\nL7\nL8\nL9\nL10";
        let nested = vec![
            make_mark("sA", 1, ReviewOp::Strike, 1, 10, None, ReviewDecision::Accepted, 1),
            make_mark("sB", 1, ReviewOp::Strike, 2, 3, None, ReviewDecision::Accepted, 2),
            make_mark("sC", 1, ReviewOp::Strike, 5, 6, None, ReviewDecision::Accepted, 3),
        ];
        let nested_conflicts = detect_review_conflicts(wide_doc, &nested);
        assert!(nested_conflicts.iter().any(|c| matches!(
            c,
            ReviewConflict::OverlappingStrike { first_id, second_id, .. }
                if first_id == "sA" && second_id == "sB"
        )));
        assert!(nested_conflicts.iter().any(|c| matches!(
            c,
            ReviewConflict::OverlappingStrike { first_id, second_id, .. }
                if first_id == "sA" && second_id == "sC"
        )));
    }

    #[test]
    fn secrets_and_internal_address_redaction_covers_extended_token_and_network_variants() {
        let dummy_user = "fixture";
        let dummy_password = "invalid".repeat(3);
        let dummy_basic = "Zm9v".repeat(8);
        let auth_cred_url = format!("ssh://{dummy_user}:{dummy_password}@{}/repo",
            std::net::Ipv4Addr::new(10, 26, 2, 4));

        let sample = format!(
            "jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c\n\
             gitlab=glpat-abcdef01234567890123\n\
             bridge=brf_0123456789abcdef0123456789\n\
             google=ya29.a0AfH6SMC0123456789abcdef\n\
             npm=npm_0123456789abcdef0123456789\n\
             hf=hf_0123456789abcdef0123456789\n\
             auth=Basic {dummy_basic}\n\
             lan=192.168.1.44:8009 ts=100.88.10.22:8790 v4=172.16.5.9\n\
             v6=[fd00::1234]:8790 ll=fe80::1 mapped=::ffff:10.0.0.5 lo=::1\n\
             dns=hub.internal,box.ts.net,dev.local,localhost:8791\n\
             uri={auth_cred_url}\n\
             public=8.8.4.4"
        );
        assert!(secrets::contains_credential(sample.as_bytes()));
        assert!(secrets::contains_internal_address(&sample));

        let redacted = redact_handover_text(&sample);
        for leaked in [
            "eyJhbGciOiJIUzI1NiJ9",
            "glpat-",
            "brf_",
            "ya29.",
            "npm_",
            "hf_",
            dummy_basic.as_str(),
            dummy_password.as_str(),
            "192.168.1.44",
            "100.88.10.22",
            "172.16.5.9",
            "10.0.0.10",
            "fd00::1234",
            "fe80::1",
            "10.0.0.5",
            "hub.internal",
            "box.ts.net",
            "dev.local",
            "localhost:8791",
        ] {
            assert!(
                !redacted.contains(leaked),
                "expected {leaked} redacted in:\n{redacted}"
            );
        }
        assert!(redacted.contains("[REDACTED_TOKEN]"));
        assert!(redacted.contains("[REDACTED_ADDR]"));
        assert!(redacted.contains("public=8.8.4.4"));

        // Batonbox conflict detector blocks unredacted tokens and internal addresses.
        let sensitive_mark = make_mark(
            "bad1",
            1,
            ReviewOp::Insert,
            1,
            1,
            Some("连接 100.64.12.9:8790 或使用 brf_0123456789abcdef0123"),
            ReviewDecision::Accepted,
            10,
        );
        let conflicts = detect_review_conflicts("安全公开正文", &[sensitive_mark]);
        assert!(conflicts.iter().any(|c| matches!(
            c,
            ReviewConflict::SensitiveContent { id } if id == "bad1"
        )));
    }

    #[tokio::test]
    async fn incremental_bundle_self_heals_corruption_and_enforces_quota() {
        let repo = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        git::git_text(repo.path(), &["init", "--quiet"], 4096)
            .await
            .unwrap();
        let base = commit(repo.path(), "base-payload").await;
        let cp1 = checkpoint(repo.path(), store.path(), &base, None)
            .await
            .unwrap();

        // 1) Corrupt saved bundle on disk with unchanged HEAD: checkpoint must self-heal.
        std::fs::write(&cp1.file, b"corrupted-bundle-bytes").unwrap();
        let healed_same = checkpoint(repo.path(), store.path(), &base, Some(&cp1))
            .await
            .unwrap();
        assert_eq!(healed_same.head, base);
        assert!(bundle_intact(repo.path(), &healed_same.file, &base).await);

        // 2) Corrupt verify.git entirely before next 15-min incremental commit: self-heals cleanly.
        let c2 = commit(repo.path(), "second-commit-payload").await;
        std::fs::remove_dir_all(store.path().join("verify.git")).unwrap();
        std::fs::create_dir_all(store.path().join("verify.git")).unwrap();
        std::fs::write(store.path().join("verify.git").join("HEAD"), b"garbage").unwrap();
        let cp2 = checkpoint(repo.path(), store.path(), &base, Some(&healed_same))
            .await
            .unwrap();
        assert_eq!(cp2.head, c2);
        assert!(verify_repo_intact(&store.path().join("verify.git"), &base, &c2).await);

        // 3) Quota compaction: max_bundle_files = 2 compacts superseded increments into full bundle.
        let c3 = commit(repo.path(), "third-commit-payload").await;
        let cp3 = checkpoint_with_quota(
            repo.path(),
            store.path(),
            &base,
            Some(&cp2),
            CHECKPOINT_QUOTA_BYTES,
            2,
        )
        .await
        .unwrap();
        assert_eq!(cp3.head, c3);
        let (remaining, _) = bundle_inventory(store.path(), Path::new("")).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0], cp3.file);
        let dest = tempfile::tempdir().unwrap();
        git::git_text(dest.path(), &["init", "--quiet"], 4096)
            .await
            .unwrap();
        let note = Handover::new("wk-20261202-1530-cafe", &base, Some(&cp3), Reason::Quota)
            .unwrap();
        let brought = bring_back(dest.path(), store.path(), &note).await.unwrap();
        assert_eq!(git::resolve(dest.path(), &brought).await.unwrap(), c3);

        // 4) Hard quota rejection when even a single bundle exceeds max_dir_bytes.
        let c4 = commit(repo.path(), "fourth-commit-exceeds-tiny-quota").await;
        let err = checkpoint_with_quota(repo.path(), store.path(), &base, Some(&cp3), 64, 4)
            .await
            .unwrap_err();
        assert!(err.contains("配额"));
        assert!(!store.path().join(format!("{c4}.bundle")).exists());
    }
}
