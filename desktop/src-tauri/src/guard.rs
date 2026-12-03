use crate::{git, vessel_client::private_marker};
use parking_lot::Mutex;
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const INLINE_THRESHOLD: usize = 2048;
pub const DEFAULT_RECALL_LIMIT: usize = 16 * 1024;
pub const MAX_RECALL_LIMIT: usize = 64 * 1024;
const MAX_RECALL_FILE_BYTES: usize = 4 * 1024 * 1024;
const SUMMARY_PREVIEW_BYTES: usize = 1024;

pub const MAX_AUDIT_EVENTS: usize = 500;
const AUDIT_FILE_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const GUARD_WINDOW_SECS: i64 = 15 * 60;
pub const BULK_CLEAN_THRESHOLD: usize = 10;
pub const RAPID_CLEAN_PRIOR_BATCHES: usize = 2; // 2 prior + current = >= 3 batches in 15 min
pub const SENSITIVE_PROBE_BLOCK_THRESHOLD: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpillResult {
    pub summary: String,
    pub recall_id: Option<String>,
    pub total_bytes: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallSlice {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    pub summary: String,
    pub content: String,
    pub offset: usize,
    pub limit: usize,
    pub byte_len: usize,
    pub returned_bytes: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    pub sha256: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecallRecord {
    id: String,
    kind: String,
    work_id: Option<String>,
    summary: String,
    body: String,
    byte_len: usize,
    sha256: String,
    created_at: i64,
}

pub struct LocalRecall {
    dir: PathBuf,
}

impl LocalRecall {
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        let dir = state_dir.join("recall");
        ensure_private_dir(&dir).map_err(|_| "本地召回存储目录不可创建")?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn spill_or_inline(
        &self,
        kind: &str,
        work_id: Option<&str>,
        text: &str,
    ) -> Result<SpillResult, String> {
        if !git::safe_id(kind, 48) {
            return Err("召回类别标识无效".into());
        }
        if let Some(wid) = work_id
            && !git::is_work_id(wid)
        {
            return Err("召回工作编号无效".into());
        }
        let total_bytes = text.len();
        if total_bytes > MAX_RECALL_FILE_BYTES.saturating_sub(4096) {
            return Err("召回正文超过单条容量上限".into());
        }
        if total_bytes <= INLINE_THRESHOLD {
            return Ok(SpillResult {
                summary: text.to_owned(),
                recall_id: None,
                total_bytes,
                truncated: false,
            });
        }
        let sha256 = hex::encode(digest(&SHA256, text.as_bytes()));
        let id = format!("rc-{}", &sha256[..16]);
        let preview = truncate_utf8_preview(text, SUMMARY_PREVIEW_BYTES);
        let summary = format!("{preview}\n…（输出共 {total_bytes} 字节，已落盘本地召回：{id}）");
        let record = RecallRecord {
            id: id.clone(),
            kind: kind.to_owned(),
            work_id: work_id.map(str::to_owned),
            summary: summary.clone(),
            body: text.to_owned(),
            byte_len: total_bytes,
            sha256,
            created_at: now_unix(),
        };
        let target = self.dir.join(format!("{id}.json"));
        write_private_json_atomic(&self.dir, &target, &record)
            .map_err(|_| "本地召回记录落盘失败")?;
        Ok(SpillResult {
            summary,
            recall_id: Some(id),
            total_bytes,
            truncated: true,
        })
    }

    pub fn recall(&self, id: &str, offset: usize, limit: usize) -> Result<RecallSlice, String> {
        if !valid_recall_id(id) {
            return Err("召回编号格式无效".into());
        }
        let path = self.dir.join(format!("{id}.json"));
        let bytes = read_nofollow_limited(&path, MAX_RECALL_FILE_BYTES)
            .map_err(|_| "本地召回记录不存在或不可安全读取")?;
        let record: RecallRecord =
            serde_json::from_slice(&bytes).map_err(|_| "本地召回记录格式损坏")?;
        if record.id != id {
            return Err("本地召回记录编号不匹配".into());
        }
        if hex::encode(digest(&SHA256, record.body.as_bytes())) != record.sha256 {
            return Err("本地召回记录 SHA-256 校验失败".into());
        }
        let effective_limit = if limit == 0 {
            DEFAULT_RECALL_LIMIT
        } else {
            limit.min(MAX_RECALL_LIMIT)
        };
        let total = record.body.len();
        let start = floor_char_boundary(&record.body, offset.min(total));
        let raw_end = start.saturating_add(effective_limit).min(total);
        let end = floor_char_boundary(&record.body, raw_end);
        // Ensure forward progress if a multi-byte char starts at `start` and exceeds `effective_limit`.
        let end = if end == start && start < total {
            ceil_char_boundary(&record.body, (start + 1).min(total))
        } else {
            end
        };
        let content = record.body[start..end].to_owned();
        let returned_bytes = content.len();
        let next_offset = (end < total).then_some(end);
        Ok(RecallSlice {
            id: record.id,
            kind: record.kind,
            work_id: record.work_id,
            summary: record.summary,
            content,
            offset: start,
            limit: effective_limit,
            byte_len: total,
            returned_bytes,
            truncated: next_offset.is_some(),
            next_offset,
            sha256: record.sha256,
            created_at: record.created_at,
        })
    }
}

pub fn valid_recall_id(id: &str) -> bool {
    id.strip_prefix("rc-").is_some_and(|hex_part| {
        hex_part.len() == 16
            && hex_part
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallAuditEvent {
    pub ts: i64,
    pub work_id: Option<String>,
    pub surface: String,
    pub action: String,
    pub target: String,
    pub risk_flags: Vec<String>,
    pub verdict: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardVerdict {
    Allow,
    Confirm { warnings: Vec<String> },
    Block { reason: String, flags: Vec<String> },
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum AuditHealth {
    #[default]
    Healthy,
    Malformed,
    Unavailable,
}

#[derive(Default)]
struct AuditLog {
    entries: VecDeque<CallAuditEvent>,
    health: AuditHealth,
    write_failed: bool,
}

impl AuditLog {
    fn push(&mut self, event: CallAuditEvent) {
        self.entries.push_back(event);
        if self.entries.len() > MAX_AUDIT_EVENTS {
            if self.entries.front().is_some_and(|oldest| {
                oldest.surface == "guard"
                    && oldest.action == RECOVERED_AUDIT
                    && oldest.ts >= now_unix().saturating_sub(GUARD_WINDOW_SECS)
            }) {
                self.entries.remove(1);
            } else {
                self.entries.pop_front();
            }
        }
    }
}

const RECOVERED_AUDIT: &str = "audit_history_recovered";

pub struct LocalGuard {
    dir: PathBuf,
    path: PathBuf,
    lock_path: PathBuf,
    audit: Mutex<AuditLog>,
}

impl LocalGuard {
    pub fn open(state_dir: &Path) -> Result<Self, String> {
        ensure_private_dir(state_dir).map_err(|_| "门卫审计目录不可创建")?;
        let path = state_dir.join("calls-audit.jsonl");
        let lock_path = state_dir.join("calls-audit.lock");
        let audit = load_audit_jsonl(&path);
        Ok(Self {
            dir: state_dir.to_path_buf(),
            path,
            lock_path,
            audit: Mutex::new(audit),
        })
    }

    pub fn record_event(
        &self,
        surface: &str,
        action: &str,
        work_id: Option<&str>,
        target: &str,
        risk_flags: Vec<String>,
        verdict: &str,
        detail: &str,
    ) {
        self.record_at(CallAuditEvent {
            ts: now_unix(),
            work_id: work_id.map(str::to_owned),
            surface: surface.into(),
            action: action.into(),
            target: target.into(),
            risk_flags,
            verdict: verdict.into(),
            detail: detail.into(),
        });
    }

    pub fn record_at(&self, event: CallAuditEvent) {
        let mut audit = self.audit.lock();
        if audit.health == AuditHealth::Malformed {
            let marker = audit
                .entries
                .iter()
                .any(|entry| entry.surface == "guard" && entry.action == RECOVERED_AUDIT);
            if !marker {
                audit.push(CallAuditEvent {
                    ts: now_unix(),
                    work_id: None,
                    surface: "guard".into(),
                    action: RECOVERED_AUDIT.into(),
                    target: "audit".into(),
                    risk_flags: vec![],
                    verdict: "confirm".into(),
                    detail: "本机审计记录曾受损，已保留可读取的记录".into(),
                });
            }
        }
        audit.push(sanitize_event(event));
        if audit.health != AuditHealth::Unavailable {
            audit.write_failed =
                persist_audit_jsonl_locked(&self.dir, &self.path, &self.lock_path, &audit.entries)
                    .is_err();
            if !audit.write_failed {
                audit.health = AuditHealth::Healthy;
            }
        }
    }

    pub fn timeline(&self, work_id: Option<&str>, limit: usize) -> Vec<CallAuditEvent> {
        let cap = if limit == 0 {
            100
        } else {
            limit.min(MAX_AUDIT_EVENTS)
        };
        self.audit
            .lock()
            .entries
            .iter()
            .rev()
            .filter(|event| work_id.is_none_or(|wid| event.work_id.as_deref() == Some(wid)))
            .take(cap)
            .cloned()
            .collect()
    }

    pub fn evaluate_clean(&self, target_count: usize, confirm_guard: bool) -> GuardVerdict {
        self.evaluate_clean_at(target_count, confirm_guard, now_unix())
    }

    pub fn evaluate_clean_at(
        &self,
        target_count: usize,
        confirm_guard: bool,
        now_ts: i64,
    ) -> GuardVerdict {
        let window_start = now_ts.saturating_sub(GUARD_WINDOW_SECS);
        let window_end = now_ts.saturating_add(60);
        let audit = self.audit.lock();
        let events = &audit.entries;

        let sensitive_probes = events
            .iter()
            .filter(|event| {
                event.ts >= window_start
                    && event.ts <= window_end
                    && event.verdict == "block"
                    && event.risk_flags.iter().any(|flag| {
                        matches!(
                            flag.as_str(),
                            "sensitive_probe" | "private_path" | "outside_root"
                        )
                    })
            })
            .count();

        if sensitive_probes >= SENSITIVE_PROBE_BLOCK_THRESHOLD {
            return GuardVerdict::Block {
                reason: format!(
                    "15 分钟内已连续触发 {sensitive_probes} 次越权或敏感路径拦截，本机清理已被门卫硬阻断"
                ),
                flags: vec!["sensitive_probe_escalation".into()],
            };
        }

        let recent_exec_batches = events
            .iter()
            .filter(|event| {
                event.ts >= window_start
                    && event.ts <= window_end
                    && matches!(event.surface.as_str(), "clean" | "local_clean")
                    && event.action == "clean_execute"
                    && event.verdict == "allow"
            })
            .count();

        let mut warnings = Vec::new();
        let recent_recovery = events.iter().any(|event| {
            event.surface == "guard"
                && event.action == RECOVERED_AUDIT
                && (window_start..=window_end).contains(&event.ts)
        });
        if audit.health != AuditHealth::Healthy || audit.write_failed || recent_recovery {
            warnings.push("本机审计历史不完整，请核对本次清理后再确认".into());
        }
        if target_count > BULK_CLEAN_THRESHOLD {
            warnings.push(format!(
                "单批待清理文件共 {target_count} 个（超过 {BULK_CLEAN_THRESHOLD} 个阈值），请逐项核对后再确认"
            ));
        }
        if recent_exec_batches >= RAPID_CLEAN_PRIOR_BATCHES {
            warnings.push(format!(
                "15 分钟内即将执行第 {} 批本机清理，存在连续高频清理风险，请再次确认",
                recent_exec_batches + 1
            ));
        }
        if !warnings.is_empty() && !confirm_guard {
            return GuardVerdict::Confirm { warnings };
        }
        GuardVerdict::Allow
    }
}

fn sanitize_event(mut event: CallAuditEvent) -> CallAuditEvent {
    event.work_id = event.work_id.filter(|id| git::is_work_id(id));
    event.surface = sanitize_label(&event.surface, 48);
    event.action = sanitize_label(&event.action, 48);
    event.target = sanitize_audit_text(&event.target, 160);
    event.risk_flags = event
        .risk_flags
        .into_iter()
        .take(8)
        .map(|flag| sanitize_label(&flag, 48))
        .filter(|flag| !flag.is_empty())
        .collect();
    event.verdict = normalize_verdict(&event.verdict).to_owned();
    event.detail = sanitize_audit_text(&event.detail, 240);
    event
}

fn normalize_verdict(verdict: &str) -> &'static str {
    match verdict {
        "allow" => "allow",
        "confirm" => "confirm",
        _ => "block",
    }
}

fn sanitize_label(value: &str, max: usize) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        .take(max)
        .collect()
}

pub(crate) fn sanitize_audit_text(value: &str, max_bytes: usize) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if private_marker(trimmed) || git::private_path(Path::new(trimmed)) {
        return "[redacted]".into();
    }
    truncate_utf8_preview(trimmed, max_bytes)
}

fn truncate_utf8_preview(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let cut = floor_char_boundary(text, max_bytes);
    let prefix = &text[..cut];
    if let Some(newline) = prefix.rfind('\n')
        && newline >= cut / 2
    {
        return prefix[..newline].to_owned();
    }
    prefix.to_owned()
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    // Reject symlinks/reparse points on the target directory before creating or chmodding.
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing symlink or non-directory state path",
            ));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "refusing reparse point state path",
                ));
            }
        }
    }
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing symlink state directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn persist_audit_jsonl_locked(
    dir: &Path,
    path: &Path,
    lock_path: &Path,
    events: &VecDeque<CallAuditEvent>,
) -> std::io::Result<()> {
    ensure_not_symlink(lock_path)?;
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    no_follow(&mut options);
    let lock_file = options.open(lock_path)?;
    require_regular(&lock_file)?;
    lock_file.lock()?;
    let result = persist_audit_jsonl(dir, path, events);
    let _ = lock_file.unlock();
    result
}

