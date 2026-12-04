#[cfg(unix)]
use std::fs::{self, DirBuilder, OpenOptions};
use std::fs::File;
#[cfg(unix)]
use std::io::{Read, Write};
use std::io;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::{ffi::OsStrExt, fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink}};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::process::Command;

use super::{Access, Level, Registry};
use crate::members::store::{Result, invalid};

#[cfg(test)]
mod properties;

#[cfg(unix)]
const PRE: &str = "pre-receive";
#[cfg(unix)]
const MAX_UPDATE_BYTES: u64 = 1024 * 1024;

#[cfg(unix)]
pub(crate) fn server_git() -> Command {
    let mut git = Command::new("/usr/bin/git");
    git.env_clear().env("PATH", "/usr/bin:/bin").env("LANG", "C.UTF-8")
        .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    git
}

#[cfg(not(unix))]
pub(crate) fn server_git() -> Command {
    let mut git = Command::new("git");
    git.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_NO_REPLACE_OBJECTS", "1");
    git
}

#[cfg(unix)]
fn receiving_git() -> Command {
    let mut git = server_git();
    for name in ["GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_QUARANTINE_PATH"] {
        if let Some(val) = std::env::var_os(name) { git.env(name, val); }
    }
    git
}

#[cfg(unix)]
pub(crate) fn open_repo(path: &str) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)
}

#[cfg(not(unix))]
pub(crate) fn open_repo(_path: &str) -> io::Result<File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "git_gate 仅在 Unix 舰艇服务端启用"))
}

#[cfg(unix)]
pub(crate) fn at_repo(repo: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", repo.as_raw_fd()))
}

#[cfg(not(unix))]
pub(crate) fn at_repo(_repo: &File) -> PathBuf {
    PathBuf::new()
}

#[cfg(unix)]
pub(super) fn pull(access: &Access) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let repo = open_repo(&access.path).map_err(|e| invalid(e.to_string()))?;
    Err(invalid(server_git().current_dir(at_repo(&repo)).args(["upload-pack", "."]).exec().to_string()))
}

#[cfg(not(unix))]
pub(super) fn pull(_access: &Access) -> Result<()> {
    Err(invalid("git_gate 仅在 Unix 舰艇服务端启用"))
}

#[cfg(unix)]
struct HookDir(PathBuf);

#[cfg(unix)]
impl Drop for HookDir {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[cfg(unix)]
fn hooks_path(cwd: &Path) -> io::Result<PathBuf> {
    let original = server_git().current_dir(cwd).args(["rev-parse", "--path-format=absolute", "--git-path", "hooks"]).output()?;
    let path = Path::new(std::ffi::OsStr::from_bytes(original.stdout.strip_suffix(b"\n").unwrap_or(&original.stdout)));
    if !original.status.success() || !path.is_absolute() {
        return Err(io::Error::other("无法定位仓库的现有 hooks"));
    }
    Ok(path.to_owned())
}

#[cfg(unix)]
fn hook_dir(cwd: &Path) -> io::Result<(HookDir, PathBuf)> {
    let path = hooks_path(cwd)?;
    let dir = std::env::temp_dir().join(format!("bridge-receive-{}", crate::sign::hex(&crate::sign::random(16))));
    DirBuilder::new().mode(0o700).create(&dir)?;
    let dir = HookDir(dir);
    match fs::read_dir(&path) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                if entry.file_name() != PRE { symlink(entry.path(), dir.0.join(entry.file_name()))?; }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let hook = dir.0.join(PRE);
    fs::write(&hook, concat!("#!/bin/sh\n",
        "exec \"$BRIDGE_GATE_BIN\" git-gate _receive --state \"$BRIDGE_GATE_STATE\" ",
        "--git-root \"$BRIDGE_GATE_ROOT\" --member \"$BRIDGE_GATE_MEMBER\" --key \"$BRIDGE_GATE_KEY\"\n"))?;
    fs::set_permissions(hook, fs::Permissions::from_mode(0o700))?;
    Ok((dir, path.join(PRE)))
}

#[cfg(unix)]
pub(crate) fn repository_hook(cwd: &Path, updates: &[u8]) -> io::Result<bool> {
    existing_hook(cwd, &hooks_path(cwd)?.join(PRE), updates)
}

#[cfg(not(unix))]
pub(crate) fn repository_hook(_cwd: &Path, _updates: &[u8]) -> io::Result<bool> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "git_gate 仅在 Unix 舰艇服务端启用"))
}

