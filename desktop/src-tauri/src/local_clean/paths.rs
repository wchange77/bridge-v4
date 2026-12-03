use blake2::{Blake2b512, Digest};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, DirBuilder, File, OpenOptions},
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    ffi::OsStr,
    io::{self, Read, Seek},
    path::{Component, Path, PathBuf},
};

pub(super) const TRASH: &str = "_dup_待删除";
const HASH_BUF_BYTES: usize = 256 * 1024;

thread_local! {
    static HASH_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn safe_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .any(|part| matches!(part, Component::Normal(_)))
        && path.components().all(|part| match part {
            #[cfg(windows)]
            Component::Prefix(prefix) => matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            ),
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                !name.contains([':', '\0', '\r', '\n'])
                    && name != "."
                    && name != ".."
                    && !name.eq_ignore_ascii_case(TRASH)
                    && (!cfg!(windows) || windows_leaf(&name))
            }
            Component::RootDir => true,
            _ => false,
        })
        && !crate::git::private_path(path)
}

pub(super) fn open_absolute(dir: &Path) -> io::Result<Dir> {
    if !safe_absolute(dir) {
        return Err(denied());
    }
    let mut root = PathBuf::new();
    let mut parts = Vec::new();
    for part in dir.components() {
        match part {
            Component::Normal(name) => parts.push(name),
            _ => root.push(part.as_os_str()),
        }
    }
    let mut handle = Dir::open_ambient_dir(&root, ambient_authority())?;
    #[cfg(windows)]
    check_drive_root(&root, &handle)?;
    for part in parts {
        handle = child_dir(&handle, part)?;
        public_dir(&handle)?;
    }
    #[cfg(windows)]
    if !safe_absolute(&windows_path(&final_path_wide(&handle)?)) {
        return Err(denied());
    }
    Ok(handle)
}

fn public_dir(dir: &Dir) -> io::Result<()> {
    // An unlabelled private Git checkout is indistinguishable by name alone.
    for name in [
        ".git",
        ".hg",
        ".svn",
        ".bridge-private",
        ".private",
        "repo-visibility.json",
    ] {
        if exists(dir, OsStr::new(name))? {
            return Err(denied());
        }
    }
    if exists(dir, OsStr::new("HEAD"))? && exists(dir, OsStr::new("objects"))? {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn source(path: &Path) -> io::Result<Located> {
    #[cfg(windows)]
    if !safe_absolute(path) {
        return Err(denied());
    }
    let parent = path.parent().ok_or_else(denied)?;
    let name = path.file_name().ok_or_else(denied)?;
    Ok(Located {
        dir: open_absolute(parent)?,
        name: name.into(),
    })
}

pub(super) struct Located {
    pub dir: Dir,
    pub name: std::ffi::OsString,
}

impl Located {
    pub fn exists(&self) -> io::Result<bool> {
        exists(&self.dir, &self.name)
    }

    pub fn fingerprint(&self) -> io::Result<(u64, u64, String)> {
        fingerprint(&self.open(false)?)
    }

    pub fn open(&self, for_move: bool) -> io::Result<File> {
        let metadata = self.dir.symlink_metadata(&self.name)?;
        if !metadata.is_file() {
            return Err(denied());
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use cap_std::fs::OpenOptionsExt;
            use windows_sys::Win32::{
                Foundation::GENERIC_READ,
                Storage::FileSystem::{DELETE, FILE_SHARE_READ},
            };
            if for_move {
                options
                    .access_mode(GENERIC_READ | DELETE)
                    .share_mode(FILE_SHARE_READ);
            }
        }
        let file = self.dir.open_with(&self.name, &options)?;
        #[cfg(windows)]
        if crate::git::private_path(&windows_path(&final_path_wide(&file)?)) {
            return Err(denied());
        }
        #[cfg(unix)]
        if for_move {
            rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)?;
        }
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(unix)]
    #[test]
    fn unix_move_requires_lock_original_device_inode_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let original = root.join("original");
        let backup = root.join("backup");
        let destination = root.join("destination");
        fs::write(&original, b"fixture bytes").unwrap();
        let from = source(&original).unwrap();
        let to = source(&destination).unwrap();
        let fingerprint = hex::encode(Blake2b512::digest(b"fixture bytes"));
        let pinned = from.open(false).unwrap();
        let expected = verify(&pinned, None, &fingerprint).unwrap();
        let locker = from.open(true).unwrap();
        assert!(move_verified(&from, &to, Some(expected), &fingerprint).is_err());
        assert!(original.exists() && !destination.exists());
        drop(locker);

        fs::rename(&original, &backup).unwrap();
        fs::copy(&backup, &original).unwrap();
        assert!(
            move_verified(&from, &to, Some(expected), &fingerprint)
                .unwrap_err()
                .contains("身份")
        );
        assert!(original.exists() && !destination.exists());
        fs::rename(&original, root.join("replacement")).unwrap();
        fs::rename(&backup, &original).unwrap();
        fs::write(&original, b"other bytes").unwrap();
        assert!(
            move_verified(&from, &to, Some(expected), &fingerprint)
                .unwrap_err()
                .contains("BLAKE2b")
        );
        assert!(original.exists() && !destination.exists());

        fs::write(&original, b"fixture bytes").unwrap();
        move_verified(&from, &to, Some(expected), &fingerprint).unwrap();
        assert!(!original.exists());
        assert!(verify(&to.open(false).unwrap(), Some(expected), &fingerprint).is_ok());
    }

    #[test]
    fn fingerprint_reuses_thread_local_buffer_consistently_across_large_and_small_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();

        let large_a: Vec<u8> = (0..(600 * 1024 + 137))
            .map(|i| ((i * 31 + 17) & 0xff) as u8)
            .collect();
        let small = b"short-payload-17b".to_vec();
        let empty = Vec::new();
        let large_b: Vec<u8> = (0..(300 * 1024 + 5))
            .map(|i| ((i * 13 + 7) & 0xff) as u8)
            .collect();

        let samples = [
            ("large_a.bin", &large_a),
            ("small.bin", &small),
            ("empty.bin", &empty),
            ("large_b.bin", &large_b),
            ("large_a_again.bin", &large_a),
        ];

        let mut observed_ptr = None;
        for (name, bytes) in samples {
            let path = root.join(name);
            fs::write(&path, bytes).unwrap();
            let located = source(&path).unwrap();
            let (len, _, digest) = located.fingerprint().unwrap();
            assert_eq!(len, bytes.len() as u64, "{name}");
            assert_eq!(digest, hex::encode(Blake2b512::digest(bytes)), "{name}");
            HASH_BUF.with(|cell| {
                let buf = cell.borrow();
                assert_eq!(buf.len(), HASH_BUF_BYTES);
                let ptr = buf.as_ptr();
                if let Some(prev) = observed_ptr {
                    assert_eq!(ptr, prev, "thread-local hash buffer should be reused");
                } else {
                    observed_ptr = Some(ptr);
                }
            });
        }
    }
}

