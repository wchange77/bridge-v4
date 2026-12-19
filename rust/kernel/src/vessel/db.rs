use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior};

pub(super) fn open(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    Ok(db)
}

/// Commit a module's schema once. A late DDL error must not leave partial tables.
pub(super) fn initialize_schema(path: &Path, schema: &str) -> rusqlite::Result<()> {
    let mut db = open(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(schema)?;
    tx.commit()
}

#[cfg(test)]
mod startup_schema_tests {
    use super::*;
    use crate::vessel::{clean_auth, plugins, pod};
    use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    fn catalog(db: &Connection) -> Vec<(String, String)> {
        db.prepare("SELECT type, name FROM sqlite_schema ORDER BY type, name").unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap()
    }

    fn check(conflict: &str, first: &str, initialize: impl Fn(&Path) -> bool) {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("vessel-init-{}-{conflict}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let scratch = Fixture(dir);
        let path = scratch.0.join("existing.db");
        let original = {
            let db = open(&path).unwrap();
            db.execute_batch("CREATE TABLE prior(id INTEGER PRIMARY KEY, note TEXT);
                INSERT INTO prior VALUES (1, 'keep');
                PRAGMA user_version=21;").unwrap();
            // The second CREATE TABLE must fail after the first one succeeded.
            db.execute_batch(&format!("CREATE INDEX {conflict} ON prior(note)")).unwrap();
            catalog(&db)
        };
        assert!(!initialize(&path), "a conflicting index must fail the batch");
        {
            let db = open(&path).unwrap();
            assert_eq!(catalog(&db), original, "partial schema after failed initialization");
            db.execute_batch(&format!("DROP INDEX {conflict}")).unwrap();
        }
        let mut previous = None;
        for _ in 0..2 {
            assert!(initialize(&path));
            let db = open(&path).unwrap();
            let after = catalog(&db);
            for name in [first, conflict] {
                assert!(after.iter().any(|(kind, key)| kind == "table" && key == name));
            }
            if let Some(before) = previous { assert_eq!(before, after); }
            previous = Some(after);
            let text = |sql| db.query_row(sql, [], |row| row.get::<_, String>(0)).unwrap();
            assert_eq!(text("SELECT note FROM prior WHERE id = 1"), "keep");
            assert_eq!(text("PRAGMA quick_check"), "ok");
            assert_eq!(db.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0)).unwrap(), 21);
        }
    }

    #[test]
    fn task_receipts() {
        check("vessel_pod_receipts", "vessel_pod_tasks", |p| pod::initialize(p).is_ok());
    }

    #[test]
    fn file_authorizations() {
        check("vessel_clean_cards", "vessel_clean_devices", |p| clean_auth::initialize(p).is_ok());
    }

    #[test]
    fn plugin_dispatches() {
        check("vessel_plugin_dispatches", "vessel_plugins", |p| plugins::initialize(p).is_ok());
    }

    #[test]
    fn guard_reservations() {
        check("guard_enumeration", "call_audit", |p| vessel_intel::guard::initialize(p).is_ok());
    }

    #[test]
    fn intel_index() {
        check("kb_tree_terms", "kb_sections", |p| vessel_intel::Database::open(p).is_ok());
    }
}
