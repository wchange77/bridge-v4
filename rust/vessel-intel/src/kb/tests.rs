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

/// 假的项目仓库：现在 docs/knowledge 是哪棵树、里面有什么，取了几次正文。
struct Repo {
    state: std::sync::Mutex<Option<(String, Option<String>, Vec<(String, String)>)>>,
    reads: std::sync::atomic::AtomicUsize,
}

impl Repo {
    fn set(&self, repo: &str, tree: Option<&str>, docs: &[(&str, &str)]) {
        *self.state.lock().unwrap() = Some((
            repo.into(),
            tree.map(str::to_owned),
            docs.iter().map(|(path, text)| ((*path).into(), (*text).into())).collect(),
        ));
    }

    fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl KnowledgeSource for Repo {
    fn knowledge_tree(&self, _: &str) -> Option<(String, Option<String>)> {
        self.state.lock().unwrap().as_ref().map(|(repo, tree, _)| (repo.clone(), tree.clone()))
    }

    fn knowledge_documents(&self, _: &str, tree: &str) -> Result<Vec<(String, String)>> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let state = self.state.lock().unwrap();
        let (_, current, docs) = state.as_ref().ok_or(Error::Unavailable)?;
        if current.as_deref() != Some(tree) {
            return Err(Error::Conflict);
        }
        Ok(docs.clone())
    }
}