fn fingerprint(mut file: &File) -> io::Result<(u64, u64, String)> {
    let before = file.metadata()?;
    let stamp = identity(file)?;
    let mut hash = Blake2b512::new();
    file.rewind()?;
    HASH_BUF.with(|cell| -> io::Result<()> {
        let mut buf = cell.borrow_mut();
        if buf.len() != HASH_BUF_BYTES {
            buf.resize(HASH_BUF_BYTES, 0);
        }
        loop {
            let count = file.read(&mut buf)?;
            if count == 0 {
                break;
            }
            hash.update(&buf[..count]);
        }
        Ok(())
    })?;
    let after = file.metadata()?;
    if before.len() != after.len()
        || before.modified()? != after.modified()?
        || stamp != identity(file)?
    {
        return Err(denied());
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()) {
            return Err(denied());
        }
    }
    let modified = before
        .modified()?
        .into_std()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| denied())?
        .as_secs();
    Ok((before.len(), modified, hex::encode(hash.finalize())))
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    volume: u64,
    file: u64,
}

pub(super) fn verify(
    file: &File,
    expected: Option<Identity>,
    digest: &str,
) -> Result<Identity, String> {
    let actual = check_identity(file, expected)?;
    if !fingerprint(file)
        .map_err(|_| "目标不是稳定的普通文件，或无法完成本机校验")?
        .2
        .eq_ignore_ascii_case(digest)
    {
        return Err("BLAKE2b 不匹配，拒绝搬移".into());
    }
    Ok(actual)
}

fn check_identity(file: &File, expected: Option<Identity>) -> Result<Identity, String> {
    let actual = identity(file).map_err(|_| "目标缺少安全的文件身份")?;
    if expected.is_some_and(|id| id != actual) {
        return Err("文件身份已变化，拒绝搬移".into());
    }
    Ok(actual)
}

