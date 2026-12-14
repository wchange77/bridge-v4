#[cfg(test)]
mod properties;
mod summary;
mod tree;
#[cfg(windows)]
mod windows;
#[cfg(all(test, windows))]
mod windows_tests;

use crate::osc::{AgentState, Decoder};
use parking_lot::{Condvar, Mutex};
use portable_pty::{CommandBuilder, PtySize};
#[cfg(unix)]
use portable_pty::{MasterPty, native_pty_system};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
pub use summary::extract_tool_summary;
use tree::ProcessTree;

const TRANSCRIPT_BYTES: usize = 2 * 1024 * 1024;
const MAX_SESSIONS: usize = 12;
const OUTPUT_BATCH_WINDOW: Duration = Duration::from_millis(12);
const OUTPUT_BATCH_MAX_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy, Serialize)]
pub struct TerminalState {
    pub id: u32,
    pub state: AgentState,
    pub exit_code: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TerminalChunk {
    pub id: u32,
    pub start: usize,
    pub end: usize,
    pub bytes: Vec<u8>,
}

#[derive(Serialize)]
pub struct Output {
    pub start: usize,
    pub end: usize,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSummaryCard {
    pub terminal_id: Option<u32>,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub last_command: Option<String>,
    pub test_status: String,
    pub highlights: Vec<String>,
}

struct Transcript {
    start: usize,
    bytes: VecDeque<u8>,
}

impl Transcript {
    fn append(&mut self, bytes: &[u8]) -> usize {
        let end = self.start + self.bytes.len();
        let excess = (self.bytes.len() + bytes.len()).saturating_sub(TRANSCRIPT_BYTES);
        let evict = excess.min(self.bytes.len());
        self.bytes.drain(..evict);
        self.start += excess;

        let kept = &bytes[excess - evict..];
        let needed = self.bytes.len() + kept.len();
        if needed > self.bytes.capacity() {
            let capacity = needed.next_power_of_two().min(TRANSCRIPT_BYTES);
            self.bytes.reserve_exact(capacity - self.bytes.len());
        }
        self.bytes.extend(kept);
        end
    }
}

#[cfg(unix)]
type PtyMaster = Box<dyn MasterPty + Send>;
#[cfg(windows)]
type PtyMaster = windows::ConPty;

type WaitPty = Box<dyn FnOnce() -> Option<u32> + Send>;

struct SpawnedPty {
    master: PtyMaster,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    tree: ProcessTree,
    wait: WaitPty,
}

#[cfg(unix)]
fn spawn_pty(command: CommandBuilder, size: PtySize) -> Result<SpawnedPty, String> {
    let pair = native_pty_system()
        .openpty(size)
        .map_err(|e| e.to_string())?;
    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(|e| e.to_string())?;
    let tree = match ProcessTree::new(child.as_ref()) {
        Ok(tree) => tree,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.to_string());
        }
    };
    Ok(SpawnedPty {
        master: pair.master,
        reader,
        writer,
        tree,
        wait: Box::new(move || child.wait().ok().map(|status| status.exit_code())),
    })
}

#[cfg(windows)]
fn spawn_pty(command: CommandBuilder, size: PtySize) -> Result<SpawnedPty, String> {
    windows::spawn(command, size).map_err(|e| e.to_string())
}

struct Session {
    state: Mutex<TerminalState>,
    transcript: Mutex<Transcript>,
    master: Mutex<Option<PtyMaster>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    tree: Mutex<Option<ProcessTree>>,
}