fn paths(app: &App) -> Vec<String> {
    app.kb_documents("alpha").unwrap()["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| doc["path"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_index_follows_docs_knowledge_on_the_default_branch() {
    let repo = std::sync::Arc::new(Repo { state: Default::default(), reads: Default::default() });
    let app = app(Database::memory().unwrap()).with_knowledge_source(repo.clone()).unwrap();
    app.index_markdown("alpha", "docs/manual.md", "# Manual\nHand written note.", &[]).unwrap();

    // 第一次查知识：按仓库建索引。
    repo.set("alpha-repo", Some("t1"), &[
        ("setup.md", "# 安装\n先装 Node。\n## 端口\n用 18795。"),
        ("team/review.md", "# 审查\n两个人看。"),
    ]);
    let found = app.search_kb("alpha", "端口", 5, None).await.unwrap();
    assert_eq!(found["hits"][0]["path"], "alpha-repo/docs/knowledge/setup.md");
    assert_eq!(paths(&app), [
        "alpha-repo/docs/knowledge/setup.md",
        "alpha-repo/docs/knowledge/team/review.md",
        "docs/manual.md",
    ]);
    assert_eq!(repo.reads(), 1);

    // 树没变：不再去读正文。
    app.follow_repository("alpha").await;
    assert_eq!(repo.reads(), 1);

    // 树变了：改的重建、删的去掉、新的加上；不合规的单个文件跳过，不挡别的。
    let ids = |app: &App| -> Vec<i64> {
        let db = app.0.database.lock().unwrap();
        let mut select = db.prepare("SELECT id FROM kb_sections WHERE path=?1 ORDER BY ordinal").unwrap();
        select.query_map(["alpha-repo/docs/knowledge/team/review.md"], |row| row.get(0)).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap()
    };
    let kept = ids(&app);
    let big = "x".repeat(MAX_DOCUMENT + 1);
    repo.set("alpha-repo", Some("t2"), &[
        ("team/review.md", "# 审查\n两个人看。"),
        ("release.md", "# 发版\n周五不发。"),
        ("../escape.md", "# Escape\nno"),
        (".hidden.md", "# Hidden\nno"),
        ("notes.txt", "not markdown"),
        ("big.md", &big),
        ("keys.md", "# Keys\napi_key = abcdefghijklmnop"),
    ]);
    app.follow_repository("alpha").await;
    assert_eq!(paths(&app), [
        "alpha-repo/docs/knowledge/release.md",
        "alpha-repo/docs/knowledge/team/review.md",
        "docs/manual.md",
    ]);
    assert_eq!(ids(&app), kept, "没变的文件不重建");
    assert_eq!(repo.reads(), 2);

    // 别的仓库、读不到仓库：照用旧索引。
    repo.set("other-repo", Some("t3"), &[("x.md", "# X\ny")]);
    app.follow_repository("alpha").await;
    *repo.state.lock().unwrap() = None;
    app.follow_repository("alpha").await;
    assert_eq!(paths(&app).len(), 3);
    assert_eq!(repo.reads(), 2);

    // 仓库里没有 docs/knowledge 了：这部分索引清掉，手写的留着。
    repo.set("alpha-repo", None, &[]);
    app.follow_repository("alpha").await;
    assert_eq!(paths(&app), ["docs/manual.md"]);
}

#[test]
fn a_page_reads_back_in_order_and_long_sections_go_to_recall() {
    let app = app(Database::memory().unwrap());
    let long = "很长的一段。".repeat(400);
    app.index_markdown(
        "alpha",
        "docs/guide.md",
        &format!("# 指南\n开头。\n## 第二节\n{long}\n## 第三节\n结尾。"),
        &[],
    )
    .unwrap();
    app.index_markdown("alpha", "docs/a.md", "No heading here.", &[]).unwrap();
    let page = app.read_kb_page("alpha", "docs/guide.md", Some("wk-20261204-0100-abcd")).unwrap();
    assert_eq!(page["withheld"], 0);
    let sections = page["sections"].as_array().unwrap();
    assert!(sections.len() >= 3, "{page}");
    assert_eq!(sections[0]["trail"], json!(["指南"]));
    assert_eq!(sections[0]["excerpt"], "开头。");
    assert_eq!(sections[1]["trail"], json!(["指南", "第二节"]));
    assert_eq!(sections[1]["spilled"], true);
    assert!(sections[1]["recall_id"].as_str().is_some());
    let last = sections.last().unwrap();
    assert_eq!((&last["trail"], &last["excerpt"]), (&json!(["指南", "第三节"]), &json!("结尾。")));
    for bad in ["docs/missing.md", "docs/../x.md", "/docs/guide.md", "docs/guide.txt", ".git/config.md"] {
        assert!(app.read_kb_page("alpha", bad, None).is_err(), "{bad}");
    }
    assert!(matches!(app.read_kb_page("beta", "docs/guide.md", None), Err(Error::NotFound)));
    let docs = app.kb_documents("alpha").unwrap();
    assert_eq!(docs["documents"], json!([
        {"path":"docs/a.md","title":"","sections":1},
        {"path":"docs/guide.md","title":"指南","sections":sections.len()},
    ]));
    assert_eq!(docs["truncated"], false);
}

#[tokio::test]
async fn concurrent_follow_re_reads_tree_inside_lock_without_overwriting_newer_index() {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};
    use tokio::sync::Notify;

    struct VersionedRepo {
        current: Mutex<Option<String>>,
        snapshots: BTreeMap<String, Vec<(String, String)>>,
        probed: Notify,
        t1_reads: AtomicUsize,
    }

    impl KnowledgeSource for VersionedRepo {
        fn knowledge_tree(&self, _: &str) -> Option<(String, Option<String>)> {
            let tree = self.current.lock().unwrap().clone();
            self.probed.notify_one();
            Some(("alpha-repo".into(), tree))
        }

        fn knowledge_documents(&self, _: &str, tree: &str) -> Result<Vec<(String, String)>> {
            if tree == "t1" {
                self.t1_reads.fetch_add(1, Ordering::SeqCst);
            }
            self.snapshots.get(tree).cloned().ok_or(Error::NotFound)
        }
    }

    let mut snapshots = BTreeMap::new();
    snapshots.insert("t1".into(), vec![("v1.md".into(), "# V1\nstale".into())]);
    snapshots.insert("t2".into(), vec![("v2.md".into(), "# V2\nnewer".into())]);
    let repo = Arc::new(VersionedRepo {
        current: Mutex::new(Some("t1".into())),
        snapshots,
        probed: Notify::new(),
        t1_reads: AtomicUsize::new(0),
    });
    let app = app(Database::memory().unwrap()).with_knowledge_source(repo.clone()).unwrap();

    // 占住项目 kb_follow 锁：模拟另一个并发请求正在把更新的 t2 写进索引。
    let alpha_lock = app.kb_follow_lock("alpha");
    let hold = alpha_lock.lock().await;
    let waiter = {
        let app = app.clone();
        tokio::spawn(async move {
            app.follow_repository("alpha").await;
        })
    };
    // 等慢请求在锁外读完旧树 t1，再切换仓库到 t2 并写入 t2 索引。
    repo.probed.notified().await;
    *repo.current.lock().unwrap() = Some("t2".into());
    let policy = app.import_policy("alpha").unwrap();
    let key_t2 = format!("t2:{policy}");
    app.index_markdown("alpha", "alpha-repo/docs/knowledge/v2.md", "# V2\nnewer", &[]).unwrap();
    app.0.database.lock().unwrap().execute(
        "INSERT INTO kb_git_sources(project_id,repo,tree) VALUES ('alpha','alpha-repo',?1)",
        [&key_t2],
    ).unwrap();
    drop(hold);
    waiter.await.unwrap();

    // 慢请求拿锁后重读到 t2，直接跳过：既不读旧树 t1，也不把 t2 覆写回 v1。
    assert_eq!(repo.t1_reads.load(Ordering::SeqCst), 0);
    assert_eq!(paths(&app), ["alpha-repo/docs/knowledge/v2.md"]);
    let recorded: String = app.0.database.lock().unwrap()
        .query_row("SELECT tree FROM kb_git_sources WHERE project_id='alpha' AND repo='alpha-repo'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(recorded, key_t2);
}

#[tokio::test]
async fn hybrid_code_tokenizer_matches_camel_acronym_separators_and_mixed_cjk() {
    let app = app(Database::memory().unwrap());
    app.index_markdown("alpha", "camel.md", "# BundleHandover\nHandles incremental pack sync.", &[]).unwrap();
    app.index_markdown("alpha", "acronym.md", "# HTTPSServer\nServes TLS transport.", &[]).unwrap();
    app.index_markdown("alpha", "snake.md", "# bundle_handover\nSnake case module.", &[]).unwrap();
    app.index_markdown("alpha", "kebab.md", "# bundle-handover\nKebab case module.", &[]).unwrap();
    app.index_markdown("alpha", "mixed.md", "# 排查BundleHandover超时\n中文和驼峰混排文档。", &[]).unwrap();

    // Unit-level tokenization checks (preserve simple word exactness + split code tokens).
    assert_eq!(terms("Legacy topic"), vec!["legacy", "topic"]);
    let bh = terms("BundleHandover");
    assert!(bh.contains(&"bundlehandover".to_owned()) && bh.contains(&"bundle".to_owned()) && bh.contains(&"handover".to_owned()));
    let hs = terms("HTTPSServer");
    assert!(hs.contains(&"httpsserver".to_owned()) && hs.contains(&"https".to_owned()) && hs.contains(&"server".to_owned()));
    let sn = terms("bundle_handover");
    assert!(sn.contains(&"bundle_handover".to_owned()) && sn.contains(&"bundlehandover".to_owned()) && sn.contains(&"bundle".to_owned()) && sn.contains(&"handover".to_owned()));

    // "handover" hits BundleHandover, bundle_handover, bundle-handover, and mixed CJK/camel doc.
    let res = app.search_kb("alpha", "handover", 10, None).await.unwrap();
    let hit_paths: Vec<&str> = res["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert!(hit_paths.contains(&"camel.md"), "missing camel.md: {hit_paths:?}");
    assert!(hit_paths.contains(&"snake.md"), "missing snake.md: {hit_paths:?}");
    assert!(hit_paths.contains(&"kebab.md"), "missing kebab.md: {hit_paths:?}");
    assert!(hit_paths.contains(&"mixed.md"), "missing mixed.md: {hit_paths:?}");

    // "https" and "server" both hit HTTPSServer.
    let https_hits = app.search_kb("alpha", "https", 5, None).await.unwrap();
    assert_eq!(https_hits["hits"][0]["path"], "acronym.md");
    let server_hits = app.search_kb("alpha", "server", 5, None).await.unwrap();
    assert_eq!(server_hits["hits"][0]["path"], "acronym.md");

    // "bundlehandover" hits snake_case, kebab-case, and PascalCase alike.
    let flat_hits = app.search_kb("alpha", "bundlehandover", 10, None).await.unwrap();
    let flat_paths: Vec<&str> = flat_hits["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert!(flat_paths.contains(&"camel.md"));
    assert!(flat_paths.contains(&"snake.md"));
    assert!(flat_paths.contains(&"kebab.md"));

    // Mixed CJK + CamelCase query hits mixed.md.
    let mixed_hits = app.search_kb("alpha", "排查 handover 超时", 5, None).await.unwrap();
    assert_eq!(mixed_hits["hits"][0]["path"], "mixed.md");
}

#[tokio::test]
async fn long_queries_over_four_terms_use_or_recall_and_block_fts5_injection() {
    let app = app(Database::memory().unwrap());
    let long_filler = "neutral filler words ".repeat(40);

    // Boundary test for <= 4 terms (AND first when filling limit) vs > 4 terms (direct OR):
    // 1. <= 4 terms ("canary rollback telemetry quota", limit = 1):
    //    exact_4.md matches all 4 terms once in a long body (so AND fills limit = 1).
    //    dense_3.md repeats 3 terms in heading + body (much higher BM25 under OR, lacks "quota").
    //    Extra docs containing "quota" keep "quota" IDF low so under OR dense_3.md would outrank exact_4.md.
    app.index_markdown(
        "alpha",
        "exact_4.md",
        &format!("# Notes\n{long_filler} canary rollback telemetry quota"),
        &[],
    )
    .unwrap();
    app.index_markdown(
        "alpha",
        "dense_3.md",
        "# canary rollback telemetry\ncanary rollback telemetry canary rollback telemetry",
        &[],
    )
    .unwrap();
    for i in 0..4 {
        app.index_markdown("alpha", &format!("quota_bg_{i}.md"), "# Misc\nquota", &[])
            .unwrap();
    }
    // Sanity check: for 3-term query (no "quota"), dense_3.md outranks exact_4.md by BM25.
    let three_res = app
        .search_kb("alpha", "canary rollback telemetry", 1, None)
        .await
        .unwrap();
    assert_eq!(three_res["hits"][0]["path"], "dense_3.md");
    // At exact 4-term boundary (<= 4) with limit = 1: AND fills limit with exact_4.md and excludes dense_3.md!
    let four_res = app
        .search_kb("alpha", "canary rollback telemetry quota", 1, None)
        .await
        .unwrap();
    let four_paths: Vec<&str> = four_res["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert_eq!(four_paths, vec!["exact_4.md"]);

    // 2. > 4 terms ("amber cedar flint quartz maple", limit = 1):
    //    exact_5.md matches all 5 terms (so AND WOULD fill limit = 1 if AND ran!).
    //    dense_4.md repeats 4 terms in heading + body (lacks "maple"), and background "maple" docs
    //    keep "maple" IDF low so under direct OR dense_4.md beats exact_5.md!
    app.index_markdown(
        "alpha",
        "exact_5.md",
        &format!("# Notes\n{long_filler} amber cedar flint quartz maple"),
        &[],
    )
    .unwrap();
    app.index_markdown(
        "alpha",
        "dense_4.md",
        "# amber cedar flint quartz\namber cedar flint quartz amber cedar flint quartz",
        &[],
    )
    .unwrap();
    for i in 0..4 {
        app.index_markdown("alpha", &format!("maple_bg_{i}.md"), "# Misc\nmaple", &[])
            .unwrap();
    }
    // At 5 terms (> 4) with limit = 1: skips AND straight to OR, so dense_4.md wins hits[0]!
    let five_res = app
        .search_kb("alpha", "amber cedar flint quartz maple", 1, None)
        .await
        .unwrap();
    let five_paths: Vec<&str> = five_res["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert_eq!(five_paths, vec!["dense_4.md"]);

    // With limit = 2, OR recalls both dense_4.md and exact_5.md.
    let five_both = app
        .search_kb("alpha", "amber cedar flint quartz maple", 2, None)
        .await
        .unwrap();
    let both_paths: Vec<&str> = five_both["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert_eq!(both_paths, vec!["dense_4.md", "exact_5.md"]);

    // FTS5 special operators & syntax characters must never raise SQL/FTS errors.
    for tricky in [
        "\"canary\" * NEAR/3 (OR NOT) rollback",
        "NOT (canary OR rollback) * \"unclosed",
        "title:canary^2 NEAR(rollback, 5)",
        "\"\"\"((()))*** NEAR OR NOT AND canary",
    ] {
        let out = app.search_kb("alpha", tricky, 5, None).await.unwrap();
        assert!(out["hits"].as_array().is_some(), "query failed: {tricky}");
    }
}

#[tokio::test]
async fn legacy_kb_upgrade_and_downgrade_write_rebuild_fts_and_tree_while_preserving_vectors() {
    use axum::{Json, Router, http::StatusCode, routing::post};
    use rusqlite::{Connection, params};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use tokio::net::TcpListener;

    // Exclusive unique temp dir (never deletes a pre-existing directory before create_dir).
    static NONCE: AtomicUsize = AtomicUsize::new(1);
    let unique = format!(
        "bridge-kb-upgrade-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NONCE.fetch_add(1, Ordering::Relaxed)
    );
    let tmp = std::env::temp_dir().join(unique);
    std::fs::create_dir(&tmp).unwrap();
    let _cleanup = Export(tmp.clone());
    let db_path = tmp.join("legacy.db");

    // 1. Seed a legacy pre-v2 database directly: kb_sections stores BundleHandover WITH a valid
    //    embedding vector, while kb_fts and kb_tree_terms only hold legacy unsplit "bundlehandover".
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(include_str!("../schema.sql")).unwrap();
        conn.execute(
            "INSERT INTO kb_sections(id,project_id,path,ordinal,trail,body,vector) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                1i64,
                "alpha",
                "legacy.md",
                0i64,
                r#"["BundleHandover"]"#,
                "Tracks BundleHandover state transitions.",
                "[0.6,0.8]"
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO kb_fts(rowid,headings,body,scope) VALUES (?1,?2,?3,?4)",
            params![
                1i64,
                "legacy md bundlehandover",
                "tracks bundlehandover state transitions",
                crate::acl::digest("alpha")
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO kb_tree_terms(section_id,project_id,term,weight) VALUES (1,'alpha','',0),(1,'alpha','bundlehandover',3)",
            [],
        )
        .unwrap();
    }

    // 2. First v2 upgrade rebuilds BOTH kb_fts and kb_tree_terms AND preserves stored vector!
    {
        let upgraded = app(Database::open(&db_path).unwrap());
        let fts_hits = upgraded.search_kb("alpha", "handover", 5, None).await.unwrap();
        assert_eq!(fts_hits["hits"][0]["path"], "legacy.md");
        let tree_hits = upgraded.page_tree("alpha", "handover", 5, None).unwrap();
        assert_eq!(tree_hits["hits"][0]["path"], "legacy.md");
        let stored_vec: Option<String> = upgraded
            .0
            .database
            .lock()
            .unwrap()
            .query_row("SELECT vector FROM kb_sections WHERE id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored_vec.as_deref(), Some("[0.6,0.8]"));
    }

    // 3. Simulate a temporary downgrade to an older v1 binary that writes a new document
    //    (inserting only `term=''` without the per-section v2 sentinel).
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO kb_sections(id,project_id,path,ordinal,trail,body,vector) VALUES (?1,?2,?3,?4,?5,?6,NULL)",
            params![
                2i64,
                "alpha",
                "downgrade_doc.md",
                0i64,
                r#"["ReviewBaseline"]"#,
                "Added while downgraded: ReviewBaseline engine."
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO kb_fts(rowid,headings,body,scope) VALUES (?1,?2,?3,?4)",
            params![
                2i64,
                "downgrade doc md reviewbaseline",
                "added while downgraded reviewbaseline engine",
                crate::acl::digest("alpha")
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO kb_tree_terms(section_id,project_id,term,weight) VALUES (2,'alpha','',0),(2,'alpha','reviewbaseline',3)",
            [],
        )
        .unwrap();
    }

    // 4. Re-upgrading to v2 detects the missing per-section sentinel on id=2 and rebuilds BOTH indexes.
    {
        let reupgraded = app(Database::open(&db_path).unwrap());
        let fts_hits = reupgraded.search_kb("alpha", "baseline", 5, None).await.unwrap();
        assert_eq!(fts_hits["hits"][0]["path"], "downgrade_doc.md");
        let tree_hits = reupgraded.page_tree("alpha", "baseline", 5, None).unwrap();
        assert_eq!(tree_hits["hits"][0]["path"], "downgrade_doc.md");
    }

    // 5. Git follow + embedding outage test: unchanged followed doc keeps vectors, and a new doc
    //    followed while embeddings are offline is retried & embedded once embeddings come back!
    let online = Arc::new(AtomicBool::new(true));
    let embed_calls = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/embeddings", listener.local_addr().unwrap());
    let mock = Router::new().route(
        "/v1/embeddings",
        post({
            let (online, embed_calls) = (online.clone(), embed_calls.clone());
            move || {
                let (online, embed_calls) = (online.clone(), embed_calls.clone());
                async move {
                    embed_calls.fetch_add(1, Ordering::Relaxed);
                    if !online.load(Ordering::Relaxed) {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"error": "offline"})));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({"data": [{"index": 0, "embedding": [0.25, 0.75]}]})),
                    )
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let repo = Arc::new(Repo {
        state: std::sync::Mutex::new(None),
        reads: AtomicUsize::new(0),
    });
    repo.set(
        "alpha-repo",
        Some("tree-1"),
        &[("stable.md", "# StableGuide\nAlways embedded.")],
    );
    let follow_db = tmp.join("follow.db");
    let outbound = Outbound::default().with_embeddings(&endpoint, "fixture").unwrap();
    let follow_app = app_with_outbound(Database::open(&follow_db).unwrap(), outbound)
        .with_knowledge_source(repo.clone())
        .unwrap();

    // Initial follow while online populates embedding vector for stable.md.
    let _ = follow_app.search_kb("alpha", "stable", 5, None).await.unwrap();
    let vec_before: Option<String> = follow_app
        .0
        .database
        .lock()
        .unwrap()
        .query_row(
            "SELECT vector FROM kb_sections WHERE path='alpha-repo/docs/knowledge/stable.md'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(vec_before.is_some());

    // Embedding endpoint goes offline while a second file arrives in tree-2.
    online.store(false, Ordering::Relaxed);
    repo.set(
        "alpha-repo",
        Some("tree-2"),
        &[
            ("stable.md", "# StableGuide\nAlways embedded."),
            ("added.md", "# AddedGuide\nArrived during outage."),
        ],
    );
    let _ = follow_app.search_kb("alpha", "added", 5, None).await.unwrap();
    let (stable_vec, added_vec_offline): (Option<String>, Option<String>) = {
        let db = follow_app.0.database.lock().unwrap();
        let s = db
            .query_row(
                "SELECT vector FROM kb_sections WHERE path='alpha-repo/docs/knowledge/stable.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let a = db
            .query_row(
                "SELECT vector FROM kb_sections WHERE path='alpha-repo/docs/knowledge/added.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (s, a)
    };
    assert_eq!(stable_vec, vec_before, "unchanged doc must keep its stored vector");
    assert!(added_vec_offline.is_none());

    // Embedding endpoint comes back online and backoff expires: tree-2 carries `:pending_vec`,
    // so next search triggers background backfill of added.md's vector without blocking foreground!
    online.store(true, Ordering::Relaxed);
    follow_app.reset_embed_backoff();
    let _ = follow_app.search_kb("alpha", "added", 5, None).await.unwrap();
    let mut added_vec_online: Option<String> = None;
    for _ in 0..80 {
        added_vec_online = follow_app
            .0
            .database
            .lock()
            .unwrap()
            .query_row(
                "SELECT vector FROM kb_sections WHERE path='alpha-repo/docs/knowledge/added.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if added_vec_online.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(added_vec_online.is_some(), "vector must be backfilled once endpoint is back");

    server.abort();
}

#[tokio::test]
async fn kb_follow_old_to_offline_new_to_old_revert_resyncs_and_per_section_model_reuse_is_exact() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    static DIR_SEQ: AtomicUsize = AtomicUsize::new(1);
    let tmp = std::env::temp_dir().join(format!(
        "vessel-kb-r4-revert-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        DIR_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&tmp).unwrap();
    let _guard = Export(tmp.clone());
    let db_path = tmp.join("revert.db");

    struct SwitchSource {
        state: Mutex<(String, Option<String>, Vec<(String, String)>)>,
    }
    impl KnowledgeSource for SwitchSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            let guard = self.state.lock().unwrap();
            (project == "alpha").then(|| (guard.0.clone(), guard.1.clone()))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(self.state.lock().unwrap().2.clone())
        }
    }

    let online = Arc::new(AtomicBool::new(true));
    let online_srv = online.clone();
    let embed_app = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<serde_json::Value>| {
            let online = online_srv.clone();
            async move {
                if !online.load(Ordering::Relaxed) {
                    return (StatusCode::SERVICE_UNAVAILABLE, AxumJson(json!({"error":"offline"})));
                }
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                let data: Vec<_> = inputs
                    .iter()
                    .enumerate()
                    .map(|(i, val)| {
                        let s = val.as_str().unwrap_or("");
                        let tag = (s.len() as f32) / 100.0;
                        json!({"index": i, "embedding": [1.0, tag, 0.25]})
                    })
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, embed_app).await;
    });

    let src = Arc::new(SwitchSource {
        state: Mutex::new((
            "alpha-repo".into(),
            Some("tree-1".into()),
            vec![
                (
                    "keep.md".into(),
                    "# Top\nIntro.\n\n## SubA\nBody one.\n\n## SubB\nBody two.\n".into(),
                ),
                ("old_only.md".into(), "# OldDoc\nOriginal tree-1 content.".into()),
            ],
        )),
    });
    let out_v1 = Outbound::default().with_embeddings(&endpoint, "model-v1").unwrap();
    let app_v1 = app_with_outbound(Database::open(&db_path).unwrap(), out_v1)
        .with_knowledge_source(src.clone())
        .unwrap();

    // 1. Sync tree-1 online: both docs indexed + embedded with model-v1.
    let _ = app_v1.search_kb("alpha", "Original", 5, None).await.unwrap();
    let old_keep_vecs: Vec<(String, Option<String>)> = {
        let conn = app_v1.0.database.lock().unwrap();
        let mut st = conn
            .prepare("SELECT trail, vector FROM kb_sections WHERE path='alpha-repo/docs/knowledge/keep.md' ORDER BY ordinal")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(old_keep_vecs.len(), 3);
    assert!(old_keep_vecs.iter().all(|(_, v)| v.is_some()));

    // 2. Embedding goes offline. Switch to tree-2:
    //    - old_only.md is DELETED
    //    - new_only.md is ADDED
    //    - keep.md changes sibling heading ## SubA -> ## SubARenamed (same body) while # Top & ## SubB stay untouched!
    online.store(false, Ordering::Relaxed);
    *src.state.lock().unwrap() = (
        "alpha-repo".into(),
        Some("tree-2".into()),
        vec![
            (
                "keep.md".into(),
                "# Top\nIntro.\n\n## SubARenamed\nBody one.\n\n## SubB\nBody two.\n".into(),
            ),
            ("new_only.md".into(), "# NewDoc\nTemporary tree-2 content.".into()),
        ],
    );
    let _ = app_v1.search_kb("alpha", "Temporary", 5, None).await.unwrap();

    let keep_after_t2: Vec<Option<String>> = {
        let conn = app_v1.0.database.lock().unwrap();
        let mut st = conn
            .prepare("SELECT vector FROM kb_sections WHERE path='alpha-repo/docs/knowledge/keep.md' ORDER BY ordinal")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert_eq!(keep_after_t2.len(), 3);
    assert_eq!(
        keep_after_t2[0], old_keep_vecs[0].1,
        "unchanged top section MUST preserve its valid vector"
    );
    assert!(
        keep_after_t2[1].is_none(),
        "renamed heading section MUST NOT reuse stale vector"
    );
    assert_eq!(
        keep_after_t2[2], old_keep_vecs[2].1,
        "unchanged sibling section MUST preserve its valid vector"
    );
    assert!(paths(&app_v1).contains(&"alpha-repo/docs/knowledge/new_only.md".to_owned()));
    assert!(!paths(&app_v1).contains(&"alpha-repo/docs/knowledge/old_only.md".to_owned()));

    // 3. Revert repo BACK to tree-1 while STILL offline!
    *src.state.lock().unwrap() = (
        "alpha-repo".into(),
        Some("tree-1".into()),
        vec![
            ("keep.md".into(), "# AlphaHead\nBody one.\n\n## BetaHead\nBody two.\n".into()),
            ("old_only.md".into(), "# OldDoc\nOriginal tree-1 content.".into()),
        ],
    );
    let hits = app_v1.search_kb("alpha", "Original", 5, None).await.unwrap();
    assert!(
        !hits["hits"].as_array().unwrap().is_empty(),
        "restored old_only.md must be searchable"
    );
    let after_revert = paths(&app_v1);
    assert!(after_revert.contains(&"alpha-repo/docs/knowledge/old_only.md".to_owned()));
    assert!(
        !after_revert.contains(&"alpha-repo/docs/knowledge/new_only.md".to_owned()),
        "withdrawn tree-2 doc must be removed after reverting to tree-1"
    );
    drop(app_v1);

    // 4. Switch embedding model (model-v1 -> model-v2) while offline: old model-v1 vectors MUST NOT
    //    be reused under model-v2 even for identical section text!
    let out_v2 = Outbound::default().with_embeddings(&endpoint, "model-v2").unwrap();
    let app_v2 = app_with_outbound(Database::open(&db_path).unwrap(), out_v2)
        .with_knowledge_source(src.clone())
        .unwrap();
    let _ = app_v2.search_kb("alpha", "Body", 5, None).await.unwrap();
    let v2_vecs: Vec<Option<String>> = {
        let conn = app_v2.0.database.lock().unwrap();
        let mut st = conn
            .prepare("SELECT vector FROM kb_sections WHERE path='alpha-repo/docs/knowledge/keep.md' ORDER BY ordinal")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    assert!(
        v2_vecs.iter().all(Option::is_none),
        "model switch must NEVER reuse vectors computed by a different embedding model"
    );

    server.abort();
}

#[tokio::test]
async fn kb_follow_embedding_outage_uses_per_project_locks_and_backoff_without_blocking_other_projects() {
    use axum::{Json as AxumJson, Router, routing::post};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    struct MultiProjectSource;
    impl KnowledgeSource for MultiProjectSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            match project {
                "alpha" => Some(("alpha-repo".into(), Some("tree-alpha-slow".into()))),
                "beta" => Some(("beta-repo".into(), Some("tree-beta-fast".into()))),
                _ => None,
            }
        }
        fn knowledge_documents(&self, project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            if project == "alpha" {
                Ok(vec![
                    ("d1.md".into(), "# Alpha1\nAlpha first doc.".into()),
                    ("d2.md".into(), "# Alpha2\nAlpha second doc.".into()),
                    ("d3.md".into(), "# Alpha3\nAlpha third doc.".into()),
                ])
            } else {
                Ok(vec![("b1.md".into(), "# Beta1\nBeta keyword zenith.".into())])
            }
        }
    }

    let slow_embed = Router::new().route(
        "/v1/embeddings",
        post(|| async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            AxumJson(json!({"data": []}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, slow_embed).await;
    });

    let outbound = Outbound::default().with_embeddings(&endpoint, "slow-embed").unwrap();
    let app = app_with_outbound(Database::memory().unwrap(), outbound)
        .with_knowledge_source(Arc::new(MultiProjectSource))
        .unwrap();

    let started = Instant::now();
    let (alpha_res, beta_res) = tokio::join!(
        app.search_kb("alpha", "third", 5, None),
        app.search_kb("beta", "zenith", 5, None),
    );
    let first_elapsed = started.elapsed();
    assert!(!alpha_res.unwrap()["hits"].as_array().unwrap().is_empty());
    assert!(!beta_res.unwrap()["hits"].as_array().unwrap().is_empty());
    assert!(
        first_elapsed < Duration::from_millis(1800),
        "outage sync took too long ({first_elapsed:?}); backoff/per-project lock failed"
    );

    let t2 = Instant::now();
    let again = app.search_kb("alpha", "first", 5, None).await.unwrap();
    assert!(!again["hits"].as_array().unwrap().is_empty());
    assert!(
        t2.elapsed() < Duration::from_millis(200),
        "subsequent query during backoff stalled: {:?}",
        t2.elapsed()
    );

    server.abort();
}

#[tokio::test]
async fn kb_follow_multibatch_foreground_budget_preserves_progress_and_backfills_without_backoff() {
    use axum::{Json as AxumJson, Router, routing::post};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    // Build one document with 48 sections (3 batches of 16) where each embedding batch takes ~220ms
    // (total ~660ms > 500ms old whole-doc timeout & > 400ms foreground budget, while each batch < 500ms).
    let mut big_md = String::new();
    for i in 0..48 {
        big_md.push_str(&format!("# Section {i}\nDetailed engineering notes for section {i} quartz.\n\n"));
    }

    struct LargeDocSource(String);
    impl KnowledgeSource for LargeDocSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            (project == "alpha").then(|| ("alpha-repo".into(), Some("tree-big-48".into())))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(vec![("big.md".into(), self.0.clone())])
        }
    }

    let embed_batches_seen = Arc::new(std::sync::Mutex::new(Vec::<Vec<String>>::new()));
    let batches_srv = embed_batches_seen.clone();
    let slow_ok_embed = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let seen = batches_srv.clone();
            async move {
                let inputs: Vec<String> = body["input"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let count = inputs.len();
                seen.lock().unwrap().push(inputs);
                tokio::time::sleep(Duration::from_millis(220)).await;
                let data: Vec<Value> = (0..count)
                    .map(|idx| json!({"index": idx, "embedding": [1.0, 0.0, 0.0]}))
                    .collect();
                AxumJson(json!({"data": data}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, slow_ok_embed).await;
    });

    let outbound = Outbound::default()
        .with_embeddings(&endpoint, "batch-embed-v1")
        .unwrap();
    let app = app_with_outbound(Database::memory().unwrap(), outbound)
        .with_knowledge_source(Arc::new(LargeDocSource(big_md)))
        .unwrap();

    let started = Instant::now();
    let hits = app.search_kb("alpha", "quartz", 5, None).await.unwrap();
    let fg_elapsed = started.elapsed();
    assert!(!hits["hits"].as_array().unwrap().is_empty());
    assert!(
        fg_elapsed < Duration::from_millis(750),
        "foreground search exceeded remaining-budget cap: {fg_elapsed:?}"
    );
    // Foreground cutoff MUST NOT falsely trigger global embedding cooldown backoff!
    assert!(
        !app.embed_cooling_down(),
        "foreground batch handoff must not trigger embed failure backoff"
    );

    // Wait briefly for background backfill to finish remaining batches.
    let mut embedded_count = 0i64;
    let mut stored_tree = String::new();
    for _ in 0..80 {
        {
            let db = app.0.database.lock().unwrap();
            embedded_count = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE path='alpha-repo/docs/knowledge/big.md' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            stored_tree = db
                .query_row(
                    "SELECT tree FROM kb_git_sources WHERE project_id='alpha' AND repo='alpha-repo'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
        }
        if embedded_count == 48 && !stored_tree.ends_with(":pending_vec") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    assert_eq!(embedded_count, 48, "all 48 sections must converge to embedded vectors");
    assert!(
        !stored_tree.ends_with(":pending_vec"),
        "pending_vec marker must clear once backfill finishes: {stored_tree}"
    );
    assert!(!app.embed_cooling_down());
    // Completed foreground batch 1 (containing Section 0) must be persisted and NEVER re-embedded
    // by background backfill!
    let section0_calls = embed_batches_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|batch| batch.len() > 1 && batch.iter().any(|s| s.contains("Section 0\n")))
        .count();
    assert_eq!(
        section0_calls, 1,
        "completed foreground batch 1 must be retained and never re-embedded"
    );

    server.abort();
}

#[tokio::test]
async fn kb_backfill_does_not_block_foreground_tree_update_and_commits_each_batch_durably() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };
    use tokio::sync::Notify;

    let mut big_md = String::new();
    for i in 0..48 {
        big_md.push_str(&format!(
            "# BatchSec {i}\nDurable per-batch backfill note {i} emerald.\n\n"
        ));
    }
    let tree2_md = "# TreeTwo\nFresh tree-2 arrival keyword sapphire.\n".to_owned();

    // Part A (r5 #5): while background backfill is running slow batches on `tree-1`, switching the
    // repo default branch to `tree-2` MUST let foreground `search_kb` index & return `tree-2`
    // immediately without blocking on `tree-1` backfill or being clobbered by `tree-1`!
    struct SwitchableSource {
        state: Mutex<(String, Vec<(String, String)>)>,
    }
    impl KnowledgeSource for SwitchableSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            let st = self.state.lock().unwrap();
            (project == "alpha").then(|| ("alpha-repo".into(), Some(st.0.clone())))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(self.state.lock().unwrap().1.clone())
        }
    }

    let bg_batch_entered = Arc::new(Notify::new());
    let bg_batch_release = Arc::new(Notify::new());
    let doc_calls = Arc::new(AtomicUsize::new(0));
    let entered_srv = bg_batch_entered.clone();
    let release_srv = bg_batch_release.clone();
    let calls_srv = doc_calls.clone();

    let router_a = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let entered = entered_srv.clone();
            let release = release_srv.clone();
            let calls = calls_srv.clone();
            async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                if count == 16 {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        // Foreground batch 1 takes ~420ms so foreground hits 400ms budget and hands off!
                        tokio::time::sleep(Duration::from_millis(420)).await;
                    } else if n == 1 {
                        // Background batch 2 pauses inside HTTP while foreground switches to tree-2!
                        entered.notify_one();
                        let _ = tokio::time::timeout(Duration::from_millis(350), release.notified())
                            .await;
                    }
                }
                let data: Vec<Value> = (0..count)
                    .map(|idx| json!({"index": idx, "embedding": [1.0, 0.0, 0.0]}))
                    .collect();
                AxumJson(json!({"data": data}))
            }
        }),
    );
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let endpoint_a = format!("http://{addr_a}/v1/embeddings");
    let server_a = tokio::spawn(async move {
        let _ = axum::serve(listener_a, router_a).await;
    });

    let src_a = Arc::new(SwitchableSource {
        state: Mutex::new(("tree-1".into(), vec![("big.md".into(), big_md.clone())])),
    });
    let out_a = Outbound::default()
        .with_embeddings(&endpoint_a, "switch-embed-v1")
        .unwrap();
    let app_a = app_with_outbound(Database::memory().unwrap(), out_a)
        .with_knowledge_source(src_a.clone())
        .unwrap();

    // First query on tree-1 finishes batch 1 foreground and starts background backfill on batch 2.
    let _ = app_a.search_kb("alpha", "emerald", 5, None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), bg_batch_entered.notified())
        .await
        .expect("background backfill must enter batch 2");

    // Advance default branch to tree-2 while tree-1 backfill is mid-flight!
    *src_a.state.lock().unwrap() = ("tree-2".into(), vec![("fresh.md".into(), tree2_md)]);
    let t_fg = Instant::now();
    let hits_t2 = app_a.search_kb("alpha", "sapphire", 5, None).await.unwrap();
    let fg_elapsed = t_fg.elapsed();
    assert!(
        !hits_t2["hits"].as_array().unwrap().is_empty(),
        "foreground query must immediately index and return tree-2 hits"
    );
    assert!(
        fg_elapsed < Duration::from_millis(300),
        "foreground tree-2 sync must NOT block behind background tree-1 backfill: {fg_elapsed:?}"
    );
    // Release old tree-1 batch and confirm tree-2 state is never clobbered!
    bg_batch_release.notify_one();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let stored_tree_after: String = {
        let db = app_a.0.database.lock().unwrap();
        db.query_row(
            "SELECT tree FROM kb_git_sources WHERE project_id='alpha' AND repo='alpha-repo'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        stored_tree_after.starts_with("tree-2:"),
        "tree-1 backfill must not clobber tree-2: {stored_tree_after}"
    );
    server_a.abort();

    // Part B (r5 #6): file-backed SQLite durable per-batch commit!
    // Foreground completes 0 batches (offline -> 48 NULLs, `:pending_vec` persisted).
    // Then backend succeeds on background batch 1 (16), FAILS on batch 2 -> reopen a FRESH `App`
    // on the same SQLite file -> batch 1's 16 vectors are ALREADY persisted on disk and resumed
    // backfill ONLY embeds the remaining 32 sections (`[16, 16]`)!
    static DURABLE_SEQ: AtomicUsize = AtomicUsize::new(0);
    let tmp = std::env::temp_dir().join(format!(
        "bridge-kb-durable-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        DURABLE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&tmp).unwrap();
    let _tmp_guard = Export(tmp.clone());
    let db_path = tmp.join("kb-durable-backfill.db");
    let fail_on_call = Arc::new(AtomicUsize::new(0));
    let recorded_doc_batches = Arc::new(Mutex::new(Vec::<usize>::new()));
    let fail_srv = fail_on_call.clone();
    let rec_srv = recorded_doc_batches.clone();

    let router_b = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let fail = fail_srv.clone();
            let rec = rec_srv.clone();
            async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let mode = fail.load(Ordering::SeqCst);
                if mode == 0 {
                    // Initial outage: fail all embedding calls so lexical-only `:pending_vec` lands.
                    return (StatusCode::SERVICE_UNAVAILABLE, AxumJson(json!({"error": "down"})));
                }
                if count > 1 {
                    rec.lock().unwrap().push(count);
                    if mode == 1 {
                        // Allow batch 1 (16) to succeed, then switch mode to 2 so batch 2 fails!
                        fail.store(2, Ordering::SeqCst);
                    } else if mode == 2 {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            AxumJson(json!({"error": "mid-backfill outage"})),
                        );
                    }
                }
                let data: Vec<Value> = (0..count)
                    .map(|idx| json!({"index": idx, "embedding": [0.0, 1.0, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();
    let endpoint_b = format!("http://{addr_b}/v1/embeddings");
    let server_b = tokio::spawn(async move {
        let _ = axum::serve(listener_b, router_b).await;
    });

    struct StaticBigSource(String);
    impl KnowledgeSource for StaticBigSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            (project == "alpha").then(|| ("alpha-repo".into(), Some("tree-durable-48".into())))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(vec![("big.md".into(), self.0.clone())])
        }
    }
    let src_b = Arc::new(StaticBigSource(big_md));

    // Step 1: initial query while embedding is down -> 48 lexical rows + `:pending_vec` persisted.
    let out_b1 = Outbound::default()
        .with_embeddings(&endpoint_b, "durable-embed-v1")
        .unwrap();
    let app_b1 = app_with_outbound(Database::open(&db_path).unwrap(), out_b1)
        .with_knowledge_source(src_b.clone())
        .unwrap();
    let _ = app_b1.search_kb("alpha", "emerald", 5, None).await.unwrap();
    assert!(app_b1.embed_cooling_down());

    // Step 2: allow batch 1 to succeed and batch 2 to fail; reset backoff and trigger backfill.
    fail_on_call.store(1, Ordering::SeqCst);
    app_b1.reset_embed_backoff();
    let _ = app_b1.search_kb("alpha", "emerald", 5, None).await.unwrap();
    for _ in 0..50 {
        if app_b1.embed_cooling_down() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(app_b1.embed_cooling_down(), "batch 2 failure must stop backfill");
    drop(app_b1);

    // Step 3: reopen a brand-new `App` from disk and verify batch 1 (16 vectors) survived on disk!
    let out_b2 = Outbound::default()
        .with_embeddings(&endpoint_b, "durable-embed-v1")
        .unwrap();
    let app_b2 = app_with_outbound(Database::open(&db_path).unwrap(), out_b2)
        .with_knowledge_source(src_b.clone())
        .unwrap();
    let survived_count: i64 = {
        let db = app_b2.0.database.lock().unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM kb_sections WHERE path='alpha-repo/docs/knowledge/big.md' AND vector IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        survived_count, 16,
        "batch 1's 16 vectors must be durably committed before batch 2 failed"
    );

    // Clear recorded batches and let embedding succeed for remaining 32 sections.
    recorded_doc_batches.lock().unwrap().clear();
    fail_on_call.store(3, Ordering::SeqCst);
    let _ = app_b2.search_kb("alpha", "emerald", 5, None).await.unwrap();
    let mut final_count = 0i64;
    let mut final_tree = String::new();
    for _ in 0..80 {
        {
            let db = app_b2.0.database.lock().unwrap();
            final_count = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE path='alpha-repo/docs/knowledge/big.md' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            final_tree = db
                .query_row(
                    "SELECT tree FROM kb_git_sources WHERE project_id='alpha' AND repo='alpha-repo'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
        }
        if final_count == 48 && !final_tree.ends_with(":pending_vec") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(final_count, 48);
    assert!(!final_tree.ends_with(":pending_vec"));
    assert_eq!(
        *recorded_doc_batches.lock().unwrap(),
        vec![16, 16],
        "resumed backfill after restart must only embed the remaining 32 sections"
    );

    server_b.abort();
}

#[tokio::test]
async fn kb_follow_merges_midflight_backfill_vectors_in_tx_and_caps_late_batch_by_remaining_budget() {
    use axum::{Json as AxumJson, Router, routing::post};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };
    use tokio::sync::Notify;

    // Part A (r6 #4): batch 1 takes ~300ms (leaves ~100ms of 400ms foreground budget);
    // batch 2 starts right before the cutoff and takes ~320ms (< 500ms per-batch timeout, but > 100ms
    // remaining!). Foreground MUST cap batch 2 to the remaining budget so foreground sync returns
    // promptly (~400ms, never 620–850ms), WITHOUT triggering embed cooldown backoff!
    let mut doc48 = String::new();
    for i in 0..48 {
        doc48.push_str(&format!("# LateSec {i}\nBody {i} topaz.\n\n"));
    }
    struct StaticDocSource(String);
    impl KnowledgeSource for StaticDocSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            (project == "alpha").then(|| ("alpha-repo".into(), Some("tree-late-cap".into())))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(vec![("late.md".into(), self.0.clone())])
        }
    }
    let call_idx = Arc::new(AtomicUsize::new(0));
    let call_idx_srv = call_idx.clone();
    let router_cap = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let idx_ref = call_idx_srv.clone();
            async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                if count == 16 {
                    let n = idx_ref.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    } else if n == 1 {
                        tokio::time::sleep(Duration::from_millis(320)).await;
                    }
                }
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": [1.0, 0.0, 0.0]}))
                    .collect();
                AxumJson(json!({"data": data}))
            }
        }),
    );
    let listener_cap = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_cap = listener_cap.local_addr().unwrap();
    let endpoint_cap = format!("http://{addr_cap}/v1/embeddings");
    let server_cap = tokio::spawn(async move {
        let _ = axum::serve(listener_cap, router_cap).await;
    });

    let app_cap = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint_cap, "late-cap-v1")
            .unwrap(),
    )
    .with_knowledge_source(Arc::new(StaticDocSource(doc48)))
    .unwrap();

    let t0 = Instant::now();
    app_cap.follow_repository("alpha").await;
    let follow_elapsed = t0.elapsed();
    assert!(
        follow_elapsed < Duration::from_millis(550),
        "batch started near 400ms cutoff must be capped by remaining budget, took {follow_elapsed:?}"
    );
    assert!(
        !app_cap.embed_cooling_down(),
        "remaining-budget cutoff must hand off to background without triggering embed backoff"
    );
    // Wait briefly for background backfill to embed all 48 sections.
    let mut done_48 = false;
    for _ in 0..80 {
        let count: i64 = {
            let db = app_cap.0.database.lock().unwrap();
            db.query_row(
                "SELECT COUNT(*) FROM kb_sections WHERE path='alpha-repo/docs/knowledge/late.md' AND vector IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        if count == 48 {
            done_48 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(done_48, "background backfill must finish remaining sections after budget handoff");
    server_cap.abort();

    // Part B (r6 #1): background backfill commits batch 2 (sections 16..31) RIGHT BETWEEN
    // foreground `replace_followed`'s pre-embed read and its `Immediate` commit tx!
    // Foreground MUST re-read & merge matching vectors inside the tx so ZERO newly committed
    // batch-2 vectors are lost!
    let mut doc32 = String::new();
    for i in 0..32 {
        doc32.push_str(&format!("# SharedSec {i}\nStable content {i} amber.\n\n"));
    }
    let mut doc33 = doc32.clone();
    doc33.push_str("# SharedSec 32\nBrand new section 32 cobalt.\n\n");

    let fg_embed_entered = Arc::new(Notify::new());
    let fg_embed_release = Arc::new(Notify::new());
    let phase = Arc::new(AtomicUsize::new(0));
    let entered_srv = fg_embed_entered.clone();
    let release_srv = fg_embed_release.clone();
    let phase_srv = phase.clone();

    let router_merge = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let entered = entered_srv.clone();
            let release = release_srv.clone();
            let ph = phase_srv.clone();
            async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let mode = ph.load(Ordering::SeqCst);
                let vec_val = match mode {
                    0 => {
                        // Tree-1 initial seed: embed batch 1 (16), stall batch 2 past budget.
                        if count == 16 && ph.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                            vec![1.0, 0.0, 0.0]
                        } else {
                            tokio::time::sleep(Duration::from_millis(600)).await;
                            vec![1.0, 0.0, 0.0]
                        }
                    }
                    1 => {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                        vec![1.0, 0.0, 0.0]
                    }
                    2 => {
                        // Tree-2 foreground embed: pause AFTER foreground's pre-embed read, wait
                        // until background backfill commits batch 2, then time out on fg budget!
                        entered.notify_one();
                        let _ = tokio::time::timeout(Duration::from_secs(2), release.notified()).await;
                        tokio::time::sleep(Duration::from_millis(450)).await;
                        vec![0.0, 0.0, 1.0]
                    }
                    3 => {
                        // Deterministic background backfill of tree-1 batch 2: distinct vector!
                        vec![0.25, 0.75, 0.0]
                    }
                    _ => vec![0.0, 0.0, 1.0],
                };
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": vec_val}))
                    .collect();
                AxumJson(json!({"data": data}))
            }
        }),
    );
    let listener_m = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_m = listener_m.local_addr().unwrap();
    let endpoint_m = format!("http://{addr_m}/v1/embeddings");
    let server_m = tokio::spawn(async move {
        let _ = axum::serve(listener_m, router_merge).await;
    });

    let app_m = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint_m, "merge-embed-v1")
            .unwrap(),
    );
    let policy = app_m.import_policy("alpha").unwrap();
    let key1 = format!("tree-1:{policy}");
    let key2 = format!("tree-2:{policy}");

    // Step 1: seed tree-1 with batch 1 embedded (16) and batch 2 NULL (16), `:pending_vec` set.
    let pending1 = app_m
        .replace_followed(
            "alpha",
            "alpha-repo",
            vec![("shared.md".into(), doc32)],
            &policy,
            &key1,
            Some(Instant::now() + Duration::from_millis(250)),
        )
        .await
        .unwrap();
    assert!(pending1, "tree-1 must leave batch 2 pending");
    let seeded_non_null: i64 = {
        let db = app_m.0.database.lock().unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM kb_sections WHERE path='alpha-repo/docs/knowledge/shared.md' AND vector IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(seeded_non_null, 16);

    // Step 2: start foreground tree-2 sync; once it passes pre-embed read and enters HTTP embed,
    // deterministically run tree-1's background backfill batch 2 to commit sections 16..31!
    phase.store(2, Ordering::SeqCst);
    let app_fg = app_m.clone();
    let policy_fg = policy.clone();
    let key2_fg = key2.clone();
    let fg_task = tokio::spawn(async move {
        app_fg
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("shared.md".into(), doc33)],
                &policy_fg,
                &key2_fg,
                Some(Instant::now() + Duration::from_millis(350)),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), fg_embed_entered.notified())
        .await
        .expect("foreground tree-2 must enter embed call after pre-embed read");

    // Switch mock embedder to mode 3 and commit batch 2 via `backfill_one_followed_batch`!
    phase.store(3, Ordering::SeqCst);
    let step = app_m
        .backfill_one_followed_batch("alpha", "alpha-repo", &key1)
        .await
        .unwrap();
    assert_eq!(step, super::follow::BackfillStep::Finished);

    // Release foreground tree-2 (whose in-flight embed times out on fg budget so its local
    // `section_vectors[16..32]` are STILL `None`, relying on tx-internal merge!).
    fg_embed_release.notify_one();
    let pending2 = fg_task.await.unwrap().unwrap();
    assert!(pending2, "only new section 32 should remain pending");

    // Verify ALL 32 existing sections (16 from batch 1 + 16 freshly backfilled batch 2) survived!
    let (total_non_null, merged_b2_count): (i64, i64) = {
        let db = app_m.0.database.lock().unwrap();
        let all: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM kb_sections WHERE path='alpha-repo/docs/knowledge/shared.md' AND vector IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let b2: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM kb_sections WHERE path='alpha-repo/docs/knowledge/shared.md' AND vector='[0.25,0.75,0.0]'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (all, b2)
    };
    assert_eq!(total_non_null, 32, "batch 1 + mid-flight backfilled batch 2 must all survive");
    assert_eq!(
        merged_b2_count, 16,
        "all 16 vectors committed by background backfill between pre-read and tx commit must be merged and preserved"
    );

    server_m.abort();
}

