//! 跨平台 OS 原语薄封装（v4 Phase 0）：Unix（Linux / macOS）严格保留原有 O_NOFOLLOW / 0600 / flock / 信号语义，
//! Windows 走条件编译安全回退，零新增第三方依赖。

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::Path;
use std::process::ExitStatus;

#[cfg(windows)]
mod plugin_acl;
#[cfg(windows)]
pub use plugin_acl::{private_handle, private_options, set_mode};

/// 本地日历时间（等价于 CPython `time.localtime` 所需字段）
#[derive(Clone, Copy, Debug)]
pub struct LocalTm {
    pub year: i32,
    pub mon: i32,
    pub mday: i32,
    pub wday: i32,
    pub hour: i32,
    pub min: i32,
    pub sec: i32,
}

#[cfg(unix)]
pub fn local_tm(t: i64) -> LocalTm {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt = t as libc::time_t;
    unsafe { libc::localtime_r(&tt, &mut tm) };
    LocalTm {
        year: tm.tm_year + 1900,
        mon: tm.tm_mon + 1,
        mday: tm.tm_mday,
        wday: tm.tm_wday,
        hour: tm.tm_hour,
        min: tm.tm_min,
        sec: tm.tm_sec,
    }
}

#[cfg(windows)]
unsafe extern "C" {
    fn _localtime64_s(tm: *mut libc::tm, time: *const i64) -> libc::c_int;
    fn _mktime64(tm: *mut libc::tm) -> i64;
}

#[cfg(windows)]
pub fn local_tm(t: i64) -> LocalTm {
    let mut loc: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { _localtime64_s(&mut loc, &t); }
    LocalTm {
        year: loc.tm_year + 1900,
        mon: loc.tm_mon + 1,
        mday: loc.tm_mday,
        wday: loc.tm_wday,
        hour: loc.tm_hour,
        min: loc.tm_min,
        sec: loc.tm_sec,
    }
}

/// 以 `t` 所在本地年月为基准，将「日」调为 `mday`（允许 <=0 自动跨月）、时分秒归零后的 Unix 秒数（遵循 DST）
#[cfg(unix)]
pub fn local_day_start(t: i64, mday_override: Option<i32>) -> i64 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let tt = t as libc::time_t;
    unsafe { libc::localtime_r(&tt, &mut tm) };
    if let Some(d) = mday_override {
        tm.tm_mday = d;
    }
    tm.tm_hour = 0;
    tm.tm_min = 0;
    tm.tm_sec = 0;
    tm.tm_isdst = -1;
    unsafe { libc::mktime(&mut tm) as i64 }
}

#[cfg(windows)]
pub fn local_day_start(t: i64, mday_override: Option<i32>) -> i64 {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        let _ = _localtime64_s(&mut tm, &t);
        if let Some(d) = mday_override {
            tm.tm_mday = d;
        }
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        _mktime64(&mut tm)
    }
}

/// 返回 (秒, 纳秒) 形式的 mtime
#[cfg(unix)]
pub fn mtime_parts(m: &Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (m.mtime(), m.mtime_nsec())
}

#[cfg(not(unix))]
pub fn mtime_parts(m: &Metadata) -> (i64, i64) {
    system_time_parts(m.modified().ok())
}

/// 返回 (秒, 纳秒) 形式的 ctime（Windows 回退 created）
#[cfg(unix)]
pub fn ctime_parts(m: &Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (m.ctime(), m.ctime_nsec())
}

#[cfg(not(unix))]
pub fn ctime_parts(m: &Metadata) -> (i64, i64) {
    system_time_parts(m.created().ok().or_else(|| m.modified().ok()))
}

#[cfg(not(unix))]
fn system_time_parts(t: Option<std::time::SystemTime>) -> (i64, i64) {
    use std::time::UNIX_EPOCH;
    let Some(t) = t else { return (0, 0); };
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as i64), -(d.subsec_nanos() as i64))
        }
    }
}

pub fn mtime_f64(m: &Metadata) -> f64 {
    let (s, ns) = mtime_parts(m);
    s as f64 + ns as f64 * 1e-9
}

pub fn mtime_ns(m: &Metadata) -> i128 {
    let (s, ns) = mtime_parts(m);
    s as i128 * 1_000_000_000 + ns as i128
}

#[cfg(unix)]
pub fn dev_ino(m: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino())
}

#[cfg(not(unix))]
pub fn dev_ino(_m: &Metadata) -> (u64, u64) {
    (0, 0)
}

/// 一块盘的总量、已用和普通用户还能用的字节数，算法和 `df` 一样。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

impl DiskSpace {
    /// 已用占「已用 + 还能用」的百分比，保留一位小数，和 `df` 的 Use% 一致。
    pub fn used_pct(self) -> Option<f64> {
        let room = self.used.checked_add(self.free).filter(|room| *room > 0)?;
        Some((self.used as f64 * 1000.0 / room as f64).round() / 10.0)
    }
}

