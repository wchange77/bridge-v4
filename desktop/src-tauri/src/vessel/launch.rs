use crate::{random_token, vessel_client::Help};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, Write},
    path::Path,
};

const RECORD_SIZE: usize = 1 + 64 + 32;
const UNREADABLE: &str = "本机帮忙金卡启动记录不可读";

pub(super) struct LaunchRecord {
    file: File,
    key: String,
}

impl LaunchRecord {
    pub(super) fn open(dir: &Path, help: &Help, binding: &str) -> Result<Self, String> {
        if !help.validate() || binding.len() != 64 || !is_hex(binding) {
            return Err("本机启动范围无效".into());
        }
        fs::create_dir_all(dir).map_err(|_| UNREADABLE)?;
        let name = format!("{}.{}.launch", help.project_id, help.work_id);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(dir.join(name)).map_err(|_| UNREADABLE)?;
        let meta = file.metadata().map_err(|_| UNREADABLE)?;
        if !meta.is_file() {
            return Err(UNREADABLE.into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(UNREADABLE.into());
            }
        }
        file.try_lock().map_err(|_| "帮忙金卡已在另一会话启动")?;
        // 锁一拿到就交给 `LaunchRecord`：下面哪一步出错返回，都先解锁再关文件。只关文件的话，别的线程
        // 恰好在起子进程时，子进程手里那份文件描述符会让锁多留一会儿，下一次打开就以为别的会话在用。
        let mut locked = Self { file, key: String::new() };
        let mut record = String::new();
        (&mut locked.file)
            .take((RECORD_SIZE + 1) as u64)
            .read_to_string(&mut record)
            .map_err(|_| UNREADABLE)?;
        let key = if record.is_empty() {
            let key = random_token::<16>().map_err(|_| "远程启动请求无法编号")?;
            let file = &mut locked.file;
            write!(file, "0{binding}{key}")
                .and_then(|()| file.sync_all())
                .map_err(|_| UNREADABLE)?;
            #[cfg(unix)]
            File::open(dir)
                .and_then(|parent| parent.sync_all())
                .map_err(|_| UNREADABLE)?;
            key
        } else {
            if record.len() != RECORD_SIZE || !is_hex(&record) || &record[1..65] != binding {
                return Err(UNREADABLE.into());
            }
            if !record.starts_with('0') {
                return Err("这张帮忙金卡的本机启动权已使用".into());
            }
            record[65..].to_owned()
        };
        locked.key = key;
        Ok(locked)
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    pub(super) fn consume(&mut self) -> Result<(), String> {
        // Persist the fence before invoking Orca or Cage.
        self.file
            .rewind()
            .and_then(|()| self.file.write_all(b"1"))
            .and_then(|()| self.file.sync_all())
            .map_err(|_| UNREADABLE.into())
    }
}

impl Drop for LaunchRecord {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn is_hex(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_key_replays_after_reopen_and_consumed_launch_is_fenced() {
        let temp = tempfile::tempdir().unwrap();
        let scope = "a".repeat(64);
        let help = Help {
            task: None,
            project_id: "alpha".into(),
            work_id: "wk-20261201-2100-abcd".into(),
            repo: "public".into(),
            branch: "main".into(),
            goal: "Read docs".into(),
            prompt: "Check docs".into(),
            criteria: vec!["pass".into()],
            to_member: "alice".into(),
        };
        let first = LaunchRecord::open(temp.path(), &help, &scope).unwrap();
        let key = first.key().to_owned();
        assert!(LaunchRecord::open(temp.path(), &help, &scope).is_err());
        drop(first);
        assert!(LaunchRecord::open(temp.path(), &help, &"b".repeat(64)).is_err());
        let mut retry = LaunchRecord::open(temp.path(), &help, &scope).unwrap();
        assert_eq!(retry.key(), key);
        retry.consume().unwrap();
        drop(retry);
        assert!(LaunchRecord::open(temp.path(), &help, &scope).is_err());
        let other = Help {
            project_id: "beta".into(),
            ..help
        };
        assert!(LaunchRecord::open(temp.path(), &other, &scope).is_ok());
    }
}
