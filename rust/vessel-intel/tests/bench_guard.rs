use std::{fs, path::PathBuf, sync::{Barrier, mpsc}, thread, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

use vessel_intel::guard::{self, Verdict};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("vessel-guard-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Temp {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn guard_immediate_32_writers() {
    const WRITERS: usize = 32;
    const WRITES: usize = 20;
    let temp = Temp::new();
    let db = temp.0.join("fixture.db");
    guard::initialize(&db).unwrap();
    let keeper = rusqlite::Connection::open(&db).unwrap();
    let barrier = Barrier::new(WRITERS + 1);
    let (elapsed, storage_errors) = thread::scope(|scope| {
        let jobs: Vec<_> = (0..WRITERS).map(|writer| {
            let (db, barrier) = (&db, &barrier);
            scope.spawn(move || {
                let actor = format!("writer-{writer}");
                barrier.wait();
                let mut storage_errors = 0;
                for _ in 0..WRITES {
                    match guard::check_git_push(db, "fixture", &actor, Some("work"), "refs/heads/handback") {
                        Ok(decision) => assert_eq!(decision.verdict, Verdict::Allow, "{decision:?}"),
                        Err(vessel_intel::Error::Storage) => storage_errors += 1,
                        Err(error) => panic!("guard rejected the fixture: {error:?}"),
                    }
                }
                storage_errors
            })
        }).collect();
        let start = Instant::now();
        barrier.wait();
        let storage_errors = jobs.into_iter().map(|job| job.join().unwrap()).sum::<usize>();
        (start.elapsed(), storage_errors)
    });
    let (rows, actors): (u32, u32) = keeper.query_row(
        "SELECT count(*),count(DISTINCT actor) FROM call_audit WHERE verdict='allow'", [],
        |row| Ok((row.get(0)?, row.get(1)?))
    ).unwrap();
    let busy: i64 = keeper.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0)).unwrap();
    assert_eq!(busy, 0);
    assert_eq!(fs::metadata(db.with_extension("db-wal")).unwrap().len(), 0);
    println!("guard BEGIN IMMEDIATE: writers={WRITERS} committed={rows} storage_errors={storage_errors} false_positives=0 elapsed_ms={:.3} writes_s={:.2} wal_checkpoint_busy={busy}",
             elapsed.as_secs_f64() * 1000.0, rows as f64 / elapsed.as_secs_f64());
    assert_eq!(storage_errors, 0);
    assert_eq!(rows as usize, WRITERS * WRITES);
    assert_eq!(actors as usize, WRITERS);
}

#[test]
fn guard_recovers_from_a_verified_snapshot_after_database_corruption() {
    let temp = Temp::new();
    let db = temp.0.join("fixture.db");
    let backup = temp.0.join("backup.db");
    let allow = |path: &std::path::Path| {
        let decision = guard::check_git_push(path, "fixture", "writer", Some("work"), "refs/heads/handback").unwrap();
        assert_eq!(decision.verdict, Verdict::Allow);
    };
    guard::initialize(&db).unwrap();
    allow(&db);
    {
        let source = rusqlite::Connection::open(&db).unwrap();
        source.execute("VACUUM INTO ?1", [backup.to_str().unwrap()]).unwrap();
        let saved = rusqlite::Connection::open(&backup).unwrap();
        let integrity: String = saved.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(integrity, "ok");
    }
    let invalid = b"intentionally corrupted synthetic SQLite header";
    fs::write(&db, invalid).unwrap();
    assert!(guard::initialize(&db).is_err());
    assert!(guard::check_git_push(&db, "fixture", "writer", None, "refs/heads/handback").is_err());
    assert_eq!(fs::read(&db).unwrap(), invalid);
    fs::rename(&db, temp.0.join("fixture.broken")).unwrap();
    fs::copy(&backup, &db).unwrap();
    guard::initialize(&db).unwrap();
    allow(&db);
    let reopened = rusqlite::Connection::open(&db).unwrap();
    let rows: i64 = reopened.query_row("SELECT count(*) FROM call_audit", [], |row| row.get(0)).unwrap();
    assert_eq!(rows, 2);
    println!("guard corrupt fixture: refused startup and write, verified snapshot restored 1 event, then committed 1 new event");
}

#[test]
fn guard_waits_for_a_separate_sqlite_writer() {
    let temp = Temp::new();
    let db = temp.0.join("fixture.db");
    guard::initialize(&db).unwrap();
    let holder = rusqlite::Connection::open(&db).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Barrier::new(2);
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        let (started, db) = (&started, &db);
        scope.spawn(move || {
            started.wait();
            tx.send(guard::check_git_push(db, "fixture", "writer", None, "refs/heads/handback")).unwrap();
        });
        started.wait();
        let waited = rx.recv_timeout(Duration::from_millis(40));
        holder.execute_batch("ROLLBACK").unwrap();
        assert_eq!(waited, Err(mpsc::RecvTimeoutError::Timeout));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().verdict, Verdict::Allow);
    });
}
