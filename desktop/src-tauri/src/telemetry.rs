use crate::vessel::read_regular_nofollow;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use time::OffsetDateTime;
use tokio::sync::oneshot;

const DAY_MS: i64 = 86_400_000;
const MINUTE_MS: i64 = 60_000;
const MAX_HISTORY: usize = 8192;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const FLUSH: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Completed,
    Error,
    Cancelled,
}

#[derive(Deserialize, Serialize)]
struct Event {
    ended_ms: i64,
    outcome: Outcome,
}

pub(crate) struct LocalCall<'a> {
    telemetry: &'a Telemetry,
    outcome: Outcome,
}

impl LocalCall<'_> {
    pub(crate) fn finish(mut self, succeeded: bool) {
        self.outcome = if succeeded {
            Outcome::Completed
        } else {
            Outcome::Error
        };
    }
}

impl Drop for LocalCall<'_> {
    fn drop(&mut self) {
        self.telemetry.record(Event {
            ended_ms: now_ms(),
            outcome: self.outcome,
        });
    }
}

#[derive(Clone, Copy)]
pub struct Query {
    pub start_ms: i64,
    pub end_ms: i64,
    pub tz_offset_minutes: i32,
    pub year_days: u16,
}

impl Query {
    fn valid(self) -> bool {
        (1..=366).contains(&self.year_days)
            && (-840..=840).contains(&self.tz_offset_minutes)
            && self.start_ms >= 0
            && self.start_ms < self.end_ms
            && self.end_ms < 253_402_214_400_000
            && self.end_ms - self.start_ms <= 367 * DAY_MS
    }

    fn day(self, ms: i64) -> i64 {
        (ms + i64::from(self.tz_offset_minutes) * MINUTE_MS).div_euclid(DAY_MS)
    }
}

#[derive(Default, Serialize)]
pub struct Range {
    total_calls: usize,
    completed_calls: usize,
    error_calls: usize,
    cancelled_calls: usize,
}

impl Range {
    fn count(&mut self, outcome: Outcome) {
        self.total_calls += 1;
        match outcome {
            Outcome::Completed => self.completed_calls += 1,
            Outcome::Error => self.error_calls += 1,
            Outcome::Cancelled => self.cancelled_calls += 1,
        }
    }
}

#[derive(Serialize)]
struct Day {
    local_day: String,
    calls: usize,
}

#[derive(Serialize)]
pub struct Overview {
    degraded: bool,
    dropped_events: u64,
    usage_available: bool,
    cost_available: bool,
    range: Range,
    daily_rollup: Vec<Day>,
}

enum Message {
    Event(Event),
    Overview(Query, oneshot::Sender<Overview>),
    #[cfg(test)]
    Panic,
}

#[derive(Clone)]
pub struct Telemetry {
    queue: SyncSender<Message>,
    dropped: Arc<AtomicU64>,
}

impl Telemetry {
    pub fn open(dir: &Path) -> Self {
        let (handle, rx) = Self::channel(128);
        let dropped = handle.dropped.clone();
        let file = dir.join("local-model-telemetry.json");
        let _ = std::thread::Builder::new()
            .name("bridge-telemetry".into())
            .spawn(move || {
                let _ = catch_unwind(AssertUnwindSafe(|| worker(rx, &file, &dropped)));
            });
        handle
    }

    fn channel(capacity: usize) -> (Self, Receiver<Message>) {
        let (queue, rx) = mpsc::sync_channel(capacity);
        (
            Self {
                queue,
                dropped: Arc::default(),
            },
            rx,
        )
    }

    pub(crate) fn start_call(&self) -> LocalCall<'_> {
        LocalCall {
            telemetry: self,
            outcome: Outcome::Cancelled,
        }
    }

    fn record(&self, event: Event) {
        if self.queue.try_send(Message::Event(event)).is_err() {
            self.dropped.fetch_add(1, Relaxed);
        }
    }

    pub async fn overview(&self, query: Query) -> Option<Overview> {
        if !query.valid() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        self.queue.try_send(Message::Overview(query, tx)).ok()?;
        tokio::time::timeout(Duration::from_millis(250), rx)
            .await
            .ok()?
            .ok()
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

fn read_history(file: &Path) -> (VecDeque<Event>, bool) {
    if matches!(file.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound) {
        return (VecDeque::new(), false);
    }
    let Some(events) = read_regular_nofollow(file, MAX_FILE_BYTES, true)
        .and_then(|raw| serde_json::from_str::<VecDeque<Event>>(&raw).ok())
        .filter(|events| events.len() <= MAX_HISTORY)
    else {
        return (VecDeque::new(), true);
    };
    (events, false)
}

fn write_history(file: &Path, history: &VecDeque<Event>) -> io::Result<()> {
    let dir = file
        .parent()
        .ok_or_else(|| io::Error::other("missing state directory"))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(tmp.as_file_mut(), history)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(file)?;
    Ok(())
}

fn worker(rx: Receiver<Message>, file: &Path, dropped: &AtomicU64) {
    let (mut history, mut storage_failed) = read_history(file);
    let mut incomplete = storage_failed || history.len() == MAX_HISTORY;
    let mut dirty = false;
    let mut next_flush = Instant::now() + FLUSH;
    loop {
        match rx.recv_timeout(next_flush.saturating_duration_since(Instant::now())) {
            Ok(Message::Event(event)) => {
                let retain_since = now_ms() - 367 * DAY_MS;
                history.retain(|sample| sample.ended_ms >= retain_since);
                // shortcut: keep the most recent 8192 samples; aggregate on write if call volume outgrows this.
                if history.len() == MAX_HISTORY {
                    history.pop_front();
                    incomplete = true;
                }
                history.push_back(event);
                dirty = true;
            }
            Ok(Message::Overview(query, response)) => {
                let lost = dropped.load(Relaxed);
                let _ = response.send(summarize(
                    query,
                    &history,
                    incomplete || storage_failed,
                    lost,
                ));
            }
            #[cfg(test)]
            Ok(Message::Panic) => panic!("fixture worker panic"),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if dirty && !storage_failed {
                    let _ = write_history(file, &history);
                }
                return;
            }
        }
        let now = Instant::now();
        if now >= next_flush {
            if dirty && !storage_failed {
                storage_failed = write_history(file, &history).is_err();
                dirty = false;
            }
            next_flush = now + FLUSH;
        }
    }
}

