use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub async fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>), String> {
    capture_input(command, timeout, limit, None).await
}

pub(crate) async fn capture_input(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
    input: Option<&[u8]>,
) -> Result<(std::process::ExitStatus, Vec<u8>), String> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|_| "本机工具启动失败")?;
    #[cfg(unix)]
    let mut group = ChildGroup(child.id().map(|pid| pid as libc::pid_t));
    let stdout = child.stdout.take().ok_or("本机工具未打开输出流")?;
    let stdin = child.stdin.take();
    let work = async {
        let send = async {
            if let Some(input) = input {
                let mut stdin = stdin.ok_or("本机工具未打开输入流")?;
                stdin
                    .write_all(input)
                    .await
                    .map_err(|_| "本机工具输入不可写")?;
            }
            Ok::<(), String>(())
        };
        let ((), bytes) = tokio::try_join!(send, read_limited(stdout, limit))?;
        let status = child.wait().await.map_err(|_| "本机工具退出状态不可读")?;
        Ok((status, bytes))
    };
    let result = tokio::time::timeout(timeout, work)
        .await
        .unwrap_or_else(|_| Err("本机工具已超时".into()));
    finish_capture(&mut child, #[cfg(unix)] &mut group, result.is_err()).await;
    result
}

/// 跑测试用：stdout 和 stderr 都收，各留最后 `limit` 字节。输出再长也不算错，失败时要的正是最后几行。
pub(crate) async fn capture_tail(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>), String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|_| "本机工具启动失败")?;
    #[cfg(unix)]
    let mut group = ChildGroup(child.id().map(|pid| pid as libc::pid_t));
    let stdout = child.stdout.take().ok_or("本机工具未打开输出流")?;
    let stderr = child.stderr.take().ok_or("本机工具未打开输出流")?;
    let work = async {
        let (mut bytes, err) = tokio::try_join!(read_tail(stdout, limit), read_tail(stderr, limit))?;
        let status = child.wait().await.map_err(|_| "本机工具退出状态不可读")?;
        if !err.is_empty() {
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
            bytes.extend_from_slice(&err);
        }
        Ok((status, bytes))
    };
    let result = tokio::time::timeout(timeout, work)
        .await
        .unwrap_or_else(|_| Err("本机工具已超时".into()));
    finish_capture(&mut child, #[cfg(unix)] &mut group, result.is_err()).await;
    result
}

async fn finish_capture(
    child: &mut tokio::process::Child,
    #[cfg(unix)] group: &mut ChildGroup,
    failed: bool,
) {
    if failed {
        #[cfg(unix)]
        group.kill();
        let _ = child.kill().await;
    } else {
        #[cfg(unix)]
        { group.0 = None; }
    }
}

#[cfg(unix)]
struct ChildGroup(Option<libc::pid_t>);

#[cfg(unix)]
impl ChildGroup {
    fn kill(&mut self) {
        if let Some(pid) = self.0.take() {
            // The child started in a fresh process group whose ID is its positive PID.
            unsafe { libc::kill(-pid, libc::SIGKILL); }
        }
    }
}

#[cfg(unix)]
impl Drop for ChildGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

async fn read_tail(mut reader: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>, String> {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = reader
            .read(&mut chunk)
            .await
            .map_err(|_| "本机工具输出不可读")?;
        if read == 0 {
            break;
        }
        kept.extend_from_slice(&chunk[..read]);
        if kept.len() > limit.saturating_mul(2) {
            kept.drain(..kept.len() - limit);
        }
    }
    if kept.len() > limit {
        kept.drain(..kept.len() - limit);
    }
    Ok(kept)
}

async fn read_limited(reader: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    reader
        .take((limit.saturating_add(1)) as u64)
        .read_to_end(&mut body)
        .await
        .map_err(|_| "本机工具输出不可读")?;
    if body.len() > limit {
        return Err("本机工具输出超过上限".into());
    }
    Ok(body)
}

#[cfg(all(test, unix))]
mod tail_tests {
    use super::*;

    #[tokio::test]
    async fn capture_rejects_overflow_and_reaps_timed_out_group() {
        let mut large = Command::new("sh");
        large.args(["-c", "printf 12345"]);
        assert_eq!(
            capture(&mut large, Duration::from_secs(2), 4).await.unwrap_err(),
            "本机工具输出超过上限"
        );

        let dir = tempfile::tempdir().unwrap();
        let mut slow = Command::new("sh");
        slow.current_dir(dir.path()).args([
            "-c", "(sleep 0.6; touch escaped) & touch started; wait",
        ]);
        assert_eq!(
            capture(&mut slow, Duration::from_millis(250), 16).await.unwrap_err(),
            "本机工具已超时"
        );
        assert!(dir.path().join("started").exists());
        tokio::time::sleep(Duration::from_millis(650)).await;
        assert!(!dir.path().join("escaped").exists());
    }

    #[tokio::test]
    async fn test_runs_keep_stderr_and_only_the_last_bytes() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf 'out\\n'; i=0; while [ $i -lt 3000 ]; do printf 'line %04d\\n' $i >&2; i=$((i+1)); done; exit 3"]);
        let (status, bytes) = capture_tail(&mut command, Duration::from_secs(20), 1024).await.unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(status.code(), Some(3));
        assert!(text.starts_with("out\n"), "{text}");
        assert!(text.ends_with("line 2999\n"), "{text}");
        assert!(text.len() <= 4 + 1024);
    }
}

#[cfg(windows)]
pub(crate) struct WindowsJob(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl WindowsJob {
    pub(crate) fn new() -> std::io::Result<Self> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        // SAFETY: Null arguments create an unnamed job with default security.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: A non-null result transfers ownership of a job handle to this caller.
        let job = Self(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The job is open and the limits buffer has the requested structure and length.
        if unsafe {
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    pub(crate) fn handle(&self) -> windows_sys::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        self.0.as_raw_handle()
    }

    pub(crate) fn terminate(self) {
        drop(self);
    }
}
