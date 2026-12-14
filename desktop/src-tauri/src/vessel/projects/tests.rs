use super::*;
use axum::{Json, Router, http::StatusCode, routing::get};
use serde_json::json;
use std::{
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

#[test]
fn git_failures_give_fixed_advice_without_echoing_the_server() {
    assert!(gate_error(b"example: Permission denied (publickey).").contains("SSH"));
    assert!(gate_error(b"Host key verification failed.").contains("指纹"));
    assert!(gate_error("没有这个仓库或无权访问".as_bytes()).contains("托管仓"));
    assert_eq!(gate_error(b"opaque remote response"), ACCESS);
    assert!(
        !gate_error(b"sensitive/path Permission denied (publickey).").contains("sensitive/path")
    );
}

fn git_at(dir: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path, name: &str, message: &str) {
    fs::write(dir.join(name), message).unwrap();
    git_at(dir, &["add", "--", name]);
    git_at(dir, &["commit", "-qm", message]);
}

fn fixture(dir: &Path) -> (ProjectEntry, String, PathBuf) {
    #[cfg(target_os = "macos")]
    let dir = dir.canonicalize().unwrap();
    let repo = dir.join("published project");
    fs::create_dir(&repo).unwrap();
    git_at(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "demo.txt", "one");
    let row = ProjectEntry {
        project_id: "demo".into(),
        repo: "demo".into(),
        path: dir.join("vessel").join("demo"),
        local: false,
        bound: false,
        readiness: Readiness::initial(false, false, false),
    };
    (
        row,
        reqwest::Url::from_directory_path(&repo)
            .unwrap()
            .to_string(),
        repo,
    )
}

#[tokio::test]
async fn readiness_checks_the_named_branch_and_never_changes_a_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut row, remote, published) = fixture(tmp.path());
    let head = git_at(&published, &["rev-parse", "HEAD"]);
    assert_eq!(pull_basis(&row, &remote, tmp.path()).await.unwrap(), head);
    assert!(!row.path.exists(), "readiness must not create the checkout");
    checkout(&row, &remote, || Ok(())).await.unwrap();
    row.local = true;
    commit(&published, "demo.txt", "two");
    let current = pull_basis(&row, &remote, tmp.path()).await.unwrap();
    assert_ne!(head, current);
    assert_eq!(git_at(&row.path, &["rev-parse", "HEAD"]), head);
    fs::write(row.path.join("mine"), "uncommitted").unwrap();
    assert_eq!(pull_basis(&row, &remote, tmp.path()).await.unwrap_err(), DIRTY);
    assert!(pull_basis(&row, "file:///different", tmp.path()).await.is_err());
    assert_eq!(fs::read_to_string(row.path.join("mine")).unwrap(), "uncommitted");
}

#[test]
fn key_counts_explain_identity_failure_only_and_do_not_replace_real_git() {
    let mut state = Readiness::initial(false, false, true);
    state.apply_access(Some("handback"));
    for (count, hint) in [(None, "SSH 身份"), (Some(0), "没有登记"), (Some(4), "已有登记")] {
        state.apply_pull(Err(SSH_REFUSED.into()), count);
        assert_eq!(state.pull.available, Some(false));
        assert!(state.pull.reason.as_ref().unwrap().contains(hint));
        assert_eq!(state.git_key_count, count);
        assert_eq!(state.assign.available, Some(true));
        state.apply_pull(Err(DIRTY.into()), count);
        assert_eq!(state.pull.reason.as_deref(), Some(DIRTY));
        state.apply_pull(Ok(()), count);
        assert_eq!(state.pull.available, Some(true));
    }
    let old: Grant = serde_json::from_str(r#"{"project_id":"demo","repo":"demo"}"#).unwrap();
    assert_eq!(old.git_key_count, None);
    let new: Grant = serde_json::from_str(r#"{"project_id":"demo","repo":"demo","git_key_count":0}"#).unwrap();
    assert_eq!(new.git_key_count, Some(0));
}

#[test]
fn four_conditions_are_independent_even_at_capacity() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut row, _, _) = fixture(tmp.path());
    let mut status = Readiness::initial(false, true, true);
    assert_eq!(status.view.available, Some(true));
    assert_eq!(status.pull.available, None);
    assert_eq!(status.start.available, Some(false));
    assert!(status.start.reason.as_ref().unwrap().contains("16"));
    status.apply_access(Some("handback"));
    assert_eq!(status.assign.available, Some(true));
    assert_eq!(status.start.available, Some(false));
    row.bound = true;
    let mut bound = Readiness::initial(row.bound, true, true);
    bound.apply_access(Some("ro"));
    assert_eq!(bound.assign.available, Some(false));
    assert_eq!(bound.start.available, Some(false));
    assert_eq!(bound.view.available, Some(true));
    let mut unknown = Readiness::initial(true, false, true);
    unknown.apply_access(Some("future-role"));
    assert_eq!(unknown.assign.available, None);
    assert_eq!(unknown.start.available, None);
    assert_eq!(Readiness::initial(true, false, false).start.available, Some(false));
}