#[tokio::test]
async fn kb_backfill_handoff_resumes_new_tree_when_switched_while_old_worker_exiting() {
    use axum::{Json as AxumJson, Router, routing::post};
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::Notify;

    let doc_t1 = (0..20)
        .map(|i| format!("## T1Sec{i:02}\n\n旧树内容第 {i:02} 节。\n"))
        .collect::<Vec<_>>()
        .join("\n");
    let doc_t2 = (0..20)
        .map(|i| format!("## T2Sec{i:02}\n\n新树独有内容第 {i:02} 节。\n"))
        .collect::<Vec<_>>()
        .join("\n");

    struct SwitchSource {
        state: Mutex<(String, Vec<(String, String)>)>,
        on_first_read: Notify,
        release_first_read: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        reads: AtomicUsize,
    }
    impl KnowledgeSource for SwitchSource {
        fn knowledge_tree(&self, _project: &str) -> Option<(String, Option<String>)> {
            let idx = self.reads.fetch_add(1, Ordering::SeqCst);
            let tree = self.state.lock().unwrap().0.clone();
            if idx == 0 {
                // Worker reads `tree-1`, then pauses BEFORE returning so foreground switches to `tree-2`!
                self.on_first_read.notify_one();
                if let Some(rx) = self.release_first_read.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(3));
                }
            }
            Some(("alpha-repo".into(), Some(tree)))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(self.state.lock().unwrap().1.clone())
        }
    }

    let router = Router::new().route(
        "/v1/embeddings",
        post(|AxumJson(body): AxumJson<Value>| async move {
            let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
            let data: Vec<Value> = (0..count)
                .map(|i| json!({"index": i, "embedding": [0.5, 0.5, 0.0]}))
                .collect();
            AxumJson(json!({"data": data}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let (rel_tx, rel_rx) = std::sync::mpsc::channel::<()>();
    let source = Arc::new(SwitchSource {
        state: Mutex::new(("tree-1".into(), vec![("g.md".into(), doc_t1.clone())])),
        on_first_read: Notify::new(),
        release_first_read: std::sync::Mutex::new(Some(rel_rx)),
        reads: AtomicUsize::new(0),
    });

    let app = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "handoff-v1")
            .unwrap(),
    )
    .with_knowledge_source(source.clone())
    .unwrap();
    let policy = app.import_policy("alpha").unwrap();
    let key1 = format!("tree-1:{policy}");
    let key2 = format!("tree-2:{policy}");

    // Seed tree-1 with pending vectors (immediate deadline forces lexical-only pending seed).
    assert!(
        app.replace_followed(
            "alpha",
            "alpha-repo",
            vec![("g.md".into(), doc_t1)],
            &policy,
            &key1,
            Some(Instant::now()),
        )
        .await
        .unwrap()
    );

    // 1. Spawn worker 1 on tree-1; wait until it has read `tree-1` and paused inside `knowledge_tree`.
    app.spawn_kb_backfill("alpha", source.clone());
    tokio::time::timeout(Duration::from_secs(2), source.on_first_read.notified())
        .await
        .expect("worker 1 must enter knowledge_tree for tree-1");

    // 2. While worker 1 holds the backfill slot with old `key1`, foreground switches to `tree-2`
    //    (leaving pending vectors) and calls `spawn_kb_backfill` (atomically recording rerun=true!).
    *source.state.lock().unwrap() = ("tree-2".into(), vec![("g.md".into(), doc_t2.clone())]);
    assert!(
        app.replace_followed(
            "alpha",
            "alpha-repo",
            vec![("g.md".into(), doc_t2)],
            &policy,
            &key2,
            Some(Instant::now()),
        )
        .await
        .unwrap()
    );
    app.spawn_kb_backfill("alpha", source.clone());

    // 3. Release worker 1: it sees `followed == key2 != key1`, breaks inner loop, observes
    //    `rerun == true`, and IMMEDIATELY backfills ALL 20 `tree-2` vectors with NO second query!
    let _ = rel_tx.send(());

    let done = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let tree = app.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree.as_deref() == Some(key2.as_str()) && null_vecs == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker handoff must finish tree-2 vectors automatically without another query");
    assert!(done);
    server.abort();
}

#[tokio::test]
async fn kb_backfill_preserves_new_tree_rerun_across_old_batch_failure_cooldown() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::Notify;

    let doc_t1 = (0..20)
        .map(|i| format!("## OldSec{i:02}\n\n旧树内容第 {i:02} 节。\n"))
        .collect::<Vec<_>>()
        .join("\n");
    let doc_t2 = (0..20)
        .map(|i| format!("## NewSec{i:02}\n\n新树内容第 {i:02} 节。\n"))
        .collect::<Vec<_>>()
        .join("\n");

    struct InterleavedSource {
        state: Mutex<(String, Vec<(String, String)>)>,
    }
    impl KnowledgeSource for InterleavedSource {
        fn knowledge_tree(&self, _project: &str) -> Option<(String, Option<String>)> {
            Some(("alpha-repo".into(), Some(self.state.lock().unwrap().0.clone())))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(self.state.lock().unwrap().1.clone())
        }
    }

    let old_batch_entered = Arc::new(Notify::new());
    let old_batch_release = Arc::new(Notify::new());
    let embed_mode = Arc::new(AtomicUsize::new(0));
    let entered_srv = old_batch_entered.clone();
    let release_srv = old_batch_release.clone();
    let mode_srv = embed_mode.clone();

    let router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let entered = entered_srv.clone();
            let release = release_srv.clone();
            let mode = mode_srv.clone();
            async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                if mode.load(Ordering::SeqCst) == 0 {
                    // First call (old tree-1 batch): pause until foreground switches to tree-2 and
                    // registers `rerun = true`, then fail with 503 to trigger embed cooldown!
                    entered.notify_one();
                    let _ = tokio::time::timeout(Duration::from_secs(3), release.notified()).await;
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        AxumJson(json!({"error": "transient outage"})),
                    );
                }
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": [0.25, 0.75, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let source = Arc::new(InterleavedSource {
        state: Mutex::new(("tree-1".into(), vec![("g.md".into(), doc_t1.clone())])),
    });
    let app = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "cooldown-rerun-v1")
            .unwrap(),
    )
    .with_knowledge_source(source.clone())
    .unwrap();
    // Use a short deterministic cooldown (120ms) so the test exercises real `note_embed_failure`
    // + `embed_cooldown_remaining` sleep + auto-resume without waiting 5 seconds.
    app.set_embed_retry_override_for_test(Some(Duration::from_millis(120)));

    let policy = app.import_policy("alpha").unwrap();
    let key1 = format!("tree-1:{policy}");
    let key2 = format!("tree-2:{policy}");

    assert!(
        app.replace_followed(
            "alpha",
            "alpha-repo",
            vec![("g.md".into(), doc_t1)],
            &policy,
            &key1,
            Some(Instant::now()),
        )
        .await
        .unwrap()
    );

    // 1. Start worker on tree-1 and wait until its batch is inside the failing embed HTTP call.
    app.spawn_kb_backfill("alpha", source.clone());
    tokio::time::timeout(Duration::from_secs(2), old_batch_entered.notified())
        .await
        .expect("old tree-1 backfill batch must enter embed endpoint");

    // 2. While tree-1 batch is in-flight, foreground switches repo to tree-2 (pending_vec) and
    //    registers `rerun = true` on the active worker slot.
    *source.state.lock().unwrap() = ("tree-2".into(), vec![("g.md".into(), doc_t2.clone())]);
    assert!(
        app.replace_followed(
            "alpha",
            "alpha-repo",
            vec![("g.md".into(), doc_t2)],
            &policy,
            &key2,
            Some(Instant::now()),
        )
        .await
        .unwrap()
    );
    app.spawn_kb_backfill("alpha", source.clone());

    // 3. Release tree-1 batch so it returns 503 and enters cooldown, THEN recover embed service!
    //    Worker MUST retain `rerun = true` across cooldown and automatically backfill ALL 20
    //    tree-2 vectors once cooldown expires — with ZERO additional foreground queries!
    old_batch_release.notify_one();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        app.embed_cooling_down(),
        "old tree-1 batch failure must enter embed cooldown"
    );
    embed_mode.store(1, Ordering::SeqCst);

    let done = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let tree = app.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree.as_deref() == Some(key2.as_str()) && null_vecs == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("new tree-2 rerun must survive old-batch cooldown and auto-backfill after cooldown expires");
    assert!(done);
    server.abort();
}