pub(super) fn move_verified(
    from: &Located,
    to: &Located,
    expected: Option<Identity>,
    digest: &str,
) -> Result<(), String> {
    let file = from.open(true).map_err(|_| "目标无法安全打开")?;
    let stamp = verify(&file, expected, digest)?;
    rename(&file, from, to).map_err(|error| {
        #[cfg(windows)]
        if error.raw_os_error()
            == Some(windows_sys::Win32::Foundation::ERROR_NOT_SAME_DEVICE as i32)
        {
            return "源与目标不在同一盘符或卷，拒绝搬移";
        }
        if error.kind() == io::ErrorKind::AlreadyExists {
            return "目标位置已有文件，拒绝覆盖";
        }
        "无法安全同盘搬移"
    })?;
    let verified = to
        .open(false)
        .map_err(|_| "搬移后无法查看目标".to_string())
        .and_then(|actual| verify(&actual, Some(stamp), digest));
    if verified.is_err() {
        // POSIX rename acts on a name. An intervening swap must never produce a receipt.
        return match rename(&file, to, from) {
            Ok(()) => Err("搬移时文件发生变化，原路径已恢复".into()),
            Err(_) => Err("搬移后校验失败，自动恢复受阻，请按清理清单核对两处路径".into()),
        };
    }
    Ok(())
}

fn child_dir(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    let dir = parent.open_dir_nofollow(name)?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if file_info(&dir)?.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(denied());
        }
    }
    Ok(dir)
}

pub(super) fn trash_base(root: &Path, batch: &str, create: bool) -> io::Result<Dir> {
    let root = open_absolute(root)?;
    if create {
        create_private(&root, TRASH, true)?;
    }
    let trash = child_dir(&root, OsStr::new(TRASH))?;
    ensure_private(&trash)?;
    if create {
        create_private(&trash, batch, false)?;
    }
    let dir = child_dir(&trash, OsStr::new(batch))?;
    ensure_private(&dir)?;
    Ok(dir)
}

fn create_private(parent: &Dir, name: &str, existing_ok: bool) -> io::Result<()> {
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use cap_std::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    match parent.create_dir_with(name, &builder) {
        #[cfg(unix)]
        Ok(()) => parent.open(".")?.sync_all(),
        Err(error) if existing_ok && error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

fn ensure_private(dir: &Dir) -> io::Result<()> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        let metadata = dir.dir_metadata()?;
        // SAFETY: geteuid reads the current process identity and takes no pointers.
        let euid = unsafe { libc::geteuid() };
        if metadata.mode() & 0o077 != 0 || metadata.uid() != euid {
            return Err(denied());
        }
    }
    #[cfg(windows)]
    let _ = dir;
    Ok(())
}

pub(super) fn exists(dir: &Dir, name: &OsStr) -> io::Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "protected local path")
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<Identity> {
    use cap_std::fs::MetadataExt;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(denied());
    }
    Ok(Identity {
        volume: meta.dev(),
        file: meta.ino(),
    })
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<Identity> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let info = file_info(file)?;
    if info.nNumberOfLinks != 1
        || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(denied());
    }
    Ok(Identity {
        volume: info.dwVolumeSerialNumber.into(),
        file: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    })
}

#[cfg(windows)]
fn file_info(
    file: &impl std::os::windows::io::AsRawHandle,
) -> io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The handle is borrowed from an open File or Dir and info can receive the result.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(unix)]
fn rename(_: &File, from: &Located, to: &Located) -> io::Result<()> {
    use rustix::fs::{RenameFlags, renameat_with};
    renameat_with(
        &from.dir,
        Path::new(&from.name),
        &to.dir,
        Path::new(&to.name),
        RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from)?;
    from.dir.open(".")?.sync_all()?;
    to.dir.open(".")?.sync_all()
}

fn windows_leaf(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['\\', '/', ':', '*', '?', '<', '>', '"', '|'])
        || name.bytes().any(|byte| byte < 32)
    {
        return false;
    }
    // DOS device aliases also resolve through an extension and via superscript digits.
    let stem = name
        .split_once('.')
        .map_or(name, |(stem, _)| stem)
        .trim_end_matches(' ');
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return false;
    }
    !stem.get(..3).is_some_and(|prefix| {
        (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
            && matches!(
                &stem[3..],
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
    })
}

#[cfg(windows)]
const MAX_WIDE_CHARS: usize = 32_768;

#[cfg(windows)]
fn final_path_wide(handle: &impl std::os::windows::io::AsRawHandle) -> io::Result<Vec<u16>> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
    };
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: The handle stays open and buf advertises its writable length in UTF-16 units.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        if len < buf.len() {
            buf.truncate(len);
            return Ok(buf);
        }
        if len >= MAX_WIDE_CHARS {
            return Err(denied());
        }
        buf.resize(len + 1, 0);
    }
}