#[tokio::test]
async fn clone_and_update_only_a_clean_matching_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut row, remote, published) = fixture(tmp.path());
    let ok = || Ok(());
    assert_eq!(
        checkout(&row, &remote, ok).await.unwrap(),
        ("main".into(), true)
    );
    row.local = true;
    row.path = row.path.canonicalize().unwrap();
    let file = row.path.join("demo.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), "one");
    assert!(!checkout(&row, &remote, ok).await.unwrap().1);
    commit(&published, "demo.txt", "two");
    assert!(checkout(&row, &remote, ok).await.unwrap().1);
    assert_eq!(fs::read_to_string(&file).unwrap(), "two");
    assert!(
        checkout(&row, "file:///different", ok)
            .await
            .unwrap_err()
            .contains("其他仓库")
    );
    fs::write(&file, "unsaved").unwrap();
    commit(&published, "demo.txt", "three");
    assert_eq!(checkout(&row, &remote, ok).await.unwrap_err(), DIRTY);
    assert_eq!(fs::read_to_string(&file).unwrap(), "unsaved");
    commit(&row.path, "demo.txt", "local");
    let local = git_at(&row.path, &["rev-parse", "HEAD"]);
    assert!(
        checkout(&row, &remote, ok)
            .await
            .unwrap_err()
            .contains("无法快进")
    );
    assert_eq!(git_at(&row.path, &["rev-parse", "HEAD"]), local);
    assert_eq!(fs::read_to_string(&file).unwrap(), "local");
}

#[tokio::test]
async fn switching_sessions_or_an_occupied_path_cannot_publish_the_clone() {
    let tmp = tempfile::tempdir().unwrap();
    let (row, remote, _) = fixture(tmp.path());
    let checks = AtomicUsize::new(0);
    let valid = || {
        if checks.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(())
        } else {
            Err(CHANGED.into())
        }
    };
    assert_eq!(checkout(&row, &remote, valid).await.unwrap_err(), CHANGED);
    assert!(!row.path.exists());
    fs::create_dir(&row.path).unwrap();
    fs::write(row.path.join("keep"), "mine").unwrap();
    assert!(checkout(&row, &remote, || Ok(())).await.is_err());
    assert_eq!(fs::read_to_string(row.path.join("keep")).unwrap(), "mine");
    assert!(!row.path.join(".git").exists());
    assert!(check_path(&tmp.path().join("private/demo")).is_err());
    #[cfg(target_os = "macos")]
    for root in ["/tmp", "/var/folders", "/var/tmp"] {
        assert!(check_path(Path::new(root)).is_ok());
    }
    #[cfg(unix)]
    {
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&row.path, &alias).unwrap();
        assert!(check_path(&alias.join("demo")).is_err());
    }
}