/// `path` 所在那块盘的用量；量不到（路径不在、系统不支持）就是 `None`。
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // statvfs 的字段宽度各平台不同：Linux 是 u64，macOS 有 u32。
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` 以 NUL 结尾；`st` 是全零的普通 C 结构体，只由 statvfs 写入。
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let unit = if st.f_frsize as u64 > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
    let total = (st.f_blocks as u64).checked_mul(unit)?;
    let used = (st.f_blocks as u64).saturating_sub(st.f_bfree as u64).checked_mul(unit)?;
    let free = (st.f_bavail as u64).checked_mul(unit)?;
    (total > 0).then_some(DiskSpace { total, used, free })
}

#[cfg(not(unix))]
pub fn disk_space(_path: &Path) -> Option<DiskSpace> {
    None
}

#[cfg(unix)]
pub fn mode_bits(m: &Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode()
}

#[cfg(unix)]
pub fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
pub fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

#[cfg(unix)]
pub fn access_read_exec_dir(path: &Path) -> bool {
    std::ffi::CString::new(path.to_string_lossy().as_bytes())
        .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::X_OK) } == 0)
}

#[cfg(not(unix))]
pub fn access_read_exec_dir(path: &Path) -> bool {
    fs::read_dir(path).is_ok()
}

#[cfg(unix)]
pub fn create_dir_0700(path: &Path, recursive: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(recursive).mode(0o700).create(path)
}

#[cfg(not(unix))]
pub fn create_dir_0700(path: &Path, recursive: bool) -> io::Result<()> {
    fs::DirBuilder::new().recursive(recursive).create(path)
}

#[cfg(all(unix, test))]
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn reject_symlink(path: &Path) -> io::Result<()> {
    if let Ok(m) = fs::symlink_metadata(path) {
        if m.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::Other, "symlink not allowed"));
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn open_readonly_nofollow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
}

#[cfg(not(unix))]
pub fn open_readonly_nofollow(path: &Path) -> io::Result<File> {
    reject_symlink(path)?;
    OpenOptions::new().read(true).open(path)
}

#[cfg(unix)]
pub fn open_readonly_nonblock(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)
}

#[cfg(not(unix))]
pub fn open_readonly_nonblock(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).open(path)
}

#[cfg(unix)]
pub fn open_private_truncate(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
pub fn open_private_truncate(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create(true).truncate(true).open(path)
}

#[cfg(unix)]
pub fn open_private_create_new(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
pub fn open_private_create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

#[cfg(unix)]
pub fn publish_private(path: &Path, contents: &[u8], replace: bool) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::PermissionsExt};

    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let temp = dir.join(format!(".vessel-{}.tmp", crate::sign::hex(&crate::sign::random(16))));
    let mut file = open_private_create_new(&temp)?;
    let result = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(contents)?;
        file.sync_all()?;
        if replace { fs::rename(&temp, path) } else { fs::hard_link(&temp, path) }
    })();
    drop(file);
    let cleanup = if !replace || result.is_err() { fs::remove_file(&temp) } else { Ok(()) };
    result?;
    cleanup?;
    File::open(dir)?.sync_all()
}

#[cfg(unix)]
pub fn open_private_append_nofollow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().append(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)
}

#[cfg(not(unix))]
pub fn open_private_append_nofollow(path: &Path) -> io::Result<File> {
    reject_symlink(path)?;
    OpenOptions::new().append(true).create(true).open(path)
}

#[cfg(unix)]
pub fn open_read_append_nofollow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().create(true).read(true).append(true).custom_flags(libc::O_NOFOLLOW).open(path)
}

#[cfg(not(unix))]
pub fn open_read_append_nofollow(path: &Path) -> io::Result<File> {
    reject_symlink(path)?;
    OpenOptions::new().create(true).read(true).append(true).open(path)
}

#[cfg(unix)]
pub fn open_lock_file(path: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new().create(true).write(true).truncate(false).mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error());
        }
    }
}

#[cfg(not(unix))]
pub fn open_lock_file(path: &Path) -> io::Result<File> {
    // shortcut: Windows 跨进程文件锁暂不做 LockFileEx，若未来在 Windows 跑多进程公司舰艇（B 档仅 Ubuntu）再补
    reject_symlink(path)?;
    let file = OpenOptions::new().create(true).write(true).truncate(false).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    Ok(file)
}

#[cfg(unix)]
pub fn exit_code(st: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    st.code().or_else(|| st.signal().map(|s| -s))
}

#[cfg(not(unix))]
pub fn exit_code(st: &ExitStatus) -> Option<i32> {
    st.code()
}

#[cfg(unix)]
pub fn terminate_child(child: &mut std::process::Child) -> bool {
    let Ok(pid) = libc::pid_t::try_from(child.id()) else { return false; };
    if pid <= 0 {
        return false;
    }
    unsafe { libc::kill(pid, libc::SIGTERM) == 0 }
}

#[cfg(not(unix))]
pub fn terminate_child(child: &mut std::process::Child) -> bool {
    child.kill().is_ok()
}

#[cfg(unix)]
pub fn clk_tck() -> Option<i64> {
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    (t > 0).then_some(t)
}

#[cfg(not(unix))]
pub fn clk_tck() -> Option<i64> {
    None
}

#[cfg(unix)]
pub async fn wait_terminate() {
    if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        sig.recv().await;
    } else {
        std::future::pending::<()>().await;
    }
}

#[cfg(not(unix))]
pub async fn wait_terminate() {
    std::future::pending::<()>().await;
}

/// 当前用户家目录：先读 HOME，Windows 再回退 USERPROFILE / HOMEDRIVE+HOMEPATH
pub fn home_dir() -> Option<std::ffi::OsString> {
    if let Some(h) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return Some(h);
    }
    #[cfg(windows)]
    {
        if let Some(h) = std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()) {
            return Some(h);
        }
        if let (Some(d), Some(p)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) {
            let mut joined = d;
            joined.push(p);
            if !joined.is_empty() {
                return Some(joined);
            }
        }
    }
    None
}

/// Preferred temp directory for tests: honors `BRIDGE_TMP_DIR` when set, otherwise `std::env::temp_dir()`.
#[cfg(test)]
pub fn preferred_tmp_dir() -> std::path::PathBuf {
    if let Some(v) = std::env::var_os("BRIDGE_TMP_DIR").filter(|s| !s.is_empty()) {
        let p = std::path::PathBuf::from(v);
        if p.is_dir() {
            return p;
        }
    }
    std::env::temp_dir()
}

/// 默认 Git 裸仓目录：支持 BRIDGE_GIT_ROOT 覆盖；Unix 默认 /srv/git，Windows 回退家目录或 temp_dir 下 bridge-git
pub fn default_git_root() -> std::path::PathBuf {
    if let Some(v) = std::env::var_os("BRIDGE_GIT_ROOT").filter(|s| !s.is_empty()) {
        return std::path::PathBuf::from(v);
    }
    #[cfg(unix)]
    {
        std::path::PathBuf::from("/srv/git")
    }
    #[cfg(not(unix))]
    {
        home_dir().map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir).join("bridge-git")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_space_matches_df_and_skips_missing_paths() {
        assert_eq!(DiskSpace { total: 200, used: 90, free: 10 }.used_pct(), Some(90.0));
        assert_eq!(DiskSpace { total: 9, used: 1, free: 2 }.used_pct(), Some(33.3));
        assert_eq!(DiskSpace { total: 9, used: 0, free: 0 }.used_pct(), None);
        assert_eq!(disk_space(&preferred_tmp_dir().join("bridge-no-such-dir/below")), None);
        #[cfg(unix)]
        {
            let space = disk_space(&preferred_tmp_dir()).unwrap();
            assert!(space.total > 0 && space.used + space.free <= space.total);
            assert!(space.used_pct().is_some_and(|pct| (0.0..=100.0).contains(&pct)));
        }
    }

    #[test]
    fn local_time_and_day_start_are_consistent() {
        let ts = 1_796_125_800;   // 2026-12-01
        let tm = local_tm(ts);
        assert!(tm.year >= 2026);
        assert!((1..=12).contains(&tm.mon));
        assert!((1..=31).contains(&tm.mday));
        let mid = local_day_start(ts, None);
        assert!(mid <= ts && ts - mid < 86400 + 3600);
        let first = local_day_start(ts, Some(1));
        assert!(first <= mid);
    }

    #[test]
    fn metadata_and_private_files_work_portably() {
        let base = preferred_tmp_dir().join(format!("bridge-platform-test-{}", crate::sign::hex(&crate::sign::random(6))));
        create_dir_0700(&base, true).unwrap();
        let fpath = base.join("secret.txt");
        {
            use std::io::Write;
            let mut f = open_private_truncate(&fpath).unwrap();
            f.write_all(b"ok").unwrap();
        }
        let meta = fs::metadata(&fpath).unwrap();
        assert!(mtime_f64(&meta) > 0.0);
        assert!(mtime_ns(&meta) > 0);
        assert!(open_readonly_nofollow(&fpath).is_ok());
        assert!(open_lock_file(&base.join(".lock")).is_ok());
        assert!(access_read_exec_dir(&base));
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&base).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(&fpath).unwrap().permissions().mode() & 0o777, 0o600);
            let link = base.join("sym.txt");
            std::os::unix::fs::symlink(&fpath, &link).unwrap();
            assert!(open_readonly_nofollow(&link).is_err());
            assert!(open_private_append_nofollow(&link).is_err());
            assert!(open_read_append_nofollow(&link).is_err());
            // 持锁期间另一描述符非阻塞加锁必须失败（验证 flock 真生效）
            let held = open_lock_file(&base.join(".lock2")).unwrap();
            let probe = OpenOptions::new().read(true).write(true).open(base.join(".lock2")).unwrap();
            assert_ne!(unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
            drop(held);
            assert_eq!(unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        }
        let _ = fs::remove_dir_all(&base);
    }
}
