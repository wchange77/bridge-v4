use super::*;
use std::{
    fs,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    sync::mpsc,
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{JobObjectBasicProcessIdList, QueryInformationJobObject},
        Threading::{
            GetCurrentProcess, GetProcessHandleCount, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
            WaitForSingleObject,
        },
    },
};

fn wait_until<T>(description: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_process(handle: &OwnedHandle, timeout_ms: u32) -> u32 {
    // SAFETY: Each test handle was opened with PROCESS_SYNCHRONIZE and is still live.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), timeout_ms) }
}

fn process_handle_count() -> u32 {
    let mut count = 0;
    // SAFETY: The current process pseudo-handle is always valid and needs no close.
    // count points to a writable DWORD.
    let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    count
}

fn assert_handle_count_returns_to(expected: u32) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current = process_handle_count();
        if current == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "handle count never returned to {expected}, last sample {current}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn in_isolated_test(name: &str, timeout: Duration) -> bool {
    const MARKER: &str = "BRIDGE_DESKTOP_ISOLATED_WIN_TEST";
    if std::env::var(MARKER).as_deref() == Ok(name) {
        return true;
    }
    let exe = std::env::current_exe().unwrap();
    let mut child = std::process::Command::new(exe)
        .args(["--exact", name, "--nocapture"])
        .env(MARKER, name)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{name} child exited with {status}");
            return false;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{name} exceeded {timeout:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn file_and_process_handles_return_to_baseline_after_500_cycles() {
    if !in_isolated_test(
        concat!(
            module_path!(),
            "::file_and_process_handles_return_to_baseline_after_500_cycles"
        )
        .strip_prefix("bridge_v4_desktop::")
        .unwrap(),
        Duration::from_secs(180),
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("invalid-image.exe");
    fs::write(&fixture, b"fixture bytes").unwrap();
    let (tx, rx) = mpsc::channel();
    let terminals = Terminals::new(move |state| {
        if state.state == AgentState::Exited {
            let _ = tx.send(state);
        }
    });
    let cycle = |round: usize| {
        let file = fs::File::open(&fixture).unwrap();
        let copy = file.try_clone().unwrap();
        assert_eq!(copy.metadata().unwrap().len(), 13);

        let mut invalid = CommandBuilder::new(&fixture);
        invalid.cwd(dir.path());
        assert!(terminals.open(invalid).is_err());

        let stop = round % 2 == 1;
        let mut command = CommandBuilder::new("cmd.exe");
        command.cwd(dir.path());
        command.args(["/d", "/c", if stop { "pause" } else { "exit" }]);
        let id = terminals.open(command).unwrap();
        if stop {
            terminals.stop(Some(id)).unwrap();
        }
        let state = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(state.id, id);
        assert!(
            state.exit_code.is_some(),
            "cycle {round} lost the process result"
        );
    };
    for round in 0..8 {
        cycle(round);
    }
    thread::sleep(Duration::from_millis(100));
    let before = process_handle_count();
    for round in 0..500 {
        cycle(round);
        if round % 25 == 24 {
            assert_handle_count_returns_to(before);
        }
    }
    // Observe the same settled count across multiple samples, with no further work.
    for _ in 0..5 {
        thread::sleep(Duration::from_millis(20));
        assert_eq!(process_handle_count(), before);
    }
    eprintln!(
        "win32-handle-stress cycles=500 handles_before={before} handles_after={before} delta=0"
    );
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|slice| slice == text.as_bytes())
}

struct StreamMeasurement {
    raw: ring::digest::Context,
    sent: ring::digest::Context,
    read_bytes: usize,
    sent_bytes: usize,
    arrivals: VecDeque<(usize, Instant)>,
    latency: Vec<Duration>,
    tail: Vec<u8>,
    ready: bool,
    done: bool,
}

impl StreamMeasurement {
    fn new() -> Self {
        Self {
            raw: ring::digest::Context::new(&ring::digest::SHA256),
            sent: ring::digest::Context::new(&ring::digest::SHA256),
            read_bytes: 0,
            sent_bytes: 0,
            arrivals: VecDeque::new(),
            latency: Vec::new(),
            tail: Vec::new(),
            ready: false,
            done: false,
        }
    }

    fn emit(&mut self, chunk: TerminalChunk) {
        assert_eq!(chunk.start, self.sent_bytes);
        assert_eq!(chunk.end, chunk.start + chunk.bytes.len());
        assert!(chunk.bytes.capacity() <= OUTPUT_BATCH_MAX_BYTES);
        while self
            .arrivals
            .get(1)
            .is_some_and(|entry| entry.0 <= chunk.start)
        {
            self.arrivals.pop_front();
        }
        assert!(self.arrivals.len() <= 2 * OUTPUT_BATCH_MAX_BYTES + 8192);
        let (offset, arrived) = self.arrivals.front().unwrap();
        assert!(*offset <= chunk.start);
        self.latency.push(arrived.elapsed());
        assert!(self.latency.len() <= 32_768);
        self.sent.update(&chunk.bytes);
        self.sent_bytes = chunk.end;

        self.tail.extend_from_slice(&chunk.bytes);
        self.ready |= contains(&self.tail, "NATIVE-READY");
        self.done |= contains(&self.tail, "NATIVE-DONE:52428800:中文");
        let drop = self.tail.len().saturating_sub(64);
        self.tail.drain(..drop);
    }
}

struct ReadTap {
    reader: Box<dyn Read + Send>,
    stats: Arc<Mutex<StreamMeasurement>>,
}

impl Read for ReadTap {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let count = self.reader.read(bytes)?;
        if count > 0 {
            let arrived = Instant::now();
            let mut stats = self.stats.lock();
            let start = stats.read_bytes;
            stats.arrivals.push_back((start, arrived));
            stats.raw.update(&bytes[..count]);
            stats.read_bytes += count;
        }
        Ok(count)
    }
}

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCounters {
    size: u32,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
    peak_paged_pool: usize,
    paged_pool: usize,
    peak_nonpaged_pool: usize,
    nonpaged_pool: usize,
    pagefile: usize,
    peak_pagefile: usize,
}

// SAFETY: The declaration matches kernel32's ABI and its PROCESS_MEMORY_COUNTERS layout.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn K32GetProcessMemoryInfo(
        process: windows_sys::Win32::Foundation::HANDLE,
        counters: *mut ProcessMemoryCounters,
        size: u32,
    ) -> i32;
}

