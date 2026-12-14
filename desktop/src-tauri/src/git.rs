use crate::process::capture;
use blake2::{Blake2b512, Digest};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, Instant, SystemTime},
};
use tokio::process::Command;

const WORKING_DIFF_LIMIT: usize = 96 * 1024;
const SUMMARY_DIFF_LIMIT: usize = 512 * 1024;
const DIFF_WINDOW_MAX_BYTES: usize = 4 * 1024 * 1024;
const DIFF_CACHE_TTL: Duration = Duration::from_secs(2);
const DIFF_CACHE_MAX_ENTRIES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    pub insertions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSummary {
    pub files: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub file_list: Vec<FileStat>,
    pub risks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiffLine {
    pub kind: &'static str,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiffWindow {
    pub hash: String,
    pub total_lines: usize,
    pub start: usize,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DirFingerprint {
    head: FileStamp,
    index: Option<FileStamp>,
    ref_target: Option<FileStamp>,
}

struct CachedDiff {
    fingerprint: DirFingerprint,
    captured_at: Instant,
    hash: String,
    lines: Vec<DiffLine>,
}

static DIFF_CACHE: LazyLock<Mutex<BTreeMap<PathBuf, Arc<CachedDiff>>>> =
    LazyLock::new(Mutex::default);

pub fn safe_id(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn work_id() -> Result<String, String> {
    let now = time::OffsetDateTime::now_utc();
    let suffix = crate::random_token::<2>().map_err(|_| "工作编号不可生成")?;
    Ok(format!(
        "wk-{:04}{:02}{:02}-{:02}{:02}-{suffix}",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute()
    ))
}

pub fn is_work_id(value: &str) -> bool {
    if value.len() != 21
        || !value.is_ascii()
        || !value.starts_with("wk-")
        || &value[11..12] != "-"
        || &value[16..17] != "-"
    {
        return false;
    }
    let digits = |slice: &str| {
        slice
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| slice.parse::<u32>().ok())
            .flatten()
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute)) = (
        digits(&value[3..7]),
        digits(&value[7..9]),
        digits(&value[9..11]),
        digits(&value[12..14]),
        digits(&value[14..16]),
    ) else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    year > 0
        && (1..=12).contains(&month)
        && (1..=month_days[month as usize - 1]).contains(&day)
        && hour < 24
        && minute < 60
        && value[17..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub async fn resolve(root: &Path, reference: &str) -> Result<String, String> {
    if reference.is_empty()
        || reference.len() > 240
        || reference.starts_with('-')
        || reference.contains("..")
        || !reference
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    {
        return Err("Git 引用不合法".into());
    }
    let head = git_text(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
        128,
    )
    .await?;
    let head = head.trim().to_owned();
    if !sha(&head) {
        return Err("Git 提交标识无效".into());
    }
    Ok(head)
}

pub async fn ancestor(root: &Path, base: &str, head: &str) -> bool {
    sha(base)
        && sha(head)
        && git_text(root, &["merge-base", "--is-ancestor", base, head], 1024)
            .await
            .is_ok()
}

pub fn scope(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 240
        && !path.contains(['\\', ':', '\0', '\r', '\n'])
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
        && !private_path(Path::new(path))
}

pub(crate) fn private_project_marker(part: &str) -> bool {
    const RESTRICTED_NAMES: &[&str] = &[
        "git-priv",
        "私仓",
    ];
    RESTRICTED_NAMES.iter().any(|name| part.contains(name))
        || part.contains("■■")
        || part.contains("台下")
        || part.contains("私有仓")
}

pub fn private_path(path: &Path) -> bool {
    let components: Vec<_> = path.components().collect();
    // On macOS, /var and /tmp are OS symlinks whose canonical targets live under
    // /private/var and /private/tmp. Skip ONLY that exact leading root mount prefix
    // while keeping every other "private" segment (e.g. /private/etc or nested private/) blocked.
    let start = if cfg!(target_os = "macos")
        && matches!(components.first(), Some(std::path::Component::RootDir))
        && components
            .get(1)
            .is_some_and(|c| c.as_os_str().eq_ignore_ascii_case("private"))
        && components.get(2).is_some_and(|c| {
            c.as_os_str().eq_ignore_ascii_case("var") || c.as_os_str().eq_ignore_ascii_case("tmp")
        }) {
        2
    } else {
        0
    };
    components[start..].iter().any(|component| {
        let part = component.as_os_str().to_string_lossy().to_ascii_lowercase();
        part.starts_with(".env")
            || private_project_marker(&part)
            || [
                ".ssh",
                ".gemini",
                ".claude",
                ".claude-cage",
                ".codex",
                ".aws",
                ".gnupg",
                "private",
                "credentials",
                ".credentials.json",
                ".git-credentials",
                ".netrc",
                ".npmrc",
                ".pypirc",
                ".mozilla",
                "google-chrome",
                "chromium",
                "firefox",
                "auth.json",
                "tokens.json",
                "secrets",
                "oauth_creds.json",
                "cookies",
                "cookie",
                ".git",
                "keychain",
                "keyrings",
                "gcloud",
                "id_rsa",
                "id_ed25519",
            ]
            .contains(&part.as_str())
            || [".pem", ".key", ".p12", ".pfx", ".kdbx"]
                .iter()
                .any(|suffix| part.ends_with(suffix))
    })
}

pub async fn project_root(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || private_path(path) {
        return Err("只接受公开项目的本机绝对路径".into());
    }
    let root = path.canonicalize().map_err(|_| "项目目录不可访问")?;
    if private_path(&root) {
        return Err("此项目路径受保护".into());
    }
    let top = git_text(&root, &["rev-parse", "--show-toplevel"], 8192).await?;
    if Path::new(top.trim()).canonicalize().ok().as_ref() != Some(&root) {
        return Err("请选择 Git 工作区根目录".into());
    }
    Ok(root)
}

pub fn command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_CONFIG_COUNT",
        "GIT_INDEX_FILE",
        "GIT_EXTERNAL_DIFF",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

pub async fn git_text(root: &Path, args: &[&str], limit: usize) -> Result<String, String> {
    let (status, bytes) = capture(command(root).args(args), Duration::from_secs(12), limit).await?;
    if !status.success() {
        return Err("Git 操作失败".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn classify_diff_line(line: &str) -> &'static str {
    if line.starts_with("diff ")
        || line.starts_with("index ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
        || line.starts_with("new file")
        || line.starts_with("deleted file")
        || line.starts_with("rename ")
        || line.starts_with("similarity ")
        || line.starts_with("Binary ")
    {
        "meta"
    } else if line.starts_with("@@") {
        "hunk"
    } else if line.starts_with('+') {
        "add"
    } else if line.starts_with('-') {
        "del"
    } else {
        "text"
    }
}

fn parse_diff_lines(diff: &str) -> Vec<DiffLine> {
    let trimmed = diff.strip_suffix('\n').unwrap_or(diff);
    trimmed
        .split('\n')
        .map(|line| DiffLine {
            kind: classify_diff_line(line),
            text: line.to_owned(),
        })
        .collect()
}

fn slice_diff_window(entry: &CachedDiff, start: usize, limit: usize) -> DiffWindow {
    let total_lines = entry.lines.len();
    let clamped_start = start.min(total_lines);
    let end = clamped_start.saturating_add(limit).min(total_lines);
    DiffWindow {
        hash: entry.hash.clone(),
        total_lines,
        start: clamped_start,
        lines: entry.lines[clamped_start..end].to_vec(),
    }
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

fn resolve_git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    let meta = std::fs::metadata(&dot_git).ok()?;
    if meta.is_dir() {
        return Some(dot_git);
    }
    if meta.is_file() && meta.len() <= 4096 {
        let content = std::fs::read_to_string(&dot_git).ok()?;
        let raw = content.trim().strip_prefix("gitdir:")?.trim();
        if raw.is_empty() {
            return None;
        }
        let path = PathBuf::from(raw);
        return Some(if path.is_absolute() {
            path
        } else {
            root.join(path)
        });
    }
    None
}

fn resolve_ref_path(git_dir: &Path, rel: &str) -> PathBuf {
    let direct = git_dir.join(rel);
    if direct.exists() {
        return direct;
    }
    if let Ok(common) = std::fs::read_to_string(git_dir.join("commondir")) {
        let common = common.trim();
        if !common.is_empty() {
            let base = Path::new(common);
            let common_dir = if base.is_absolute() {
                base.to_path_buf()
            } else {
                git_dir.join(base)
            };
            return common_dir.join(rel);
        }
    }
    direct
}

fn dir_fingerprint(root: &Path) -> Option<DirFingerprint> {
    let git_dir = resolve_git_dir(root)?;
    let head_path = git_dir.join("HEAD");
    let head = file_stamp(&head_path)?;
    let index = file_stamp(&git_dir.join("index"));
    let ref_target = std::fs::metadata(&head_path)
        .ok()
        .filter(|meta| meta.len() <= 512)
        .and_then(|_| std::fs::read_to_string(&head_path).ok())
        .and_then(|content| {
            let rel = content.trim().strip_prefix("ref:")?.trim();
            (!rel.is_empty() && !rel.starts_with('/') && !rel.contains(".."))
                .then(|| file_stamp(&resolve_ref_path(&git_dir, rel)))
                .flatten()
        });
    Some(DirFingerprint {
        head,
        index,
        ref_target,
    })
}

async fn working_diff_in_root(root: &Path, limit: usize) -> Result<String, String> {
    let paths = git_text(root, &["diff", "--name-only", "-z", "HEAD", "--"], 24_576).await?;
    let paths: Vec<_> = paths
        .split_terminator('\0')
        .filter(|p| !private_path(Path::new(p)))
        .collect();
    if paths.is_empty() {
        return Ok("当前工作树无可显示改动".into());
    }
    let mut args = vec![
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "HEAD",
        "--",
    ];
    args.extend(paths);
    git_text(root, &args, limit).await
}

pub async fn working_diff(path: &Path) -> Result<String, String> {
    let root = project_root(path).await?;
    working_diff_in_root(&root, WORKING_DIFF_LIMIT).await
}

pub fn summarize_diff(diff: &str) -> DiffSummary {
    let mut stats: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut current: Option<String> = None;

    for raw_line in diff.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(rest) = line.strip_prefix("diff --git ") {
            current = parse_git_diff_header_path(rest)
                .filter(|path| !path.is_empty() && !private_path(Path::new(path)));
            if let Some(path) = &current {
                stats.entry(path.clone()).or_insert((0, 0));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            let candidate = clean_diff_path(rest, "b/");
            if let Some(path) = candidate
                && path != "/dev/null"
                && !private_path(Path::new(&path))
            {
                current = Some(path.clone());
                stats.entry(path).or_insert((0, 0));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("--- ") {
            if current.is_none()
                && let Some(path) = clean_diff_path(rest, "a/")
                && path != "/dev/null"
                && !private_path(Path::new(&path))
            {
                current = Some(path.clone());
                stats.entry(path).or_insert((0, 0));
            }
            continue;
        }
        let Some(path) = current.as_ref() else {
            continue;
        };
        if line.starts_with('+') && !line.starts_with("+++ ") {
            stats.entry(path.clone()).or_insert((0, 0)).0 += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            stats.entry(path.clone()).or_insert((0, 0)).1 += 1;
        }
    }

    let mut insertions = 0usize;
    let mut deletions = 0usize;
    let mut file_list = Vec::with_capacity(stats.len());
    for (path, (ins, del)) in stats {
        insertions += ins;
        deletions += del;
        file_list.push(FileStat {
            path,
            insertions: ins,
            deletions: del,
        });
    }
    let files = file_list.len();
    let risks = detect_diff_risks(&file_list, insertions, deletions);
    DiffSummary {
        files,
        insertions,
        deletions,
        file_list,
        risks,
    }
}

pub fn extract_diff_sample_lines(diff: &str, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in diff.lines() {
        if lines.len() >= max_lines {
            break;
        }
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let is_change = (line.starts_with('+') && !line.starts_with("+++ "))
            || (line.starts_with('-') && !line.starts_with("--- "));
        if !is_change {
            continue;
        }
        let trimmed = line[1..].trim();
        if trimmed.is_empty() {
            continue;
        }
        let clipped: String = trimmed.chars().take(120).collect();
        lines.push(format!("{}{clipped}", &line[..1]));
    }
    lines
}

pub async fn working_diff_summary(path: &Path) -> Result<DiffSummary, String> {
    let (summary, _) = working_diff_with_summary(path).await?;
    Ok(summary)
}

pub async fn working_diff_with_summary(path: &Path) -> Result<(DiffSummary, Vec<String>), String> {
    let root = project_root(path).await?;
    let diff = working_diff_in_root(&root, SUMMARY_DIFF_LIMIT).await?;
    let summary = summarize_diff(&diff);
    let samples = extract_diff_sample_lines(&diff, 16);
    Ok((summary, samples))
}

fn parse_git_diff_header_path(rest: &str) -> Option<String> {
    if let Some((_, right)) = rest.rsplit_once(" b/") {
        return Some(right.trim().trim_matches('"').to_owned());
    }
    if let Some((_, right)) = rest.rsplit_once(" \"b/") {
        return Some(right.trim().trim_end_matches('"').to_owned());
    }
    None
}

fn clean_diff_path(raw: &str, prefix: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed == "/dev/null" {
        return Some("/dev/null".into());
    }
    let unquoted = trimmed.trim_matches('"');
    let stripped = unquoted.strip_prefix(prefix).unwrap_or(unquoted);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

fn detect_diff_risks(file_list: &[FileStat], insertions: usize, deletions: usize) -> Vec<String> {
    let mut risks = Vec::new();
    if deletions >= 300 {
        risks.push(format!(
            "单次删除达 {deletions} 行（超过 300 行大改动阈值，合并前须跨家审）"
        ));
    }

    let mut touches_security = false;
    let mut touches_migration = false;
    let mut touches_config = false;
    let mut touches_state_machine = false;

    for file in file_list {
        let lower = file.path.to_ascii_lowercase();
        if [
            "auth", "security", "acl", "guard", "git_gate", "egress", "prison", "secret",
            "token", "cert", "crypto", "perm", "rbac", "policy", "filter", "sandbox", "agy",
        ]
        .iter()
        .any(|kw| lower.contains(kw))
        {
            touches_security = true;
        }
        if ["migrat", "schema", ".sql", "sqlite", "db"]
            .iter()
            .any(|kw| lower.contains(kw))
        {
            touches_migration = true;
        }
        if [
            "cargo.toml",
            "cargo.lock",
            "package.json",
            "package-lock.json",
            "update.sh",
            "systemd",
            ".nft",
            ".conf",
            "tauri.conf",
            "capabilities/",
            "agents",
            "claude.md",
        ]
        .iter()
        .any(|kw| lower.contains(kw))
        {
            touches_config = true;
        }
        if ["rooms", "cards", "tla", "handover", "state", "lock"]
            .iter()
            .any(|kw| lower.contains(kw))
        {
            touches_state_machine = true;
        }
    }

    if touches_security {
        risks.push("涉及安全·认证·门卫逻辑，请重点核验边界校验与权限隔离".into());
    }
    if touches_migration {
        risks.push("涉及数据结构或迁移改动，请确认兼容性与回滚路径".into());
    }
    if touches_config {
        risks.push("涉及配置·依赖或上线关口，请核查合规与发布约束".into());
    }
    if touches_state_machine {
        risks.push("涉及状态机或并发流转，请核验竞态与状态边界".into());
    }
    if file_list.len() >= 15 || insertions + deletions >= 800 {
        risks.push("本次改动文件或行数较多，建议分块复核并跑完回归测试".into());
    }
    risks
}

pub async fn working_diff_window(
    path: &Path,
    start: usize,
    limit: usize,
    force: bool,
) -> Result<DiffWindow, String> {
    if !path.is_absolute() || private_path(path) {
        return Err("只接受公开项目的本机绝对路径".into());
    }
    let canonical = path.canonicalize().map_err(|_| "项目目录不可访问")?;
    if private_path(&canonical) {
        return Err("此项目路径受保护".into());
    }
    if !force
        && let Some(fp) = dir_fingerprint(&canonical)
        && let Some(cached) = {
            let cache = DIFF_CACHE.lock();
            cache.get(&canonical).and_then(|entry| {
                (entry.fingerprint == fp && entry.captured_at.elapsed() < DIFF_CACHE_TTL)
                    .then(|| entry.clone())
            })
        }
    {
        return Ok(slice_diff_window(&cached, start, limit));
    }

    let root = project_root(&canonical).await?;
    let fp = dir_fingerprint(&root);
    let diff = working_diff_in_root(&root, DIFF_WINDOW_MAX_BYTES).await?;
    let hash = hex::encode(&Blake2b512::digest(diff.as_bytes())[..16]);
    let lines = parse_diff_lines(&diff);
    let total_lines = lines.len();
    let clamped_start = start.min(total_lines);
    let end = clamped_start.saturating_add(limit).min(total_lines);
    let window = DiffWindow {
        hash: hash.clone(),
        total_lines,
        start: clamped_start,
        lines: lines[clamped_start..end].to_vec(),
    };
    if let Some(fingerprint) = fp {
        let entry = Arc::new(CachedDiff {
            fingerprint,
            captured_at: Instant::now(),
            hash,
            lines,
        });
        let mut cache = DIFF_CACHE.lock();
        if !cache.contains_key(&root)
            && cache.len() >= DIFF_CACHE_MAX_ENTRIES
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, value)| value.captured_at)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(root, entry);
    }
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_diff_lines_matching_frontend_rules() {
        for meta in [
            "diff --git a/a.rs b/a.rs",
            "index 1111111..2222222 100644",
            "--- a/a.rs",
            "+++ b/a.rs",
            "new file mode 100644",
            "deleted file mode 100644",
            "rename from old.rs",
            "similarity index 98%",
            "Binary files a/x and b/x differ",
        ] {
            assert_eq!(classify_diff_line(meta), "meta", "{meta}");
        }
        assert_eq!(classify_diff_line("@@ -1,2 +1,3 @@ fn f()"), "hunk");
        assert_eq!(classify_diff_line("+added"), "add");
        assert_eq!(classify_diff_line("+++not-meta"), "add");
        assert_eq!(classify_diff_line("-removed"), "del");
        assert_eq!(classify_diff_line("---not-meta"), "del");
        assert_eq!(classify_diff_line(" context"), "text");
        assert_eq!(classify_diff_line(""), "text");
    }

    #[test]
    fn slices_diff_window_with_safe_boundaries() {
        let lines: Vec<DiffLine> = (0..10)
            .map(|i| DiffLine {
                kind: if i % 2 == 0 { "add" } else { "del" },
                text: format!("line-{i}"),
            })
            .collect();
        let cached = CachedDiff {
            fingerprint: DirFingerprint {
                head: FileStamp {
                    modified: None,
                    len: 0,
                },
                index: None,
                ref_target: None,
            },
            captured_at: Instant::now(),
            hash: "abc123".into(),
            lines,
        };

        let mid = slice_diff_window(&cached, 3, 4);
        assert_eq!((mid.total_lines, mid.start, mid.lines.len()), (10, 3, 4));
        assert_eq!(mid.lines[0].text, "line-3");
        assert_eq!(mid.lines[3].text, "line-6");

        let tail = slice_diff_window(&cached, 8, 50);
        assert_eq!((tail.total_lines, tail.start, tail.lines.len()), (10, 8, 2));
        assert_eq!(tail.lines[1].text, "line-9");

        let past_end = slice_diff_window(&cached, 999, 20);
        assert_eq!(
            (past_end.total_lines, past_end.start, past_end.lines.len()),
            (10, 10, 0)
        );

        let zero_limit = slice_diff_window(&cached, 2, 0);
        assert_eq!(
            (
                zero_limit.total_lines,
                zero_limit.start,
                zero_limit.lines.len()
            ),
            (10, 2, 0)
        );

        let overflow = slice_diff_window(&cached, usize::MAX, usize::MAX);
        assert_eq!(
            (overflow.total_lines, overflow.start, overflow.lines.len()),
            (10, 10, 0)
        );
    }

    #[tokio::test]
    async fn working_diff_window_caches_slices_and_invalidates_on_force_or_index_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        git_text(&root, &["init", "-q", "-b", "main"], 4096)
            .await
            .unwrap();
        git_text(&root, &["config", "user.name", "Fixture"], 4096)
            .await
            .unwrap();
        git_text(
            &root,
            &["config", "user.email", "fixture@example.invalid"],
            4096,
        )
        .await
        .unwrap();
        git_text(&root, &["config", "commit.gpgsign", "false"], 4096)
            .await
            .unwrap();
        git_text(&root, &["config", "core.hooksPath", "/dev/null"], 4096)
            .await
            .unwrap();

        let base_body: String = (0..30).map(|i| format!("base-{i}\n")).collect();
        std::fs::write(root.join("sample.txt"), &base_body).unwrap();
        git_text(&root, &["add", "sample.txt"], 4096).await.unwrap();
        git_text(&root, &["commit", "-qm", "init"], 4096)
            .await
            .unwrap();

        let mut modified = base_body.clone();
        for i in 0..40 {
            modified.push_str(&format!("extra-{i}\n"));
        }
        std::fs::write(root.join("sample.txt"), &modified).unwrap();

        let first = working_diff_window(&root, 0, 10, false).await.unwrap();
        assert!(first.total_lines > 40);
        assert_eq!(first.start, 0);
        assert_eq!(first.lines.len(), 10);
        assert_eq!(first.lines[0].kind, "meta");
        assert!(first.lines.iter().any(|l| l.kind == "hunk"));
        assert!(first.lines.iter().any(|l| l.kind == "add"));

        // Modify working tree without touching .git/index: within 2s soft debounce, force=false hits cache.
        let mut modified2 = modified.clone();
        modified2.push_str("after-cache-line\n");
        std::fs::write(root.join("sample.txt"), &modified2).unwrap();

        let second_slice = working_diff_window(&root, 10, 15, false).await.unwrap();
        assert_eq!(second_slice.hash, first.hash);
        assert_eq!(second_slice.total_lines, first.total_lines);
        assert_eq!(second_slice.start, 10);
        assert_eq!(second_slice.lines.len(), 15);

        // force=true must bypass the cache and re-run git diff.
        let forced = working_diff_window(&root, 0, 200, true).await.unwrap();
        assert_ne!(forced.hash, first.hash);
        assert!(forced.lines.iter().any(|l| l.text == "+after-cache-line"));

        // Staging a new file changes .git/index, invalidating cache even with force=false.
        std::fs::write(root.join("added.txt"), "staged-new-file\n").unwrap();
        git_text(&root, &["add", "added.txt"], 4096).await.unwrap();
        let after_stage = working_diff_window(&root, 0, 200, false).await.unwrap();
        assert_ne!(after_stage.hash, forced.hash);
        assert!(
            after_stage
                .lines
                .iter()
                .any(|l| l.kind == "add" && l.text == "+staged-new-file")
        );

        // Git worktrees use a `.git` file pointing to gitdir; fingerprint & cache must work there too.
        let wt_parent = tempfile::tempdir().unwrap();
        let wt_path = wt_parent.path().join("wt-branch");
        let wt_str = wt_path.to_string_lossy().into_owned();
        git_text(
            &root,
            &["worktree", "add", "-q", "-b", "wt-test", &wt_str],
            4096,
        )
        .await
        .unwrap();
        let wt_root = wt_path.canonicalize().unwrap();
        assert!(dir_fingerprint(&wt_root).is_some());
        std::fs::write(wt_root.join("sample.txt"), "worktree-edit\n").unwrap();
        let wt_window = working_diff_window(&wt_root, 0, 50, false).await.unwrap();
        assert!(wt_window.lines.iter().any(|l| l.text == "+worktree-edit"));
    }

    #[test]
    fn summarize_diff_counts_files_lines_and_flags_security_migration_and_large_deletes() {
        let mut diff = String::from(
            "diff --git a/src/guard.rs b/src/guard.rs\n\
             --- a/src/guard.rs\n\
             +++ b/src/guard.rs\n\
             @@ -1,3 +1,4 @@\n\
              keep\n\
             -old_check();\n\
             +new_check();\n\
             +extra_guard();\n\
             diff --git a/db/migrations/001.sql b/db/migrations/001.sql\n\
             --- a/db/migrations/001.sql\n\
             +++ b/db/migrations/001.sql\n\
             @@ -1,1 +1,2 @@\n\
             +CREATE TABLE audit(id INT);\n\
             diff --git a/.env b/.env\n\
             --- a/.env\n\
             +++ b/.env\n\
             @@ -1,1 +1,1 @@\n\
             +SECRET=1\n\
             diff --git a/src/legacy.rs b/src/legacy.rs\n\
             --- a/src/legacy.rs\n\
             +++ b/src/legacy.rs\n\
             @@ -1,310 +1,1 @@\n",
        );
        for i in 0..305 {
            diff.push_str(&format!("-removed_line_{i}\n"));
        }

        let summary = summarize_diff(&diff);
        assert_eq!(summary.files, 3);
        assert_eq!(summary.insertions, 3);
        assert_eq!(summary.deletions, 306);
        assert!(!summary.file_list.iter().any(|f| f.path.contains(".env")));
        assert!(summary.risks.iter().any(|r| r.contains("300 行")));
        assert!(summary.risks.iter().any(|r| r.contains("安全")));
        assert!(summary.risks.iter().any(|r| r.contains("迁移")));

        let empty = summarize_diff("当前工作树无可显示改动");
        assert_eq!(empty.files, 0);
        assert!(empty.risks.is_empty());
    }

    #[test]
    fn is_work_id_enforces_lowercase_hex_and_real_calendar_dates() {
        for valid in [
            "wk-20261202-0000-0000",
            "wk-20261231-2359-ffff",
            "wk-20240229-1230-a1b2", // divisible by 4 leap year
            "wk-20000229-0815-9c0d", // divisible by 400 leap year
            "wk-00010101-0000-dead",
        ] {
            assert!(is_work_id(valid), "expected valid work_id: {valid}");
        }
        assert!(is_work_id(&work_id().unwrap()));

        for invalid in [
            "",
            "wk-20261202-1200-ABCD",   // uppercase hex
            "wk-20261202-1200-aBc1",   // mixed-case hex
            "wk-20261202-1200-abc",    // short suffix
            "wk-20261202-1200-abcde",  // long suffix
            "wk-20261202-1200-ghij",   // non-hex
            "wk-20260229-1200-abcd",   // non-leap Feb 29
            "wk-19000229-1200-abcd",   // century non-leap Feb 29
            "wk-20260431-1200-abcd",   // April 31
            "wk-20260010-1200-abcd",   // month 00
            "wk-20261301-1200-abcd",   // month 13
            "wk-20260100-1200-abcd",   // day 00
            "wk-20260132-1200-abcd",   // day 32
            "wk-00000101-1200-abcd",   // year 0000
            "wk-20261202-2400-abcd",   // hour 24
            "wk-20261202-1260-abcd",   // minute 60
            "WK-20261202-1200-abcd",   // uppercase prefix
            "wk-20261202_1200-abcd",   // wrong separator
            "wk-20261202-1200-abčd",   // non-ASCII
        ] {
            assert!(!is_work_id(invalid), "expected invalid work_id: {invalid}");
        }
    }

    #[test]
    fn private_path_blocks_private_segments_and_allows_macos_canonical_var_tmp_only_on_macos() {
        assert!(private_path(Path::new("/Users/alice/private/repo")));
        assert!(private_path(Path::new("/Users/alice/private/var/repo")));
        assert!(private_path(Path::new("/Users/alice/private/tmp/repo")));
        assert!(private_path(Path::new("private/var/repo")));
        assert!(private_path(Path::new("private/tmp/repo")));
        assert!(private_path(Path::new("/private/etc/passwd")));
        assert!(private_path(Path::new("/private")));
        assert!(private_path(Path::new("/private/var/folders/xx/private/secret")));
        assert!(private_path(Path::new("/private/tmp/work/.ssh/id_rsa")));
        assert!(private_path(Path::new("/private/tmp/work/.env.local")));
        assert!(!scope("private/var/repo"));
        assert!(!scope("private/tmp/repo"));
        if cfg!(target_os = "macos") {
            assert!(!private_path(Path::new("/private/var/folders/xx/T/public-repo")));
            assert!(!private_path(Path::new("/private/var/tmp/public-repo")));
            assert!(!private_path(Path::new("/private/tmp/public-repo")));
            assert!(!private_path(Path::new("/Private/Var/folders/public-repo")));
        } else {
            assert!(private_path(Path::new("/private/var/folders/xx/T/public-repo")));
            assert!(private_path(Path::new("/private/tmp/public-repo")));
        }
    }
}