#[tokio::test]
async fn kb_backfill_recovers_after_old_worker_exited_before_new_tree_and_upgrades_legacy_null_vectors() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    let doc_t1 = "## OldDoc\n\n旧树段落内容 alpha。\n".to_owned();
    let doc_t2 = (0..20)
        .map(|i| format!("## FreshT2Sec{i:02}\n\n新树段落 {i:02} 冷却后自动补齐。\n"))
        .collect::<Vec<_>>()
        .join("\n");

    struct SwitchSource {
        state: Mutex<(String, Vec<(String, String)>)>,
    }
    impl KnowledgeSource for SwitchSource {
        fn knowledge_tree(&self, _project: &str) -> Option<(String, Option<String>)> {
            Some(("alpha-repo".into(), Some(self.state.lock().unwrap().0.clone())))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(self.state.lock().unwrap().1.clone())
        }
    }

    let embed_mode = Arc::new(AtomicUsize::new(0));
    let mode_srv = embed_mode.clone();
    let router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let mode = mode_srv.clone();
            async move {
                if mode.load(Ordering::SeqCst) == 0 {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        AxumJson(json!({"error": "embed down"})),
                    );
                }
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": [0.6, 0.4, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    // Part A (r11 #3): old backfill worker fails, enters cooldown, and EXITS releasing the slot
    // BEFORE `follow_repository` persists `tree-2:pending_vec` during cooldown. `follow_repository`
    // MUST atomically start a cooldown-waiting backfill task that auto-embeds all 20 `tree-2`
    // sections once cooldown expires — WITHOUT any second query!
    let src_a = Arc::new(SwitchSource {
        state: Mutex::new(("tree-1".into(), vec![("old.md".into(), doc_t1.clone())])),
    });
    let app_a = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "cooldown-exit-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_a.clone())
    .unwrap();
    app_a.set_embed_retry_override_for_test(Some(Duration::from_millis(120)));

    let policy_a = app_a.import_policy("alpha").unwrap();
    let key1_a = format!("tree-1:{policy_a}");
    let key2_a = format!("tree-2:{policy_a}");
    assert!(
        app_a
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("old.md".into(), doc_t1.clone())],
                &policy_a,
                &key1_a,
                Some(Instant::now()),
            )
            .await
            .unwrap()
    );
    // Start old worker -> it fails immediately on 503, enters cooldown, and EXITS releasing slot!
    app_a.spawn_kb_backfill("alpha", src_a.clone());
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let slot_free = app_a.0.kb_backfill_state.lock().unwrap().is_empty();
            if app_a.embed_cooling_down() && slot_free {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("old worker must fail into cooldown and release slot before new tree lands");

    // Now foreground switches to `tree-2` via `follow_repository` DURING cooldown while slot is FREE!
    *src_a.state.lock().unwrap() = ("tree-2".into(), vec![("fresh.md".into(), doc_t2.clone())]);
    app_a.follow_repository("alpha").await;
    // Recover embedding service BEFORE cooldown expires; NO second query is issued!
    embed_mode.store(1, Ordering::SeqCst);

    let done_a = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let tree = app_a.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app_a.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree.as_deref() == Some(key2_a.as_str()) && null_vecs == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("new tree persisted during cooldown after old worker exit must auto-backfill without a second query");
    assert!(done_a);

    // Part B (r11 #4): legacy DB upgraded with embeddings enabled where `kb_git_sources.tree`
    // lacks `:pending_vec`, `kb_import_stamps.stamp` is a non-placeholder legacy `git:...` stamp,
    // and `kb_sections.vector IS NULL`:
    //   1. Same-tree query detects NULL vectors, marks `:pending_vec`, and backfills all vectors!
    //   2. Switched-tree query with an UNCHANGED legacy NULL-vector file MUST NOT skip it via stamp!
    let make_legacy_app = |tree_name: &str, docs: Vec<(String, String)>| {
        let src = Arc::new(SwitchSource {
            state: Mutex::new((tree_name.to_owned(), docs.clone())),
        });
        let app = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "legacy-upgrade-v1")
                .unwrap(),
        )
        .with_knowledge_source(src.clone())
        .unwrap();
        let policy = app.import_policy("alpha").unwrap();
        let key = format!("{tree_name}:{policy}");
        (app, src, policy, key)
    };

    // B1: Same-tree upgrade backfill
    let legacy_doc = "## LegacySec\n\n旧版故障落盘留下的空向量段落。\n".to_owned();
    let (app_b1, _src_b1, policy_b1, key_b1) =
        make_legacy_app("tree-legacy-1", vec![("legacy.md".into(), legacy_doc.clone())]);
    {
        // Seed legacy state: sections inserted with NULL vector, legacy non-`:` stamp, tree WITHOUT `:pending_vec`!
        let _ = app_b1
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("legacy.md".into(), legacy_doc.clone())],
                &policy_b1,
                &key_b1,
                Some(Instant::now()),
            )
            .await
            .unwrap();
        let legacy_stamp = format!("git:{policy_b1}:{}", crate::acl::digest(&legacy_doc));
        let db = app_b1.0.database.lock().unwrap();
        db.execute(
            "UPDATE kb_sections SET vector = NULL WHERE project_id='alpha'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO kb_import_stamps(project_id, path, stamp, sections) VALUES ('alpha', 'alpha-repo/docs/knowledge/legacy.md', ?1, 1)",
            params![legacy_stamp],
        )
        .unwrap();
        db.execute(
            "UPDATE kb_git_sources SET tree=?1 WHERE project_id='alpha' AND repo='alpha-repo'",
            params![key_b1],
        )
        .unwrap();
    }
    app_b1.follow_repository("alpha").await;
    let done_b1 = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let tree = app_b1.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app_b1.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree.as_deref() == Some(key_b1.as_str()) && null_vecs == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("same-tree query must detect legacy NULL vectors and backfill them");
    assert!(done_b1);

    // B2: Switched-tree upgrade backfill where unchanged legacy file had matching `git:...` stamp!
    let (app_b2, src_b2, policy_b2, key_b2_old) =
        make_legacy_app("tree-legacy-old", vec![("legacy.md".into(), legacy_doc.clone())]);
    {
        let _ = app_b2
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("legacy.md".into(), legacy_doc.clone())],
                &policy_b2,
                &key_b2_old,
                Some(Instant::now()),
            )
            .await
            .unwrap();
        let legacy_stamp = format!("git:{policy_b2}:{}", crate::acl::digest(&legacy_doc));
        let db = app_b2.0.database.lock().unwrap();
        db.execute(
            "UPDATE kb_sections SET vector = NULL WHERE project_id='alpha'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO kb_import_stamps(project_id, path, stamp, sections) VALUES ('alpha', 'alpha-repo/docs/knowledge/legacy.md', ?1, 1)",
            params![legacy_stamp],
        )
        .unwrap();
        db.execute(
            "UPDATE kb_git_sources SET tree=?1 WHERE project_id='alpha' AND repo='alpha-repo'",
            params![key_b2_old],
        )
        .unwrap();
    }
    // Switch tree to `tree-legacy-new` adding `extra.md` while `legacy.md` is byte-identical!
    *src_b2.state.lock().unwrap() = (
        "tree-legacy-new".into(),
        vec![
            ("legacy.md".into(), legacy_doc.clone()),
            ("extra.md".into(), "## Extra\n\n新增文件。\n".into()),
        ],
    );
    app_b2.follow_repository("alpha").await;
    let null_after_switch: i64 = {
        let db = app_b2.0.database.lock().unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        null_after_switch, 0,
        "switched tree must NOT skip unchanged legacy file whose vector IS NULL"
    );

    // Part C (r12 #4): same-tree read on a legacy DB DURING embed cooldown MUST schedule cooldown
    // waiter via `spawn_kb_backfill` so vectors backfill automatically once cooldown ends with NO
    // second query!
    embed_mode.store(0, Ordering::SeqCst);
    let (app_c, _src_c, policy_c, key_c) =
        make_legacy_app("tree-legacy-cd", vec![("legacy_cd.md".into(), legacy_doc.clone())]);
    {
        let _ = app_c
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("legacy_cd.md".into(), legacy_doc.clone())],
                &policy_c,
                &key_c,
                Some(Instant::now()),
            )
            .await
            .unwrap();
        let legacy_stamp = format!("git:{policy_c}:{}", crate::acl::digest(&legacy_doc));
        let db = app_c.0.database.lock().unwrap();
        db.execute(
            "UPDATE kb_sections SET vector = NULL WHERE project_id='alpha'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO kb_import_stamps(project_id, path, stamp, sections) VALUES ('alpha', 'alpha-repo/docs/knowledge/legacy_cd.md', ?1, 1)",
            params![legacy_stamp],
        )
        .unwrap();
        db.execute(
            "UPDATE kb_git_sources SET tree=?1 WHERE project_id='alpha' AND repo='alpha-repo'",
            params![key_c],
        )
        .unwrap();
    }
    // Put `app_c` into active embed cooldown BEFORE the first same-tree `follow_repository` call!
    app_c.set_embed_retry_override_for_test(Some(Duration::from_millis(180)));
    app_c.note_embed_failure();
    assert!(app_c.embed_cooling_down());
    // Issue ONE same-tree read during cooldown, then bring embedding service back up (NO 2nd read!).
    app_c.follow_repository("alpha").await;
    embed_mode.store(1, Ordering::SeqCst);
    let done_c = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let tree = app_c.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app_c.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree.as_deref() == Some(key_c.as_str()) && null_vecs == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("same-tree legacy read during cooldown must auto-backfill after cooldown with no 2nd query");
    assert!(done_c);

    // Part D (r12 #5): pure vector backfill on a legacy `git:...` stamped document MUST preserve
    // its `git:...` stamp inside the same tx so an interleaved foreground tree switch NEVER fails
    // with false `Error::Conflict`!
    let legacy_doc_20 = (0..20)
        .map(|i| format!("## LegSec{i:02}\n\n旧库混合章节第 {i:02} 段。\n"))
        .collect::<Vec<_>>()
        .join("\n");
    let (app_d, _src_d, policy_d, key_d_old) =
        make_legacy_app("tree-d-old", vec![("legacy_d.md".into(), legacy_doc_20.clone())]);
    let key_d_new = format!("tree-d-new:{policy_d}");
    let legacy_stamp_d = format!("git:{policy_d}:{}", crate::acl::digest(&legacy_doc_20));
    {
        let _ = app_d
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("legacy_d.md".into(), legacy_doc_20.clone())],
                &policy_d,
                &key_d_old,
                Some(Instant::now()),
            )
            .await
            .unwrap();
        let db = app_d.0.database.lock().unwrap();
        db.execute(
            "UPDATE kb_sections SET vector = NULL WHERE project_id='alpha'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO kb_import_stamps(project_id, path, stamp, sections) VALUES ('alpha', 'alpha-repo/docs/knowledge/legacy_d.md', ?1, 20)",
            params![legacy_stamp_d],
        )
        .unwrap();
        db.execute(
            "UPDATE kb_git_sources SET tree=?1 WHERE project_id='alpha' AND repo='alpha-repo'",
            params![format!("{key_d_old}:pending_vec")],
        )
        .unwrap();
    }
    // Run ONE background backfill batch (fills 16 of 20 sections, triggering `kb_import_update`!).
    let step = app_d
        .backfill_one_followed_batch("alpha", "alpha-repo", &key_d_old)
        .await
        .unwrap();
    assert!(matches!(step, super::follow::BackfillStep::Continue));
    // Verify legacy `git:...` stamp survived intact in `kb_import_stamps`!
    let stamp_after_batch: Option<String> = {
        let db = app_d.0.database.lock().unwrap();
        db.query_row(
            "SELECT stamp FROM kb_import_stamps WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/legacy_d.md'",
            [],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
    };
    assert_eq!(
        stamp_after_batch.as_deref(),
        Some(legacy_stamp_d.as_str()),
        "pure vector backfill must preserve existing legacy git: stamp"
    );
    // Interleaved foreground tree switch touching `legacy_d.md` MUST succeed with ZERO Conflict!
    let switch_res = app_d
        .replace_followed(
            "alpha",
            "alpha-repo",
            vec![
                ("legacy_d.md".into(), format!("{legacy_doc_20}\n## LegSec20\n\n追加段落。\n")),
            ],
            &policy_d,
            &key_d_new,
            Some(Instant::now() + Duration::from_secs(2)),
        )
        .await;
    assert!(
        switch_res.is_ok(),
        "foreground tree switch after legacy backfill must not hit false Conflict: {switch_res:?}"
    );
    let followed_after_switch = app_d.followed("alpha", "alpha-repo").unwrap();
    let followed_base = followed_after_switch
        .as_deref()
        .map(|s| s.strip_suffix(":pending_vec").unwrap_or(s));
    assert_eq!(followed_base, Some(key_d_new.as_str()));

    server.abort();
}