#[cfg(unix)]
pub(super) fn serve(state: &Path, root: &str, member: &str, key: &str, original: &str, connection: &str, access: &Access) -> Result<()> {
    let exe = std::env::current_exe().map_err(|e| invalid(e.to_string()))?;
    let repo = open_repo(&access.path).map_err(|e| invalid(e.to_string()))?;
    let cwd = at_repo(&repo);
    let (dir, previous) = hook_dir(&cwd).map_err(|e| invalid(e.to_string()))?;
    let state = fs::canonicalize(state).map_err(|e| invalid(e.to_string()))?;
    let status = server_git().arg("-c").arg(format!("core.hooksPath={}", dir.0.display()))
        .current_dir(cwd).args(["receive-pack", "."])
        .env("BRIDGE_GATE_BIN", exe).env("BRIDGE_GATE_STATE", state).env("BRIDGE_GATE_ROOT", root)
        .env("BRIDGE_GATE_MEMBER", member).env("BRIDGE_GATE_KEY", key).env("BRIDGE_GATE_PREVIOUS", previous)
        .env("SSH_ORIGINAL_COMMAND", original).env("SSH_CONNECTION", connection)
        .status().map_err(|e| invalid(e.to_string()))?;
    if status.success() { Ok(()) } else { Err(invalid("git receive-pack 失败")) }
}

#[cfg(not(unix))]
pub(super) fn serve(_state: &Path, _root: &str, _member: &str, _key: &str, _original: &str, _connection: &str, _access: &Access) -> Result<()> {
    Err(invalid("git_gate 仅在 Unix 舰艇服务端启用"))
}

pub(crate) const MERGED_REFS: &str = "refs/vessel/merged/";

