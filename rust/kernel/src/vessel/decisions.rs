//! Shared project decisions belong to the vessel database.
use std::path::Path;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Value, json};

use super::db;

pub(crate) fn initialize(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let db = db::open(path).map_err(|e| e.to_string())?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS vessel_project_decisions (
        id INTEGER PRIMARY KEY CHECK (id = 1), document TEXT NOT NULL
    )").map_err(|e| e.to_string())?;
    Ok(())
}

fn load(db: &Connection) -> Result<Value, String> {
    let doc: Option<String> = db.query_row(
        "SELECT document FROM vessel_project_decisions WHERE id = 1", [], |row| row.get(0),
    ).optional().map_err(|e| e.to_string())?;
    match doc {
        Some(text) => serde_json::from_str(&text).map_err(|e| e.to_string()),
        None => Ok(json!({"projects": {}})),
    }
}

pub(crate) fn read(path: &Path) -> Result<Value, String> {
    load(&db::open(path).map_err(|e| e.to_string())?)
}

pub(crate) fn update(path: &Path, edit: impl FnOnce(&mut Value) -> crate::py::Res<()>) -> crate::py::Res<Value> {
    let unavailable = |e: String| crate::py::Fail::other("VesselDb", e);
    let mut db = db::open(path).map_err(|e| unavailable(e.to_string()))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| unavailable(e.to_string()))?;
    let mut doc = load(&tx).map_err(unavailable)?;
    edit(&mut doc)?;
    tx.execute("INSERT INTO vessel_project_decisions (id, document) VALUES (1, ?1)
        ON CONFLICT(id) DO UPDATE SET document = excluded.document", [doc.to_string()])
        .map_err(|e| unavailable(e.to_string()))?;
    tx.commit().map_err(|e| unavailable(e.to_string()))?;
    Ok(doc)
}