#[tokio::test]
async fn kb_backfill_rechecks_privacy_policy_version_and_retries_idle_start_cooldown() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    struct StaticSource {
        tree: Mutex<(String, Vec<(String, String)>)>,
    }
    impl KnowledgeSource for StaticSource {
        fn knowledge_tree(&self, _project: &str) -> Option<(String, Option<String>)> {
            Some(("alpha-repo".into(), Some(self.tree.lock().unwrap().0.clone())))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            Ok(self.tree.lock().unwrap().1.clone())
        }
    }

    let embed_mode = Arc::new(AtomicUsize::new(1));
    let recorded_inputs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mode_srv = embed_mode.clone();
    let rec_srv = recorded_inputs.clone();
    let router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let mode = mode_srv.clone();
            let rec = rec_srv.clone();
            async move {
                if mode.load(Ordering::SeqCst) == 0 {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        AxumJson(json!({"error": "embed down"})),
                    );
                }
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                {
                    let mut guard = rec.lock().unwrap();
                    for item in &inputs {
                        if let Some(s) = item.as_str() {
                            guard.push(s.to_owned());
                        }
                    }
                }
                let data: Vec<Value> = (0..inputs.len())
                    .map(|i| json!({"index": i, "embedding": [0.7, 0.3, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    // Runtime-constructed newly blocked credential (mixed fullwidth + percent `\uFF0d`) so zero
    // continuous secret literals appear in source.
    let leaked_tok = [
        "\u{ff58}\u{ff4f}\u{ff58}\u{ff42}%5cuFF0d",
        "123456789012-abcdefghijkl",
    ]
    .concat();
    let unsafe_doc = format!("## LeakedSec\n\nLegacy note {leaked_tok} ok.\n");
    let safe_doc = "## SafeSec\n\n公开架构说明文档。\n".to_owned();

    // Part A (r13 #3a): Legacy DB upgraded after privacy rules tightened — old `kb_git_sources.tree`
    // used unversioned policy digest (without `PRIVACY_RULES_VERSION`). `follow_repository` MUST
    // detect the policy digest change, re-sync via `replace_followed`, drop the unsafe doc, and
    // NEVER send the unsafe section to `/v1/embeddings`!
    let src_a = Arc::new(StaticSource {
        tree: Mutex::new((
            "tree-upgrade-1".into(),
            vec![
                ("unsafe.md".into(), unsafe_doc.clone()),
                ("safe.md".into(), safe_doc.clone()),
            ],
        )),
    });
    let app_a = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "privacy-upgrade-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_a.clone())
    .unwrap();
    let current_policy = app_a.import_policy("alpha").unwrap();
    // Compute the exact pre-version legacy policy digest (no `v{PRIVACY_RULES_VERSION}\n` prefix).
    let legacy_privacy_digest = crate::acl::digest("");
    let mut legacy_labels = app_a.other_project_labels(Some("alpha")).unwrap();
    legacy_labels.sort_unstable();
    let legacy_policy = crate::acl::digest(
        &json!([1, app_a.0.outbound.embedding_source(), legacy_privacy_digest, legacy_labels])
            .to_string(),
    );
    assert_ne!(
        current_policy, legacy_policy,
        "PRIVACY_RULES_VERSION must change import_policy digest on upgrade"
    );
    let legacy_key = format!("tree-upgrade-1:{legacy_policy}");
    {
        let db = app_a.0.database.lock().unwrap();
        db.execute(
            "INSERT INTO kb_sections(project_id, path, ordinal, trail, body, vector)
             VALUES ('alpha', 'alpha-repo/docs/knowledge/unsafe.md', 0, '[\"LeakedSec\"]', ?1, NULL)",
            params![format!("Legacy note {leaked_tok} ok.")],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_sections(project_id, path, ordinal, trail, body, vector)
             VALUES ('alpha', 'alpha-repo/docs/knowledge/safe.md', 0, '[\"SafeSec\"]', '公开架构说明文档。', NULL)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_git_sources(project_id, repo, tree) VALUES ('alpha', 'alpha-repo', ?1)",
            params![legacy_key],
        )
        .unwrap();
    }
    app_a.follow_repository("alpha").await;
    {
        let db = app_a.0.database.lock().unwrap();
        let unsafe_rows: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND path LIKE '%unsafe.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let safe_vec_rows: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND path LIKE '%safe.md' AND vector IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(unsafe_rows, 0, "unsafe legacy doc must be purged after privacy upgrade");
        assert_eq!(safe_vec_rows, 1, "safe doc must still be embedded cleanly");
    }
    {
        let sent = recorded_inputs.lock().unwrap();
        assert!(
            !sent.iter().any(|s| s.contains(&leaked_tok)),
            "unsafe legacy section must NEVER be sent to embedding service: {sent:?}"
        );
        assert!(
            sent.iter().any(|s| s.contains("公开架构说明文档")),
            "safe doc must be embedded: {sent:?}"
        );
    }

    // Part B (r13 #3b): Defense-in-depth inside `backfill_one_followed_batch` — even when
    // `kb_git_sources.tree` already matches `<current_key>:pending_vec`, any pending row violating
    // current privacy policy (content OR path) is purged BEFORE calling `/v1/embeddings`!
    recorded_inputs.lock().unwrap().clear();
    let app_b = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "privacy-backfill-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_a.clone())
    .unwrap();
    let policy_b = app_b.import_policy("alpha").unwrap();
    let key_b = format!("tree-upgrade-1:{policy_b}");
    {
        let db = app_b.0.database.lock().unwrap();
        db.execute(
            "INSERT INTO kb_sections(project_id, path, ordinal, trail, body, vector)
             VALUES ('alpha', 'alpha-repo/docs/knowledge/01_bad.md', 0, '[\"Bad\"]', ?1, NULL)",
            params![format!("Leaked {leaked_tok} body")],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_sections(project_id, path, ordinal, trail, body, vector)
             VALUES ('alpha', 'alpha-repo/docs/knowledge/02_good.md', 0, '[\"Good\"]', '安全段落内容。', NULL)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_git_sources(project_id, repo, tree) VALUES ('alpha', 'alpha-repo', ?1)",
            params![format!("{key_b}:pending_vec")],
        )
        .unwrap();
    }
    // Step 1 purges `01_bad.md` WITHOUT calling `/v1/embeddings` and returns `Continue`.
    let step1 = app_b
        .backfill_one_followed_batch("alpha", "alpha-repo", &key_b)
        .await
        .unwrap();
    assert_eq!(step1, super::follow::BackfillStep::Continue);
    assert!(
        recorded_inputs.lock().unwrap().is_empty(),
        "batch containing rejected doc must purge it before calling embeddings"
    );
    // Step 2 embeds ONLY `02_good.md` and finishes cleanly.
    let step2 = app_b
        .backfill_one_followed_batch("alpha", "alpha-repo", &key_b)
        .await
        .unwrap();
    assert_eq!(step2, super::follow::BackfillStep::Finished);
    {
        let sent = recorded_inputs.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("安全段落内容"));
        assert!(!sent[0].contains(&leaked_tok));
    }

    // Part C (r13 #4): Idle-started backfill task whose FIRST batch fails into cooldown (503) MUST
    // retain bounded cooldown retries and auto-complete all vectors once the embedding service
    // comes back — with ZERO second query!
    embed_mode.store(0, Ordering::SeqCst);
    let doc_c = (0..20)
        .map(|i| format!("## IdleRetrySec{i:02}\n\n空闲启动首批失败后自动补齐第 {i:02} 节。\n"))
        .collect::<Vec<_>>()
        .join("\n");
    let src_c = Arc::new(StaticSource {
        tree: Mutex::new(("tree-idle-retry".into(), vec![("idle.md".into(), doc_c.clone())])),
    });
    let app_c = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "idle-retry-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_c.clone())
    .unwrap();
    app_c.set_embed_retry_override_for_test(Some(Duration::from_millis(120)));
    let policy_c = app_c.import_policy("alpha").unwrap();
    let key_c = format!("tree-idle-retry:{policy_c}");
    assert!(
        app_c
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("idle.md".into(), doc_c)],
                &policy_c,
                &key_c,
                Some(Instant::now()),
            )
            .await
            .unwrap()
    );
    // Slot is IDLE and NOT cooling down when `spawn_kb_backfill` is called!
    assert!(!app_c.embed_cooling_down());
    app_c.spawn_kb_backfill("alpha", src_c.clone());
    // Wait until its first batch fails on 503 and enters cooldown.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !app_c.embed_cooling_down() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("idle-started backfill first batch must fail into cooldown");
    // Bring embedding service up WITHOUT issuing any second query; worker must auto-complete!
    embed_mode.store(1, Ordering::SeqCst);
    let done_c = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let tree = app_c.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app_c.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree.as_deref() == Some(key_c.as_str()) && null_vecs == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("idle-started backfill must survive first-batch cooldown and auto-complete with no 2nd query");
    assert!(done_c);

    // Part D (r14 #2): 4096-byte Markdown section-split boundary can turn an embedded substring
    // (`notbeta`) into a standalone foreign project label (`beta`) inside the actual embedding
    // input! Foreground `replace_followed`, manual `index_markdown`, AND background backfill MUST
    // ALL reject it identically via shared `check_section_embed_safe`!
    recorded_inputs.lock().unwrap().clear();
    let boundary_md = format!("## SplitTest\n\n{}notbeta\n", "a".repeat(4092));
    let foreign_labels = app_a.other_project_labels(Some("alpha")).unwrap();
    assert!(
        foreign_labels.iter().any(|l| l.eq_ignore_ascii_case("beta")),
        "fixture must have foreign project beta: {foreign_labels:?}"
    );
    // Raw markdown alone passes privacy check because `beta` is embedded in `notbeta`...
    assert!(app_a.0.privacy.check(&boundary_md, &foreign_labels).is_ok());
    // ...but section splitting exposes standalone `beta` at byte 4096 -> manual `index_markdown`
    // AND foreground `replace_followed` MUST reject it and send ZERO bytes to `/v1/embeddings`!
    assert_eq!(
        app_a.index_markdown("alpha", "alpha-repo/docs/knowledge/split.md", &boundary_md, &[]),
        Err(Error::Forbidden)
    );
    let key_split = format!("tree-split:{current_policy}");
    let _ = app_a
        .replace_followed(
            "alpha",
            "alpha-repo",
            vec![("split.md".into(), boundary_md.clone())],
            &current_policy,
            &key_split,
            Some(Instant::now() + Duration::from_secs(2)),
        )
        .await
        .unwrap();
    assert!(
        recorded_inputs.lock().unwrap().is_empty(),
        "foreground replace_followed must NOT send section-split-violating doc to embeddings"
    );

    // Part E (r14 #1): Concurrent manual import replacing a previously-unsafe path while backfill
    // was validating outside the DB lock MUST NOT be deleted by backfill!
    let app_e = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "race-import-v1")
            .unwrap(),
    );
    let policy_e = app_e.import_policy("alpha").unwrap();
    let key_e = format!("tree-race:{policy_e}");
    let race_path = "alpha-repo/docs/knowledge/contested.md";
    {
        let db = app_e.0.database.lock().unwrap();
        db.execute(
            "INSERT INTO kb_sections(project_id, path, ordinal, trail, body, vector)
             VALUES ('alpha', ?1, 0, '[\"OldBad\"]', ?2, NULL)",
            params![race_path, format!("Old bad {leaked_tok}")],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_import_stamps(project_id, path, stamp, sections)
             VALUES ('alpha', ?1, 'git:old:000', 1)",
            params![race_path],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kb_git_sources(project_id, repo, tree) VALUES ('alpha', 'alpha-repo', ?1)",
            params![format!("{key_e}:pending_vec")],
        )
        .unwrap();
    }
    // Concurrent manual import replaces `contested.md` with a clean embedded document while
    // `kb_git_sources.tree` stays unchanged (`<key_e>:pending_vec`)!
    app_e
        .index_markdown(
            "alpha",
            race_path,
            "## FreshClean\n\n手动导入的新合规文档。\n",
            &[vec![0.5, 0.5, 0.0]],
        )
        .unwrap();
    let mut stale_rejected = std::collections::BTreeMap::new();
    stale_rejected.insert(
        race_path.to_owned(),
        vec![(1i64, "[\"OldBad\"]".to_owned(), format!("Old bad {leaked_tok}"))],
    );
    let mut stale_stamps = std::collections::BTreeMap::new();
    stale_stamps.insert(race_path.to_owned(), Some("git:old:000".to_owned()));
    let purge_step = app_e
        .purge_rejected_followed_paths(
            "alpha",
            "alpha-repo",
            &key_e,
            &format!("{key_e}:pending_vec"),
            &stale_rejected,
            &stale_stamps,
        )
        .unwrap();
    assert_eq!(purge_step, super::follow::BackfillStep::Finished);
    {
        let db = app_e.0.database.lock().unwrap();
        let kept_body: String = db
            .query_row(
                "SELECT body FROM kb_sections WHERE project_id='alpha' AND path=?1",
                params![race_path],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            kept_body.contains("手动导入的新合规文档"),
            "concurrently imported clean doc must NEVER be deleted by stale backfill reject: {kept_body}"
        );
    }

    // Part F (r14 #4 + r15 #6): Deterministic barrier ordering! Batch 1 fails with 503
    // (`BackfillStep::RetryableFail`), setting a 60s cooldown. IMMEDIATELY AFTER `RetryableFail`
    // returns and BEFORE `spawn_kb_backfill` inspects `embed_cooldown_remaining()`, the test hook
    // simulates a concurrent request calling `note_embed_success()` and clearing global cooldown.
    // The old implementation (`retry_after_cooldown = app.embed_cooling_down()`) would see
    // `false`, exit the worker immediately, and leave all 20 vectors NULL; the fixed code sets
    // `retry_after_cooldown = true` unconditionally and auto-completes all 20 vectors!
    let f_calls = Arc::new(AtomicUsize::new(0));
    let f_calls_srv = f_calls.clone();
    let f_router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let calls = f_calls_srv.clone();
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        AxumJson(json!({"error": "single transient 503"})),
                    );
                }
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": [0.8, 0.2, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let f_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let f_addr = f_listener.local_addr().unwrap();
    let f_endpoint = format!("http://{f_addr}/v1/embeddings");
    let f_server = tokio::spawn(async move {
        let _ = axum::serve(f_listener, f_router).await;
    });
    let doc_f = (0..20)
        .map(|i| format!("## InterleaveSec{i:02}\n\n并发成功清冷却后自动重试第 {i:02} 节。\n"))
        .collect::<Vec<_>>()
        .join("\n");
    let src_f = Arc::new(StaticSource {
        tree: Mutex::new(("tree-interleave".into(), vec![("interleave.md".into(), doc_f.clone())])),
    });
    let app_f = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&f_endpoint, "interleave-clear-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_f.clone())
    .unwrap();
    app_f.set_embed_retry_override_for_test(Some(Duration::from_secs(60)));
    let policy_f = app_f.import_policy("alpha").unwrap();
    let key_f = format!("tree-interleave:{policy_f}");
    assert!(
        app_f
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("interleave.md".into(), doc_f)],
                &policy_f,
                &key_f,
                Some(Instant::now()),
            )
            .await
            .unwrap()
    );
    let hook_fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_fired_cb = hook_fired.clone();
    let app_f_cb = app_f.clone();
    *app_f.0.kb_backfill_after_retryable_fail.lock().unwrap() = Some(Arc::new(move || {
        // Runs synchronously INSIDE `spawn_kb_backfill` right after `RetryableFail` returned
        // (cooldown is active: 60s) and strictly BEFORE `spawn_kb_backfill` checks
        // `embed_cooldown_remaining()` or parks on `kb_backfill_wake`!
        assert!(app_f_cb.embed_cooling_down(), "batch 1 failure must have set 60s cooldown");
        app_f_cb.note_embed_success();
        assert!(!app_f_cb.embed_cooling_down(), "concurrent success cleared cooldown pre-check");
        hook_fired_cb.store(true, Ordering::SeqCst);
    }));
    app_f.spawn_kb_backfill("alpha", src_f.clone());

    let done_f = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let tree = app_f.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app_f.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if hook_fired.load(Ordering::SeqCst)
                && tree.as_deref() == Some(key_f.as_str())
                && null_vecs == 0
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("RetryableFail interleaved BEFORE cooldown check must still retry and auto-complete");
    assert!(done_f);
    assert!(f_calls.load(Ordering::SeqCst) >= 3);
    f_server.abort();

    server.abort();
}

#[tokio::test]
async fn r15_regressions_slow_backfill_invalid_query_vector_and_grouped_code_and() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::Duration;

    struct SlowStaticSource {
        tree: Mutex<(String, Vec<(String, String)>)>,
    }
    impl crate::KnowledgeSource for SlowStaticSource {
        fn knowledge_tree(&self, _project: &str) -> Option<(String, Option<String>)> {
            let g = self.tree.lock().unwrap();
            Some(("alpha-repo".into(), Some(g.0.clone())))
        }
        fn knowledge_documents(
            &self,
            _project: &str,
            _tree: &str,
        ) -> crate::Result<Vec<(String, String)>> {
            let g = self.tree.lock().unwrap();
            Ok(g.1.clone())
        }
    }

    // 1. Regression (r15 #2): embedding service takes 650ms per batch (>500ms foreground cap,
    //    well within client's 2s timeout). Foreground search stays snappy (falls back to FTS5),
    //    and background backfill uses the full 2s timeout to auto-complete ALL vectors with ZERO
    //    second query!
    let slow_calls = Arc::new(AtomicUsize::new(0));
    let slow_calls_srv = slow_calls.clone();
    let slow_router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let calls = slow_calls_srv.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(650)).await;
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": [0.7, 0.3, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let slow_endpoint = format!("http://{slow_addr}/v1/embeddings");
    let slow_server = tokio::spawn(async move {
        let _ = axum::serve(slow_listener, slow_router).await;
    });
    let doc_slow = (0..8)
        .map(|i| format!("## SlowSec{i:02}\n\n慢速但健康的嵌入服务补建第 {i:02} 节。\n"))
        .collect::<Vec<_>>()
        .join("\n");
    let src_slow = Arc::new(SlowStaticSource {
        tree: Mutex::new(("tree-slow650".into(), vec![("slow.md".into(), doc_slow)])),
    });
    let app_slow = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&slow_endpoint, "slow-650ms-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_slow.clone())
    .unwrap();
    let policy_slow = app_slow.import_policy("alpha").unwrap();
    let key_slow = format!("tree-slow650:{policy_slow}");

    let fg = app_slow.search_kb("alpha", "慢速 嵌入", 3, None).await.unwrap();
    assert_eq!(fg["mode"], "fts5");
    assert!(!fg["hits"].as_array().unwrap().is_empty());

    let filled = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let tree = app_slow.followed("alpha", "alpha-repo").unwrap();
            let null_vecs: i64 = {
                let db = app_slow.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree.as_deref() == Some(key_slow.as_str()) && null_vecs == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("background backfill must finish 650ms healthy batches within 2s client timeout");
    assert!(filled);
    slow_server.abort();

    // 2. Regression (r15 #3): query embedding returning empty `[]` or all-zero `[0.0, 0.0, 0.0]`
    //    MUST NOT call `note_embed_success()`; it MUST record failure and enter embed cooldown!
    let return_empty = Arc::new(AtomicBool::new(true));
    let return_empty_srv = return_empty.clone();
    let badvec_router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let empty_mode = return_empty_srv.clone();
            async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let vec_val = if empty_mode.load(Ordering::SeqCst) {
                    json!([])
                } else {
                    json!([0.0, 0.0, 0.0])
                };
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": vec_val.clone()}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let badvec_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let badvec_addr = badvec_listener.local_addr().unwrap();
    let badvec_endpoint = format!("http://{badvec_addr}/v1/embeddings");
    let badvec_server = tokio::spawn(async move {
        let _ = axum::serve(badvec_listener, badvec_router).await;
    });
    let app_bad = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&badvec_endpoint, "badvec-v1")
            .unwrap(),
    );
    app_bad.set_embed_retry_override_for_test(Some(Duration::from_secs(30)));
    app_bad
        .index_markdown(
            "alpha",
            "docs/badvec.md",
            "# BadVec\n\nfallback fts document\n",
            &[],
        )
        .unwrap();
    app_bad.note_embed_success();
    assert!(!app_bad.embed_cooling_down());

    // Empty vector `[]` -> must enter cooldown (NOT clear backoff!).
    let res_empty = app_bad.search_kb("alpha", "fallback", 3, None).await.unwrap();
    assert_eq!(res_empty["mode"], "fts5");
    assert!(
        app_bad.embed_cooling_down(),
        "empty query vector must record failure and enter cooldown"
    );

    // Clear cooldown and test all-zero vector `[0.0, 0.0, 0.0]` -> must also enter cooldown!
    return_empty.store(false, Ordering::SeqCst);
    app_bad.note_embed_success();
    assert!(!app_bad.embed_cooling_down());
    let res_zero = app_bad.search_kb("alpha", "fallback", 3, None).await.unwrap();
    assert_eq!(res_zero["mode"], "fts5");
    assert!(
        app_bad.embed_cooling_down(),
        "all-zero query vector must record failure and enter cooldown"
    );
    badvec_server.abort();

    // 3. Regression (r15 #4): short-query AND threshold counts ORIGINAL query terms, not expanded
    //    code variants, and groups spelling variants of the same identifier inside one OR clause!
    let app_q = app(Database::memory().unwrap());
    app_q
        .index_markdown(
            "alpha",
            "docs/status_spam.md",
            "# Status Overview\n\nstatus status status status status status status status status status\n",
            &[],
        )
        .unwrap();
    app_q
        .index_markdown(
            "alpha",
            "docs/bundle_only.md",
            "# Bundle Config\n\nbundle status bundle status bundle status\n",
            &[],
        )
        .unwrap();
    app_q
        .index_markdown(
            "alpha",
            "docs/handover_camel.md",
            "# Handover Guide\n\nCheck bundleHandover status once before handoff.\n",
            &[],
        )
        .unwrap();
    let hit = app_q
        .search_kb("alpha", "bundle_handover status", 1, None)
        .await
        .unwrap();
    let hits = hit["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0]["path"], "docs/handover_camel.md",
        "2-term query `bundle_handover status` must use grouped AND and rank dual-match camelCase doc above status-spam/bundle-only docs: {hits:?}"
    );
}

