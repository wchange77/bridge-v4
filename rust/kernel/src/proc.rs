//! 跑外部命令、最多等几秒（subprocess.run(…, capture_output=True, timeout=…)）。
//! 等的是两个输出管道读完（进程退出时就关了），不轮询：命令一跑完就回（11-29：原来每 10 毫秒看一次，任务卡页因此慢了 10 毫秒）。

use std::io::{Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub struct Done {
    pub status: ExitStatus,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

/// 起不来回 Err（原因）；超时杀掉、回 Ok(None)
pub fn run(cmd: &mut Command, secs: u64) -> Result<Option<Done>, String> {
    run_with_stdin(cmd, None, secs)
}

pub fn run_input(cmd: &mut Command, input: &[u8], secs: u64) -> Result<Option<Done>, String> {
    run_with_stdin(cmd, Some(input), secs)
}

fn run_with_stdin(cmd: &mut Command, input: Option<&[u8]>, secs: u64) -> Result<Option<Done>, String> {
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let mut child = cmd.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel::<(u8, Vec<u8>)>();
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t1 = tx.clone();
    if let Some(input) = input {
        let input = input.to_vec();
        let mut pipe = child.stdin.take().unwrap();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let result = pipe.write_all(&input);
            drop(pipe);
            let error = result.err().map_or_else(Vec::new, |e| e.to_string().into_bytes());
            let _ = tx.send((2, error));
        });
    }
    std::thread::spawn(move || { let mut b = Vec::new(); let _ = so.read_to_end(&mut b); let _ = t1.send((0, b)); });
    std::thread::spawn(move || { let mut b = Vec::new(); let _ = se.read_to_end(&mut b); let _ = tx.send((1, b)); });
    let end = Instant::now() + Duration::from_secs(secs);
    let (mut out, mut err) = (None, None);
    let mut written = input.is_none();
    while out.is_none() || err.is_none() || !written {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok((0, b)) => out = Some(b),
            Ok((2, b)) if b.is_empty() => written = true,
            Ok((2, b)) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(String::from_utf8_lossy(&b).into_owned());
            }
            Ok((_, b)) => err = Some(b),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
        }
    }
    loop {   // 管道关了，进程一般也退了；个别把输出交给了后台进程的，最多再等到期限
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Some(Done { status, out: out.unwrap(), err: err.unwrap() })),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
        }
    }
}