fn process_memory() -> ProcessMemoryCounters {
    let size = size_of::<ProcessMemoryCounters>() as u32;
    let mut counters = ProcessMemoryCounters {
        size,
        ..Default::default()
    };
    // SAFETY: GetCurrentProcess yields a live borrowed pseudo-handle. The repr(C)
    // buffer matches PROCESS_MEMORY_COUNTERS and is writable for the supplied size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    counters
}

#[test]
fn native_conpty_50_mib_survives_backpressure_and_500_resizes() {
    if !in_isolated_test(
        "terminal::windows_tests::native_conpty_50_mib_survives_backpressure_and_500_resizes",
        Duration::from_secs(180),
    ) {
        return;
    }
    const PAYLOAD: usize = 50 * 1024 * 1024;
    const RESIZES: usize = 500;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("stream.cjs");
    fs::write(
        &script,
        r#"
const block = Buffer.from(('PTY' + '0123456789'.repeat(2) + 'abcdefg\r\n').repeat(2048));
const write = bytes => new Promise((resolve, reject) =>
  process.stdout.write(bytes, err => err ? reject(err) : resolve()));
const input = () => new Promise(resolve => process.stdin.once('data', resolve));
async function run() {
  if (!process.stdout.isTTY || !process.stdin.isTTY || block.length !== 65536) process.exit(2);
  process.stdin.setRawMode(true);
  process.stdin.resume();
  const go = input();
  await write('\x1b]7501;state=blocked:');
  await write('kind=permission\x1b\\');
  await write('NATIVE-READY\r\n');
  await go;
  const close = input();
  let count = 0;
  for (let i = 0; i < 800; i++) {
    await write(block);
    count += block.length;
  }
  await write('NATIVE-DONE:' + count + ':\u4e2d\u6587\r\n');
  await close;
  process.stdin.pause();
}
run().catch(err => { console.error(err); process.exit(1); });
"#,
    )
    .unwrap();

    let before = process_memory();
    let stats = Arc::new(Mutex::new(StreamMeasurement::new()));
    let output = stats.clone();
    let (state_tx, states) = mpsc::channel();
    let mut overlapping_resizes = 0;
    let callback_count = std::sync::atomic::AtomicUsize::new(0);
    let terminals = Terminals::new(move |state| {
        let _ = state_tx.send(state);
    })
    .with_output(move |chunk| {
        let index = callback_count.fetch_add(1, Ordering::Relaxed);
        if index % 3 == 0 {
            thread::sleep(Duration::from_millis(3));
        }
        output.lock().emit(chunk);
    });
    let mut node = CommandBuilder::new("node.exe");
    node.cwd(dir.path());
    node.env("TERM", "xterm-256color");
    node.arg(script);
    let id = terminals
        .open_with(|| {
            let mut pty = spawn_pty(node, size(80, 24))?;
            pty.reader = Box::new(ReadTap {
                reader: pty.reader,
                stats: stats.clone(),
            });
            Ok(pty)
        })
        .unwrap();
    let start = wait_until("ConPTY input handshake", || {
        let stats = stats.lock();
        stats.ready.then_some(stats.sent_bytes)
    });
    let begin = Instant::now();
    thread::scope(|scope| {
        let resize = scope.spawn(|| {
            let sizes = [(80, 24), (240, 60), (40, 12)];
            let mut rng = 0x13fe_a545u32;
            let mut index = 0;
            let mut concurrent = 0;
            for step in 0..RESIZES {
                let threshold = start + step * (PAYLOAD - 2 * 1024 * 1024) / RESIZES;
                concurrent += wait_until("output for the next ConPTY resize", || {
                    let stats = stats.lock();
                    (stats.sent_bytes >= threshold).then_some(usize::from(!stats.done))
                });
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                index = (index + 1 + (rng & 1) as usize) % sizes.len();
                let (cols, rows) = sizes[index];
                terminals.resize(id, cols, rows).unwrap();
            }
            concurrent
        });
        terminals.input(id, b"g").unwrap();
        wait_until("final 50 MiB UTF-8 marker", || {
            stats.lock().done.then_some(())
        });
        overlapping_resizes = resize.join().unwrap();
    });
    let elapsed = begin.elapsed();
    terminals.input(id, b"x").unwrap();
    let mut approval = false;
    loop {
        let state = states.recv_timeout(Duration::from_secs(40)).unwrap();
        if state.state == AgentState::Exited {
            assert_eq!(state.exit_code, Some(0));
            break;
        }
        approval |= state.state == AgentState::WaitingApproval;
    }
    assert!(approval, "ConPTY did not forward OSC 7501 to the decoder");
    assert_eq!(
        overlapping_resizes, RESIZES,
        "resize calls fell outside live output"
    );
    let mut stats = stats.lock();
    assert!(
        stats.read_bytes >= PAYLOAD,
        "only {} raw ConPTY bytes",
        stats.read_bytes
    );
    assert_eq!(stats.read_bytes, stats.sent_bytes);
    let read_hash = stats.raw.clone().finish();
    let sent_hash = stats.sent.clone().finish();
    assert_eq!(read_hash.as_ref(), sent_hash.as_ref());
    assert_eq!(
        terminals.output(id, 0).unwrap().start,
        stats.sent_bytes - TRANSCRIPT_BYTES
    );

    stats.latency.sort_unstable();
    let p99 = stats.latency[(stats.latency.len() * 99).div_ceil(100) - 1];
    let memory = process_memory();
    let peak_growth = memory.peak_working_set.saturating_sub(before.working_set);
    eprintln!(
        "conpty-throughput payload_bytes={PAYLOAD} raw_bytes={} emitted_bytes={} resize_calls={RESIZES} flushes={} elapsed_ms={} mib_per_second={:.2} p99_flush_ms={:.3} peak_working_set_bytes={} peak_growth_bytes={} raw_sha256={} emitted_sha256={}",
        stats.read_bytes,
        stats.sent_bytes,
        stats.latency.len(),
        elapsed.as_millis(),
        PAYLOAD as f64 / 1048576.0 / elapsed.as_secs_f64(),
        p99.as_secs_f64() * 1000.0,
        memory.peak_working_set,
        peak_growth,
        hex::encode(read_hash),
        hex::encode(sent_hash),
    );
    assert!(p99 < Duration::from_millis(250), "p99 flush time {p99:?}");
    assert!(
        peak_growth < 48 * 1024 * 1024,
        "50 MiB stream grew working set by {peak_growth} bytes"
    );
}