#[tokio::test]
async fn r16_regressions_slow_query_no_backoff_and_backfill_dim_consistency_and_stable_stamp() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::Duration;

    struct DualProjectSource {
        projects: Mutex<BTreeMap<String, (String, String, Vec<(String, String)>)>>,
    }
    impl crate::KnowledgeSource for DualProjectSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            let g = self.projects.lock().unwrap();
            g.get(project)
                .map(|(repo, tree, _)| (repo.clone(), Some(tree.clone())))
        }
        fn knowledge_documents(
            &self,
            project: &str,
            _tree: &str,
        ) -> crate::Result<Vec<(String, String)>> {
            let g = self.projects.lock().unwrap();
            Ok(g.get(project).map(|(_, _, docs)| docs.clone()).unwrap_or_default())
        }
    }

    // 1. Regression (r16 #2): foreground query hitting its 500ms wait cap MUST fall back to
    //    lexical FTS5 WITHOUT triggering global embed cooldown, so a healthy 650ms embedding
    //    service keeps completing concurrent background backfill without stalling!
    let delay_ms = Arc::new(AtomicUsize::new(650));
    let delay_ms_srv = delay_ms.clone();
    let slow_router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let d = delay_ms_srv.clone();
            async move {
                let ms = d.load(Ordering::SeqCst) as u64;
                if ms > 0 {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": [0.6, 0.8, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let slow_endpoint = format!("http://{slow_addr}/v1/embeddings");
    let slow_server = tokio::spawn(async move {
        let _ = axum::serve(slow_listener, slow_router).await;
    });

    let mut proj_map = BTreeMap::new();
    proj_map.insert(
        "alpha".into(),
        (
            "alpha-repo".into(),
            "tree-r16-slow".into(),
            vec![
                ("keep.md".into(), "## KeepA\n\n未修改文档甲正文。\n".into()),
                ("other.md".into(), "## OtherB\n\n待改文档乙正文。\n".into()),
            ],
        ),
    );
    proj_map.insert(
        "beta".into(),
        (
            "beta-repo".into(),
            "tree-r16-beta-slow".into(),
            vec![("guide.md".into(), "## Guide\n\n跨项目并发后台补建文档。\n".into())],
        ),
    );
    let src_slow = Arc::new(DualProjectSource {
        projects: Mutex::new(proj_map),
    });
    let app_slow = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&slow_endpoint, "r16-slow-650-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_slow.clone())
    .unwrap();
    // Long cooldown override (60s): if foreground query timeout wrongly called `note_embed_failure()`,
    // background backfill for alpha AND beta would stall for 60s instead of completing in ~2s!
    app_slow.set_embed_retry_override_for_test(Some(Duration::from_secs(60)));
    let policy_slow = app_slow.import_policy("alpha").unwrap();
    let key_slow = format!("tree-r16-slow:{policy_slow}");
    let policy_beta = app_slow.import_policy("beta").unwrap();
    let key_beta = format!("tree-r16-beta-slow:{policy_beta}");

    // Concurrent slow foreground search on `alpha` and repository sync/backfill on `beta`!
    let (res_fg, res_beta) = tokio::join!(
        app_slow.search_kb("alpha", "未修改文档", 3, None),
        app_slow.search_kb("beta", "并发后台", 3, None),
    );
    assert_eq!(res_fg.unwrap()["mode"], "fts5");
    assert_eq!(res_beta.unwrap()["mode"], "fts5");
    assert!(
        !app_slow.embed_cooling_down(),
        "500ms foreground query timeout must NOT trigger global embed cooldown!"
    );

    let done_slow = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let tree_a = app_slow.followed("alpha", "alpha-repo").unwrap();
            let tree_b = app_slow.followed("beta", "beta-repo").unwrap();
            let null_vecs: i64 = {
                let db = app_slow.0.database.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id IN ('alpha','beta') AND vector IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            if tree_a.as_deref() == Some(key_slow.as_str())
                && tree_b.as_deref() == Some(key_beta.as_str())
                && null_vecs == 0
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("healthy 650ms service must complete background backfill for both projects without being stalled by 500ms query timeout");
    assert!(done_slow);

    // 2. Regression (r16 #5): after background backfill finished `keep.md` and `other.md`, switch
    //    tree editing ONLY `other.md` -> unchanged `keep.md` MUST NOT be rewritten (verified
    //    deterministically via SQLite write-audit triggers on `kb_sections` + body/stamp checks,
    //    immune to SQLite max-rowid reuse!).
    let (keep_stamp_before, other_stamp_before): (String, String) = {
        let db = app_slow.0.database.lock().unwrap();
        db.execute_batch(
            "CREATE TEMP TABLE test_kb_writes (op TEXT NOT NULL, path TEXT NOT NULL);
             CREATE TEMP TRIGGER tr_test_kb_del AFTER DELETE ON kb_sections BEGIN
               INSERT INTO test_kb_writes(op, path) VALUES ('del', OLD.path);
             END;
             CREATE TEMP TRIGGER tr_test_kb_ins AFTER INSERT ON kb_sections BEGIN
               INSERT INTO test_kb_writes(op, path) VALUES ('ins', NEW.path);
             END;",
        )
        .unwrap();
        let ks: String = db
            .query_row(
                "SELECT stamp FROM kb_import_stamps WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/keep.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let os: String = db
            .query_row(
                "SELECT stamp FROM kb_import_stamps WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/other.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (ks, os)
    };
    assert!(
        keep_stamp_before.starts_with("git:"),
        "backfilled doc must retain deterministic git content stamp: {keep_stamp_before}"
    );
    delay_ms.store(0, Ordering::SeqCst);
    {
        let mut g = src_slow.projects.lock().unwrap();
        g.insert(
            "alpha".into(),
            (
                "alpha-repo".into(),
                "tree-r16-slow-v2".into(),
                vec![
                    ("keep.md".into(), "## KeepA\n\n未修改文档甲正文。\n".into()),
                    ("other.md".into(), "## OtherB\n\n已更新文档乙新正文。\n".into()),
                ],
            ),
        );
    }
    app_slow.follow_repository("alpha").await;
    let (write_log, keep_stamp_after, other_stamp_after, other_body_after): (
        Vec<(String, String)>,
        String,
        String,
        String,
    ) = {
        let db = app_slow.0.database.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT op, path FROM test_kb_writes ORDER BY rowid")
            .unwrap();
        let log: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let ks: String = db
            .query_row(
                "SELECT stamp FROM kb_import_stamps WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/keep.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let os: String = db
            .query_row(
                "SELECT stamp FROM kb_import_stamps WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/other.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let ob: String = db
            .query_row(
                "SELECT body FROM kb_sections WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/other.md'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (log, ks, os, ob)
    };
    assert!(
        write_log.iter().all(|(_, p)| p != "alpha-repo/docs/knowledge/keep.md"),
        "unchanged backfilled doc `keep.md` MUST incur ZERO deletes/inserts on next tree switch: {write_log:?}"
    );
    assert_eq!(
        write_log,
        vec![
            ("del".to_owned(), "alpha-repo/docs/knowledge/other.md".to_owned()),
            ("ins".to_owned(), "alpha-repo/docs/knowledge/other.md".to_owned()),
        ],
        "ONLY edited doc `other.md` should be deleted and re-inserted on tree switch"
    );
    assert_eq!(keep_stamp_after, keep_stamp_before);
    assert_ne!(other_stamp_after, other_stamp_before);
    assert!(
        other_body_after.contains("已更新文档乙新正文"),
        "edited doc body must be updated: {other_body_after}"
    );
    slow_server.abort();

    // 3. Regression (r16 #3): when grouped AND matches < `limit` (e.g. 1 exact match with `limit=3`
    //    and 5 docs spamming `status`), privacy-checked exact AND matches MUST stay ranked FIRST
    //    and remaining slots are backfilled with deduplicated OR hits!
    let app_rank = app(Database::memory().unwrap());
    for i in 0..5 {
        app_rank
            .index_markdown(
                "alpha",
                &format!("docs/spam_{i}.md"),
                &format!(
                    "# Status Spam {i}\n\nstatus status status status status status status status\n"
                ),
                &[],
            )
            .unwrap();
    }
    app_rank
        .index_markdown(
            "alpha",
            "docs/exact_match.md",
            "# Handover Check\n\nSingle mention of bundleHandover and status.\n",
            &[],
        )
        .unwrap();
    let res_rank = app_rank
        .search_kb("alpha", "bundle_handover status", 3, None)
        .await
        .unwrap();
    let rank_hits = res_rank["hits"].as_array().unwrap();
    assert_eq!(rank_hits.len(), 3, "expected 1 exact AND hit + 2 OR backfill hits: {rank_hits:?}");
    assert_eq!(
        rank_hits[0]["path"], "docs/exact_match.md",
        "exact grouped-AND match MUST stay #1 even when exact.len() < limit: {rank_hits:?}"
    );
    // Ensure zero duplicate paths across the returned 3 hits.
    let unique_paths: BTreeSet<&str> = rank_hits
        .iter()
        .filter_map(|h| h["path"].as_str())
        .collect();
    assert_eq!(unique_paths.len(), 3, "OR backfill must deduplicate against exact AND hits: {rank_hits:?}");

    // 4. Regression (r16 #4): mixed-dimension embedding batch (e.g. 3D + 4D in the same batch, OR
    //    a later batch mismatching an already-committed 3D vector) MUST be rejected by BOTH
    //    foreground and background indexing, leaving `:pending_vec` intact and writing ZERO
    //    mismatched vectors until a uniform-dimension response arrives!
    let mixed_mode = Arc::new(AtomicBool::new(true));
    let mixed_mode_srv = mixed_mode.clone();
    let mixed_router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let mixed = mixed_mode_srv.clone();
            async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let data: Vec<Value> = (0..count)
                    .map(|i| {
                        let emb = if mixed.load(Ordering::SeqCst) && i % 2 == 1 {
                            json!([0.5, 0.5, 0.5, 0.5]) // 4D mismatch!
                        } else {
                            json!([0.8, 0.2, 0.0]) // 3D
                        };
                        json!({"index": i, "embedding": emb})
                    })
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let mixed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mixed_addr = mixed_listener.local_addr().unwrap();
    let mixed_endpoint = format!("http://{mixed_addr}/v1/embeddings");
    let mixed_server = tokio::spawn(async move {
        let _ = axum::serve(mixed_listener, mixed_router).await;
    });
    let mut mixed_map = BTreeMap::new();
    mixed_map.insert(
        "alpha".into(),
        (
            "alpha-repo".into(),
            "tree-r16-mixed".into(),
            vec![(
                "mixed.md".into(),
                "## Sec1\n\n第一段正文。\n\n## Sec2\n\n第二段正文。\n".into(),
            )],
        ),
    );
    let src_mixed = Arc::new(DualProjectSource {
        projects: Mutex::new(mixed_map),
    });
    let app_mixed = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&mixed_endpoint, "r16-mixed-v1")
            .unwrap(),
    )
    .with_knowledge_source(src_mixed.clone())
    .unwrap();
    app_mixed.set_embed_retry_override_for_test(Some(Duration::from_millis(120)));
    let policy_mixed = app_mixed.import_policy("alpha").unwrap();
    let key_mixed = format!("tree-r16-mixed:{policy_mixed}");
    let pending_key_mixed = format!("{key_mixed}:pending_vec");

    // Foreground replace with mixed-dim batch -> MUST keep `:pending_vec` and store ZERO vectors!
    app_mixed
        .replace_followed(
            "alpha",
            "alpha-repo",
            vec![(
                "mixed.md".into(),
                "## Sec1\n\n第一段正文。\n\n## Sec2\n\n第二段正文。\n".into(),
            )],
            &policy_mixed,
            &key_mixed,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        app_mixed.followed("alpha", "alpha-repo").unwrap().as_deref(),
        Some(pending_key_mixed.as_str()),
        "mixed-dimension foreground batch must keep :pending_vec"
    );
    {
        let db = app_mixed.0.database.lock().unwrap();
        let non_null: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(non_null, 0, "mixed-dimension foreground batch must write ZERO vectors");
    }

    // Background backfill step with mixed-dim batch -> MUST return RetryableFail, keep `:pending_vec`!
    let step_mixed = app_mixed
        .backfill_one_followed_batch("alpha", "alpha-repo", &key_mixed)
        .await
        .unwrap();
    assert!(
        matches!(step_mixed, super::follow::BackfillStep::RetryableFail),
        "mixed-dimension backfill batch must fail retryably"
    );
    assert_eq!(
        app_mixed.followed("alpha", "alpha-repo").unwrap().as_deref(),
        Some(pending_key_mixed.as_str())
    );

    // Once service returns uniform 3D vectors -> backfill completes cleanly!
    mixed_mode.store(false, Ordering::SeqCst);
    let step_ok = app_mixed
        .backfill_one_followed_batch("alpha", "alpha-repo", &key_mixed)
        .await
        .unwrap();
    assert!(matches!(step_ok, super::follow::BackfillStep::Finished));
    assert_eq!(
        app_mixed.followed("alpha", "alpha-repo").unwrap().as_deref(),
        Some(key_mixed.as_str())
    );
    mixed_server.abort();
}

#[tokio::test]
async fn r18_regression_wrong_dim_query_vector_does_not_clear_backfill_backoff() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::sync::Notify;

    struct StaticSource(Mutex<BTreeMap<String, (String, String, Vec<(String, String)>)>>);
    impl KnowledgeSource for StaticSource {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            let map = self.0.lock().unwrap();
            map.get(project)
                .map(|(repo, tree, _)| (repo.clone(), Some(tree.clone())))
        }
        fn knowledge_documents(&self, project: &str, _tree: &str) -> Result<Vec<(String, String)>> {
            let map = self.0.lock().unwrap();
            Ok(map
                .get(project)
                .map(|(_, _, docs)| docs.clone())
                .unwrap_or_default())
        }
    }

    let wrong_dim = Arc::new(AtomicBool::new(false));
    let pause_query_once = Arc::new(AtomicBool::new(false));
    let query_in_flight = Arc::new(Notify::new());
    let release_query = Arc::new(Notify::new());

    let wrong_dim_srv = wrong_dim.clone();
    let pause_srv = pause_query_once.clone();
    let in_flight_srv = query_in_flight.clone();
    let release_srv = release_query.clone();

    let router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let wrong = wrong_dim_srv.clone();
            let pause = pause_srv.clone();
            let in_flight = in_flight_srv.clone();
            let release = release_srv.clone();
            async move {
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                let is_single_query = inputs.len() == 1
                    && inputs[0]
                        .as_str()
                        .is_some_and(|s| s.contains("错维查询验证"));
                if is_single_query && pause.swap(false, Ordering::SeqCst) {
                    in_flight.notify_one();
                    release.notified().await;
                }
                let use_4d = wrong.load(Ordering::SeqCst);
                let data: Vec<Value> = (0..inputs.len())
                    .map(|i| {
                        let emb = if use_4d {
                            json!([0.5, 0.5, 0.5, 0.5]) // wrong 4D!
                        } else {
                            json!([0.8, 0.2, 0.0]) // committed 3D!
                        };
                        json!({"index": i, "embedding": emb})
                    })
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let mut initial = BTreeMap::new();
    initial.insert(
        "alpha".into(),
        (
            "alpha-repo".into(),
            "tree-r18-v1".into(),
            vec![(
                "doc1.md".into(),
                "# 错维查询验证\n\n已入库三维向量段落内容。\n".into(),
            )],
        ),
    );
    let src = Arc::new(StaticSource(Mutex::new(initial)));
    let app = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "r18-dim-v1")
            .unwrap(),
    )
    .with_knowledge_source(src.clone())
    .unwrap();

    // 1) Commit valid 3D vectors for `alpha` under model `r18-dim-v1`.
    let res_ok = app.search_kb("alpha", "错维查询验证", 5, None).await.unwrap();
    assert_eq!(res_ok["mode"], "hybrid");
    assert!(app.embed_cooldown_remaining().is_none());

    // 2) Add a second document that needs background vector backfill, and switch the embedding
    //    service to return wrong 4D vectors.
    {
        let mut map = src.0.lock().unwrap();
        map.insert(
            "alpha".into(),
            (
                "alpha-repo".into(),
                "tree-r18-v2".into(),
                vec![
                    (
                        "doc1.md".into(),
                        "# 错维查询验证\n\n已入库三维向量段落内容。\n".into(),
                    ),
                    (
                        "doc2.md".into(),
                        "# 第二篇待补\n\n待后台补建向量的新文档段落。\n".into(),
                    ),
                ],
            ),
        );
    }
    let policy = app.import_policy("alpha").unwrap();
    let key_v2 = format!("tree-r18-v2:{policy}");
    wrong_dim.store(true, Ordering::SeqCst);
    // Replace followed tree while wrong-dim is active so `doc2.md` stays NULL vector (`:pending_vec`).
    app.replace_followed(
        "alpha",
        "alpha-repo",
        vec![
            (
                "doc1.md".into(),
                "# 错维查询验证\n\n已入库三维向量段落内容。\n".into(),
            ),
            (
                "doc2.md".into(),
                "# 第二篇待补\n\n待后台补建向量的新文档段落。\n".into(),
            ),
        ],
        &policy,
        &key_v2,
        None,
    )
    .await
    .unwrap();
    // Clear backoff so the foreground query can enter `/v1/embeddings` BEFORE concurrent backfill fails.
    app.note_embed_success();
    app.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
    pause_query_once.store(true, Ordering::SeqCst);

    // 3) Interleave: start foreground `search_kb` so its 4D request is in flight, then run
    //    background `backfill_one_followed_batch` which receives 4D and sets a 60s global backoff,
    //    then let `search_kb`'s 4D response return!
    let app_q = app.clone();
    let q_task = tokio::spawn(async move {
        app_q.search_kb("alpha", "错维查询验证", 5, None).await.unwrap()
    });
    query_in_flight.notified().await;

    let step = app
        .backfill_one_followed_batch("alpha", "alpha-repo", &key_v2)
        .await
        .unwrap();
    assert!(
        matches!(step, super::follow::BackfillStep::RetryableFail),
        "backfill must reject 4D mismatch against committed 3D model vectors"
    );
    assert!(
        app.embed_cooldown_remaining().is_some(),
        "backfill dimension mismatch must activate global backoff"
    );

    // Unblock the in-flight wrong-dim query response.
    release_query.notify_one();
    let res_bad = q_task.await.unwrap();
    assert_eq!(
        res_bad["mode"], "fts5",
        "wrong-dimension query vector must fall back to lexical fts5"
    );
    assert!(
        app.embed_cooldown_remaining().is_some(),
        "wrong-dimension query response MUST NOT clear global backoff set by concurrent backfill"
    );

    // 4) Standalone wrong-dim query (starting from cleared backoff) must ALSO enter global backoff!
    app.note_embed_success();
    let res_bad2 = app.search_kb("alpha", "错维查询验证", 5, None).await.unwrap();
    assert_eq!(res_bad2["mode"], "fts5");
    assert!(
        app.embed_cooldown_remaining().is_some(),
        "standalone wrong-dimension query response must record embed failure and enter backoff"
    );

    server.abort();
}

#[tokio::test]
async fn r19_regressions_untagged_legacy_dim_check_and_deferred_replace_embed_success() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::sync::Notify;

    // Part A (r19 #2):
    // 1) When a project ONLY has untagged legacy/manual 3D vectors (`index_markdown`, no model tag),
    //    a wrong-dim 4D query response MUST still be rejected before `note_fg_query_embed_success`
    //    and MUST NOT clear global backoff set by concurrent backfill!
    // 2) Server-generated `index_with_embeddings` MUST persist `model_tag` in `kb_tree_terms`!
    let return_4d = Arc::new(AtomicBool::new(false));
    let pause_query = Arc::new(AtomicBool::new(false));
    let query_entered = Arc::new(Notify::new());
    let query_release = Arc::new(Notify::new());

    let return_4d_srv = return_4d.clone();
    let pause_srv = pause_query.clone();
    let entered_srv = query_entered.clone();
    let release_srv = query_release.clone();

    let router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let use_4d = return_4d_srv.clone();
            let pause = pause_srv.clone();
            let entered = entered_srv.clone();
            let release = release_srv.clone();
            async move {
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                let is_query = inputs.len() == 1
                    && inputs[0].as_str().is_some_and(|s| s.contains("未标记旧向量"));
                if is_query && pause.swap(false, Ordering::SeqCst) {
                    entered.notify_one();
                    release.notified().await;
                }
                let data: Vec<Value> = (0..inputs.len())
                    .map(|i| {
                        let emb = if use_4d.load(Ordering::SeqCst) {
                            json!([0.5, 0.5, 0.5, 0.5])
                        } else {
                            json!([0.8, 0.2, 0.0])
                        };
                        json!({"index": i, "embedding": emb})
                    })
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let app_a = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&endpoint, "r19-untagged-v1")
            .unwrap(),
    );
    // Seed ONLY untagged 3D vector via manual `index_markdown` (0 model tags in kb_tree_terms!).
    app_a
        .index_markdown(
            "alpha",
            "docs/legacy.md",
            "# 未标记旧向量\n\n仅含未标记三维向量的旧文档正文。\n",
            &[vec![0.8, 0.2, 0.0]],
        )
        .unwrap();
    app_a.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
    return_4d.store(true, Ordering::SeqCst);
    pause_query.store(true, Ordering::SeqCst);

    let app_q = app_a.clone();
    let q_task = tokio::spawn(async move {
        app_q.search_kb("alpha", "未标记旧向量", 5, None).await.unwrap()
    });
    query_entered.notified().await;
    // Simulate concurrent backfill setting global backoff while the 4D query is in flight.
    app_a.note_embed_failure();
    assert!(app_a.embed_cooldown_remaining().is_some());
    query_release.notify_one();

    let res = q_task.await.unwrap();
    assert_eq!(res["mode"], "fts5", "4D query against untagged 3D vectors must fall back to fts5");
    assert!(
        app_a.embed_cooldown_remaining().is_some(),
        "4D query against untagged 3D vectors MUST NOT clear global backoff"
    );

    // Also confirm `index_with_embeddings` saves `model_tag` into `kb_tree_terms`!
    return_4d.store(false, Ordering::SeqCst);
    app_a.note_embed_success();
    app_a
        .index_with_embeddings(
            "beta",
            "docs/manual_embed.md",
            "# 服务端生成\n\n服务端嵌入导入文档正文。\n",
        )
        .await
        .unwrap();
    let tag = super::embedding_model_tag(app_a.0.outbound.embedding_source()).unwrap();
    {
        let db = app_a.0.database.lock().unwrap();
        let tagged_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM kb_tree_terms WHERE project_id='beta' AND term=?1",
                [tag.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tagged_count, 1, "index_with_embeddings must persist model_tag");
    }
    server.abort();

    // Part B (r19 #3): `replace_followed` MUST NOT call `note_embed_success()` BEFORE final
    // transaction commit + committed-dimension check!
    // When `beta` computes 4D vectors (on an initially empty DB) while `alpha` concurrently
    // commits 3D vectors first and an embed failure sets 60s global backoff, `beta` MUST NEVER
    // wake/clear backoff before its tx sees the 3D mismatch and drops its 4D vectors!
    let beta_computed = Arc::new(Notify::new());
    let beta_continue = Arc::new(Notify::new());
    let beta_computed_srv = beta_computed.clone();
    let beta_continue_srv = beta_continue.clone();
    let race_router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let computed = beta_computed_srv.clone();
            let cont = beta_continue_srv.clone();
            async move {
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                let is_beta = inputs
                    .first()
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.contains("项目乙并发首录"));
                if is_beta {
                    computed.notify_one();
                    cont.notified().await;
                }
                let data: Vec<Value> = (0..inputs.len())
                    .map(|i| {
                        let emb = if is_beta {
                            json!([0.5, 0.5, 0.5, 0.5]) // 4D for beta
                        } else {
                            json!([0.8, 0.2, 0.0]) // 3D for alpha
                        };
                        json!({"index": i, "embedding": emb})
                    })
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let race_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let race_addr = race_listener.local_addr().unwrap();
    let race_endpoint = format!("http://{race_addr}/v1/embeddings");
    let race_server = tokio::spawn(async move {
        let _ = axum::serve(race_listener, race_router).await;
    });

    let app_b = app_with_outbound(
        Database::memory().unwrap(),
        Outbound::default()
            .with_embeddings(&race_endpoint, "r19-race-v1")
            .unwrap(),
    );
    app_b.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
    let pol_a = app_b.import_policy("alpha").unwrap();
    let pol_b = app_b.import_policy("beta").unwrap();
    let key_a = format!("tree-a:{pol_a}");
    let key_b = format!("tree-b:{pol_b}");

    // Start `beta` first while DB has 0 vectors (`expected_dim = None`).
    let app_beta = app_b.clone();
    let key_b_cl = key_b.clone();
    let pol_b_cl = pol_b.clone();
    let beta_task = tokio::spawn(async move {
        app_beta
            .replace_followed(
                "beta",
                "beta-repo",
                vec![("b.md".into(), "# 项目乙并发首录\n\n测试并发首录维度竞态。\n".into())],
                &pol_b_cl,
                &key_b_cl,
                None,
            )
            .await
            .unwrap()
    });
    beta_computed.notified().await;

    // While `beta` is paused in `/v1/embeddings`, `alpha` commits 3D vectors first, then a
    // failure activates 60s global backoff!
    let alpha_pending = app_b
        .replace_followed(
            "alpha",
            "alpha-repo",
            vec![("a.md".into(), "# 项目甲先提交\n\n确立三维向量维度。\n".into())],
            &pol_a,
            &key_a,
            None,
        )
        .await
        .unwrap();
    assert!(!alpha_pending, "alpha 3D commit must complete with all vectors");

    // Register a waiter on `kb_backfill_wake` + set 60s global backoff BEFORE unblocking `beta`!
    app_b.note_embed_failure();
    let wake_observed = Arc::new(AtomicBool::new(false));
    let wake_obs_bg = wake_observed.clone();
    let wake_notify = app_b.0.kb_backfill_wake.clone();
    let watcher = tokio::spawn(async move {
        wake_notify.notified().await;
        wake_obs_bg.store(true, Ordering::SeqCst);
    });
    tokio::task::yield_now().await;

    // Unblock `beta`: its 4D batch returns, MUST NOT call `note_embed_success()` pre-commit,
    // enters Immediate tx, sees `alpha`'s committed 3D, drops 4D (`:pending_vec`), and keeps backoff!
    beta_continue.notify_one();
    let beta_pending = beta_task.await.unwrap();
    tokio::task::yield_now().await;
    watcher.abort();

    assert!(beta_pending, "beta 4D mismatch must drop vectors and return pending=true");
    assert!(
        !wake_observed.load(Ordering::SeqCst),
        "beta MUST NOT wake sleeping backfill workers before final tx commit + dim verification"
    );
    assert!(
        app_b.embed_cooldown_remaining().is_some(),
        "beta 4D mismatch MUST keep global backoff active"
    );
    race_server.abort();
}

