use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};

pub(super) struct Personal(File);

impl Drop for Personal {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    pub runner: String,
    reservation: String,
}

pub(super) fn machine_file() -> Result<PathBuf, String> {
    #[cfg(target_os = "linux")]
    let root = PathBuf::from("/var/lib");
    #[cfg(target_os = "macos")]
    let root = PathBuf::from("/Library/Application Support");
    #[cfg(windows)]
    let root = windows_program_data()?;
    Ok(root.join("BridgeDesktop").join("personal.lock"))
}

#[cfg(windows)]
fn windows_program_data() -> Result<PathBuf, String> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath},
    };

    let mut path = ptr::null_mut();
    // The known folder is machine-wide and independent of process environment.
    let result =
        unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, ptr::null_mut(), &mut path) };
    if result < 0 || path.is_null() {
        return Err("无法定位机级监区目录".into());
    }
    let root = unsafe {
        let length = (0..).find(|&i| *path.add(i) == 0).unwrap();
        let root = OsString::from_wide(std::slice::from_raw_parts(path, length));
        CoTaskMemFree(path.cast());
        PathBuf::from(root)
    };
    Ok(root)
}

impl Personal {
    pub(super) fn lock(path: &Path, #[cfg(unix)] owner: u32) -> Result<Self, String> {
        const MISSING_DIR: &str =
            "缺少机级个人订阅锁目录（personal.lock 尚未初始化），请由机主按部署说明建目录并创建 0600 权限的 personal.lock";
        const BAD_DIR: &str =
            "机级个人订阅锁目录权限或属主不安全（须非软链、不可组/其他写且属主合规），已拒绝启动";
        const MISSING_FILE: &str =
            "缺少机级个人订阅锁文件 personal.lock，请由机主按部署说明初始化并设为仅当前用户可读写（0600）";
        const PERM_DENIED: &str =
            "无权访问机级个人订阅锁 personal.lock，请核查目录与文件属主及 0600 权限";
        const BAD_FILE: &str =
            "机级个人订阅锁 personal.lock 权限过宽或含链接（须为 0600 单链接普通文件），请收紧权限后重试";
        const UNAVAILABLE: &str = "机级个人订阅锁不可用，请由机主按部署说明检查 personal.lock";

        let parent = path.parent().ok_or(UNAVAILABLE)?;
        let parent = parent.symlink_metadata().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => MISSING_DIR,
            std::io::ErrorKind::PermissionDenied => PERM_DENIED,
            _ => UNAVAILABLE,
        })?;
        if !parent.is_dir() || parent.is_symlink() {
            return Err(BAD_DIR.into());
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            if parent.mode() & 0o022 != 0 || parent.uid() != owner {
                return Err(BAD_DIR.into());
            }
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
                FILE_SHARE_WRITE,
            };
            if parent.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(BAD_DIR.into());
            }
            options
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(path).map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => MISSING_FILE,
            std::io::ErrorKind::PermissionDenied => PERM_DENIED,
            _ => {
                #[cfg(unix)]
                if err.raw_os_error() == Some(libc::ELOOP) {
                    return BAD_FILE;
                }
                UNAVAILABLE
            }
        })?;
        let meta = file.metadata().map_err(|_| UNAVAILABLE)?;
        if !meta.is_file() {
            return Err(BAD_FILE.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
                return Err(BAD_FILE.into());
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(BAD_FILE.into());
            }
        }
        file.try_lock().map_err(|_| {
            "另一登录会话或进程正在持有 personal.lock 个人订阅槽位，请等待其结束或确认停机后再启动"
        })?;
        Ok(Self(file))
    }

    pub(super) fn occupant(&self) -> Result<Option<Recovery>, String> {
        let mut file = &self.0;
        let mut data = String::new();
        file.rewind()
            .and_then(|_| file.take(82).read_to_string(&mut data))
            .map_err(|_| "机级停机记录 personal.lock 无法读取")?;
        if data.is_empty() {
            return Ok(None);
        }
        let (runner, reservation) = data
            .split_once(' ')
            .filter(|(runner, reservation)| {
                crate::git::safe_id(runner, 48)
                    && reservation.len() == 32
                    && reservation.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .ok_or("检测到 personal.lock 停机记录损坏或格式残留，请先由机主核实原槽已停机并按恢复流程清理")?;
        Ok(Some(Recovery {
            runner: runner.into(),
            reservation: reservation.into(),
        }))
    }

    pub(super) fn reserve(&self, id: &str) -> Result<(), String> {
        if let Some(stale) = self.occupant()? {
            return Err(format!(
                "检测到上次个人订阅槽位（{}）异常残留未确认停机，请先在「监区恢复」确认原槽停机后再重试",
                stale.runner
            ));
        }
        let reservation = crate::random_token::<16>().map_err(|_| "机级槽位不可编号")?;
        let mut file = &self.0;
        write!(file, "{id} {reservation}")
            .and_then(|()| file.sync_all())
            .map_err(|_| "机级槽位无法持久化".into())
    }

    pub(super) fn release(&self) -> Result<(), String> {
        self.0
            .set_len(0)
            .and_then(|()| self.0.sync_all())
            .map_err(|_| "机级停机记录无法清理".into())
    }
}