#[repr(C)]
struct JobPids {
    assigned: u32,
    len: u32,
    pids: [usize; 32],
}

fn job_members(terminals: &Terminals, id: u32) -> Vec<(String, u32, OwnedHandle)> {
    let session = terminals.session(id).unwrap();
    let tree = session.tree.lock();
    let job = tree.as_ref().expect("the shell must stay alive").handle();
    let mut members = JobPids {
        assigned: 0,
        len: 0,
        pids: [0; 32],
    };
    // SAFETY: The session lock keeps the job open and members is a correctly sized output buffer.
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            (&raw mut members).cast(),
            size_of::<JobPids>() as u32,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    assert_eq!(members.assigned, members.len);
    members.pids[..members.len as usize]
        .iter()
        .map(|&id| {
            // SAFETY: OpenProcess receives a PID and returns a new owned handle on success.
            let handle = unsafe {
                OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    id as u32,
                )
            };
            assert!(!handle.is_null(), "PID {id} must still be alive");
            // SAFETY: OpenProcess returned a non-null handle and transferred ownership.
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut path = [0; 2048];
            let mut len = path.len() as u32;
            // SAFETY: The process handle is open and path has len writable UTF-16 elements.
            let ok = unsafe {
                QueryFullProcessImageNameW(
                    handle.as_raw_handle(),
                    PROCESS_NAME_WIN32,
                    path.as_mut_ptr(),
                    &mut len,
                )
            };
            assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
            let path = String::from_utf16(&path[..len as usize]).unwrap();
            (
                Path::new(&path)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_ascii_lowercase(),
                id as u32,
                handle,
            )
        })
        .collect()
}