#[tokio::test]
async fn r20_regressions_import_dim_guard_untagged_mixed_model_filter_and_zero_row_backfill() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use tokio::sync::Notify;

    // -------------------------------------------------------------------------
    // Part A (r20 #1): `index_with_embeddings` & `index_repository` enforce
    // same-model dimensionality inside the `Immediate` write tx AND across all
    // pending files of a repository import!
    // -------------------------------------------------------------------------
    {
        let beta_entered = Arc::new(Notify::new());
        let beta_release = Arc::new(Notify::new());
        let beta_entered_srv = beta_entered.clone();
        let beta_release_srv = beta_release.clone();
        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| {
                let entered = beta_entered_srv.clone();
                let release = beta_release_srv.clone();
                async move {
                    let inputs = body["input"].as_array().cloned().unwrap_or_default();
                    let first = inputs
                        .first()
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let is_beta_race = first.contains("并发单文档乙");
                    if is_beta_race {
                        entered.notify_one();
                        release.notified().await;
                    }
                    let use_4d = is_beta_race
                        || first.contains("混维文件二")
                        || first.contains("整仓全四维");
                    let data: Vec<Value> = (0..inputs.len())
                        .map(|i| {
                            let emb = if use_4d {
                                json!([0.5, 0.5, 0.5, 0.5])
                            } else {
                                json!([0.8, 0.2, 0.0])
                            };
                            json!({"index": i, "embedding": emb})
                        })
                        .collect();
                    (StatusCode::OK, AxumJson(json!({"data": data})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        // A1: concurrent `index_with_embeddings` — `beta` starts on empty DB (computes 4D)
        // while `alpha` commits 3D first; `beta`'s Immediate tx must reject 4D, store NULL
        // vector with 0 model tags, and trigger global backoff!
        let app_a = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r20-dim-v1")
                .unwrap(),
        );
        app_a.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
        let app_beta = app_a.clone();
        let beta_task = tokio::spawn(async move {
            app_beta
                .index_with_embeddings("beta", "docs/b.md", "# 并发单文档乙\n\n四维并发正文。\n")
                .await
                .unwrap();
        });
        beta_entered.notified().await;
        app_a
            .index_with_embeddings("alpha", "docs/a.md", "# 先行单文档甲\n\n确立三维维度。\n")
            .await
            .unwrap();
        beta_release.notify_one();
        beta_task.await.unwrap();
        {
            let db = app_a.0.database.lock().unwrap();
            let beta_vecs: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='beta' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let beta_tags: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_tree_terms WHERE project_id='beta' AND term LIKE ?1",
                    [format!("{EMBED_MODEL_TAG_PREFIX}%")],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(beta_vecs, 0, "concurrent wrong-dim single-doc import must store NULL vector");
            assert_eq!(beta_tags, 0, "concurrent wrong-dim single-doc import must write 0 model tags");
        }
        assert!(
            app_a.embed_cooldown_remaining().is_some(),
            "single-doc tx dim mismatch must trigger global backoff"
        );

        // A2: cross-file mixed-dim `index_repository` on fresh DB — `a.md` gets 3D and `b.md`
        // gets 4D in the same import; MUST reject BOTH files' vectors and clear file stamps!
        let app_mix = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r20-mix-v1")
                .unwrap(),
        );
        app_mix.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
        let mix_root = std::env::temp_dir().join(format!(
            "vessel-kb-r20-mix-{}-{}",
            std::process::id(),
            crate::now_sql()
        ));
        let _mix_guard = Export(mix_root.clone());
        let mix_guides = mix_root.join("docs/knowledge");
        fs::create_dir_all(&mix_guides).unwrap();
        fs::write(mix_guides.join("a.md"), "# 混维文件一\n\n三维文档。\n").unwrap();
        fs::write(mix_guides.join("b.md"), "# 混维文件二\n\n四维文档。\n").unwrap();
        assert_eq!(
            app_mix
                .index_repository("alpha", "alpha-repo", &mix_root)
                .await
                .unwrap(),
            2
        );
        {
            let db = app_mix.0.database.lock().unwrap();
            let non_null: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let real_stamps: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_import_stamps WHERE project_id='alpha' AND stamp NOT LIKE ':%'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(non_null, 0, "cross-file mixed-dim index_repository must commit 0 vectors");
            assert_eq!(real_stamps, 0, "cross-file mixed-dim index_repository must drop skip stamps");
        }
        assert!(
            app_mix.embed_cooldown_remaining().is_some(),
            "cross-file mixed-dim index_repository must trigger global backoff"
        );

        // A3: uniform 4D `index_repository` on `beta` against already-committed 3D in `alpha`
        // under the same model tag -> tx rejects ALL 4D vectors!
        app_a.note_embed_success();
        let uni_root = std::env::temp_dir().join(format!(
            "vessel-kb-r20-uni4d-{}-{}",
            std::process::id(),
            crate::now_sql()
        ));
        let _uni_guard = Export(uni_root.clone());
        let uni_guides = uni_root.join("docs/knowledge");
        fs::create_dir_all(&uni_guides).unwrap();
        fs::write(uni_guides.join("c.md"), "# 整仓全四维\n\n四维整仓导入。\n").unwrap();
        assert_eq!(
            app_a
                .index_repository("beta", "beta-repo", &uni_root)
                .await
                .unwrap(),
            1
        );
        {
            let db = app_a.0.database.lock().unwrap();
            let beta_vecs: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='beta' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(beta_vecs, 0, "index_repository uniform 4D vs committed 3D must drop all vectors");
        }
        assert!(
            app_a.embed_cooldown_remaining().is_some(),
            "index_repository tx dim mismatch must trigger global backoff"
        );
        server.abort();
    }

    // -------------------------------------------------------------------------
    // Part B (r20 #2): Untagged manual vectors with mixed dimensions (3D doc first,
    // 4D doc second) MUST NOT reject a healthy 4D query or trigger global backoff!
    // And when only untagged 3D exists with an active backoff, backoff stays intact.
    // -------------------------------------------------------------------------
    {
        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| async move {
                let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                let data: Vec<Value> = (0..count)
                    .map(|i| json!({"index": i, "embedding": [0.0, 1.0, 0.0, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app_u = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r20-untagged-mix-v1")
                .unwrap(),
        );
        app_u.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
        // Alphabetically FIRST doc is untagged 3D; SECOND doc is untagged 4D.
        app_u
            .index_markdown(
                "alpha",
                "docs/a_first_3d.md",
                "# 首条三维\n\n旧三维手工文档。\n",
                &[vec![1.0, 0.0, 0.0]],
            )
            .unwrap();
        app_u
            .index_markdown(
                "alpha",
                "docs/b_second_4d.md",
                "# 次条四维\n\n有效四维手工文档。\n",
                &[vec![0.0, 1.0, 0.0, 0.0]],
            )
            .unwrap();

        let res = app_u
            .search_kb("alpha", "无词法交集探针", 5, None)
            .await
            .unwrap();
        assert_eq!(
            res["mode"], "hybrid",
            "healthy 4D query must match compatible 4D untagged doc despite earlier 3D untagged doc"
        );
        let hits = res["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["path"], "docs/b_second_4d.md");
        assert!(
            app_u.embed_cooldown_remaining().is_none(),
            "healthy 4D query against mixed untagged docs MUST NOT arm global backoff"
        );

        // With ONLY untagged 3D vectors and active backoff, backoff must remain untouched.
        app_u
            .index_markdown(
                "beta",
                "docs/only_3d.md",
                "# 仅三维\n\n三维正文。\n",
                &[vec![1.0, 0.0, 0.0]],
            )
            .unwrap();
        app_u.note_embed_failure();
        let res_beta = app_u.search_kb("beta", "仅三维", 5, None).await.unwrap();
        assert_eq!(res_beta["mode"], "fts5");
        assert!(
            app_u.embed_cooldown_remaining().is_some(),
            "untagged-only project search MUST keep existing global backoff state unchanged"
        );
        server.abort();
    }

    // -------------------------------------------------------------------------
    // Part C (r20 #4): Same-dimension model switch MUST exclude vectors tagged
    // with another model in `semantic_ranks` while preserving current-model and
    // untagged legacy vectors!
    // -------------------------------------------------------------------------
    {
        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| async move {
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                let first = inputs.first().and_then(Value::as_str).unwrap_or_default();
                // Model A indexes `old_model.md` along [1,0,0]; Model B indexes `new_model.md`
                // along [0,1,0]; Model B query uses [1,0,0] (cosine 1.0 with old_model.md!).
                let vec_val = if first.contains("新模型文档") {
                    json!([0.0, 1.0, 0.0])
                } else {
                    json!([1.0, 0.0, 0.0])
                };
                let data: Vec<Value> = (0..inputs.len())
                    .map(|i| json!({"index": i, "embedding": vec_val}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let db_dir = std::env::temp_dir().join(format!(
            "vessel-kb-r20-model-switch-{}-{}",
            std::process::id(),
            crate::now_sql()
        ));
        let _db_guard = Export(db_dir.clone());
        fs::create_dir_all(&db_dir).unwrap();
        let db_path = db_dir.join("kb.sqlite");

        // Index old doc under Model A (3D: [1,0,0]).
        let app_m1 = app_with_outbound(
            Database::open(&db_path).unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "same-dim-model-A")
                .unwrap(),
        );
        app_m1
            .index_with_embeddings(
                "alpha",
                "docs/old_model.md",
                "# 旧模型文档\n\n旧模型语义正文。\n",
            )
            .await
            .unwrap();
        drop(app_m1);

        // Switch to Model B (same dimension 3D!) on the SAME database.
        let app_m2 = app_with_outbound(
            Database::open(&db_path).unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "same-dim-model-B")
                .unwrap(),
        );
        // Before any Model B doc exists, Model B query [1,0,0] MUST exclude Model A's [1,0,0]!
        let only_old = app_m2
            .search_kb("alpha", "零交集纯向量探针", 5, None)
            .await
            .unwrap();
        assert_eq!(
            only_old["mode"], "fts5",
            "same-dim Model B query MUST NOT score Model A vectors"
        );
        assert!(only_old["hits"].as_array().unwrap().is_empty());

        // Index a Model B doc ([0,1,0]) and search with lexical hit on `new_model.md` +
        // query vector [1,0,0]: `old_model.md` (cosine 1.0 under Model A) MUST NOT appear!
        app_m2
            .index_with_embeddings(
                "alpha",
                "docs/new_model.md",
                "# 新模型文档\n\n唯一锚点词。\n",
            )
            .await
            .unwrap();
        let with_new = app_m2
            .search_kb("alpha", "唯一锚点词", 5, None)
            .await
            .unwrap();
        let paths: Vec<&str> = with_new["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            vec!["docs/new_model.md"],
            "Model A's same-dim vector MUST NOT crowd out or inject into Model B results"
        );

        // Untagged manual 3D doc STILL participates in Model B semantic ranking.
        app_m2
            .index_markdown(
                "alpha",
                "docs/legacy_untagged.md",
                "# 未标记文档\n\n历史手动导入正文。\n",
                &[vec![1.0, 0.0, 0.0]],
            )
            .unwrap();
        let with_legacy = app_m2
            .search_kb("alpha", "零交集纯向量探针", 5, None)
            .await
            .unwrap();
        assert_eq!(with_legacy["mode"], "hybrid");
        let legacy_paths: Vec<&str> = with_legacy["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap())
            .collect();
        assert!(
            legacy_paths.contains(&"docs/legacy_untagged.md"),
            "untagged legacy 3D vector must remain searchable"
        );
        assert!(
            !legacy_paths.contains(&"docs/old_model.md"),
            "other-model 3D vector must remain excluded even alongside untagged vectors"
        );
        server.abort();
    }

    // -------------------------------------------------------------------------
    // Part D (r20 #5): When a concurrent manual import replaces EVERY section
    // in a backfill batch while `/v1/embeddings` is in flight (`updated_rows == 0`),
    // `backfill_one_followed_batch` MUST NOT clear global backoff or wake workers!
    // -------------------------------------------------------------------------
    {
        let bf_entered = Arc::new(Notify::new());
        let bf_release = Arc::new(Notify::new());
        let pause_bf = Arc::new(AtomicBool::new(false));
        let call_num = Arc::new(AtomicUsize::new(0));
        let bf_entered_srv = bf_entered.clone();
        let bf_release_srv = bf_release.clone();
        let pause_bf_srv = pause_bf.clone();
        let call_num_srv = call_num.clone();

        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| {
                let entered = bf_entered_srv.clone();
                let release = bf_release_srv.clone();
                let pause = pause_bf_srv.clone();
                let calls = call_num_srv.clone();
                async move {
                    let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    if n == 1 && !pause.load(Ordering::SeqCst) {
                        // Seed step: let batch 2 exceed fg deadline so 16 rows remain NULL.
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    } else if pause.load(Ordering::SeqCst) {
                        entered.notify_one();
                        release.notified().await;
                    }
                    let data: Vec<Value> = (0..count)
                        .map(|i| json!({"index": i, "embedding": [0.8, 0.2, 0.0]}))
                        .collect();
                    (StatusCode::OK, AxumJson(json!({"data": data})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app_bf = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r20-zero-row-v1")
                .unwrap(),
        );
        app_bf.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
        let policy = app_bf.import_policy("alpha").unwrap();
        let key1 = format!("tree-r20-zero:{policy}");
        let mut doc32 = String::new();
        for i in 0..32 {
            doc32.push_str(&format!("# ZeroRowSec {i}\nContent {i} quartz.\n\n"));
        }
        let pending = app_bf
            .replace_followed(
                "alpha",
                "alpha-repo",
                vec![("shared.md".into(), doc32)],
                &policy,
                &key1,
                Some(Instant::now() + std::time::Duration::from_millis(250)),
            )
            .await
            .unwrap();
        assert!(pending, "seed must leave batch 2 NULL");

        // Launch backfill and pause inside `/v1/embeddings`.
        pause_bf.store(true, Ordering::SeqCst);
        let app_bg = app_bf.clone();
        let key_bg = key1.clone();
        let bf_task = tokio::spawn(async move {
            app_bg
                .backfill_one_followed_batch("alpha", "alpha-repo", &key_bg)
                .await
                .unwrap()
        });
        bf_entered.notified().await;

        // Concurrently replace the ENTIRE document via manual import (new section IDs!)
        // and arm 60s global backoff + wake watcher BEFORE unblocking backfill!
        app_bf
            .index_markdown(
                "alpha",
                "alpha-repo/docs/knowledge/shared.md",
                "# 手动替换整篇\n\n全新内容与新主键。\n",
                &[vec![0.8, 0.2, 0.0]],
            )
            .unwrap();
        app_bf.note_embed_failure();
        let wake_observed = Arc::new(AtomicBool::new(false));
        let wake_obs_bg = wake_observed.clone();
        let wake_notify = app_bf.0.kb_backfill_wake.clone();
        let watcher = tokio::spawn(async move {
            wake_notify.notified().await;
            wake_obs_bg.store(true, Ordering::SeqCst);
        });
        tokio::task::yield_now().await;

        bf_release.notify_one();
        let step = bf_task.await.unwrap();
        tokio::task::yield_now().await;
        watcher.abort();

        assert_eq!(step, super::follow::BackfillStep::Finished);
        assert!(
            app_bf.embed_cooldown_remaining().is_some(),
            "0-row conditional backfill commit MUST NOT clear global backoff"
        );
        assert!(
            !wake_observed.load(Ordering::SeqCst),
            "0-row conditional backfill commit MUST NOT wake other sleeping backfill tasks"
        );
        server.abort();
    }
}

#[tokio::test]
async fn r21_regressions_persisted_model_dim_across_retries_and_intra_file_mixed_dim() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    // -------------------------------------------------------------------------
    // Part A (r21 #4): Model-level persisted dimensionality (`kb_model_dims`)
    // survives overwriting the LAST tagged document with NULL vectors on a
    // wrong-dim glitch, so consecutive retries NEVER adopt the wrong dim as
    // a new baseline, and service restoration cleanly indexes & searches 3D!
    // -------------------------------------------------------------------------
    {
        let glitch_4d = Arc::new(AtomicBool::new(false));
        let glitch_srv = glitch_4d.clone();
        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| {
                let g = glitch_srv.clone();
                async move {
                    let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                    let emb = if g.load(Ordering::SeqCst) {
                        json!([0.5, 0.5, 0.5, 0.5])
                    } else {
                        json!([0.8, 0.2, 0.0])
                    };
                    let data: Vec<Value> = (0..count)
                        .map(|i| json!({"index": i, "embedding": emb}))
                        .collect();
                    (StatusCode::OK, AxumJson(json!({"data": data})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app_d = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r21-persist-dim-v1")
                .unwrap(),
        );
        app_d.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));

        // 1) Initial healthy 3D single-document import establishes dim=3 in `kb_model_dims`.
        app_d
            .index_with_embeddings("alpha", "docs/only.md", "# 唯一文档\n\n初始三维正文。\n")
            .await
            .unwrap();
        {
            let db = app_d.0.database.lock().unwrap();
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 1);
        }

        // 2) Server glitches to 4D -> overwrite the ONLY doc: drops 4D (now 0 non-null vectors
        //    in `kb_sections`), arms backoff, while `kb_model_dims` retains dim=3!
        glitch_4d.store(true, Ordering::SeqCst);
        app_d
            .index_with_embeddings("alpha", "docs/only.md", "# 唯一文档\n\n错维重试一。\n")
            .await
            .unwrap();
        {
            let db = app_d.0.database.lock().unwrap();
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "first 4D glitch must drop 4D vector");
        }
        assert!(app_d.embed_cooldown_remaining().is_some());

        // 3) Consecutive retry while server STILL returns 4D (even with 0 non-null vectors in
        //    `kb_sections`!): MUST STILL reject 4D using persisted `kb_model_dims`!
        app_d.note_embed_success();
        app_d
            .index_with_embeddings("alpha", "docs/only.md", "# 唯一文档\n\n错维重试二。\n")
            .await
            .unwrap();
        {
            let db = app_d.0.database.lock().unwrap();
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                count, 0,
                "consecutive 4D retry MUST NOT poison model dim baseline to 4D"
            );
        }
        assert!(
            app_d.embed_cooldown_remaining().is_some(),
            "consecutive 4D retry must re-arm global backoff"
        );

        // 4) Service returns to healthy 3D -> import & semantic query succeed cleanly!
        glitch_4d.store(false, Ordering::SeqCst);
        app_d.note_embed_success();
        app_d
            .index_with_embeddings("alpha", "docs/only.md", "# 唯一文档\n\n恢复三维正常正文。\n")
            .await
            .unwrap();
        let q = app_d.search_kb("alpha", "零交集纯向量探针", 5, None).await.unwrap();
        assert_eq!(
            q["mode"], "hybrid",
            "healthy 3D query must succeed after service returns to 3D"
        );
        assert_eq!(q["hits"].as_array().unwrap().len(), 1);
        server.abort();
    }

    // -------------------------------------------------------------------------
    // Part B (r21 #5): `page_vectors` propagates intra-file mixed dimensions as
    // an explicit `Failed { dim_conflict: true }` so `index_repository` rejects
    // ALL files' vectors & skip stamps AND triggers backoff (covering both
    // intra-file mixed dim and simultaneous cross-file conflict)!
    // -------------------------------------------------------------------------
    {
        let multi_chunk_idx = Arc::new(AtomicUsize::new(0));
        let multi_idx_srv = multi_chunk_idx.clone();
        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| {
                let idx = multi_idx_srv.clone();
                async move {
                    let inputs = body["input"].as_array().cloned().unwrap_or_default();
                    let first = inputs.first().and_then(Value::as_str).unwrap_or_default();
                    let use_4d = if first.contains("多批文件段") {
                        // Chunk 0 (16 sections) returns 3D; Chunk 1 (4 sections) returns 4D -> intra-file mixed!
                        idx.fetch_add(1, Ordering::SeqCst) > 0
                    } else if first.contains("跨文件四维") {
                        true
                    } else {
                        false
                    };
                    let emb = if use_4d {
                        json!([0.5, 0.5, 0.5, 0.5])
                    } else {
                        json!([0.8, 0.2, 0.0])
                    };
                    let data: Vec<Value> = (0..inputs.len())
                        .map(|i| json!({"index": i, "embedding": emb}))
                        .collect();
                    (StatusCode::OK, AxumJson(json!({"data": data})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        // Case B1: Intra-file mixed dim (multi.md: 20 sections, chunk0=3D, chunk1=4D) alongside
        // clean 3D file (clean.md) -> MUST reject ALL files' vectors & skip stamps + arm backoff!
        let app_intra = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r21-intra-v1")
                .unwrap(),
        );
        app_intra.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
        let root1 = std::env::temp_dir().join(format!(
            "vessel-kb-r21-intra-{}-{}",
            std::process::id(),
            crate::now_sql()
        ));
        let _g1 = Export(root1.clone());
        let guides1 = root1.join("docs/knowledge");
        fs::create_dir_all(&guides1).unwrap();
        let mut multi_md = String::new();
        for i in 0..20 {
            multi_md.push_str(&format!("# 多批文件段 {i}\n段落内容 {i}。\n\n"));
        }
        fs::write(guides1.join("a_multi.md"), &multi_md).unwrap();
        fs::write(guides1.join("b_clean.md"), "# 单批干净文件\n\n三维正文。\n").unwrap();
        assert_eq!(
            app_intra
                .index_repository("alpha", "alpha-repo", &root1)
                .await
                .unwrap(),
            2
        );
        {
            let db = app_intra.0.database.lock().unwrap();
            let vecs: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let stamps: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_import_stamps WHERE project_id='alpha' AND stamp NOT LIKE ':%'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                vecs, 0,
                "intra-file mixed dim must reject vectors across ALL files in index_repository"
            );
            assert_eq!(
                stamps, 0,
                "intra-file mixed dim must drop skip stamps across ALL files"
            );
        }
        assert!(
            app_intra.embed_cooldown_remaining().is_some(),
            "intra-file mixed dim must trigger global backoff"
        );

        // Case B2: Simultaneous intra-file mixed dim + cross-file 3D vs 4D conflict!
        multi_chunk_idx.store(0, Ordering::SeqCst);
        let app_both = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r21-both-v1")
                .unwrap(),
        );
        app_both.set_embed_retry_override_for_test(Some(std::time::Duration::from_secs(60)));
        let root2 = std::env::temp_dir().join(format!(
            "vessel-kb-r21-both-{}-{}",
            std::process::id(),
            crate::now_sql()
        ));
        let _g2 = Export(root2.clone());
        let guides2 = root2.join("docs/knowledge");
        fs::create_dir_all(&guides2).unwrap();
        fs::write(guides2.join("a_multi.md"), &multi_md).unwrap();
        fs::write(guides2.join("b_3d.md"), "# 跨文件三维\n\n三维。\n").unwrap();
        fs::write(guides2.join("c_4d.md"), "# 跨文件四维\n\n四维。\n").unwrap();
        assert_eq!(
            app_both
                .index_repository("alpha", "alpha-repo", &root2)
                .await
                .unwrap(),
            3
        );
        {
            let db = app_both.0.database.lock().unwrap();
            let vecs: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(vecs, 0);
        }
        assert!(app_both.embed_cooldown_remaining().is_some());
        server.abort();
    }
}

#[tokio::test]
async fn r24_regressions_follow_midbatch_policy_and_single_doc_mixed_dim_preserve() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::time::Duration;
    use tokio::sync::Notify;
    use crate::Privacy;

    // -------------------------------------------------------------------------
    // Part A (r24 #4): `follow_repository` / `replace_followed` re-checks BOTH
    // repo authorization (`public_engineering`) AND current `import_policy`
    // (privacy + foreign project labels) BEFORE EVERY embedding batch; when
    // labels change mid-flight, the stale batch is aborted without sending
    // newly-forbidden sections to `/v1/embeddings` and automatically re-synced!
    // -------------------------------------------------------------------------
    {
        struct MutableAccess {
            public_ok: Arc<AtomicBool>,
            foreign_labels: Arc<Mutex<Vec<String>>>,
        }
        impl crate::EmbeddedAccess for MutableAccess {
            fn authenticate(&self, _headers: &axum::http::HeaderMap) -> crate::Result<crate::Identity> {
                Ok(crate::Identity::Member("alice".into()))
            }
            fn project(&self, project: &str) -> Option<crate::Project> {
                (project == "alpha").then(|| crate::Project {
                    public_engineering: self.public_ok.load(Ordering::SeqCst),
                    repos: vec!["alpha-repo".into()],
                    aliases: vec![],
                    allow_deepseek: false,
                })
            }
            fn permits(&self, member: &str, project: &str, _perm: crate::Permission) -> bool {
                member == "alice" && project == "alpha"
            }
            fn projects(&self) -> Vec<String> {
                vec!["alpha".into()]
            }
            fn members(&self, project: &str) -> Vec<String> {
                if project == "alpha" {
                    vec!["alice".into()]
                } else {
                    vec![]
                }
            }
            fn other_project_labels(&self, _project: Option<&str>) -> crate::Result<Vec<String>> {
                Ok(self.foreign_labels.lock().unwrap().clone())
            }
        }
        struct RepoSrc {
            docs: Vec<(String, String)>,
        }
        impl super::KnowledgeSource for RepoSrc {
            fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
                (project == "alpha").then(|| ("alpha-repo".into(), Some("tree-r24".into())))
            }
            fn knowledge_documents(
                &self,
                _project: &str,
                _tree: &str,
            ) -> crate::Result<Vec<(String, String)>> {
                Ok(self.docs.clone())
            }
        }

        let batch1_entered = Arc::new(Notify::new());
        let batch1_release = Arc::new(Notify::new());
        let pause_first = Arc::new(AtomicBool::new(true));
        let sent_inputs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let embed_calls = Arc::new(AtomicUsize::new(0));

        let b1_ent = batch1_entered.clone();
        let b1_rel = batch1_release.clone();
        let p_first = pause_first.clone();
        let s_in = sent_inputs.clone();
        let e_cnt = embed_calls.clone();

        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| {
                let b1_ent = b1_ent.clone();
                let b1_rel = b1_rel.clone();
                let p_first = p_first.clone();
                let s_in = s_in.clone();
                let e_cnt = e_cnt.clone();
                async move {
                    let inputs: Vec<String> = body["input"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    e_cnt.fetch_add(1, Ordering::SeqCst);
                    s_in.lock().unwrap().extend(inputs.iter().cloned());
                    if p_first.swap(false, Ordering::SeqCst) {
                        b1_ent.notify_one();
                        b1_rel.notified().await;
                    }
                    let data: Vec<Value> = (0..inputs.len())
                        .map(|i| json!({"index": i, "embedding": [0.8, 0.2, 0.0]}))
                        .collect();
                    (StatusCode::OK, AxumJson(json!({"data": data})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        // Subtest A1: Foreign project label `gamma-secret` added during batch 1 ->
        // batch 2 (which mentions `gamma-secret`) MUST NOT be sent to `/v1/embeddings`,
        // and `follow_repository` automatically resyncs under the new policy (keeping only safe doc)!
        let mut safe_doc = String::new();
        for i in 0..16 {
            safe_doc.push_str(&format!("# 安全章节 {i}\n\n完全合规的公开正文 {i}。\n\n"));
        }
        let cross_doc = "# 跨项目提及\n\n这里提到了 gamma-secret 的细节。\n".to_owned();
        let public_ok = Arc::new(AtomicBool::new(true));
        let foreign_labels = Arc::new(Mutex::new(Vec::<String>::new()));
        let app_a1 = App::with_embedded_outbound(
            Database::memory().unwrap(),
            Arc::new(MutableAccess {
                public_ok: public_ok.clone(),
                foreign_labels: foreign_labels.clone(),
            }),
            Privacy::new(vec![]),
            vec![],
            None,
            Outbound::default()
                .with_embeddings(&endpoint, "r24-follow-policy-v1")
                .unwrap(),
        )
        .unwrap()
        .with_knowledge_source(Arc::new(RepoSrc {
            docs: vec![
                ("01_safe.md".into(), safe_doc.clone()),
                ("02_cross.md".into(), cross_doc),
            ],
        }))
        .unwrap();

        let app_task = app_a1.clone();
        let handle = tokio::spawn(async move {
            app_task.follow_repository("alpha").await;
        });
        tokio::time::timeout(Duration::from_secs(5), batch1_entered.notified())
            .await
            .expect("batch 1 must enter /v1/embeddings");
        foreign_labels.lock().unwrap().push("gamma-secret".into());
        batch1_release.notify_one();
        handle.await.unwrap();

        {
            let sent = sent_inputs.lock().unwrap();
            assert!(
                !sent.is_empty(),
                "safe batch 1 should have been sent"
            );
            assert!(
                sent.iter().all(|s| !s.contains("gamma-secret")),
                "newly forbidden foreign-project content MUST NEVER reach /v1/embeddings: {sent:?}"
            );
        }
        {
            let db = app_a1.0.database.lock().unwrap();
            let safe_cnt: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/01_safe.md'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let cross_cnt: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND path='alpha-repo/docs/knowledge/02_cross.md'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(safe_cnt, 16, "auto-resync under new policy must index safe doc");
            assert_eq!(cross_cnt, 0, "auto-resync under new policy must exclude newly forbidden doc");
        }

        // Subtest A2: Project exits `public_engineering` during batch 1 ->
        // batch 2 of same 20-section file MUST NOT be sent to `/v1/embeddings`, and DB stays empty!
        sent_inputs.lock().unwrap().clear();
        embed_calls.store(0, Ordering::SeqCst);
        pause_first.store(true, Ordering::SeqCst);
        let mut doc20 = String::new();
        for i in 0..20 {
            doc20.push_str(&format!("# 退出公开验证节 {i}\n\n第 {i} 节正文。\n\n"));
        }
        let pub_a2 = Arc::new(AtomicBool::new(true));
        let app_a2 = App::with_embedded_outbound(
            Database::memory().unwrap(),
            Arc::new(MutableAccess {
                public_ok: pub_a2.clone(),
                foreign_labels: Arc::new(Mutex::new(Vec::new())),
            }),
            Privacy::new(vec![]),
            vec![],
            None,
            Outbound::default()
                .with_embeddings(&endpoint, "r24-follow-pub-v1")
                .unwrap(),
        )
        .unwrap()
        .with_knowledge_source(Arc::new(RepoSrc {
            docs: vec![("01_multi.md".into(), doc20)],
        }))
        .unwrap();

        let app_task2 = app_a2.clone();
        let handle2 = tokio::spawn(async move {
            app_task2.follow_repository("alpha").await;
        });
        tokio::time::timeout(Duration::from_secs(5), batch1_entered.notified())
            .await
            .expect("Subtest A2 batch 1 must enter /v1/embeddings");
        pub_a2.store(false, Ordering::SeqCst);
        batch1_release.notify_one();
        handle2.await.unwrap();

        assert_eq!(
            embed_calls.load(Ordering::SeqCst),
            1,
            "batch 2 MUST NEVER be sent after project exits public_engineering"
        );
        {
            let db = app_a2.0.database.lock().unwrap();
            let cnt: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(cnt, 0, "aborted non-public follow must commit ZERO sections");
        }
        server.abort();
    }

    // -------------------------------------------------------------------------
    // Part B (r24 #5): Re-importing an existing vector-bearing document via
    // `index_with_embeddings` when `/v1/embeddings` returns mixed dimensions
    // across chunks MUST return `Err(Error::Invalid)`, arm backoff, AND preserve
    // all existing vectors and semantic search hits intact!
    // -------------------------------------------------------------------------
    {
        let mixed_mode = Arc::new(AtomicBool::new(false));
        let chunk_idx = Arc::new(AtomicUsize::new(0));
        let m_srv = mixed_mode.clone();
        let c_srv = chunk_idx.clone();
        let router = Router::new().route(
            "/v1/embeddings",
            post(move |AxumJson(body): AxumJson<Value>| {
                let m = m_srv.clone();
                let c = c_srv.clone();
                async move {
                    let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
                    let use_4d = m.load(Ordering::SeqCst) && c.fetch_add(1, Ordering::SeqCst) > 0;
                    let emb = if use_4d {
                        json!([0.5, 0.5, 0.5, 0.5])
                    } else {
                        json!([0.9, 0.1, 0.0])
                    };
                    let data: Vec<Value> = (0..count)
                        .map(|i| json!({"index": i, "embedding": emb}))
                        .collect();
                    (StatusCode::OK, AxumJson(json!({"data": data})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}/v1/embeddings");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app_b = app_with_outbound(
            Database::memory().unwrap(),
            Outbound::default()
                .with_embeddings(&endpoint, "r24-single-mixed-v1")
                .unwrap(),
        );
        app_b.set_embed_retry_override_for_test(Some(Duration::from_secs(60)));

        let mut v1_doc = String::new();
        for i in 0..20 {
            v1_doc.push_str(&format!("# 原版章节 {i}\n\n保留原版三维语义索引正文 {i}。\n\n"));
        }
        app_b
            .index_with_embeddings("alpha", "docs/guide.md", &v1_doc)
            .await
            .unwrap();
        {
            let db = app_b.0.database.lock().unwrap();
            let vec_cnt: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE project_id='alpha' AND path='docs/guide.md' AND vector IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(vec_cnt, 20);
        }

        // Re-import SAME doc under intra-file mixed dim (chunk 0 = 3D, chunk 1 = 4D).
        mixed_mode.store(true, Ordering::SeqCst);
        chunk_idx.store(0, Ordering::SeqCst);
        let mut v2_doc = String::new();
        for i in 0..20 {
            v2_doc.push_str(&format!("# 混维新版 {i}\n\n混维失败新版正文 {i}。\n\n"));
        }
        let err = app_b
            .index_with_embeddings("alpha", "docs/guide.md", &v2_doc)
            .await
            .expect_err("intra-file mixed dim must fail explicitly instead of wiping vectors");
        assert_eq!(err, Error::Invalid);
        assert!(
            app_b.embed_cooldown_remaining().is_some(),
            "intra-file mixed dim must arm global backoff"
        );

        // Verify ALL 20 original 3D vectors and original text survived untouched!
        {
            let db = app_b.0.database.lock().unwrap();
            let (vec_cnt, orig_cnt): (i64, i64) = db
                .query_row(
                    "SELECT COUNT(*) FILTER (WHERE vector IS NOT NULL),
                            COUNT(*) FILTER (WHERE body LIKE '%保留原版三维语义索引正文%')
                     FROM kb_sections WHERE project_id='alpha' AND path='docs/guide.md'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(vec_cnt, 20, "original 3D vectors must remain intact on mixed-dim error");
            assert_eq!(orig_cnt, 20, "original document content must remain intact on mixed-dim error");
        }

        // Verify hybrid semantic search STILL hits the preserved original document!
        mixed_mode.store(false, Ordering::SeqCst);
        app_b.note_embed_success();
        let q = app_b.search_kb("alpha", "纯语义零词面探针", 5, None).await.unwrap();
        assert_eq!(q["mode"], "hybrid");
        assert!(
            !q["hits"].as_array().unwrap().is_empty(),
            "preserved 3D vectors must continue serving semantic search hits"
        );
        server.abort();
    }
}

#[tokio::test]
async fn r26_regression_search_rechecks_query_privacy_after_follow_before_embed() {
    use axum::{Json as AxumJson, Router, http::StatusCode, routing::post};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;
    use tokio::sync::Notify;
    use crate::Privacy;

    struct MutableAccess {
        foreign_labels: Arc<Mutex<Vec<String>>>,
    }
    impl crate::EmbeddedAccess for MutableAccess {
        fn authenticate(&self, _headers: &axum::http::HeaderMap) -> crate::Result<crate::Identity> {
            Ok(crate::Identity::Member("alice".into()))
        }
        fn project(&self, project: &str) -> Option<crate::Project> {
            (project == "alpha").then(|| crate::Project {
                public_engineering: true,
                repos: vec!["alpha-repo".into()],
                aliases: vec![],
                allow_deepseek: false,
            })
        }
        fn permits(&self, member: &str, project: &str, _perm: crate::Permission) -> bool {
            member == "alice" && project == "alpha"
        }
        fn projects(&self) -> Vec<String> {
            vec!["alpha".into()]
        }
        fn members(&self, project: &str) -> Vec<String> {
            if project == "alpha" {
                vec!["alice".into()]
            } else {
                vec![]
            }
        }
        fn other_project_labels(&self, _project: Option<&str>) -> crate::Result<Vec<String>> {
            Ok(self.foreign_labels.lock().unwrap().clone())
        }
    }
    struct OneDocSrc;
    impl super::KnowledgeSource for OneDocSrc {
        fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
            (project == "alpha").then(|| ("alpha-repo".into(), Some("tree-r26".into())))
        }
        fn knowledge_documents(
            &self,
            _project: &str,
            _tree: &str,
        ) -> crate::Result<Vec<(String, String)>> {
            Ok(vec![(
                "01_doc.md".into(),
                "# 公开指南\n\n普通公开说明正文。\n".into(),
            )])
        }
    }

    let follow_entered = Arc::new(Notify::new());
    let follow_release = Arc::new(Notify::new());
    let pause_first = Arc::new(AtomicBool::new(true));
    let sent_inputs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let f_ent = follow_entered.clone();
    let f_rel = follow_release.clone();
    let p_first = pause_first.clone();
    let s_in = sent_inputs.clone();

    let router = Router::new().route(
        "/v1/embeddings",
        post(move |AxumJson(body): AxumJson<Value>| {
            let f_ent = f_ent.clone();
            let f_rel = f_rel.clone();
            let p_first = p_first.clone();
            let s_in = s_in.clone();
            async move {
                let inputs: Vec<String> = body["input"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                s_in.lock().unwrap().extend(inputs.iter().cloned());
                if p_first.swap(false, Ordering::SeqCst) {
                    f_ent.notify_one();
                    f_rel.notified().await;
                }
                let data: Vec<Value> = (0..inputs.len())
                    .map(|i| json!({"index": i, "embedding": [0.9, 0.1, 0.0]}))
                    .collect();
                (StatusCode::OK, AxumJson(json!({"data": data})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = format!("http://{addr}/v1/embeddings");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let foreign_labels = Arc::new(Mutex::new(Vec::<String>::new()));
    let app = App::with_embedded_outbound(
        Database::memory().unwrap(),
        Arc::new(MutableAccess {
            foreign_labels: foreign_labels.clone(),
        }),
        Privacy::new(vec![]),
        vec![],
        None,
        Outbound::default()
            .with_embeddings(&endpoint, "r26-query-recheck-v1")
            .unwrap(),
    )
    .unwrap()
    .with_knowledge_source(Arc::new(OneDocSrc))
    .unwrap();

    let query_text = "排查 gamma-r26 内部架构问题";
    let app_q = app.clone();
    let handle = tokio::spawn(async move { app_q.search_kb("alpha", query_text, 5, None).await });

    // Wait until `follow_repository` is inside `/v1/embeddings` for `01_doc.md`.
    tokio::time::timeout(Duration::from_secs(5), follow_entered.notified())
        .await
        .expect("follow_repository must enter /v1/embeddings");

    // Register newly restricted foreign project label `gamma-r26` mid-follow!
    foreign_labels.lock().unwrap().push("gamma-r26".into());
    follow_release.notify_one();

    let res = handle.await.unwrap();
    assert_eq!(
        res.unwrap_err(),
        Error::Forbidden,
        "search_kb MUST reject query after follow when newly added foreign label matches"
    );
    {
        let sent = sent_inputs.lock().unwrap();
        assert!(
            sent.iter().all(|s| !s.contains("gamma-r26")),
            "restricted query text MUST NEVER be sent to /v1/embeddings after follow: {sent:?}"
        );
    }
    server.abort();
}