#[cfg(windows)]
fn windows_path(wide: &[u16]) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    std::ffi::OsString::from_wide(wide).into()
}

#[cfg(windows)]
fn dos_drive(path: &[u16]) -> io::Result<u8> {
    match path {
        [92, 92, 63, 92, letter @ (65..=90 | 97..=122), 58, 92, ..] => {
            Ok((*letter as u8).to_ascii_uppercase())
        }
        _ => Err(denied()),
    }
}

#[cfg(windows)]
fn check_drive_root(path: &Path, dir: &Dir) -> io::Result<()> {
    use std::path::Prefix::{Disk, VerbatimDisk};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(denied());
    };
    let (Disk(expected) | VerbatimDisk(expected)) = prefix.kind() else {
        return Err(denied());
    };
    let final_path = final_path_wide(dir)?;
    if final_path.len() != 7
        || dos_drive(&final_path)? != expected.to_ascii_uppercase()
        || file_info(dir)?.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(denied());
    }
    Ok(())
}

#[cfg(windows)]
fn pin_destination(dir: &Dir, path: &[u16]) -> io::Result<Vec<Dir>> {
    let path = windows_path(path);
    if crate::git::private_path(&path) {
        return Err(denied());
    }
    let mut parts = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) = (parts.next(), parts.next())
    else {
        return Err(denied());
    };
    let root = PathBuf::from(prefix.as_os_str()).join("\\");
    let root_dir = Dir::open_ambient_dir(&root, ambient_authority())?;
    check_drive_root(&root, &root_dir)?;
    let mut pinned = vec![root_dir];
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(denied());
        };
        if !windows_leaf(&name.to_string_lossy()) {
            return Err(denied());
        }
        let parent = pinned.last().ok_or_else(denied)?;
        pinned.push(child_dir(parent, name)?);
    }
    let reopened = file_info(pinned.last().ok_or_else(denied)?)?;
    let expected = file_info(dir)?;
    if (
        reopened.dwVolumeSerialNumber,
        reopened.nFileIndexHigh,
        reopened.nFileIndexLow,
    ) != (
        expected.dwVolumeSerialNumber,
        expected.nFileIndexHigh,
        expected.nFileIndexLow,
    ) {
        return Err(denied());
    }
    Ok(pinned)
}

#[cfg(windows)]
fn rename(file: &File, from: &Located, to: &Located) -> io::Result<()> {
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::ERROR_NOT_SAME_DEVICE,
        Storage::FileSystem::{FILE_RENAME_INFO, FileRenameInfo, SetFileInformationByHandle},
    };
    if !windows_leaf(&to.name.to_string_lossy()) {
        return Err(denied());
    }
    let mut full_target = final_path_wide(&to.dir)?;
    if dos_drive(&final_path_wide(&from.dir)?)? != dos_drive(&full_target)?
        || file_info(file)?.dwVolumeSerialNumber != file_info(&to.dir)?.dwVolumeSerialNumber
    {
        return Err(io::Error::from_raw_os_error(ERROR_NOT_SAME_DEVICE as i32));
    }
    // FileRenameInfo needs an absolute target. Hold each verified ancestor until the syscall
    // returns so a directory swap cannot redirect that absolute path.
    let _pinned = pin_destination(&to.dir, &full_target)?;
    if to.exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "rename destination exists",
        ));
    }
    if full_target.last() != Some(&(b'\\' as u16)) {
        full_target.push(b'\\' as u16);
    }
    full_target.extend(to.name.encode_wide());
    if full_target.len() >= MAX_WIDE_CHARS {
        return Err(denied());
    }
    full_target.push(0);

    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let length = offset + std::mem::size_of_val(full_target.as_slice());
    let mut storage = vec![0usize; length.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: The aligned storage covers the header and the whole UTF-16 name. Its zero
    // header sets ReplaceIfExists=false and RootDirectory=NULL. The file remains open.
    let ok = unsafe {
        (*info).FileNameLength = ((full_target.len() - 1) * size_of::<u16>()) as u32;
        info.cast::<u8>()
            .add(offset)
            .cast::<u16>()
            .copy_from_nonoverlapping(full_target.as_ptr(), full_target.len());
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            info.cast(),
            length as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(windows, test))]
pub(super) fn test_drive_difference() -> bool {
    let drive = |path: &str| dos_drive(&path.encode_utf16().collect::<Vec<_>>());
    drive(r"\\?\e:\file").unwrap() == drive(r"\\?\E:\file").unwrap()
        && drive(r"\\?\E:\file").unwrap() != drive(r"\\?\D:\file").unwrap()
        && drive(r"\\?\UNC\server\share").is_err()
}