pub(crate) fn valid_ref(reference: &str) -> bool {
    reference.starts_with("refs/") && !reference.ends_with('.')
        && !reference.contains("..") && !reference.contains("@{")
        && !reference.chars().any(|c| c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
        && reference.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

#[cfg_attr(not(unix), allow(dead_code))]
fn permitted(level: Level, member: &str, line: &str, default_ref: &str, direct: impl FnOnce(&str) -> bool,
             fast_forward: impl FnOnce(&str, &str) -> bool) -> bool {
    let mut fields = line.split(' ');
    let (Some(old), Some(new), Some(reference), None) = (fields.next(), fields.next(), fields.next(), fields.next()) else { return false; };
    let oid = |s: &str| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit());
    if !oid(old) || !oid(new) || old.len() != new.len() || !valid_ref(reference) { return false; }
    let protected = reference == default_ref || matches!(reference, "refs/heads/main" | "refs/heads/master");
    let zero = |s: &str| s.bytes().all(|b| b == b'0');
    if zero(old) && zero(new) { return false; }
    if reference.starts_with("refs/vessel/") || !zero(new) && matches!(reference, "refs/heads/handback" | "refs/vessel") {
        return false;
    }
    // Initial repository setup uses an owner push. Later protected updates require the PoW merge route.
    if protected { return level == Level::Owner && zero(old) && !zero(new) && direct(reference); }
    if level == Level::Owner { return direct(reference); }
    let Some(branch) = reference.strip_prefix("refs/heads/").filter(|s| !s.is_empty()) else { return false; };
    let allowed = match level {
        Level::Read => false,
        Level::Handback => Level::owns_handback(member, branch),
        Level::Merge => !branch.starts_with("handback/") || Level::owns_handback(member, branch),
        Level::Owner => true,
    };
    allowed && !zero(new) && direct(reference) && (zero(old) || fast_forward(old, new))
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn extract_handback_work_id(member: &str, reference: &str) -> Option<String> {
    let rest = reference.strip_prefix("refs/heads/handback/")?;
    let (owner, work_id) = rest.split_once('/')?;
    if owner == member
        && !work_id.is_empty()
        && work_id.len() <= 80
        && !work_id.contains('/')
        && !work_id.contains("..")
        && work_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Some(work_id.to_owned())
    } else {
        None
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn check_vessel_guard(
    state_dir: Option<&Path>,
    project: &str,
    member: &str,
    updates: &str,
) -> Result<()> {
    let Some(state) = state_dir else {
        return Ok(());
    };
    let db_path = state.join("vessel.db");
    match std::fs::symlink_metadata(&db_path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(invalid("门卫无法检查推送审计库")),
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(invalid("拒绝通过符号链接或非常规文件打开审计库"));
            }
        }
    }
    let mut first_ref: Option<&str> = None;
    let mut work_id: Option<String> = None;
    for line in updates.lines() {
        let mut fields = line.split(' ');
        if let (Some(_old), Some(_new), Some(reference), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        {
            if first_ref.is_none() {
                first_ref = Some(reference);
            }
            if work_id.is_none() {
                work_id = extract_handback_work_id(member, reference);
            }
        }
    }
    let target = first_ref.unwrap_or("refs/heads/unknown");
    let decision = vessel_intel::guard::check_git_push(
        &db_path,
        project,
        member,
        work_id.as_deref(),
        target,
    )
    .map_err(|_| invalid("门卫无法检查推送审计"))?;
    if decision.verdict != vessel_intel::guard::Verdict::Allow {
        return Err(invalid(format!(
            "多步越界门卫拒绝推送（{}）",
            decision.risk_flags.join(",")
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn existing_hook(cwd: &Path, path: &Path, updates: &[u8]) -> io::Result<bool> {
    // Match Git's executable-hook discovery and feed the original input through.
    let path_c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `path_c` is a live NUL-terminated string and `access` only reads it.
    if unsafe { libc::access(path_c.as_ptr(), libc::X_OK) } != 0 {
        let error = io::Error::last_os_error();
        return match error.kind() {
            io::ErrorKind::NotFound if !path.is_symlink() => Ok(true),
            _ => Err(error),
        };
    }
    let mut cmd = Command::new(path);
    cmd.current_dir(cwd).env_clear().env("PATH", "/usr/bin:/bin").env("LANG", "C.UTF-8").stdin(Stdio::piped());
    for name in ["GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_QUARANTINE_PATH"] {
        if let Some(value) = std::env::var_os(name) { cmd.env(name, value); }
    }
    let mut hook = cmd.spawn()?;
    let written = hook.stdin.take().ok_or_else(|| io::Error::other("hook stdin unavailable"))
        .and_then(|mut input| input.write_all(updates));
    let status = hook.wait()?;
    match written {
        // A repository hook may make its decision without consuming all input.
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e),
        _ => Ok(status.success()),
    }
}

#[cfg(unix)]
pub(super) fn check(reg: &Registry, state: &Path, member: &str, ip: &str, access: &Access) -> Result<()> {
    let deny = |why: &str| {
        reg.audit(member, ip, "deny", &format!("git push {} · {why}", access.project), false, 0);
        invalid(why)
    };
    let io_error = |_: io::Error| deny("分支门卫无法验证这次推送");
    let Some(previous) = std::env::var_os("BRIDGE_GATE_PREVIOUS").map(PathBuf::from) else {
        return Err(deny("要从 Git 接收进程执行分支门卫"));
    };
    let expected = open_repo(&access.path).and_then(|repo| repo.metadata()).map_err(io_error)?;
    let actual = fs::metadata(".").map_err(io_error)?;
    if access.op != "git-receive-pack" || (actual.dev(), actual.ino()) != (expected.dev(), expected.ino()) {
        return Err(deny("Git 接收仓库不匹配"));
    }
    let configured = receiving_git().args(["config", "--get-all", "receive.procReceiveRefs"]).stdout(Stdio::null()).status().map_err(io_error)?;
    if configured.code() != Some(1) { return Err(deny("舰艇推送要求 Git 直接更新分支")); }
    let head = receiving_git().args(["symbolic-ref", "-q", "HEAD"]).output().map_err(io_error)?;
    if !matches!(head.status.code(), Some(0 | 1)) { return Err(deny("仓库 HEAD 不可读")); }
    let default_ref = std::str::from_utf8(&head.stdout).map_err(|_| deny("默认分支名要用 UTF-8"))?.trim_end_matches('\n');
    if head.status.success() && !valid_ref(default_ref) { return Err(deny("默认分支名无效")); }
    let mut updates = Vec::new();
    io::stdin().take(MAX_UPDATE_BYTES + 1).read_to_end(&mut updates).map_err(io_error)?;
    if updates.len() as u64 > MAX_UPDATE_BYTES { return Err(deny("一次推送的分支更新太多")); }
    let text = std::str::from_utf8(&updates).map_err(|_| deny("推送的分支名要用 UTF-8"))?;
    for line in text.lines() {
        let direct = |r: &str| receiving_git().args(["symbolic-ref", "-q", r]).stdout(Stdio::null())
            .status().is_ok_and(|s| s.code() == Some(1));
        let ff = |old: &str, new: &str| receiving_git()
            .args(["merge-base", "--is-ancestor", old, new]).status().is_ok_and(|s| s.success());
        if !permitted(access.level, member, line, default_ref, direct, ff) {
            return Err(deny("分支权限拒绝推送。受保护分支使用项目舱的 PoW 快进；交卷分支只接受对应成员的交卷。"));
        }
    }
    if let Err(err) = check_vessel_guard(Some(state), &access.project, member, text) {
        return Err(deny(&err.to_string()));
    }
    if !existing_hook(Path::new("."), &previous, &updates).map_err(io_error)? { return Err(deny("仓库的 pre-receive 检查拒绝推送")); }
    reg.audit(member, ip, "push", &access.project, true, 0);
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn check(_reg: &Registry, _state: &Path, _member: &str, _ip: &str, _access: &Access) -> Result<()> {
    Err(invalid("git_gate 仅在 Unix 舰艇服务端启用"))
}

#[test]
fn branch_acl_matrix() {
    let zero = "0".repeat(40);
    let old = "1".repeat(40);
    let new = "2".repeat(40);
    for (reference, from, to, direct, ff, allowed) in [
        ("refs/heads/handback", &zero, &new, true, false, [false, false, false, false]),
        ("refs/heads/handback", &old, &zero, true, false, [false, false, false, true]),
        ("refs/vessel/merged/p/work", &zero, &new, true, false, [false, false, false, false]),
        ("refs/vessel/merged/p/work", &old, &zero, true, false, [false, false, false, false]),
        ("refs/heads/handback/alice/work", &zero, &new, true, false, [false, true, true, true]),
        ("refs/heads/handback/alice/work", &old, &new, true, true, [false, true, true, true]),
        ("refs/heads/handback/alice/work", &old, &zero, true, false, [false, false, false, true]),
        ("refs/heads/handback/alice/work", &old, &new, true, false, [false, false, false, true]),
        ("refs/heads/handback/alice/work", &old, &new, false, true, [false, false, false, false]),
        ("refs/heads/symbolic", &old, &new, false, true, [false, false, false, false]),
        ("refs/heads/handback/alice-other/work", &old, &new, true, true, [false, false, false, true]),
        ("refs/heads/handback/alice", &zero, &new, true, false, [false, false, false, true]),
        ("refs/heads/main", &old, &new, true, true, [false, false, false, false]),
        ("refs/heads/main", &zero, &new, true, false, [false, false, false, true]),
        ("refs/heads/master", &old, &new, true, false, [false, false, false, false]),
        ("refs/heads/main", &old, &zero, true, false, [false, false, false, false]),
        ("refs/heads/trunk", &old, &zero, true, false, [false, false, false, false]),
        ("refs/tags/v1", &zero, &new, true, false, [false, false, false, true]),
    ] {
        for (level, allowed) in [Level::Read, Level::Handback, Level::Merge, Level::Owner].into_iter().zip(allowed) {
            let line = format!("{from} {to} {reference}");
            assert_eq!(permitted(level, "alice", &line, "refs/heads/trunk", |_| direct, |_, _| ff), allowed, "{level:?} {line}");
        }
    }
    assert!(!permitted(Level::Owner, "alice", "malformed", "", |_| true, |_, _| true));
    let invalid_ref = format!("{zero} {new} refs/heads/team/../outside");
    assert!(!permitted(Level::Owner, "alice", &invalid_ref, "refs/heads/main", |_| true, |_, _| true));
}

#[test]
fn git_guard_extracts_work_id_ignores_missing_db_and_blocks_escalations() {
    assert_eq!(
        extract_handback_work_id("alice", "refs/heads/handback/alice/wk-20261202-1200-abcd").as_deref(),
        Some("wk-20261202-1200-abcd")
    );
    assert_eq!(extract_handback_work_id("alice", "refs/heads/handback/bob/wk-20261202-1200-abcd"), None);
    assert_eq!(extract_handback_work_id("alice", "refs/heads/handback/alice/../escape"), None);

    let base = if std::env::temp_dir().as_path().is_dir() {
        std::env::temp_dir()
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("bridge-git-guard-{}", crate::sign::hex(&crate::sign::random(8))));
    std::fs::create_dir_all(&dir).unwrap();
    let old = "0".repeat(40);
    let new = "a".repeat(40);
    let line = format!("{old} {new} refs/heads/handback/alice/wk-20261202-1200-abcd\n");

    // No vessel.db present -> backward compatible no-op.
    assert!(check_vessel_guard(Some(&dir), "alpha", "alice", &line).is_ok());

    // Create vessel.db with clean audit -> push allowed and audited with work_id.
    let db_path = dir.join("vessel.db");
    vessel_intel::guard::initialize(&db_path).unwrap();
    assert!(check_vessel_guard(Some(&dir), "alpha", "alice", &line).is_ok());
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (work, verdict): (Option<String>, String) = conn
        .query_row("SELECT work_id, verdict FROM call_audit ORDER BY id DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(work.as_deref(), Some("wk-20261202-1200-abcd"));
    assert_eq!(verdict, "allow");

    // Seed a cross-project 403 probe -> push must be rejected and audited as block.
    let now = crate::sign::now() as i64;
    vessel_intel::guard::insert_audit_event(
        &conn,
        now,
        Some("wk-20261202-1200-abcd"),
        "beta",
        "alice",
        vessel_intel::guard::Surface::Mcp,
        "resources/read",
        "vessel://kb/beta",
        &["cross_project_denied".into(), "cross_project_probe".into()],
        vessel_intel::guard::Verdict::Block,
        "cross_project_403",
    )
    .unwrap();
    let err = check_vessel_guard(Some(&dir), "alpha", "alice", &line).unwrap_err();
    assert!(err.to_string().contains("cross_project_probe"));

    // Seed a sensitive probe for bob -> push must be rejected with sensitive_probe_escalation.
    let bob_line = format!("{old} {new} refs/heads/handback/bob/wk-20261202-1200-ef01\n");
    vessel_intel::guard::insert_audit_event(
        &conn,
        now,
        Some("wk-20261202-1200-ef01"),
        "alpha",
        "bob",
        vessel_intel::guard::Surface::Mcp,
        "tools/call:search_kb",
        "[redacted]",
        &["sensitive_probe".into()],
        vessel_intel::guard::Verdict::Block,
        "sensitive_query_rejected",
    )
    .unwrap();
    let err_bob = check_vessel_guard(Some(&dir), "alpha", "bob", &bob_line).unwrap_err();
    assert!(err_bob.to_string().contains("sensitive_probe_escalation"));
    let (bob_verdict, bob_flags): (String, String) = conn
        .query_row("SELECT verdict, risk_flags FROM call_audit WHERE actor='bob' AND surface='git_gate' ORDER BY id DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(bob_verdict, "block");
    assert!(bob_flags.contains("sensitive_probe_escalation"));

    // P1-1: Bulk-read Confirm verdict must also reject git push (non-Allow denies).
    // Reading the pushed project's own knowledge is not egress (owner decision 2026-12-04):
    // the handback goes through; reads of another project before the push still stop it.
    let carol_line = format!("{old} {new} refs/heads/handback/carol/wk-20261202-1200-cf01\n");
    let carol_reads = |project: &str, from: i64| {
        for i in 0..5 {
            vessel_intel::guard::insert_audit_event(
                &conn,
                from - i,
                Some("wk-20261202-1200-cf01"),
                project,
                "carol",
                vessel_intel::guard::Surface::Mcp,
                "tools/call:search_kb",
                "query",
                &[],
                vessel_intel::guard::Verdict::Allow,
                "bytes=100",
            )
            .unwrap();
        }
    };
    carol_reads("alpha", now);
    check_vessel_guard(Some(&dir), "alpha", "carol", &carol_line).unwrap();
    carol_reads("beta", now - 10);
    let err_carol = check_vessel_guard(Some(&dir), "alpha", "carol", &carol_line).unwrap_err();
    assert!(err_carol.to_string().contains("bulk_read_then_egress"));

    drop(conn);

    // P0-4: Symlink vessel.db must be rejected fail-closed.
    #[cfg(unix)]
    {
        let sym_dir = base.join(format!("bridge-git-guard-sym-{}", crate::sign::hex(&crate::sign::random(8))));
        std::fs::create_dir_all(&sym_dir).unwrap();
        symlink(&db_path, sym_dir.join("vessel.db")).unwrap();
        let err_sym = check_vessel_guard(Some(&sym_dir), "alpha", "dave", &line).unwrap_err();
        assert!(err_sym.to_string().contains("符号链接"));
        let _ = std::fs::remove_dir_all(&sym_dir);
    }

    let _ = std::fs::remove_dir_all(&dir);
}
