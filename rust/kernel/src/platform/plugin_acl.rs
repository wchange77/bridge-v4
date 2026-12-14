//! 插件私有目录与待执行副本。仅授予运行舰艇的 Windows 账号访问权。
use std::{fs::{File, OpenOptions}, io, path::Path};
use std::os::windows::{fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{GENERIC_WRITE, LocalFree},
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::SystemServices::FILE_PERSISTENT_ACLS,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

fn check(code: u32) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
}

pub fn private_options(options: &mut OpenOptions) {
    options.access_mode(GENERIC_WRITE | FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_DAC).share_mode(0);
}

pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    if mode != 0o700 {
        return Err(io::Error::other("插件只接受私有访问模式"));
    }
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_DAC)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    private_handle(&file)
}

pub fn private_handle(file: &File) -> io::Result<()> {
    let handle = file.as_raw_handle();
    // SAFETY: 句柄均由 File 或 OwnedHandle 保活。所有 SID 在所属缓冲区释放前用完，
    // GetSecurityInfo 和 SetEntriesInAclW 分配的内存分别用 LocalFree 释放一次。
    unsafe {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        let dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || (!dir && info.nNumberOfLinks != 1) {
            return Err(io::Error::other("拒绝重解析点或多硬链接文件"));
        }
        let mut flags = 0;
        if GetVolumeInformationByHandleW(handle, null_mut(), 0, null_mut(), null_mut(), &mut flags, null_mut(), 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(io::Error::other("插件所在卷不支持持久权限表"));
        }
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut user = [0usize; 32];
        let mut len = 0;
        if GetTokenInformation(token.as_raw_handle(), TokenUser, user.as_mut_ptr().cast(),
            size_of_val(&user) as u32, &mut len) == 0 {
            return Err(io::Error::last_os_error());
        }
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut owner = null_mut();
        let mut security = null_mut();
        check(GetSecurityInfo(handle, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION,
            &mut owner, null_mut(), null_mut(), null_mut(), &mut security))?;
        let ours = !owner.is_null() && EqualSid(owner, sid) != 0;
        LocalFree(security);
        if !ours {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "插件目录或副本不属于当前账号"));
        }
        let mut entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS,
            grfAccessMode: SET_ACCESS,
            grfInheritance: if dir { SUB_CONTAINERS_AND_OBJECTS_INHERIT } else { NO_INHERITANCE },
            ..Default::default()
        };
        BuildTrusteeWithSidW(&mut entry.Trustee, sid);
        let mut acl = null_mut();
        check(SetEntriesInAclW(1, &entry, null(), &mut acl))?;
        if acl.is_null() { return Err(io::Error::other("未生成私有权限表")); }
        let result = SetSecurityInfo(handle, SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(), null_mut(), acl, null());
        LocalFree(acl.cast());
        check(result)
    }
}