fn summarize(query: Query, history: &VecDeque<Event>, incomplete: bool, dropped: u64) -> Overview {
    let last = query.day(query.end_ms - 1);
    let first = last - i64::from(query.year_days) + 1;
    let mut range = Range::default();
    let mut calls = BTreeMap::<_, usize>::new();
    for event in history {
        if event.ended_ms >= query.end_ms {
            continue;
        }
        if event.ended_ms >= query.start_ms {
            range.count(event.outcome);
        }
        let day = query.day(event.ended_ms);
        if day >= first && day <= last {
            *calls.entry(day).or_default() += 1;
        }
    }
    let daily_rollup = calls
        .into_iter()
        .filter_map(|(day, calls)| {
            let local_day = OffsetDateTime::from_unix_timestamp(day * 86_400)
                .ok()?
                .date()
                .to_string();
            Some(Day { local_day, calls })
        })
        .collect();
    Overview {
        degraded: incomplete || dropped != 0,
        dropped_events: dropped,
        usage_available: false,
        cost_available: false,
        range,
        daily_rollup,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query() -> Query {
        Query {
            start_ms: now_ms() - DAY_MS,
            end_ms: now_ms() + 60_000,
            tz_offset_minutes: 480,
            year_days: 366,
        }
    }

    #[tokio::test]
    async fn closed_and_full_queues_drop_without_affecting_the_caller() {
        let (telemetry, rx) = Telemetry::channel(1);
        telemetry.start_call().finish(true);
        telemetry.start_call().finish(false);
        assert!(telemetry.overview(query()).await.is_none());
        drop(rx);
        drop(telemetry.start_call());
        assert_eq!(telemetry.dropped.load(Relaxed), 2);
        assert!(telemetry.overview(query()).await.is_none());
    }

    #[tokio::test]
    async fn worker_panic_closes_only_the_edge() {
        let temp = tempfile::tempdir().unwrap();
        let telemetry = Telemetry::open(temp.path());
        telemetry.queue.try_send(Message::Panic).unwrap();
        assert!(telemetry.overview(query()).await.is_none());
        telemetry.start_call().finish(true);
        assert_eq!(telemetry.dropped.load(Relaxed), 1);
    }

    #[test]
    fn disk_failure_keeps_in_memory_counts_and_marks_them_degraded() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("state.json");
        let (telemetry, rx) = Telemetry::channel(8);
        let dropped = telemetry.dropped.clone();
        let started = file.clone();
        let thread = std::thread::spawn(move || worker(rx, &started, &dropped));
        telemetry.start_call().finish(true);
        let (tx, rx) = oneshot::channel();
        telemetry
            .queue
            .try_send(Message::Overview(query(), tx))
            .unwrap();
        assert!(!rx.blocking_recv().unwrap().degraded);
        std::fs::create_dir(&file).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            assert!(Instant::now() < deadline, "disk failure did not surface");
            let (tx, rx) = oneshot::channel();
            telemetry
                .queue
                .try_send(Message::Overview(query(), tx))
                .unwrap();
            let overview = rx.blocking_recv().unwrap();
            assert_eq!(overview.range.completed_calls, 1);
            if overview.degraded {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(telemetry);
        thread.join().unwrap();
        assert!(file.is_dir());
    }

    #[test]
    fn persisted_summary_keeps_range_and_year_separate_and_marks_missing_usage() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("state.json");
        let midnight = 1_767_225_600_000;
        let history = VecDeque::from([
            Event {
                ended_ms: midnight - DAY_MS,
                outcome: Outcome::Error,
            },
            Event {
                ended_ms: midnight,
                outcome: Outcome::Completed,
            },
            Event {
                ended_ms: midnight + 1,
                outcome: Outcome::Cancelled,
            },
            Event {
                ended_ms: midnight + 2,
                outcome: Outcome::Error,
            },
        ]);
        write_history(&file, &history).unwrap();
        let (restored, degraded) = read_history(&file);
        let query = Query {
            start_ms: midnight,
            end_ms: midnight + 2,
            tz_offset_minutes: 480,
            year_days: 366,
        };
        let overview = summarize(query, &restored, degraded, 0);
        assert!(!overview.degraded);
        assert_eq!(overview.range.total_calls, 2);
        assert_eq!(overview.range.completed_calls, 1);
        assert_eq!(overview.range.cancelled_calls, 1);
        assert_eq!(
            overview
                .daily_rollup
                .iter()
                .map(|day| day.calls)
                .sum::<usize>(),
            3
        );
        assert_eq!(overview.daily_rollup[1].local_day, "2026-01-01");
        assert!(!overview.usage_available && !overview.cost_available);
    }
}