#[test]
fn native_job_stops_current_and_all_nested_trees_for_100_rounds() {
    if !in_isolated_test(
        "terminal::windows_tests::native_job_stops_current_and_all_nested_trees_for_100_rounds",
        Duration::from_secs(600),
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("tree.ps1");
    let no_config = dir.path().join("empty.gitconfig");
    fs::write(&no_config, b"").unwrap();
    fs::write(
        dir.path().join("hold.cjs"),
        r#"
const {spawn} = require('node:child_process');
const leaf = spawn('cmd.exe', ['/d', '/c', 'pause'],
  {stdio: ['pipe', 'ignore', 'ignore'], windowsHide: true});
leaf.once('spawn', () => console.log('TREE-READY'));
setInterval(() => {}, 1000);
"#,
    )
    .unwrap();
    fs::write(
        &script,
        r#"
$env:BRIDGE_PTY_FIXTURE = (Join-Path $PSScriptRoot 'hold.cjs').Replace('\', '/')
git.exe -c 'alias.bridge-pty=!node.exe "$BRIDGE_PTY_FIXTURE"' bridge-pty
exit $LASTEXITCODE
"#,
    )
    .unwrap();
    let terminals = Terminals::new(|_| {});
    let open = || {
        let mut cmd = CommandBuilder::new("cmd.exe");
        cmd.cwd(dir.path());
        cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        cmd.env("GIT_CONFIG_GLOBAL", &no_config);
        cmd.args([
            "/d",
            "/c",
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ]);
        cmd.arg(&script);
        terminals.open(cmd).unwrap()
    };
    let members = |id| {
        wait_until("cmd/PowerShell/git/node/leaf readiness", || {
            let output = terminals.output(id, 0).unwrap();
            contains(&output.bytes, "TREE-READY").then_some(())
        });
        let members = job_members(&terminals, id);
        for name in ["cmd.exe", "powershell.exe", "git.exe", "node.exe"] {
            assert!(
                members.iter().any(|(program, _, _)| program == name),
                "{name} missing"
            );
        }
        assert_eq!(
            members
                .iter()
                .filter(|(name, _, _)| name == "cmd.exe")
                .count(),
            2,
            "job must contain both the root command and the blocked leaf"
        );
        members
    };
    let round = || {
        let ids = [open(), open(), open()];
        let [first, second, third] = ids.map(members);
        let checked = first.len() + second.len() + third.len();
        terminals.stop(Some(ids[0])).unwrap();
        for (name, pid, handle) in first {
            assert_eq!(
                wait_for_process(&handle, 10_000),
                WAIT_OBJECT_0,
                "{name} PID {pid} survived stop-current"
            );
        }
        for (name, pid, handle) in second.iter().chain(&third) {
            assert_eq!(
                wait_for_process(handle, 0),
                WAIT_TIMEOUT,
                "{name} PID {pid} stopped with an unrelated terminal"
            );
        }
        terminals.stop(None).unwrap();
        for (name, pid, handle) in second.into_iter().chain(third) {
            assert_eq!(
                wait_for_process(&handle, 10_000),
                WAIT_OBJECT_0,
                "{name} PID {pid} survived stop-all"
            );
        }
        wait_until("all terminal sessions to finish", || {
            terminals
                .states()
                .iter()
                .all(|state| state.state == AgentState::Exited)
                .then_some(())
        });
        checked
    };

    round();
    thread::sleep(Duration::from_millis(100));
    let before = process_handle_count();
    let mut checked = 0;
    let started = Instant::now();
    for _ in 0..100 {
        checked += round();
        assert_handle_count_returns_to(before);
    }
    let after = process_handle_count();
    assert_eq!(after, before);
    eprintln!(
        "conpty-job rounds=100 stop_one=100 stop_all=100 checked_pids={checked} surviving_pids=0 handles_before={before} handles_after={after} delta=0 elapsed_ms={}",
        started.elapsed().as_millis()
    );
}