impl Session {
    fn stop(&self) {
        if let Some(tree) = self.tree.lock().take() {
            tree.terminate();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Terminals {
    next: AtomicU32,
    sessions: Mutex<BTreeMap<u32, Arc<Session>>>,
    on_state: Arc<dyn Fn(TerminalState) + Send + Sync>,
    on_output: Option<Arc<dyn Fn(TerminalChunk) + Send + Sync>>,
}

impl Terminals {
    pub fn new(on_state: impl Fn(TerminalState) + Send + Sync + 'static) -> Self {
        Self {
            next: AtomicU32::new(1),
            sessions: Mutex::default(),
            on_state: Arc::new(on_state),
            on_output: None,
        }
    }

    pub fn with_output(
        mut self,
        on_output: impl Fn(TerminalChunk) + Send + Sync + 'static,
    ) -> Self {
        self.on_output = Some(Arc::new(on_output));
        self
    }

    pub fn open(&self, mut command: CommandBuilder) -> Result<u32, String> {
        command.env("TERM", "xterm-256color");
        self.open_with(|| spawn_pty(command, size(100, 30)))
    }

    fn open_with(
        &self,
        launch: impl FnOnce() -> Result<SpawnedPty, String>,
    ) -> Result<u32, String> {
        let mut sessions = self.sessions.lock();
        if sessions.len() >= MAX_SESSIONS {
            if let Some(id) = sessions.iter().find_map(|(&id, session)| {
                (session.state.lock().state == AgentState::Exited).then_some(id)
            }) {
                sessions.remove(&id);
            } else {
                return Err("本机终端数量已达上限".into());
            }
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let SpawnedPty {
            master,
            mut reader,
            writer,
            tree,
            wait,
        } = launch()?;
        let initial = TerminalState {
            id,
            state: AgentState::Running,
            exit_code: None,
        };
        let session = Arc::new(Session {
            state: Mutex::new(initial),
            transcript: Mutex::new(Transcript {
                start: 0,
                bytes: VecDeque::new(),
            }),
            master: Mutex::new(Some(master)),
            writer: Mutex::new(Some(writer)),
            tree: Mutex::new(Some(tree)),
        });
        let (dispatch, work) = std::sync::mpsc::channel::<(WaitPty, thread::JoinHandle<()>)>();
        let watched = session.clone();
        let notify = self.on_state.clone();
        if let Err(error) = thread::Builder::new().spawn(move || {
            let Ok((wait, output)) = work.recv() else {
                return;
            };
            let exit_code = wait();
            watched.stop();
            watched.writer.lock().take();
            #[cfg(windows)]
            watched.master.lock().take();
            let _ = output.join();
            #[cfg(not(windows))]
            watched.master.lock().take();
            let state = {
                let mut state = watched.state.lock();
                state.state = AgentState::Exited;
                state.exit_code = exit_code;
                *state
            };
            notify(state);
        }) {
            session.stop();
            drop(reader);
            let _ = wait();
            return Err(error.to_string());
        }

        let (start, started) = std::sync::mpsc::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let receiver = session.clone();
        let notify = self.on_state.clone();
        let on_output = self.on_output.clone();
        let output = thread::Builder::new().spawn(move || {
            if started.recv().is_err() {
                return;
            }
            let batcher = on_output.as_ref().and_then(|emit| {
                OutputBatcher::spawn(
                    id,
                    OUTPUT_BATCH_WINDOW,
                    OUTPUT_BATCH_MAX_BYTES,
                    emit.clone(),
                )
                .ok()
            });
            let _ = ready_tx.send(());
            let mut decoder = Decoder::default();
            let mut bytes = [0; 8192];
            loop {
                let count = match reader.read(&mut bytes) {
                    Ok(count) if count != 0 => count,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    _ => break,
                };
                let bytes = &bytes[..count];
                let chunk_start = receiver.transcript.lock().append(bytes);
                if let Some((batcher, _)) = &batcher {
                    batcher.push(chunk_start, bytes);
                } else if let Some(emit) = &on_output {
                    // Preserve the bytes when the host cannot allocate a batching thread.
                    emit(TerminalChunk {
                        id,
                        start: chunk_start,
                        end: chunk_start + count,
                        bytes: bytes.to_vec(),
                    });
                }
                for status in decoder.feed(bytes) {
                    let changed = {
                        let mut state = receiver.state.lock();
                        if state.state == status {
                            continue;
                        }
                        state.state = status;
                        *state
                    };
                    notify(changed);
                }
            }
            if let Some((batcher, flusher)) = batcher {
                batcher.close();
                let _ = flusher.join();
            }
        });

        let output = match output {
            Ok(output) => output,
            Err(error) => {
                session.stop();
                let _ = wait();
                return Err(error.to_string());
            }
        };
        sessions.insert(id, session.clone());
        drop(sessions);
        (self.on_state)(initial);
        let _ = start.send(());
        // Wait until the output reader thread has unblocked and initialized its batcher
        // before releasing the watcher thread to wait() and close the PTY handle.
        let _ = ready_rx.recv();
        if let Err(error) = dispatch.send((wait, output)) {
            self.sessions.lock().remove(&id);
            session.stop();
            session.writer.lock().take();
            session.master.lock().take();
            let (wait, output) = error.0;
            let _ = wait();
            let _ = output.join();
            return Err("终端看守未能启动".into());
        }
        Ok(id)
    }

    pub fn states(&self) -> Vec<TerminalState> {
        self.sessions
            .lock()
            .values()
            .map(|session| *session.state.lock())
            .collect()
    }

    pub fn output(&self, id: u32, from: usize) -> Result<Output, String> {
        let session = self.session(id)?;
        let transcript = session.transcript.lock();
        let start = from.clamp(transcript.start, transcript.start + transcript.bytes.len());
        let bytes: Vec<u8> = transcript
            .bytes
            .iter()
            .skip(start - transcript.start)
            .take(65536)
            .copied()
            .collect();
        Ok(Output {
            start,
            end: start + bytes.len(),
            bytes,
        })
    }

    pub fn transcript_tail_text(&self, id: u32, max_bytes: usize) -> Result<String, String> {
        let session = self.session(id)?;
        let transcript = session.transcript.lock();
        let take = max_bytes.min(65536);
        let skip = transcript.bytes.len().saturating_sub(take);
        let bytes: Vec<u8> = transcript.bytes.iter().skip(skip).copied().collect();
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn input(&self, id: u32, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > 65536 {
            return Err("终端输入超过 64 KiB".into());
        }
        self.session(id)?
            .writer
            .lock()
            .as_mut()
            .ok_or("终端已退出")?
            .write_all(bytes)
            .map_err(|e| e.to_string())
    }

    pub fn resize(&self, id: u32, cols: u16, rows: u16) -> Result<(), String> {
        self.session(id)?
            .master
            .lock()
            .as_mut()
            .ok_or("终端已退出")?
            .resize(size(cols, rows))
            .map_err(|e| e.to_string())
    }

    pub fn stop(&self, id: Option<u32>) -> Result<(), String> {
        if let Some(id) = id {
            self.session(id)?.stop();
        } else {
            let sessions: Vec<_> = self.sessions.lock().values().cloned().collect();
            for session in sessions {
                session.stop();
            }
        }
        Ok(())
    }

    fn session(&self, id: u32) -> Result<Arc<Session>, String> {
        self.sessions
            .lock()
            .get(&id)
            .cloned()
            .ok_or_else(|| "终端不存在".into())
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        let _ = self.stop(None);
    }
}

struct BatchState {
    start: usize,
    bytes: Vec<u8>,
    first_byte: Instant,
    closed: bool,
}

struct OutputBatcher {
    max_bytes: usize,
    state: Mutex<BatchState>,
    ready: Condvar,
}

impl OutputBatcher {
    fn spawn(
        id: u32,
        window: Duration,
        max_bytes: usize,
        on_output: Arc<dyn Fn(TerminalChunk) + Send + Sync>,
    ) -> std::io::Result<(Arc<Self>, thread::JoinHandle<()>)> {
        let batcher = Arc::new(Self {
            max_bytes: max_bytes.max(1),
            state: Mutex::new(BatchState {
                start: 0,
                bytes: Vec::new(),
                first_byte: Instant::now(),
                closed: false,
            }),
            ready: Condvar::new(),
        });
        let worker = batcher.clone();
        let handle = thread::Builder::new().spawn(move || {
            // A failing consumer must wake a producer blocked on the full buffer.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                worker.run(id, window, &*on_output);
            }));
            worker.close();
        })?;
        Ok((batcher, handle))
    }

    fn push(&self, mut offset: usize, mut data: &[u8]) {
        let mut state = self.state.lock();
        while !data.is_empty() {
            while state.bytes.len() == self.max_bytes && !state.closed {
                self.ready.wait(&mut state);
            }
            if state.closed {
                return;
            }
            let was_empty = state.bytes.is_empty();
            if was_empty {
                state.start = offset;
                state.first_byte = Instant::now();
                state.bytes.reserve_exact(self.max_bytes);
            }
            let count = data.len().min(self.max_bytes - state.bytes.len());
            state.bytes.extend_from_slice(&data[..count]);
            data = &data[count..];
            offset += count;
            if was_empty || state.bytes.len() == self.max_bytes {
                self.ready.notify_all();
            }
        }
    }

    fn close(&self) {
        let mut state = self.state.lock();
        state.closed = true;
        self.ready.notify_all();
    }

    fn run(&self, id: u32, window: Duration, on_output: &(dyn Fn(TerminalChunk) + Send + Sync)) {
        let mut state = self.state.lock();
        loop {
            while state.bytes.is_empty() && !state.closed {
                self.ready.wait(&mut state);
            }
            if state.bytes.is_empty() && state.closed {
                break;
            }
            let deadline = state
                .first_byte
                .checked_add(window)
                .unwrap_or(state.first_byte);
            while !state.closed && state.bytes.len() < self.max_bytes {
                if self.ready.wait_until(&mut state, deadline).timed_out() {
                    break;
                }
            }
            let start = state.start;
            let bytes = std::mem::take(&mut state.bytes);
            let end = start + bytes.len();
            self.ready.notify_all();
            drop(state);
            on_output(TerminalChunk {
                id,
                start,
                end,
                bytes,
            });
            state = self.state.lock();
        }
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.clamp(2, 500),
        rows: rows.clamp(2, 300),
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;
    use crate::git::DiffSummary;
    use std::sync::mpsc;

    #[test]
    fn coalesces_small_writes_within_window_and_flushes_tail_on_close() {
        let (tx, rx) = mpsc::channel();
        let (batcher, handle) = OutputBatcher::spawn(
            7,
            Duration::from_millis(25),
            1024,
            Arc::new(move |chunk| {
                let _ = tx.send(chunk);
            }),
        )
        .unwrap();
        batcher.push(0, b"hello ");
        batcher.push(6, b"world");
        batcher.push(11, b"!");
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            first,
            TerminalChunk {
                id: 7,
                start: 0,
                end: 12,
                bytes: b"hello world!".to_vec(),
            }
        );

        // Close flushes tail immediately without waiting for the full window.
        let before = Instant::now();
        batcher.push(12, b"tail");
        batcher.close();
        let tail = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            tail,
            TerminalChunk {
                id: 7,
                start: 12,
                end: 16,
                bytes: b"tail".to_vec(),
            }
        );
        handle.join().unwrap();
        assert!(before.elapsed() < Duration::from_secs(1));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn flushes_immediately_at_max_bytes_with_contiguous_offsets() {
        let (tx, rx) = mpsc::channel();
        let (batcher, handle) = OutputBatcher::spawn(
            3,
            Duration::from_secs(5),
            16,
            Arc::new(move |chunk| {
                let _ = tx.send(chunk);
            }),
        )
        .unwrap();
        let started = Instant::now();
        batcher.push(0, b"0123456789abcdefXXXX");
        let first = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(first.id, 3);
        assert_eq!((first.start, first.end), (0, 16));
        assert_eq!(first.bytes, b"0123456789abcdef");

        batcher.push(20, b"YYYYYYYYYYYY");
        let second = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!((second.start, second.end), (16, 32));
        assert_eq!(second.bytes, b"XXXXYYYYYYYYYYYY");

        batcher.push(32, b"Z");
        batcher.close();
        let tail = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!((tail.start, tail.end), (32, 33));
        assert_eq!(tail.bytes, b"Z");
        handle.join().unwrap();
    }

    #[test]
    fn slow_consumer_keeps_all_12_mib_and_respects_batch_capacity() {
        let (first_tx, first_rx) = mpsc::sync_channel(0);
        let (release_tx, release_rx) = mpsc::sync_channel(0);
        let release_rx = Mutex::new(release_rx);
        let (tx, rx) = mpsc::channel();
        let (batcher, flush) = OutputBatcher::spawn(
            8,
            Duration::from_millis(2),
            OUTPUT_BATCH_MAX_BYTES,
            Arc::new(move |chunk| {
                if chunk.start == 0 {
                    first_tx.send(()).unwrap();
                    release_rx
                        .lock()
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                }
                tx.send(chunk).unwrap();
            }),
        )
        .unwrap();
        let marker = "\x1b]7501;state=blocked:kind=permission\x1b\\中文";
        let mut source = marker.as_bytes().to_vec();
        source.extend((0..(12 * 1024 * 1024)).map(|i| (i % 251) as u8));
        let writer = batcher.clone();
        let source = Arc::new(source);
        let written = source.clone();
        let (finished_tx, finished_rx) = mpsc::channel();
        let producer = thread::spawn(move || {
            let mut offset = 0;
            let mut decoder = Decoder::default();
            for bytes in written[..marker.len()]
                .chunks(1)
                .chain(written[marker.len()..].chunks(8191))
            {
                let states: Vec<_> = decoder.feed(bytes).collect();
                if offset < marker.len() && !states.is_empty() {
                    assert_eq!(states, [AgentState::WaitingApproval]);
                }
                writer.push(offset, bytes);
                offset += bytes.len();
            }
            writer.close();
            finished_tx.send(()).unwrap();
        });

        first_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        {
            let mut state = batcher.state.lock();
            let deadline = Instant::now() + Duration::from_secs(5);
            while state.bytes.len() < OUTPUT_BATCH_MAX_BYTES {
                assert!(!batcher.ready.wait_until(&mut state, deadline).timed_out());
            }
            assert_eq!(state.bytes.len(), OUTPUT_BATCH_MAX_BYTES);
            assert!(state.bytes.capacity() <= OUTPUT_BATCH_MAX_BYTES);
            assert!(finished_rx.try_recv().is_err());
        }
        release_tx.send(()).unwrap();
        let mut cursor = 0;
        let mut decoded = Decoder::default();
        let mut observed_states = Vec::new();
        while cursor < source.len() {
            let chunk = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(chunk.id, 8);
            assert_eq!(chunk.start, cursor);
            assert_eq!(chunk.end - chunk.start, chunk.bytes.len());
            assert!(chunk.bytes.len() <= OUTPUT_BATCH_MAX_BYTES);
            assert_eq!(chunk.bytes, source[chunk.start..chunk.end]);
            for byte in chunk.bytes.iter().take(marker.len().saturating_sub(cursor)) {
                observed_states.extend(decoded.feed(std::slice::from_ref(byte)));
            }
            cursor = chunk.end;
        }
        assert_eq!(observed_states, [AgentState::WaitingApproval]);
        producer.join().unwrap();
        flush.join().unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn extract_tool_summary_reads_ansi_tail_without_mutating_stream_and_respects_test_view() {
        let diff = DiffSummary {
            files: 2,
            insertions: 35,
            deletions: 7,
            file_list: vec![],
            risks: vec!["涉及安全·认证·门卫逻辑".into()],
        };
        let raw_tail = "\x1b]7501;state=running\x07\x1b[32m$ cargo test --lib\x1b[0m\r\nrunning 12 tests\r\ntest result: ok. 12 passed; 0 failed\r\n";
        let card = extract_tool_summary(Some(4), raw_tail, &diff, None);
        assert_eq!(card.terminal_id, Some(4));
        assert_eq!(card.files_changed, 2);
        assert_eq!(card.insertions, 35);
        assert_eq!(card.deletions, 7);
        assert_eq!(card.last_command.as_deref(), Some("cargo test --lib"));
        assert_eq!(card.test_status, "passed");
        assert!(card.highlights.iter().any(|h| h.contains("12 passed")));

        let failed_tail = "$ npm test\nAssertionError: expected 1 == 2\n";
        let failed = extract_tool_summary(Some(5), failed_tail, &DiffSummary::default(), None);
        assert_eq!(failed.test_status, "failed");
        assert_eq!(failed.last_command.as_deref(), Some("npm test"));

        // Redacts commands containing sensitive markers.
        let secret_tail = "$ curl -H 'Authorization: Bearer sk-12345' api.example.invalid/v1\n";
        let redacted = extract_tool_summary(None, secret_tail, &DiffSummary::default(), None);
        assert_eq!(redacted.last_command, None);
        assert_eq!(redacted.test_status, "idle");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::git::DiffSummary;

    fn wait_until<T>(mut poll: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(value) = poll() {
                return value;
            }
            assert!(Instant::now() < deadline, "PTY lifecycle timed out");
            thread::sleep(Duration::from_millis(15));
        }
    }

    #[test]
    fn streams_native_bytes_and_reports_approval_then_exit() {
        let (send, receive) = std::sync::mpsc::channel();
        let terminals = Terminals::new(move |state| {
            let _ = send.send(state);
        });
        let mut shell = CommandBuilder::new("/bin/sh");
        shell.args(["-c", "printf '\\033]7501;state=blocked:kind=permission\\007你好'; read line; printf 'OK:%s' \"$line\"; sleep 0.1; exit 7"]);
        let id = terminals.open(shell).unwrap();
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(5)).unwrap().state,
            AgentState::Running
        );
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(5)).unwrap().state,
            AgentState::WaitingApproval
        );
        terminals.input(id, b"yes\n").unwrap();
        let exited = receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            (exited.state, exited.exit_code),
            (AgentState::Exited, Some(7))
        );
        let out = wait_until(|| {
            let data = terminals.output(id, 0).unwrap().bytes;
            data.ends_with(b"OK:yes").then_some(data)
        });
        assert!(
            String::from_utf8_lossy(&out)
                .contains("\x1b]7501;state=blocked:kind=permission\x07你好")
        );
        let tail = terminals.transcript_tail_text(id, 1024).unwrap();
        assert!(tail.contains("OK:yes"));
        assert_eq!(terminals.output(id, 0).unwrap().bytes, out);
    }

    #[test]
    fn pushes_micro_batched_chunks_and_flushes_tail_before_exit_state() {
        let (state_tx, state_rx) = std::sync::mpsc::channel();
        let chunks = Arc::new(Mutex::new(Vec::<TerminalChunk>::new()));
        let sink = chunks.clone();
        let terminals = Terminals::new(move |state| {
            let _ = state_tx.send(state);
        })
        .with_output(move |chunk| {
            sink.lock().push(chunk);
        });

        let mut shell = CommandBuilder::new("/bin/sh");
        shell.args(["-c", "i=0; while [ $i -lt 8 ]; do printf 'chunk-%s\\n' \"$i\"; i=$((i+1)); done; printf 'TAIL-END'; sleep 0.1"]);
        let id = terminals.open(shell).unwrap();

        loop {
            let state = state_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if state.state == AgentState::Exited {
                assert_eq!(state.exit_code, Some(0));
                break;
            }
        }

        let collected = chunks.lock().clone();
        assert!(!collected.is_empty());
        let mut cursor = 0;
        let mut stream = Vec::new();
        for chunk in &collected {
            assert_eq!(chunk.id, id);
            assert_eq!(chunk.start, cursor);
            assert_eq!(chunk.end, chunk.start + chunk.bytes.len());
            cursor = chunk.end;
            stream.extend_from_slice(&chunk.bytes);
        }
        let transcript = terminals.output(id, 0).unwrap();
        assert_eq!(stream, transcript.bytes);
        assert_eq!(cursor, transcript.end);
        assert!(stream.ends_with(b"TAIL-END"));
    }

    #[test]
    fn pty_microbatch_output_is_byte_identical_while_tool_summary_reads_tail() {
        let (state_tx, state_rx) = std::sync::mpsc::channel();
        let chunks = Arc::new(Mutex::new(Vec::<TerminalChunk>::new()));
        let sink = chunks.clone();
        let terminals = Terminals::new(move |state| {
            let _ = state_tx.send(state);
        })
        .with_output(move |chunk| {
            sink.lock().push(chunk);
        });

        // Two-phase synchronized PTY stream (>40 KiB total):
        // Phase 1 emits 350 lines + PART1-READY and blocks on `read go` so the summary card
        // is guaranteed to execute strictly mid-stream while the PTY is alive;
        // Phase 2 resumes after `go\n` and emits 350 more lines + cargo test pass summary.
        let mut shell = CommandBuilder::new("/bin/sh");
        shell.args([
            "-c",
            "printf '\\033[32m$ cargo test --lib\\033[0m\\n'; i=0; while [ $i -lt 350 ]; do printf 'line-%04d: 中文-payload-0123456789abcdef0123456789abcdef\\n' \"$i\"; i=$((i+1)); done; printf 'PART1-READY\\n'; read go; while [ $i -lt 700 ]; do printf 'line-%04d: 中文-payload-0123456789abcdef0123456789abcdef\\n' \"$i\"; i=$((i+1)); done; printf 'test result: ok. 69 passed; 0 failed\\nSTREAM-DONE'; sleep 0.1",
        ]);
        let id = terminals.open(shell).unwrap();

        // Wait until Phase 1 bytes have arrived via micro-batch push, while process is still alive.
        let (chunks_before_summary, bytes_before_summary) = wait_until(|| {
            let guard = chunks.lock();
            let total: usize = guard.iter().map(|c| c.bytes.len()).sum();
            let joined: Vec<u8> = guard.iter().flat_map(|c| c.bytes.iter().copied()).collect();
            joined
                .windows(b"PART1-READY".len())
                .any(|w| w == b"PART1-READY")
                .then_some((guard.len(), total))
        });
        assert!(bytes_before_summary > 18_000);
        assert_eq!(terminals.states()[0].state, AgentState::Running);

        // Read tool summary strictly mid-stream before Phase 2 is even emitted.
        let diff = DiffSummary {
            files: 2,
            insertions: 24,
            deletions: 5,
            file_list: vec![],
            risks: vec![],
        };
        let mid_tail = terminals.transcript_tail_text(id, 16 * 1024).unwrap();
        assert!(mid_tail.contains("PART1-READY"));
        assert!(!mid_tail.contains("STREAM-DONE"));
        let mid_card = extract_tool_summary(Some(id), &mid_tail, &diff, None);
        assert_eq!(mid_card.test_status, "idle");

        // Unblock Phase 2 and wait for clean exit.
        terminals.input(id, b"go\n").unwrap();
        loop {
            let state = state_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if state.state == AgentState::Exited {
                assert_eq!(state.exit_code, Some(0));
                break;
            }
        }

        let final_tail = terminals.transcript_tail_text(id, 16 * 1024).unwrap();
        let card = extract_tool_summary(Some(id), &final_tail, &diff, None);
        assert_eq!(card.test_status, "passed");
        assert!(card.highlights.iter().any(|h| h.contains("69 passed")));

        let collected = chunks.lock().clone();
        assert!(
            collected.len() > chunks_before_summary,
            "expected additional micro-batches after mid-stream summary read"
        );
        let mut cursor = 0;
        let mut stream = Vec::new();
        for chunk in &collected {
            assert_eq!(chunk.id, id);
            assert_eq!(chunk.start, cursor);
            assert_eq!(chunk.end, chunk.start + chunk.bytes.len());
            cursor = chunk.end;
            stream.extend_from_slice(&chunk.bytes);
        }
        let transcript = terminals.output(id, 0).unwrap();
        assert!(
            stream.len() > 40_000,
            "expected >40 KiB PTY stream, got {}",
            stream.len()
        );
        assert!(stream.len() > bytes_before_summary + 18_000);
        assert_eq!(
            stream, transcript.bytes,
            "micro-batched PTY stream must match raw transcript byte-for-byte"
        );
        assert_eq!(cursor, transcript.end);
        assert!(stream.ends_with(b"STREAM-DONE"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stop_reaps_child_process_tree() {
        let terminals = Terminals::new(|_| {});
        let mut shell = CommandBuilder::new("/bin/sh");
        shell.args(["-c", "sleep 40 & printf '%s\\n' \"$!\"; wait"]);
        let id = terminals.open(shell).unwrap();
        let child: i32 = wait_until(|| {
            let bytes = terminals.output(id, 0).unwrap().bytes;
            String::from_utf8_lossy(&bytes).trim().parse().ok()
        });
        // SAFETY: This test parsed the live child's PID. Signal 0 checks existence only.
        assert_eq!(unsafe { libc::kill(child, 0) }, 0);
        terminals.stop(Some(id)).unwrap();
        wait_until(|| {
            let exited = terminals.states()[0].state == AgentState::Exited;
            let live = std::fs::read_to_string(format!("/proc/{child}/stat"))
                .ok()
                .is_some_and(|stat| {
                    stat.rsplit_once(") ")
                        .is_some_and(|(_, state)| !state.starts_with('Z'))
                });
            (exited && !live).then_some(())
        });
    }

    #[test]
    fn output_thread_unblocks_before_watcher_waits_or_drops_master() {
        use std::sync::atomic::AtomicBool;

        let (state_tx, state_rx) = std::sync::mpsc::channel();
        let initial_done = Arc::new(AtomicBool::new(false));
        let initial_done_cb = initial_done.clone();
        let terminals = Terminals::new(move |state| {
            if state.state == AgentState::Running {
                // Delay the initial Running callback to widen the old startup race window.
                thread::sleep(Duration::from_millis(30));
                initial_done_cb.store(true, Ordering::SeqCst);
            }
            let _ = state_tx.send(state);
        });

        let reader_entered = Arc::new(AtomicBool::new(false));
        let wait_saw_initial = Arc::new(AtomicBool::new(false));
        let wait_saw_reader = Arc::new(AtomicBool::new(false));

        struct ProbeReader {
            entered: Arc<AtomicBool>,
            payload: Option<Vec<u8>>,
        }
        impl Read for ProbeReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.entered.store(true, Ordering::SeqCst);
                let Some(data) = self.payload.take() else {
                    return Ok(0);
                };
                let n = data.len().min(buf.len());
                buf[..n].copy_from_slice(&data[..n]);
                Ok(n)
            }
        }

        let pair = native_pty_system().openpty(size(80, 24)).unwrap();
        let writer = pair.master.take_writer().unwrap();
        let mut child = pair
            .slave
            .spawn_command(CommandBuilder::new("/usr/bin/true"))
            .unwrap();
        let tree = ProcessTree::new(child.as_ref()).unwrap();
        let initial_check = initial_done.clone();
        let reader_check = reader_entered.clone();
        let saw_initial = wait_saw_initial.clone();
        let saw_reader = wait_saw_reader.clone();

        let id = terminals
            .open_with(move || {
                Ok(SpawnedPty {
                    master: pair.master,
                    reader: Box::new(ProbeReader {
                        entered: reader_entered,
                        payload: Some(b"SHORT-LIVED-OK".to_vec()),
                    }),
                    writer,
                    tree,
                    wait: Box::new(move || {
                        saw_initial.store(initial_check.load(Ordering::SeqCst), Ordering::SeqCst);
                        // Give the already-unblocked output thread a brief yield to enter read().
                        let deadline = Instant::now() + Duration::from_secs(1);
                        while !reader_check.load(Ordering::SeqCst) && Instant::now() < deadline {
                            thread::yield_now();
                        }
                        saw_reader.store(reader_check.load(Ordering::SeqCst), Ordering::SeqCst);
                        child.wait().ok().map(|s| s.exit_code())
                    }),
                })
            })
            .unwrap();

        let first = state_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first.state, AgentState::Running);
        let second = state_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(second.state, AgentState::Exited);
        assert!(wait_saw_initial.load(Ordering::SeqCst));
        assert!(wait_saw_reader.load(Ordering::SeqCst));
        assert_eq!(terminals.output(id, 0).unwrap().bytes, b"SHORT-LIVED-OK");
    }
}
