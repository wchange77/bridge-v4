use super::*;
use std::net::Ipv4Addr;

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 一个主仓库和 Orca 那样建出来的一个工作树。
fn worktree() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "work"]);
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    let tree = dir.path().join("bridge-wk-20261204-0100-abcd");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            tree.to_str().unwrap(),
            "-b",
            "side",
        ],
    );
    let main = main.canonicalize().unwrap();
    let tree = tree.canonicalize().unwrap();
    (dir, main, tree)
}

fn local(port: u16) -> String {
    format!("{}:{port}", Ipv4Addr::LOCALHOST)
}

fn sample() -> CardFile {
    CardFile {
        v: 1,
        work_id: "wk-20261204-0100-abcd".into(),
        token: "ab".repeat(32),
        address: local(4567),
    }
}

fn meta(key: &str, cwd: Value) -> Value {
    let mut state = serde_json::Map::new();
    state.insert("sandboxCwd".into(), cwd);
    state.insert("permissionProfile".into(), json!({}));
    let mut meta = serde_json::Map::new();
    meta.insert(key.into(), Value::Object(state));
    Value::Object(meta)
}

#[test]
fn card_files_live_only_in_a_linked_worktree_git_dir() {
    let (_dir, main, tree) = worktree();
    let admin = git_dir(&tree).unwrap();
    assert_eq!(admin.parent().unwrap().file_name().unwrap(), "worktrees");
    assert!(git_dir(&main).is_none(), "主检出不算卡的工作树");

    write_card_file(&main, &tree, &sample()).unwrap();
    assert_eq!(read_card_file(&tree), Some(sample()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(admin.join(CARD_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // 工作树里看不到它，git 也不当成改动。
    assert!(!tree.join(CARD_FILE).exists());
    let status = std::process::Command::new("git")
        .current_dir(&tree)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(status.stdout.is_empty());

    // 子目录也能往上找到工作树的根。
    std::fs::create_dir_all(tree.join("src/deep")).unwrap();
    assert_eq!(worktree_root(&tree.join("src/deep")), Some(tree.clone()));

    // 主检出写不进去；坏令牌、不是本机的地址、坏工作号不写。
    assert!(write_card_file(&main, &main, &sample()).is_err());
    for bad in [
        CardFile {
            token: "zz".repeat(32),
            ..sample()
        },
        CardFile {
            token: "ab".repeat(16),
            ..sample()
        },
        CardFile {
            address: "localhost:4567".into(),
            ..sample()
        },
        CardFile {
            address: local(0),
            ..sample()
        },
        CardFile {
            work_id: "../x".into(),
            ..sample()
        },
        CardFile { v: 2, ..sample() },
    ] {
        assert!(write_card_file(&main, &tree, &bad).is_err(), "{bad:?}");
    }
    // 纸条被改坏了就当没有。
    std::fs::write(admin.join(CARD_FILE), b"{\"v\":1}").unwrap();
    assert_eq!(read_card_file(&tree), None);
    let mut extra = serde_json::to_value(sample()).unwrap();
    extra["more"] = json!(1);
    std::fs::write(admin.join(CARD_FILE), serde_json::to_vec(&extra).unwrap()).unwrap();
    assert_eq!(read_card_file(&tree), None);

    // 撤销后小纸条被删掉。
    write_card_file(&main, &tree, &sample()).unwrap();
    remove_card_file(&main, &tree);
    assert!(!admin.join(CARD_FILE).exists());
}

#[test]
fn malicious_dot_git_redirection_is_rejected() {
    let (dir, main, tree) = worktree();
    let other_repo = dir.path().join("foreign");
    std::fs::create_dir(&other_repo).unwrap();
    git(&other_repo, &["init", "-q", "-b", "main"]);
    git(
        &other_repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "foreign",
        ],
    );

    // 1. 指向工作树内部的伪造 ./worktrees/evil（就算放了反向 gitdir 也不认）。
    let inside = tree.join("worktrees/evil");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::write(inside.join("gitdir"), format!("{}\n", tree.join(".git").display())).unwrap();
    std::fs::write(tree.join(".git"), "gitdir: ./worktrees/evil\n").unwrap();
    assert!(git_dir(&tree).is_none(), "工作树内部的 worktrees 目录必须拒绝");
    assert!(git_dir_in_repo(&main, &tree).is_none());
    assert!(write_card_file(&main, &tree, &sample()).is_err());
    assert!(!inside.join(CARD_FILE).exists());

    // 2. 指向外部无关目录（缺反向 gitdir，或反向 gitdir 指向别处）。
    let outside = dir.path().join("outside/worktrees/evil");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(tree.join(".git"), format!("gitdir: {}\n", outside.display())).unwrap();
    assert!(git_dir(&tree).is_none(), "没有反向 gitdir 必须拒绝");
    std::fs::write(outside.join("gitdir"), format!("{}\n", main.join(".git").display())).unwrap();
    assert!(git_dir(&tree).is_none(), "反向 gitdir 指向别处必须拒绝");

    // 3. 指向外部目录且伪造了反向 gitdir：git_dir_in_repo 仍因不属于 run.repo 的 git-common-dir/worktrees/ 拒绝。
    let foreign_wt = other_repo.join(".git/worktrees/spoof");
    std::fs::create_dir_all(&foreign_wt).unwrap();
    std::fs::write(
        foreign_wt.join("gitdir"),
        format!("{}\n", tree.join(".git").display()),
    )
    .unwrap();
    std::fs::write(tree.join(".git"), format!("gitdir: {}\n", foreign_wt.display())).unwrap();
    assert!(git_dir_in_repo(&main, &tree).is_none(), "别仓的 worktrees 目录必须拒绝");
    assert!(write_card_file(&main, &tree, &sample()).is_err());
    assert!(!foreign_wt.join(CARD_FILE).exists());
}

#[test]
fn the_card_is_found_from_the_session_directory_codex_sends() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("a b");
    std::fs::create_dir(&spaced).unwrap();
    let uri = reqwest::Url::from_file_path(&spaced).unwrap().to_string();
    assert!(uri.contains("%20"), "{uri}");
    assert_eq!(
        sandbox_dir(Some(&meta("codex/sandbox-state", json!(uri)))),
        Some(spaced.clone())
    );
    assert_eq!(
        sandbox_dir(Some(&meta("codex/sandbox-state-meta", json!(uri)))),
        Some(spaced.clone())
    );
    // 旧版直接给绝对路径。
    let plain = spaced.to_str().unwrap();
    assert_eq!(
        sandbox_dir(Some(&meta("codex/sandbox-state", json!(plain)))),
        Some(spaced)
    );
    // 相对路径、别的主机、别的键、不是字符串：都不认。
    for bad in [
        meta("codex/sandbox-state", json!("a/b")),
        meta("codex/sandbox-state", json!("file://server/share/x")),
        meta("codex/sandbox-state", json!("https://example.invalid/x")),
        meta("codex/sandbox-state", json!(7)),
        meta("other/state", json!(uri)),
    ] {
        assert_eq!(sandbox_dir(Some(&bad)), None, "{bad}");
    }
    assert_eq!(sandbox_dir(None), None);
}

#[test]
fn codex_registration_is_read_from_its_own_json() {
    let exe = std::env::temp_dir()
        .join("Bridge App")
        .join("bridge-v4-desktop");
    let other = std::env::temp_dir().join("other");
    let get = |command: &Path, args: &[&str], enabled: bool| {
        serde_json::to_vec(&json!({
            "name": SERVER,
            "enabled": enabled,
            "transport": { "type": "stdio", "command": command, "args": args, "env": null, "cwd": null }
        }))
        .unwrap()
    };
    assert_eq!(registered(&get(&exe, &[SHIM_FLAG], true), &exe), Some(true));
    assert_eq!(registered(&get(&exe, &[], true), &exe), Some(false));
    assert_eq!(
        registered(&get(&other, &[SHIM_FLAG], true), &exe),
        Some(false)
    );
    assert_eq!(
        registered(&get(&exe, &[SHIM_FLAG], false), &exe),
        Some(false)
    );
    // 登录 shell 先打了几行字，也认得出。
    let mut noisy = b"welcome back\n".to_vec();
    noisy.extend(get(&exe, &[SHIM_FLAG], true));
    assert_eq!(registered(&noisy, &exe), Some(true));
    assert_eq!(
        registered(b"Error: No MCP server named 'bridge' found.", &exe),
        None
    );
    // 反序括号不能越界 panic。
    assert_eq!(registered(b"} {", &exe), None);
    assert_eq!(registered(b"}{", &exe), None);
    let command = install_command(&exe);
    assert!(
        command.starts_with("codex mcp add bridge -- \""),
        "{command}"
    );
    assert!(command.ends_with("\" --card-tools"), "{command}");
}

#[tokio::test]
async fn the_shim_speaks_mcp_and_refuses_outside_a_card() {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = |line: String| {
        let client = client.clone();
        async move { handle(&line, &client).await }
    };
    let reply = |line: String| {
        let client = client.clone();
        async move { serde_json::from_str::<Value>(&handle(&line, &client).await.unwrap()).unwrap() }
    };

    let init = reply(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "codex" } }
    }).to_string()).await;
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["capabilities"]["experimental"]["codex/sandbox-state"].is_object());
    assert_eq!(init["result"]["serverInfo"]["name"], SERVER);
    let newest = reply(json!({ "jsonrpc": "2.0", "id": "a", "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }).to_string()).await;
    assert_eq!(newest["result"]["protocolVersion"], VERSIONS[0]);

    // 通知、回应、空行：不回话。
    assert!(
        ask(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string())
            .await
            .is_none()
    );
    assert!(
        ask(json!({ "jsonrpc": "2.0", "id": 3, "result": {} }).to_string())
            .await
            .is_none()
    );
    assert!(ask(String::new()).await.is_none());

    let listed =
        reply(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).to_string()).await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, TOOLS);
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["inputSchema"]["additionalProperties"] == false)
    );
    assert_eq!(
        reply(json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }).to_string()).await["result"],
        json!({})
    );
    assert_eq!(
        reply(json!({ "jsonrpc": "2.0", "id": 5, "method": "resources/list" }).to_string()).await["error"]
            ["code"],
        -32601
    );
    assert_eq!(reply("{oops".into()).await["error"]["code"], -32700);
    assert_eq!(
        reply(json!({ "jsonrpc": "1.0", "id": 6, "method": "ping" }).to_string()).await["error"]["code"],
        -32600
    );

    let call = |name: &str, meta: Value| {
        json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": name, "arguments": {}, "_meta": meta }
        })
        .to_string()
    };
    let error_text = |value: &Value| {
        assert_eq!(value["result"]["isError"], true, "{value}");
        value["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        error_text(&reply(call("pod_merge", json!({}))).await),
        "没有这个工具"
    );

    // 会话目录不是卡的工作树：不转给舰桥。
    let (_dir, main, tree) = worktree();
    let at = |path: &Path| {
        meta(
            "codex/sandbox-state",
            json!(reqwest::Url::from_file_path(path).unwrap().to_string()),
        )
    };
    assert_eq!(
        error_text(&reply(call("card_get", at(&main))).await),
        NOT_A_CARD
    );
    assert_eq!(
        error_text(&reply(call("card_get", at(&tree))).await),
        NOT_A_CARD
    );

    // 有纸条，但舰桥没开：拒绝，不放行。
    let closed = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    write_card_file(
        &main,
        &tree,
        &CardFile {
            address: local(port),
            ..sample()
        },
    )
    .unwrap();
    assert_eq!(
        error_text(&reply(call("card_get", at(&tree))).await),
        NO_BRIDGE
    );
}
