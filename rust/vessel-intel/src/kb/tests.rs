use super::*;
use super::search::PAGE_RANK;
use crate::{AccessConfig, Database, Outbound};
use std::{fs, path::PathBuf, time::Instant};

fn app(database: Database) -> App {
    app_with_outbound(database, Outbound::default())
}

fn app_with_outbound(database: Database, outbound: Outbound) -> App {
    let config: AccessConfig = serde_json::from_value(json!({
        "projects": {
            "alpha": {"public_engineering":true, "repos":["alpha-repo"]},
            "beta": {"public_engineering":true, "repos":["beta-repo"]}
        },
        "grants": {}, "tokens": []
    })).unwrap();
    App::new(database, config, outbound).unwrap()
}

struct Export(PathBuf);
impl Drop for Export { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

#[tokio::test]
async fn title_tree_ranks_over_5000_sections_and_replaces_postings() {
    let app = app(Database::memory().unwrap());
    let export = std::env::temp_dir().join(format!("vessel-kb-large-{}-{}", std::process::id(), crate::now_sql()));
    let _export = Export(export.clone());
    let guides = export.join("docs/knowledge");
    fs::create_dir_all(&guides).unwrap();
    for doc in 0..26 {
        let markdown = (0..200).map(|section| format!("# Routine title {doc}-{section}\nBasic note.\n"))
            .collect::<String>();
        fs::write(guides.join(format!("guide-{doc:02}.md")), markdown).unwrap();
    }
    assert_eq!(app.index_repository("alpha", "alpha-repo", &export).await.unwrap(), 26);
    let add = |project, path, text| app.index_markdown(project, path, text, &[]).unwrap();
    add("alpha", "zz-first.md", "# 排班簿\n## Basics\nOne note.");
    add("alpha", "zz-last.md", "# Operations\n## 排班簿\nOriginal leaf.");
    add("alpha", "zz-body.md", "# Generic\nBody text mentions 排班簿.");
    add("beta", "elsewhere.md", "# 排班簿\nAnother project's leaf.");
    let start = Instant::now();
    for _ in 0..100 {
        let hits = app.page_tree("alpha", "排班簿", 4, None).unwrap();
        let hits = hits["hits"].as_array().unwrap();
        assert_eq!(hits.iter().map(|row| row["path"].as_str().unwrap()).collect::<Vec<_>>(),
            ["zz-first.md", "zz-last.md", "zz-first.md"]);
        assert_eq!(hits[1]["excerpt"], "Original leaf.");
    }
    eprintln!("PageIndex 5204+ sections, 100 checked queries: {:?}", start.elapsed());
    add("alpha", "zz-last.md", "# Replacement\nNew note.");
    let hits = app.page_tree("alpha", "排班簿", 4, None).unwrap();
    assert!(hits["hits"].as_array().unwrap().iter().all(|row| row["path"] == "zz-first.md"));
    let listing = app.page_tree("alpha", "", 2, None).unwrap();
    assert_eq!(listing["hits"].as_array().unwrap().len(), 2);
    assert_eq!(listing["hits"][0]["path"], "alpha-repo/docs/knowledge/guide-00.md");
}

#[cfg(unix)]
#[tokio::test]
async fn repository_refresh_reuses_unchanged_documents() {
    let app = app(Database::memory().unwrap());
    let root = std::env::temp_dir().join(format!("vessel-kb-delta-{}", std::process::id()));
    let _guard = Export(root.clone());
    let guides = root.join("docs/knowledge");
    fs::create_dir_all(&guides).unwrap();
    for index in 0..25 {
        fs::write(guides.join(format!("notes-{index:02}.md")), "# Topic\nCommon details.").unwrap();
    }
    assert_eq!(app.index_repository("alpha", "alpha-repo", &root).await.unwrap(), 25);
    app.0.database.lock().unwrap().execute_batch("CREATE TABLE observed_kb_writes(path TEXT);
        CREATE TRIGGER observed_kb_refresh AFTER INSERT ON kb_sections BEGIN
            INSERT INTO observed_kb_writes VALUES (new.path);
        END;").unwrap();
    fs::write(guides.join("notes-13.md"), "# 白名单\nAn updated fixture.").unwrap();
    assert_eq!(app.index_repository("alpha", "alpha-repo", &root).await.unwrap(), 25);
    assert_eq!(app.index_repository("alpha", "alpha-repo", &root).await.unwrap(), 25);
    let observed: String = app.0.database.lock().unwrap().query_row(
        "SELECT group_concat(path,',') FROM observed_kb_writes", [], |row| row.get(0)).unwrap();
    assert_eq!(observed, "alpha-repo/docs/knowledge/notes-13.md");
    let result = app.page_tree("alpha", "白名单", 1, None).unwrap();
    assert_eq!(result["hits"][0]["excerpt"], "An updated fixture.");
}

#[tokio::test]
async fn exact_mixed_titles_beat_generic_matches_and_keep_stable_order() {
    let app = app(Database::memory().unwrap());
    let query = "topic77 容量治理";
    app.index_markdown("alpha", "noise.md", "# topic76 容量治理\nGeneric.", &[]).unwrap();
    for path in ["z.md", "a.md"] {
        app.index_markdown("alpha", path, "# topic77 容量治理\nDetailed.", &[]).unwrap();
    }
    let baseline = app.search_kb("alpha", query, 2, None).await.unwrap();
    assert_eq!(baseline["hits"][0]["path"], "a.md");
    assert_eq!(baseline["hits"][1]["path"], "z.md");
    let page = app.page_tree("alpha", query, 2, None).unwrap();
    assert_eq!(page["hits"], baseline["hits"]);
    app.index_markdown("alpha", "a.md", "# topic77 容量治理\nDetailed.", &[]).unwrap();
    assert_eq!(app.search_kb("alpha", query, 2, None).await.unwrap().to_string(), baseline.to_string());
}

#[tokio::test]
async fn repository_refresh_keeps_a_concurrent_first_write_to_the_same_path() {
    use axum::{Json, Router, routing::post};
    use std::{sync::Arc, time::Duration};
    use tokio::{net::TcpListener, sync::Notify, time::timeout};

    let root = Export(std::env::temp_dir().join(format!("vessel-kb-overlap-{}", std::process::id())));
    let docs = root.0.join("docs/knowledge");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("guide.md"), "# Topic\nRepository snapshot.").unwrap();
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
    let mock = Router::new().route("/v1/embeddings", post({
        let (started, resume) = (started.clone(), resume.clone());
        move || {
            let (started, resume) = (started.clone(), resume.clone());
            async move {
                started.notify_one();
                resume.notified().await;
                Json(json!({"data":[{"index":0,"embedding":[1.0,0.0]}]}))
            }
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let outbound = Outbound::default().with_embeddings(&endpoint, "fixture").unwrap();
    let app = app_with_outbound(Database::memory().unwrap(), outbound);
    let (result, ()) = tokio::join!(app.index_repository("alpha", "alpha-repo", &root.0), async {
        timeout(Duration::from_secs(3), started.notified()).await.unwrap();
        app.index_markdown("alpha", "alpha-repo/docs/knowledge/guide.md", "# Topic\nManual update.", &[]).unwrap();
        resume.notify_one();
    });
    server.abort();
    assert_eq!(result, Err(Error::Conflict));
    assert_eq!(app.page_tree("alpha", "Topic", 1, None).unwrap()["hits"][0]["excerpt"], "Manual update.");
}

#[test]
fn title_index_repairs_partial_postings_and_discards_orphans() {
    let app = app(Database::memory().unwrap());
    app.index_markdown("alpha", "archive.md", "# Legacy topic\nGuide", &[]).unwrap();
    let mut db = app.0.database.lock().unwrap();
    db.execute_batch("DELETE FROM kb_tree_terms WHERE term='';
        INSERT INTO kb_tree_terms VALUES (9223372036854775807,'alpha','',0);").unwrap();
    migrate_page_index(&mut db).unwrap();
    let postings: u32 = db.query_row("SELECT count(*) FROM kb_tree_terms WHERE term IN ('','legacy','topic')
        AND section_id=(SELECT id FROM kb_sections WHERE path='archive.md')", [], |row| row.get(0)).unwrap();
    assert_eq!(postings, 3);
    let orphan: u32 = db.query_row("SELECT count(*) FROM kb_tree_terms WHERE section_id=9223372036854775807",
        [], |row| row.get(0)).unwrap();
    assert_eq!(orphan, 0);
    // Non-sentinel orphan rows without a sentinel must also trigger cleanup.
    db.execute("INSERT INTO kb_tree_terms VALUES (9223372036854775806,'alpha','stale',1)", []).unwrap();
    migrate_page_index(&mut db).unwrap();
    let non_sentinel: u32 = db.query_row("SELECT count(*) FROM kb_tree_terms WHERE section_id=9223372036854775806",
        [], |row| row.get(0)).unwrap();
    assert_eq!(non_sentinel, 0);
}

#[test]
fn title_index_backfills_old_rows_and_follows_project_renames() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE kb_sections (
        id INTEGER PRIMARY KEY, project_id TEXT NOT NULL, path TEXT NOT NULL,
        ordinal INTEGER NOT NULL, trail TEXT NOT NULL, body TEXT NOT NULL, vector TEXT,
        UNIQUE(project_id,path,ordinal)
    ); INSERT INTO kb_sections VALUES (1,'alpha','archive.md',0,'[\"Legacy topic\"]','Guide',NULL);").unwrap();
    let app = app(Database::init(conn).unwrap());
    let query = |project| app.page_tree(project, "legacy", 1, None).unwrap()["hits"].clone();
    assert_eq!(query("alpha")[0]["path"], "archive.md");
    assert_eq!(query("beta"), json!([]));
    {
        let db = app.0.database.lock().unwrap();
        db.execute("UPDATE kb_sections SET project_id='beta' WHERE id=1", []).unwrap();
        let plan = db.prepare(&format!("EXPLAIN QUERY PLAN {PAGE_RANK}")).unwrap()
            .query_map(params!["beta", "[\"legacy\"]"], |r| r.get::<_, String>(3)).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert!(plan.iter().any(|step| step.contains("kb_tree_lookup")), "{plan:?}");
    }
    assert_eq!(query("alpha"), json!([]));
    assert_eq!(query("beta")[0]["path"], "archive.md");
}
