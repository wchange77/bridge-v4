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
    let mut child = command.spawn().map_err(|_| "本机工具启动失败")?;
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
    if result.is_err() {
        // Reap failed captures here. kill_on_drop also covers caller cancellation.
        let _ = child.kill().await;
    }
    result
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