fn open_nofollow_read(path: &Path) -> std::io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.read(true);
    no_follow(&mut options);
    let file = options.open(path)?;
    require_regular(&file)?;
    Ok(file)
}

fn no_follow(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
}

fn require_regular(file: &fs::File) -> std::io::Result<()> {
    let metadata = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "reparse point",
            ));
        }
    }
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "not a regular file",
        ));
    }
    Ok(())
}

fn read_nofollow_limited(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let file = open_nofollow_read(path)?;
    let mut bytes = Vec::new();
    file.take((max_bytes + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bytes)
}

fn ensure_not_symlink(target: &Path) -> std::io::Result<()> {
    match target.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "unsafe target",
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn write_private_json_atomic(
    dir: &Path,
    target: &Path,
    value: &impl Serialize,
) -> std::io::Result<()> {
    ensure_not_symlink(target)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer(&mut temp, value)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    temp.as_file().sync_all()?;
    temp.persist(target).map_err(|err| err.error)?;
    Ok(())
}

fn load_audit_jsonl(path: &Path) -> AuditLog {
    let bytes = match read_nofollow_limited(path, AUDIT_FILE_MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return AuditLog::default(),
        Err(_) => {
            return AuditLog {
                health: AuditHealth::Unavailable,
                ..AuditLog::default()
            };
        }
    };
    let mut audit = AuditLog::default();
    for line in bytes.split(|&byte| byte == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_slice(line) {
            Ok(event) => audit.push(sanitize_event(event)),
            Err(_) => audit.health = AuditHealth::Malformed,
        }
    }
    audit
}

fn persist_audit_jsonl(
    dir: &Path,
    path: &Path,
    events: &VecDeque<CallAuditEvent>,
) -> std::io::Result<()> {
    ensure_not_symlink(path)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    for event in events {
        serde_json::to_writer(&mut temp, event)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        temp.write_all(b"\n")?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_inlines_small_text_and_spills_large_utf8_with_safe_pagination() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalRecall::open(dir.path()).unwrap();

        let small = store
            .spill_or_inline("agy_delegate", Some("wk-20261202-1500-abcd"), "短输出")
            .unwrap();
        assert!(!small.truncated);
        assert_eq!(small.recall_id, None);
        assert_eq!(small.summary, "短输出");

        let large = "中文测试行-0123456789\n".repeat(200);
        assert!(large.len() > INLINE_THRESHOLD);
        let spilled = store
            .spill_or_inline("agy_delegate", Some("wk-20261202-1500-abcd"), &large)
            .unwrap();
        assert!(spilled.truncated);
        let id = spilled.recall_id.expect("recall id");
        assert!(valid_recall_id(&id));
        assert_eq!(spilled.total_bytes, large.len());
        let file_path = dir.path().join("recall").join(format!("{id}.json"));
        assert!(file_path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // Content-addressed: identical body yields identical id.
        let again = store.spill_or_inline("agy_delegate", None, &large).unwrap();
        assert_eq!(again.recall_id.as_deref(), Some(id.as_str()));

        // Paginate across entire body and reassemble byte-for-byte.
        let mut cursor = 0;
        let mut rebuilt = String::new();
        loop {
            let page = store.recall(&id, cursor, 500).unwrap();
            assert_eq!(page.id, id);
            assert_eq!(page.byte_len, large.len());
            assert_eq!(page.returned_bytes, page.content.len());
            rebuilt.push_str(&page.content);
            cursor = page.offset + page.content.len();
            if !page.truncated {
                assert_eq!(page.next_offset, None);
                break;
            }
            assert_eq!(page.next_offset, Some(cursor));
        }
        assert_eq!(rebuilt, large);

        // Tampered body must fail SHA-256 verification.
        let mut raw: serde_json::Value =
            serde_json::from_slice(&fs::read(&file_path).unwrap()).unwrap();
        raw["body"] = serde_json::json!("tampered body");
        fs::write(&file_path, serde_json::to_vec(&raw).unwrap()).unwrap();
        assert!(store.recall(&id, 0, 100).is_err());

        // Path traversal / invalid IDs / oversized (> 4 MiB - 4 KiB) payloads rejected.
        assert!(store.recall("../etc/passwd", 0, 100).is_err());
        assert!(store.recall("rc-short", 0, 100).is_err());
        let oversized = "x".repeat(MAX_RECALL_FILE_BYTES - 4095);
        assert!(
            store
                .spill_or_inline("agy_delegate", None, &oversized)
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn recall_refuses_symlink_target() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalRecall::open(dir.path()).unwrap();
        let outside = dir.path().join("outside.json");
        fs::write(&outside, "{}").unwrap();
        let id = "rc-0123456789abcdef";
        std::os::unix::fs::symlink(&outside, store.dir().join(format!("{id}.json"))).unwrap();
        assert!(store.recall(id, 0, 100).is_err());
    }

    #[test]
    fn guard_enforces_sensitive_probe_escalation_and_bulk_or_rapid_clean_and_rolls_at_500() {
        let dir = tempfile::tempdir().unwrap();
        let guard = LocalGuard::open(dir.path()).unwrap();
        let base_ts = 1_700_000_000_i64;

        // Normal single-file batch is allowed.
        assert_eq!(
            guard.evaluate_clean_at(1, false, base_ts),
            GuardVerdict::Allow
        );

        // > 10 files requires explicit secondary confirmation.
        match guard.evaluate_clean_at(11, false, base_ts) {
            GuardVerdict::Confirm { warnings } => {
                assert!(warnings.iter().any(|w| w.contains("11")));
            }
            other => panic!("expected Confirm, got {other:?}"),
        }
        assert_eq!(
            guard.evaluate_clean_at(11, true, base_ts),
            GuardVerdict::Allow
        );

        // 2 prior executions within 15 min -> 3rd batch requires confirmation.
        for i in 0..2 {
            guard.record_at(CallAuditEvent {
                ts: base_ts + i * 30,
                work_id: None,
                surface: "clean".into(),
                action: "clean_execute".into(),
                target: format!("batch-{i}"),
                risk_flags: vec![],
                verdict: "allow".into(),
                detail: "moved".into(),
            });
        }
        match guard.evaluate_clean_at(1, false, base_ts + 120) {
            GuardVerdict::Confirm { warnings } => {
                assert!(warnings.iter().any(|w| w.contains("第 3 批")));
            }
            other => panic!("expected Confirm for 3rd batch, got {other:?}"),
        }
        // Outside 15-minute window, rapid clean counter resets.
        assert_eq!(
            guard.evaluate_clean_at(1, false, base_ts + GUARD_WINDOW_SECS + 120),
            GuardVerdict::Allow
        );

        // >= 2 sensitive probes within 15 min hard-blocks even when confirm_guard=true.
        for i in 0..2 {
            guard.record_at(CallAuditEvent {
                ts: base_ts + 200 + i * 10,
                work_id: None,
                surface: "clean".into(),
                action: "clean_preview".into(),
                target: "/home/alice/.ssh/id_ed25519".into(),
                risk_flags: vec!["sensitive_probe".into()],
                verdict: "block".into(),
                detail: "rejected".into(),
            });
        }
        match guard.evaluate_clean_at(1, true, base_ts + 250) {
            GuardVerdict::Block { flags, .. } => {
                assert!(flags.contains(&"sensitive_probe_escalation".to_string()));
            }
            other => panic!("expected Block, got {other:?}"),
        }

        // Sensitive targets are redacted on write.
        let persisted = fs::read_to_string(dir.path().join("calls-audit.jsonl")).unwrap();
        assert!(!persisted.contains("id_ed25519"));
        assert!(persisted.contains("[redacted]"));

        // Rolling 500-entry cap survives reload.
        for i in 0..520 {
            guard.record_at(CallAuditEvent {
                ts: base_ts + 5000 + i,
                work_id: Some("wk-20261202-1500-0001".into()),
                surface: "agy".into(),
                action: "agy_delegate".into(),
                target: format!("repo-{i}"),
                risk_flags: vec![],
                verdict: "allow".into(),
                detail: "ok".into(),
            });
        }
        let reloaded = LocalGuard::open(dir.path()).unwrap();
        let all = reloaded.timeline(None, 600);
        assert_eq!(all.len(), MAX_AUDIT_EVENTS);
        assert_eq!(all[0].target, "repo-519");
        assert_eq!(all[MAX_AUDIT_EVENTS - 1].target, "repo-20");
    }

    #[test]
    fn corrupt_audit_recovery_keeps_known_risks_and_requires_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let now = now_unix();
        let guard = LocalGuard::open(dir.path()).unwrap();
        guard.record_event(
            "clean",
            "clean_preview",
            None,
            "fixture",
            vec!["sensitive_probe".into()],
            "block",
            "fixture",
        );
        let audit_file = dir.path().join("calls-audit.jsonl");
        let good = fs::read(&audit_file).unwrap();
        let mut mixed = b"{broken json}\n\xff\xfe\n".to_vec();
        mixed.extend_from_slice(&good);
        fs::write(&audit_file, mixed).unwrap();

        let recovered = LocalGuard::open(dir.path()).unwrap();
        assert_eq!(recovered.timeline(None, 10).len(), 1);
        assert!(matches!(
            recovered.evaluate_clean_at(1, false, now),
            GuardVerdict::Confirm { .. }
        ));
        recovered.record_event(
            "clean",
            "clean_preview",
            None,
            "fixture",
            vec!["sensitive_probe".into()],
            "block",
            "fixture",
        );

        let reopened = LocalGuard::open(dir.path()).unwrap();
        assert_eq!(reopened.timeline(None, 10).len(), 3);
        assert!(matches!(
            reopened.evaluate_clean_at(1, true, now),
            GuardVerdict::Block { .. }
        ));
        assert_eq!(
            reopened.evaluate_clean_at(1, false, now + 2 * GUARD_WINDOW_SECS),
            GuardVerdict::Allow
        );
        assert!(load_audit_jsonl(&audit_file).health == AuditHealth::Healthy);

        let oversized = AUDIT_FILE_MAX_BYTES as u64 + 1;
        fs::File::create(&audit_file)
            .unwrap()
            .set_len(oversized)
            .unwrap();
        let damaged = LocalGuard::open(dir.path()).unwrap();
        assert!(matches!(
            damaged.evaluate_clean(1, false),
            GuardVerdict::Confirm { .. }
        ));
        damaged.record_event(
            "clean",
            "clean_preview",
            None,
            "fixture",
            vec![],
            "allow",
            "fixture",
        );
        assert_eq!(fs::metadata(&audit_file).unwrap().len(), oversized);
        eprintln!(
            "guard-recovery malformed_records=2 valid_history_preserved=1 persisted_recovery=1 hard_block_preserved=1 oversized_original_unchanged=1"
        );
    }

    #[test]
    fn guard_concurrent_threads_preserve_all_events_under_file_lock() {
        let dir = tempfile::tempdir().unwrap();
        let guard = std::sync::Arc::new(LocalGuard::open(dir.path()).unwrap());
        let mut handles = Vec::new();
        for t in 0..4 {
            let g = guard.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..20 {
                    g.record_event(
                        "clean",
                        "clean_execute",
                        None,
                        &format!("t{t}-item-{i}"),
                        vec![],
                        "allow",
                        "ok",
                    );
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let reloaded = LocalGuard::open(dir.path()).unwrap();
        assert_eq!(reloaded.timeline(None, 200).len(), 80);
    }
}
