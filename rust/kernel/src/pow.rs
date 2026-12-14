//! Deterministic evidence checks for a locked Vessel task.
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{git_gate::receive::{MERGED_REFS, at_repo, open_repo, server_git, valid_ref}, proc, py, sign};

pub(crate) fn valid_work_id(id: &str) -> bool {
    if id.len() != 21 || !id.is_ascii() || !id.starts_with("wk-") || &id[11..12] != "-" || &id[16..17] != "-" {
        return false;
    }
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u32>().ok()).flatten();
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute)) =
        (digits(&id[3..7]), digits(&id[7..9]), digits(&id[9..11]), digits(&id[12..14]), digits(&id[14..16])) else { return false; };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    (1..=12).contains(&month) && year > 0 && (1..=month_days[month as usize - 1]).contains(&day)
        && hour < 24 && minute < 60 && hex_of_len(&id[17..], 4)
}

pub(crate) fn fresh_work_id() -> String {
    let stamp = py::local_time("%Y%m%d-%H%M", sign::now() as i64);
    format!("wk-{stamp}-{}", sign::hex(&sign::random(2)))
}

fn hex_of_len(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn oid(s: &str) -> bool { hex_of_len(s, 40) || hex_of_len(s, 64) }
pub(crate) fn sha256(s: &str) -> bool { hex_of_len(s, 64) }
pub(crate) fn command_digest(command: &[String]) -> String {
    sign::hex(&Sha256::digest(serde_json::to_vec(command).expect("argv serializes")))
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Reviewer {
    pub member: String,
    pub provider: String,
}

/// 验收档位。轻档给自己办的卡：祖先链、接卡人本人跑的锁定测试、改动范围，不要独立审查。
/// 标准档给别人的卡：和轻档一样，再要出卡人在交回的提交上审一次（用户 12-04 定）。
/// 严格档：另一个人跑测试，两位不同家、不同人的盲审。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Tier {
    Light,
    Standard,
    #[default]
    Strict,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Policy {
    pub base_sha: String,
    pub source_ref: String,
    pub target_ref: String,
    pub tester: String,
    pub command_sha256: String,
    /// 严格档必须列出；轻档、标准档留空表示整个仓库。
    pub paths: Vec<String>,
    pub max_files: u32,
    pub reviewers: Vec<Reviewer>,
    /// 旧任务没有这个字段，按严格档读。
    #[serde(default)]
    pub tier: Tier,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct Evidence {
    pub head_sha: String,
    pub test: Option<TestRecord>,
    pub reviews: BTreeMap<String, ReviewRecord>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct TestRecord {
    pub actor: String,
    pub head_sha: String,
    pub command_sha256: String,
    pub exit_code: i32,
    pub output_sha256: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ReviewRecord {
    pub head_sha: String,
    pub verdict: String,
    pub report_sha256: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Verification {
    pub commit: bool,
    pub test: bool,
    pub diff_scope: bool,
    /// 要求的审查都过了：严格档是两位盲审，标准档是出卡人那一位。字段名沿用旧的。
    pub blind_reviews: bool,
    pub diff_stat: String,
    /// 轻档不要独立审查。旧记录没有这个字段，按要审查读。
    #[serde(default = "reviews_required")]
    pub reviews_required: bool,
}

fn reviews_required() -> bool { true }

impl Default for Verification {
    fn default() -> Self {
        Self { commit: false, test: false, diff_scope: false, blind_reviews: false, diff_stat: String::new(),
            reviews_required: true }
    }
}

impl Verification {
    pub fn pass(&self) -> bool {
        self.commit && self.test && self.diff_scope && (self.blind_reviews || !self.reviews_required)
    }
}

pub(crate) fn independent_reviewers(reviewers: &[Reviewer]) -> bool {
    let allowed = ["openai", "anthropic", "google", "deepseek", "zhipu"];
    reviewers.len() == 2 && reviewers[0].member != reviewers[1].member && reviewers[0].provider != reviewers[1].provider
        && reviewers.iter().all(|r| allowed.contains(&r.provider.as_str()))
}

pub(crate) struct Repo(File);

pub(crate) struct PreparedHead(Child);

impl Drop for PreparedHead {
    fn drop(&mut self) {
        // EOF aborts the verify-only Git transaction and releases its lock.
        drop(self.0.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        while let Ok(None) = self.0.try_wait() {
            if Instant::now() >= deadline {
                // Git's SIGTERM handler cleans up its lock files.
                crate::platform::terminate_child(&mut self.0);
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = self.0.wait();
    }
}

impl Repo {
    pub fn open(path: &Path) -> Option<Self> {
        Some(Self(open_repo(path.to_str()?).ok()?))
    }

    fn git(&self, args: &[&str]) -> Option<proc::Done> {
        proc::run(server_git().current_dir(at_repo(&self.0)).args(args), 8).ok().flatten()
    }

    fn git_input(&self, args: &[&str], input: &[u8]) -> Option<proc::Done> {
        proc::run_input(server_git().current_dir(at_repo(&self.0)).args(args), input, 8).ok().flatten()
    }

    /// 一次读出多个 blob（只读）：先查大小，不是 blob 或单个超过 `each` 字节的给 None；合计超过 `total` 就整个不读。
    pub(crate) fn blobs(&self, oids: &[&str], each: usize, total: usize) -> Option<Vec<Option<Vec<u8>>>> {
        if oids.iter().any(|item| !oid(item)) {
            return None;
        }
        if oids.is_empty() {
            return Some(Vec::new());
        }
        let checked = self.git_input(&["cat-file", "--batch-check"], (oids.join("\n") + "\n").as_bytes())?;
        if !checked.status.success() {
            return None;
        }
        let listing = String::from_utf8(checked.out).ok()?;
        let mut keep = Vec::with_capacity(oids.len());
        let mut sum = 0usize;
        for (line, wanted) in listing.lines().zip(oids) {
            let mut fields = line.split(' ');
            let (found, kind, size) = (fields.next()?, fields.next()?, fields.next()?.parse::<usize>().ok()?);
            let fits = found == *wanted && kind == "blob" && size <= each;
            if fits {
                sum = sum.checked_add(size)?;
            }
            keep.push(fits);
        }
        if keep.len() != oids.len() || sum > total {
            return None;
        }
        let chosen: Vec<&str> = oids.iter().zip(&keep).filter(|(_, fits)| **fits).map(|(item, _)| *item).collect();
        let mut contents = std::collections::VecDeque::with_capacity(chosen.len());
        if !chosen.is_empty() {
            let done = self.git_input(&["cat-file", "--batch"], (chosen.join("\n") + "\n").as_bytes())?;
            if !done.status.success() {
                return None;
            }
            let mut out = &done.out[..];
            for wanted in &chosen {
                let end = out.iter().position(|&byte| byte == b'\n')?;
                let header = std::str::from_utf8(&out[..end]).ok()?;
                let mut fields = header.split(' ');
                let (found, kind, size) = (fields.next()?, fields.next()?, fields.next()?.parse::<usize>().ok()?);
                if found != *wanted || kind != "blob" {
                    return None;
                }
                contents.push_back(out.get(end + 1..end + 1 + size)?.to_vec());
                out = out.get(end + 2 + size..)?;
            }
        }
        Some(keep.into_iter().map(|fits| if fits { contents.pop_front() } else { None }).collect())
    }

    pub fn stdout(&self, args: &[&str]) -> Option<String> {
        let out = self.git(args)?;
        out.status.success().then(|| String::from_utf8(out.out).ok()).flatten()
    }

    pub fn default_ref(&self) -> Option<String> {
        let out = self.stdout(&["symbolic-ref", "-q", "HEAD"])?;
        let reference = out.trim_end_matches('\n');
        (reference.starts_with("refs/heads/") && valid_ref(reference)).then(|| reference.to_string())
    }

    pub fn head(&self, reference: &str) -> Option<String> {
        if !reference.starts_with("refs/heads/") || !valid_ref(reference) { return None; }
        self.direct_commit(reference)
    }

    pub(crate) fn hold_head(&self, reference: &str, expected: &str) -> Option<PreparedHead> {
        if !reference.starts_with("refs/heads/") || reference.len() > 1024 || !valid_ref(reference) || !oid(expected)
        { return None; }
        let mut guard = PreparedHead(server_git().current_dir(at_repo(&self.0))
            .args(["-c", "core.hooksPath=/dev/null", "-c", "core.filesRefLockTimeout=1000",
                "update-ref", "--no-deref", "--stdin"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?);
        let input = guard.0.stdin.as_mut()?;
        writeln!(input, "start\nverify {reference} {expected}\nprepare").ok()?;
        let mut output = guard.0.stdout.take()?;
        let (sent, ready) = mpsc::channel();
        std::thread::spawn(move || {
            let expected = b"start: ok\nprepare: ok\n";
            let mut actual = [0; 22];
            let _ = sent.send(output.read_exact(&mut actual).is_ok() && &actual == expected);
        });
        ready.recv_timeout(Duration::from_secs(8)).ok()?.then_some(guard)
    }

    fn direct_commit(&self, reference: &str) -> Option<String> {
        if self.git(&["symbolic-ref", "-q", reference])?.status.code() != Some(1) {
            return None;
        }
        let head = self.stdout(&["rev-parse", "--verify", &format!("{reference}^{{commit}}")])?;
        oid(head.trim()).then(|| head.trim().to_string())
    }

    pub(crate) fn ancestry(&self, base: &str, head: &str) -> bool {
        oid(base) && oid(head) && self.git(&["merge-base", "--is-ancestor", base, head]).is_some_and(|p| p.status.success())
    }

    fn diff(&self, policy: &Policy, head: &str) -> (bool, String) {
        let base = policy.base_sha.as_str();
        let common = ["diff", "--no-ext-diff", "--no-textconv", "--no-renames"];
        let mut args = common.to_vec();
        args.extend(["--quiet", base, head, "--"]);
        let excludes: Vec<_> = policy.paths.iter().map(|path| format!(":(exclude,top,literal){path}")).collect();
        args.extend(excludes.iter().map(String::as_str));
        // 轻档、标准档的空范围就是整个仓库；严格档没有范围就不算在范围内。
        let confined = if excludes.is_empty() { policy.tier != Tier::Strict }
            else { self.git(&args).is_some_and(|p| p.status.success()) };
        let mut args = common.to_vec();
        args.extend(["--shortstat", base, head, "--"]);
        let stat = self.stdout(&args).unwrap_or_default();
        let stat = stat.trim().to_owned();
        let count = stat.split_ascii_whitespace().next().and_then(|n| n.parse::<u32>().ok());
        (confined && count.is_some_and(|n| n > 0 && n <= policy.max_files), stat)
    }
}

pub(crate) fn verify(repo: &Repo, policy: &Policy, evidence: &Evidence) -> Verification {
    let head = evidence.head_sha.as_str();
    let commit = head != policy.base_sha && repo.ancestry(&policy.base_sha, head);
    let diff = if commit { repo.diff(policy, head) } else { (false, String::new()) };
    verify_records(policy, evidence, commit, diff)
}

pub(crate) fn verify_records(policy: &Policy, evidence: &Evidence, commit: bool, (diff_scope, diff_stat): (bool, String)) -> Verification {
    let head = &evidence.head_sha;
    let test = evidence.test.as_ref().is_some_and(|r| {
        r.actor == policy.tester && &r.head_sha == head && r.command_sha256 == policy.command_sha256
            && r.exit_code == 0 && sha256(&r.output_sha256)
    });
    let passed = |r: &Reviewer| evidence.reviews.get(&r.member)
        .is_some_and(|v| &v.head_sha == head && v.verdict == "pass" && sha256(&v.report_sha256));
    let blind_reviews = match policy.tier {
        Tier::Light => false,
        // 出卡人一位，在当前交回的提交上说通过。
        Tier::Standard => policy.reviewers.len() == 1 && policy.reviewers.iter().all(passed),
        Tier::Strict => independent_reviewers(&policy.reviewers) && policy.reviewers.iter().all(passed),
    };
    Verification { commit, test, diff_scope, blind_reviews, diff_stat, reviews_required: policy.tier != Tier::Light }
}

pub(crate) fn safe_prefixes(paths: &[String]) -> bool {
    !paths.is_empty() && paths.len() <= 32 && paths.iter().collect::<BTreeSet<_>>().len() == paths.len()
        && paths.iter().all(|p| p.len() <= 300 && !p.contains('\\') && p.split('/').all(|name|
            !name.is_empty() && !matches!(name, "." | "..") && !name.chars().any(char::is_control)))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MergeError { HeadChanged, Unverified, Git }

pub(crate) fn merged_ref(project: &str, work: &str) -> String {
    format!("{MERGED_REFS}{}/{work}", sign::hex(&Sha256::digest(project)))
}

pub(crate) fn merged(repo: &Repo, project: &str, work: &str) -> Option<String> {
    repo.direct_commit(&merged_ref(project, work))
}

pub(crate) fn merged_heads(repo: &Repo, project: &str) -> std::collections::HashMap<String, String> {
    let namespace = format!("{MERGED_REFS}{}", sign::hex(&Sha256::digest(project)));
    let prefix = format!("{namespace}/");
    repo.stdout(&[
        "for-each-ref",
        "--format=%(refname)%09%(objectname)%09%(objecttype)%09%(symref)",
        &namespace,
    ])
    .unwrap_or_default()
    .lines()
    .filter_map(|row| {
        let mut parts = row.split('\t');
        let (reference, head, kind, symref) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let work = reference.strip_prefix(&prefix)?;
        (symref.is_empty() && kind == "commit" && valid_work_id(work) && oid(head))
            .then(|| (work.to_owned(), head.to_owned()))
    })
    .collect()
}

fn recorded_merge(repo: &Repo, marker: &str, target_ref: &str, head: &str) -> Result<String, MergeError> {
    let sha = repo.direct_commit(marker).filter(|sha| sha == head).ok_or(MergeError::HeadChanged)?;
    let target = repo.head(target_ref).ok_or(MergeError::HeadChanged)?;
    if !repo.ancestry(&sha, &target) {
        return Err(MergeError::HeadChanged);
    }
    Ok(sha)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MergePlan { Retry, Record, Advance }

pub(crate) fn merge_plan(target: &str, head: &str, base: &str, recorded: bool, source_matches: impl FnOnce() -> bool) -> MergePlan {
    if recorded { MergePlan::Retry }
    else if target == head { MergePlan::Record }
    else if target == base && source_matches() { MergePlan::Advance }
    else { MergePlan::Retry }
}

pub(crate) fn merge(repo: &Repo, project: &str, work: &str, policy: &Policy, evidence: &Evidence, expected_head: &str) -> Result<String, MergeError> {
    let head = evidence.head_sha.as_str();
    if head != expected_head || !valid_work_id(work) {
        return Err(MergeError::HeadChanged);
    }
    let target = repo.head(&policy.target_ref).ok_or(MergeError::Git)?;
    let marker = merged_ref(project, work);
    let plan = merge_plan(&target, head, &policy.base_sha, repo.direct_commit(&marker).is_some(),
        || repo.head(&policy.source_ref).as_deref() == Some(head));
    if plan == MergePlan::Retry {
        return recorded_merge(repo, &marker, &policy.target_ref, head);
    }
    if !verify(repo, policy, evidence).pass() { return Err(MergeError::Unverified); }
    let cwd = at_repo(&repo.0);
    let update = if plan == MergePlan::Record {
        // Record pre-upgrade merges whose exact result is still at the target.
        format!("verify {} {head}\n", policy.target_ref)
    } else {
        let update = format!("{target} {head} {}\n", policy.target_ref);
        if !crate::git_gate::receive::repository_hook(&cwd, update.as_bytes()).map_err(|_| MergeError::Git)? {
            return Err(MergeError::Git);
        }
        format!("verify {} {head}\nupdate {} {head} {target}\n", policy.source_ref, policy.target_ref)
    };
    let input = format!("start\n{update}create {marker} {head}\nprepare\ncommit\n");
    let mut git = server_git();
    git.current_dir(cwd).args(["update-ref", "--no-deref", "--stdin"]);
    if !proc::run_input(&mut git, input.as_bytes(), 8).ok().flatten().is_some_and(|r| r.status.success()) {
        for wait_ms in [5_u64, 10, 20, 30, 50, 80] {
            if let Ok(sha) = recorded_merge(repo, &marker, &policy.target_ref, head) {
                return Ok(sha);
            }
            let current = repo.head(&policy.target_ref);
            if current.as_deref() != Some(target.as_str()) && current.as_deref() != Some(head) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(wait_ms));
        }
        return recorded_merge(repo, &marker, &policy.target_ref, head);
    }
    Ok(head.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn work_ids_match_the_v4_calendar_format() {
        for good in ["wk-20261201-2059-acde", "wk-20240229-0000-0001"] { assert!(valid_work_id(good)); }
        for bad in ["work_task1", "wk-20260229-2059-acde", "wk-20261301-2059-acde", "wk-20261201-2460-acde",
            "wk-20261201-2059-ABCD", "wk-20261201-2059-λaa"] { assert!(!valid_work_id(bad), "{bad}"); }
        assert!(valid_work_id(&fresh_work_id()));
    }

    #[test]
    fn light_tier_needs_no_reviews_and_old_records_stay_strict() {
        let policy = Policy { base_sha:"1".repeat(40), source_ref:"refs/heads/handback/alice/wk-20261201-2059-acde".into(),
            target_ref:"refs/heads/main".into(), tester:"alice".into(), command_sha256:command_digest(&["check".into()]),
            paths:Vec::new(), max_files:100, reviewers:Vec::new(), tier:Tier::Light };
        let head = "2".repeat(40);
        let evidence = Evidence { head_sha:head.clone(), test:Some(TestRecord { actor:"alice".into(), head_sha:head,
            command_sha256:policy.command_sha256.clone(), exit_code:0, output_sha256:"a".repeat(64) }), reviews:BTreeMap::new() };
        let (policy, evidence): (Policy, Evidence) =
            serde_json::from_str(&serde_json::to_string(&(policy, evidence)).unwrap()).unwrap();
        assert_eq!(policy.tier, Tier::Light);
        let light = verify_records(&policy, &evidence, true, (true, "1 file changed".into()));
        assert!(light.pass() && !light.blind_reviews && !light.reviews_required);
        let strict = verify_records(&Policy { tier:Tier::Strict, ..policy.clone() }, &evidence, true, (true, String::new()));
        assert!(!strict.pass() && strict.reviews_required);
        let mut failed = evidence.clone();
        failed.test.as_mut().unwrap().exit_code = 1;
        assert!(!verify_records(&policy, &failed, true, (true, String::new())).pass());
        assert!(!verify_records(&policy, &evidence, false, (true, String::new())).pass());
        let old: Policy = serde_json::from_value(serde_json::json!({"base_sha":"1","source_ref":"s","target_ref":"t",
            "tester":"x","command_sha256":"c","paths":["a"],"max_files":1,
            "reviewers":[{"member":"a","provider":"openai"},{"member":"b","provider":"anthropic"}]})).unwrap();
        assert_eq!(old.tier, Tier::Strict);
        let old: Verification = serde_json::from_value(serde_json::json!({"commit":true,"test":true,"diff_scope":true,
            "blind_reviews":false,"diff_stat":""})).unwrap();
        assert!(old.reviews_required && !old.pass());
        assert!(!Verification::default().pass());
    }

    #[test]
    fn standard_tier_needs_its_one_reviewer_to_pass_the_current_commit() {
        let policy = Policy { base_sha:"1".repeat(40), source_ref:"refs/heads/handback/bob/wk-20261204-1200-acde".into(),
            target_ref:"refs/heads/main".into(), tester:"bob".into(), command_sha256:command_digest(&["check".into()]),
            paths:Vec::new(), max_files:100, reviewers:vec![Reviewer { member:"alice".into(), provider:String::new() }],
            tier:Tier::Standard };
        let head = "2".repeat(40);
        let review = |head: &str, verdict: &str| ReviewRecord { head_sha:head.into(), verdict:verdict.into(), report_sha256:"b".repeat(64) };
        let evidence = Evidence { head_sha:head.clone(), test:Some(TestRecord { actor:"bob".into(), head_sha:head.clone(),
            command_sha256:policy.command_sha256.clone(), exit_code:0, output_sha256:"a".repeat(64) }), reviews:BTreeMap::new() };
        let (policy, mut evidence): (Policy, Evidence) =
            serde_json::from_str(&serde_json::to_string(&(policy, evidence)).unwrap()).unwrap();
        assert_eq!(policy.tier, Tier::Standard);
        let check = |evidence: &Evidence| verify_records(&policy, evidence, true, (true, "1 file changed".into()));
        // 还没审：要审查，不过。
        let waiting = check(&evidence);
        assert!(waiting.reviews_required && !waiting.blind_reviews && !waiting.pass());
        // 出卡人在当前提交上说通过：过。
        evidence.reviews.insert("alice".into(), review(head.as_str(), "pass"));
        let passed = check(&evidence);
        assert!(passed.blind_reviews && passed.pass());
        // 说要改：不过。
        evidence.reviews.insert("alice".into(), review(head.as_str(), "fail"));
        assert!(!check(&evidence).pass());
        // 旧提交上的通过不算。
        evidence.reviews.insert("alice".into(), review(&"3".repeat(40), "pass"));
        assert!(!check(&evidence).pass());
        // 报告摘要不对、别人替他审，都不算。
        evidence.reviews.insert("alice".into(), ReviewRecord { report_sha256:"short".into(), ..review(head.as_str(), "pass") });
        assert!(!check(&evidence).pass());
        evidence.reviews = BTreeMap::from([("carol".to_owned(), review(head.as_str(), "pass"))]);
        assert!(!check(&evidence).pass());
        // 标准档只认一位审查人。
        evidence.reviews.insert("alice".into(), review(head.as_str(), "pass"));
        assert!(check(&evidence).pass());
        let two = Policy { reviewers:vec![Reviewer { member:"alice".into(), provider:String::new() },
            Reviewer { member:"carol".into(), provider:String::new() }], ..policy.clone() };
        assert!(!verify_records(&two, &evidence, true, (true, String::new())).pass());
        assert_eq!(serde_json::to_value(Tier::Standard).unwrap(), "standard");
        assert_eq!(serde_json::from_value::<Tier>(serde_json::json!("standard")).unwrap(), Tier::Standard);
    }

    #[cfg(unix)]
    #[test]
    fn four_checks_use_repo_and_locked_evidence() {
        let root = std::env::temp_dir().join(format!("vessel-pow-{}", sign::hex(&sign::random(8))));
        fs::create_dir(&root).unwrap();
        struct Temp(std::path::PathBuf);
        impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let temp = Temp(root);
        let root = &temp.0;
        let git = |args: &[&str]| {
            let got = server_git().current_dir(root).args(["-c","user.name=Fixture","-c","user.email=fixture@example.invalid"])
                .args(args).output().unwrap();
            assert!(got.status.success(), "{}", String::from_utf8_lossy(&got.stderr));
            String::from_utf8(got.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-b", "main"]);
        fs::write(root.join("allowed"), b"base").unwrap();
        git(&["add", "allowed"]);
        git(&["commit", "-m", "base"]);
        let base = git(&["rev-parse", "HEAD"]);
        let work = "wk-20261201-2059-acde";
        let branch = "handback/alice/wk-20261201-2059-acde";
        git(&["checkout", "-b", branch]);
        fs::write(root.join("allowed"), b"diff").unwrap();
        git(&["commit", "-am", "handback"]);
        let head = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "main"]);
        let repo = Repo::open(root).unwrap();
        let source_ref = format!("refs/heads/{branch}");
        let policy = Policy { base_sha:base.clone(), source_ref:source_ref.clone(), target_ref:"refs/heads/main".into(),
            tester:"runner".into(), command_sha256:command_digest(&["check".into()]), paths:vec!["allowed".into()], max_files:1,
            reviewers:vec![Reviewer{member:"review-a".into(),provider:"openai".into()}, Reviewer{member:"review-b".into(),provider:"anthropic".into()}],
            tier:Tier::Strict };
        let mut evidence = Evidence { head_sha:head.clone(), test:Some(TestRecord { actor:"runner".into(),
            head_sha:head.clone(), command_sha256:policy.command_sha256.clone(), exit_code:0, output_sha256:"a".repeat(64) }),
            reviews:policy.reviewers.iter().map(|r| (r.member.clone(), ReviewRecord { head_sha:head.clone(), verdict:"pass".into(), report_sha256:"b".repeat(64) })).collect() };
        assert!(verify(&repo, &policy, &evidence).pass());
        assert!(verify(&repo, &policy, &evidence).diff_stat.starts_with("1 file changed"));
        let mut wrong = policy.clone();
        wrong.base_sha = "1".repeat(40);
        assert!(!verify(&repo, &wrong, &evidence).commit);
        let mut wrong = policy.clone();
        wrong.paths = vec!["other".into()];
        assert!(!verify(&repo, &wrong, &evidence).diff_scope);
        let mut whole = policy.clone();
        whole.paths = Vec::new();
        assert!(!verify(&repo, &whole, &evidence).diff_scope);
        whole.tier = Tier::Light;
        assert!(verify(&repo, &whole, &evidence).diff_scope);
        whole.tier = Tier::Standard;
        assert!(verify(&repo, &whole, &evidence).diff_scope);
        let mut wrong = policy.clone();
        wrong.reviewers[1].provider = wrong.reviewers[0].provider.clone();
        assert!(!verify(&repo, &wrong, &evidence).blind_reviews);
        let mut wrong = policy.clone();
        wrong.reviewers[1].member = wrong.reviewers[0].member.clone();
        assert!(!verify(&repo, &wrong, &evidence).blind_reviews);
        evidence.reviews.get_mut("review-b").unwrap().head_sha = base.clone();
        assert!(!verify(&repo, &policy, &evidence).blind_reviews);
        evidence.reviews.get_mut("review-b").unwrap().head_sha = head.clone();
        evidence.test.as_mut().unwrap().exit_code = 1;
        assert!(!verify(&repo, &policy, &evidence).test);
        assert_eq!(merge(&repo, "alpha", work, &policy, &evidence, &head), Err(MergeError::Unverified));
        evidence.test.as_mut().unwrap().exit_code = 0;
        evidence.reviews.get_mut("review-a").unwrap().verdict = "fail".into();
        assert!(!verify(&repo, &policy, &evidence).blind_reviews);
        evidence.reviews.get_mut("review-a").unwrap().verdict = "pass".into();
        assert_eq!(merge(&repo, "alpha", work, &policy, &evidence, &base), Err(MergeError::HeadChanged));

        assert!(repo.hold_head(&source_ref, &base).is_none());
        let held = repo.hold_head(&source_ref, &head).unwrap();
        let competing = server_git().current_dir(root)
            .args(["update-ref", &source_ref, &base, &head]).output().unwrap();
        assert!(!competing.status.success());
        assert_eq!(repo.head(&source_ref).as_deref(), Some(head.as_str()));
        drop(held);

        let hook = root.join(".git/hooks/pre-receive");
        fs::write(&hook, format!("#!/bin/sh\nexec git update-ref {source_ref} {base} {head}\n")).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(merge(&repo, "alpha", work, &policy, &evidence, &head), Err(MergeError::HeadChanged));
        assert_eq!(repo.head("refs/heads/main").as_deref(), Some(base.as_str()));
        assert_eq!(merged(&repo, "alpha", work), None);
        git(&["update-ref", &source_ref, &head]);
        // Hold both merges at the hook so they see the same original target.
        fs::write(&hook, r#"#!/bin/sh
set -eu
touch ".git/merge-fixture-$$"
for _ in $(seq 1 300); do
    set -- .git/merge-fixture-*
    [ "$#" -ge 2 ] && exit 0
    sleep 0.01
done
exit 1
"#).unwrap();
        std::thread::scope(|threads| {
            let apply = || merge(&repo, "alpha", work, &policy, &evidence, &head);
            let first = threads.spawn(apply);
            let second = threads.spawn(apply);
            assert_eq!(first.join().unwrap(), Ok(head.clone()));
            assert_eq!(second.join().unwrap(), Ok(head.clone()));
        });
        fs::remove_file(hook).unwrap();
        assert_eq!(merge(&repo, "alpha", work, &policy, &evidence, &head), Ok(head.clone()));
        assert_eq!(repo.head("refs/heads/main").as_deref(), Some(head.as_str()));
        drop(repo);
        git(&["commit", "--allow-empty", "-m", "later target"]);
        let later = git(&["rev-parse", "HEAD"]);
        git(&["update-ref", &source_ref, &later, &head]);
        let reopened = Repo::open(root).unwrap();
        assert_eq!(merged(&reopened, "alpha", work), Some(head.clone()));
        assert_eq!(merged(&reopened, "other", work), None);
        assert_eq!(merge(&reopened, "alpha", work, &policy, &evidence, &head), Ok(head.clone()));
        assert_eq!(reopened.head("refs/heads/main").as_deref(), Some(later.as_str()));
        assert_eq!(merge(&reopened, "alpha", work, &policy, &evidence, &later), Err(MergeError::HeadChanged));
        git(&["update-ref", "refs/heads/main", &base, &later]);
        assert_eq!(merge(&reopened, "alpha", work, &policy, &evidence, &head), Err(MergeError::HeadChanged));
    }
}