#[tokio::test]
async fn live_grants_are_independent_of_saved_projects_and_are_checked_again_on_pull() {
    let calls = Arc::new(AtomicUsize::new(0));
    let phase = calls.clone();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let given = Arc::new(AtomicUsize::new(0));
    let count = given.clone();
    let app = Router::new()
        .route("/v1/projects/p18/cards", axum::routing::post(move |headers: axum::http::HeaderMap, Json(input): Json<serde_json::Value>| async move {
            assert!(headers.contains_key("authorization"));
            assert_eq!(headers["x-bridge"], "1");
            assert_eq!(input["to_member"], "bob");
            assert_eq!(input["request_id"], "req-demo-18");
            assert_eq!(input["goal"], "add tests");
            assert_eq!(input["command"], json!(["npm", "--prefix", "desktop", "test"]));
            count.fetch_add(1, Ordering::SeqCst);
            Json(json!({"card_type":"vessel-help", "project_id":"p18", "work_id":"wk-20261212-1200-abcd",
                "repo":"repo18", "branch":"main", "goal":"add tests", "prompt":"add tests", "criteria":input["command"],
                "to_member":"bob", "status":"offered"}))
        }))
        .route("/v1/projects/p18/card-requests/req-demo-18", get(|| async {
            Json(json!({"card_type":"vessel-help", "project_id":"p18", "work_id":"wk-20261212-1200-abcd",
                "repo":"repo18", "branch":"main", "goal":"add tests", "prompt":"add tests",
                "criteria":["npm","--prefix","desktop","test"], "to_member":"bob", "status":"accepted"}))
        }))
        .route("/api/vessel/link/whoami", get(|| async {
            Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
        }))
        .route("/api/vessel/join-info", get(move |headers: axum::http::HeaderMap| {
            let n = phase.load(Ordering::SeqCst);
            async move {
                assert!(headers.contains_key("authorization"));
                if n == 3 { return Err(StatusCode::FORBIDDEN); }
                let mut projects = vec![];
                if n == 1 {
                    for i in 0..19 {
                        projects.push(json!({"project_id":format!("p{i}"),"repo":format!("repo{i}")}));
                    }
                    for bad in ["bad/dir","..","private","demo.git","other/name"] {
                        projects.push(json!({"project_id":format!("bad{}",projects.len()),"repo":bad}));
                    }
                }
                Ok(Json(json!({"projects":projects})))
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let cleaner = Arc::new(Cleaner::open(tmp.path().join("clean")).unwrap());
    let vessel = Vessel::open_isolated(tmp.path());
    let request = serde_json::from_value(json!({
        "endpoint":endpoint,"token":format!("bvl_{}", "A".repeat(43)),
        "projects":[{"project_id":"old","repo":"old"}]
    }))
    .unwrap();
    vessel
        .connect(request, cleaner.clone(), |_| {})
        .await
        .unwrap();
    assert!(vessel.available_projects().await.unwrap().is_empty());
    assert!(vessel.fleet_check().await.is_err());
    calls.store(1, Ordering::SeqCst);
    let list = vessel.available_projects().await.unwrap();
    assert_eq!(list.len(), 19);
    let (device,count,digest) = vessel.fleet_check().await.unwrap();
    assert_eq!((device.as_str(),count,digest.len()),("desk",19,64));
    assert!(gate_repo(&"a".repeat(100)));
    assert!(!gate_repo(&"a".repeat(101)));
    let scope = vessel.view().scope.unwrap();
    assert!(vessel.give_card("p18","add tests","bob",None,"req-demo-18","stale").await.is_err());
    assert!(vessel.card_lookup("p18", "req-demo-18", "stale").await.is_err());
    let receipt = vessel
        .give_card(
            "p18",
            "add tests",
            "bob",
            Some(crate::pow::CardCheck::DesktopNpm),
            "req-demo-18", &scope,
        )
        .await
        .unwrap();
    assert_eq!(receipt.work_id, "wk-20261212-1200-abcd");
    assert_eq!(receipt.status, wire::CardState::Offered);
    let found = vessel.card_lookup("p18", "req-demo-18", &scope).await.unwrap().unwrap();
    assert_eq!(found.work_id, receipt.work_id);
    assert_eq!(found.status, wire::CardState::Accepted);
    assert!(vessel.card_lookup("p18", "../../other", &scope).await.is_err());
    assert_eq!(given.load(Ordering::SeqCst), 1);
    let row = &list[18];
    assert_eq!(row.path, tmp.path().join("projects/repo18"));
    fs::create_dir_all(&row.path).unwrap();
    let refreshed = vessel.available_projects().await.unwrap();
    assert!(refreshed[18].local && !refreshed[18].bound);
    assert_eq!(vessel.fleet_check().await.unwrap().2,digest);
    assert_eq!(refreshed[18].path, row.path.canonicalize().unwrap());
    let attempt = |repo: &'static str, p: &'static str| {
        let path = tmp.path().join(p);
        let cleaner = cleaner.clone();
        let vessel = &vessel;
        async move {
            vessel
                .pull_project("p18", repo, &path, cleaner, |_| {})
                .await
                .err()
        }
    };
    assert_eq!(attempt("repo18", "other").await.as_deref(), Some(CHANGED));
    assert_eq!(
        attempt("different", "projects/repo18").await.as_deref(),
        Some(CHANGED)
    );
    calls.store(2, Ordering::SeqCst);
    assert!(
        vessel
            .give_card("p18", "add tests", "bob", None, "req-demo-18", &scope)
            .await
            .is_err()
    );
    assert_eq!(given.load(Ordering::SeqCst), 1);
    assert_eq!(
        attempt("repo18", "projects/repo18").await.as_deref(),
        Some(CHANGED)
    );
    assert!(!row.path.join(".git").exists());
    calls.store(3, Ordering::SeqCst);
    assert!(vessel.fleet_check().await.is_err());
    assert!(vessel.available_projects().await.is_err());
    vessel.disconnect();
    assert!(vessel.available_projects().await.is_err());
    server.abort();
}

#[tokio::test]
async fn local_work_without_member_authorization_stops_before_creating_a_card() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/api/vessel/link/whoami",
            get(|| async {
                Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
            }),
        )
        .route(
            "/v1/projects/demo/cards",
            axum::routing::post(move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                StatusCode::FORBIDDEN
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (_, _, repo) = fixture(root);
    let vessel = Vessel::open_isolated(root);
    let request = serde_json::from_value(json!({
        "endpoint":endpoint, "token":format!("bvl_{}", "A".repeat(43)),
        "projects":[{"project_id":"demo","repo":"demo","path":repo}]
    }))
    .unwrap();
    let cleaner = Arc::new(Cleaner::open(root.join("clean")).unwrap());
    vessel.connect(request, cleaner, |_| {}).await.unwrap();
    let desk = crate::desk::Desk::open(
        root.join("desk"),
        &root.join("locks"),
        Arc::new(crate::terminal::Terminals::new(|_| {})),
        std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0)).to_string(),
        |_| {},
    )
    .unwrap();
    let board = crate::vessel::CardBoard::open(root);
    let stale = board.create(&vessel, &desk, "demo", "做一次测试", "codex", None, "req-own-01", "old-device").await;
    assert!(stale.err().unwrap().contains("身份已变化"));
    let error = board
        .create(&vessel, &desk, "demo", "做一次测试", "codex", None, "req-own-01", &vessel.view().scope.unwrap())
        .await
        .err()
        .unwrap();
    assert!(error.contains("成员授权"), "{error}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(board.views().is_empty());
    vessel.disconnect();
    server.abort();
}

#[tokio::test]
async fn cannot_bind_an_old_checkout_after_disconnect_reconnect_or_revocation() {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/api/vessel/link/whoami",
        get(|| async { Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"})) }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for event in ["disconnect", "switch", "revoke"] {
        let tmp = tempfile::tempdir().unwrap();
        let (_, _, repo) = fixture(tmp.path());
        let cleaner = Arc::new(Cleaner::open(tmp.path().join("clean")).unwrap());
        let vessel = Vessel::open_isolated(tmp.path());
        let request = serde_json::from_value(json!({
            "endpoint":endpoint,"token":format!("bvl_{}", "A".repeat(43)),
            "projects":[{"project_id":"demo","repo":"demo"}]
        }))
        .unwrap();
        vessel
            .connect(request, cleaner.clone(), |_| {})
            .await
            .unwrap();
        let old = vessel.session().unwrap();
        let mut req = vessel.load_auto_connect_request().unwrap();
        req.projects[0].path = Some(repo);
        match event {
            "disconnect" => vessel.disconnect(),
            "switch" => vessel
                .connect(
                    vessel.load_auto_connect_request().unwrap(),
                    cleaner.clone(),
                    |_| {},
                )
                .await
                .unwrap(),
            _ => {
                old.inbox.lock().revoked_projects.insert("demo".into());
            }
        }
        let result = vessel
            .connect_checked(req, cleaner, |_| {}, Some(&old))
            .await;
        assert!(result.is_err(), "old request must lose after {event}");
        assert!(vessel.project_paths().is_empty());
        assert_eq!(vessel.view().configured, event != "disconnect");
    }
    server.abort();
}
