use super::*;
use std::fs;

fn make_git_repo(dir: &Path, head: &str, marker_file: Option<&str>) {
    fs::create_dir_all(dir.join(".git")).unwrap();
    fs::write(dir.join(".git").join("HEAD"), head).unwrap();
    if let Some(marker) = marker_file {
        fs::write(dir.join(marker), "").unwrap();
    }
}

#[test]
fn discovers_repos_with_branch_and_suite_within_depth_and_filters_private() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    make_git_repo(&root.join("alpha-rust"), "ref: refs/heads/feat/v4\n", Some("Cargo.toml"));
    make_git_repo(&root.join("beta-web"), "ref: refs/heads/main\n", Some("package.json"));
    make_git_repo(&root.join("nested").join("gamma-py"), "ref: refs/heads/dev\n", Some("pyproject.toml"));
    // Depth 3 must be skipped (depth <= 2)
    make_git_repo(&root.join("a").join("b").join("too-deep"), "ref: refs/heads/main\n", Some("Cargo.toml"));
    // Hidden, node_modules, target, private must be skipped
    make_git_repo(&root.join(".hidden-repo"), "ref: refs/heads/main\n", Some("Cargo.toml"));
    make_git_repo(&root.join("node_modules").join("pkg-repo"), "ref: refs/heads/main\n", Some("package.json"));
    make_git_repo(&root.join("target").join("build-repo"), "ref: refs/heads/main\n", Some("Cargo.toml"));
    make_git_repo(&root.join("private-secret"), "ref: refs/heads/main\n", Some("Cargo.toml"));

    let repos = discover_repos_from_roots(&[root.to_path_buf()]);
    let summary: Vec<(&str, &str, Suite)> = repos
        .iter()
        .map(|r| (r.name.as_str(), r.branch.as_str(), r.suite))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("alpha-rust", "feat/v4", Suite::Cargo),
            ("beta-web", "main", Suite::Npm),
            ("gamma-py", "dev", Suite::Python),
        ]
    );
}

#[test]
fn handles_detached_head_and_worktree_git_file_and_repo_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    // Detached HEAD
    let detached = root.join("detached-app");
    make_git_repo(&detached, &"a".repeat(40), Some("pytest.ini"));

    // Worktree .git file pointer
    let gitdir = root.join("real-gitdir");
    fs::create_dir_all(&gitdir).unwrap();
    fs::write(gitdir.join("HEAD"), "ref: refs/heads/work/wt-1\n").unwrap();
    let wt = root.join("wt-app");
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    fs::write(wt.join("setup.py"), "").unwrap();

    let found = discover_repos_from_roots(&[root.to_path_buf()]);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].name, "detached-app");
    assert_eq!(found[0].branch, "HEAD");
    assert_eq!(found[0].suite, Suite::Python);
    assert_eq!(found[1].name, "wt-app");
    assert_eq!(found[1].branch, "work/wt-1");
    assert_eq!(found[1].suite, Suite::Python);

    // Cap at 40 repos
    let many = tempfile::tempdir().unwrap();
    for i in 0..48 {
        make_git_repo(
            &many.path().join(format!("repo-{i:02}")),
            "ref: refs/heads/main\n",
            Some("package.json"),
        );
    }
    let capped = discover_repos_from_roots(&[many.path().to_path_buf()]);
    assert_eq!(capped.len(), MAX_DISCOVERED_REPOS);

    // A registered checkout must survive a full default scan and appear only once.
    let selected = [many.path().join("repo-47"), many.path().join("repo-47")];
    let priority = discover_with_defaults(Some(&selected), vec![many.path().to_path_buf()]);
    assert_eq!(priority.len(), MAX_DISCOVERED_REPOS);
    assert_eq!(priority.iter().filter(|r| r.name == "repo-47").count(), 1);
    assert!(!priority.iter().any(|r| r.name == "repo-39"));
}

#[test]
fn real_worktree_and_submodule_gitdirs_work_while_private_ancestors_and_parent_climb_are_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    // Real worktree layout: <host>/.git/worktrees/<name>
    let host = root.join("main-repo");
    make_git_repo(&host, "ref: refs/heads/main\n", Some("Cargo.toml"));
    let wt_gitdir = host.join(".git").join("worktrees").join("wt-feature");
    fs::create_dir_all(&wt_gitdir).unwrap();
    fs::write(wt_gitdir.join("HEAD"), "ref: refs/heads/feat/real-wt\n").unwrap();
    let wt = root.join("main-repo-wt");
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_gitdir.display())).unwrap();
    fs::write(wt.join("Cargo.toml"), "").unwrap();

    // Real submodule layout: <host>/.git/modules/<name>
    let mod_gitdir = host.join(".git").join("modules").join("sub-lib");
    fs::create_dir_all(&mod_gitdir).unwrap();
    fs::write(mod_gitdir.join("HEAD"), "ref: refs/heads/sub/v1\n").unwrap();
    let sub = root.join("sub-lib-checkout");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join(".git"), format!("gitdir: {}\n", mod_gitdir.display())).unwrap();
    fs::write(sub.join("package.json"), "{}").unwrap();

    // Private host worktree must be rejected even if checkout name looks public
    let priv_host = root.join("private-vault");
    make_git_repo(&priv_host, "ref: refs/heads/main\n", Some("Cargo.toml"));
    let priv_wt_gitdir = priv_host.join(".git").join("worktrees").join("leak");
    fs::create_dir_all(&priv_wt_gitdir).unwrap();
    fs::write(priv_wt_gitdir.join("HEAD"), "ref: refs/heads/secret\n").unwrap();
    let leak_wt = root.join("innocent-wt");
    fs::create_dir_all(&leak_wt).unwrap();
    fs::write(leak_wt.join(".git"), format!("gitdir: {}\n", priv_wt_gitdir.display())).unwrap();

    let found = discover_repos_from_roots(&[root.to_path_buf()]);
    let summary: Vec<(&str, &str)> = found
        .iter()
        .map(|r| (r.name.as_str(), r.branch.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("main-repo", "main"),
            ("main-repo-wt", "feat/real-wt"),
            ("sub-lib-checkout", "sub/v1"),
        ]
    );

    // Passing a single repo as extra_root must NOT climb to its parent to discover siblings,
    // and passing a directory inside a private-* ancestor must return nothing.
    let priv_child = priv_host.join("nested-public");
    make_git_repo(&priv_child, "ref: refs/heads/main\n", Some("Cargo.toml"));
    assert!(discover_repos_from_roots(&[priv_host.clone(), priv_child.clone()]).is_empty());

    let isolated = tempfile::tempdir().unwrap();
    let only_this = isolated.path().join("only-this");
    let sibling = isolated.path().join("unauthorized-sibling");
    make_git_repo(&only_this, "ref: refs/heads/main\n", Some("Cargo.toml"));
    make_git_repo(&sibling, "ref: refs/heads/main\n", Some("Cargo.toml"));
    let extra_only = discover_repos(Some(&[only_this.clone()]));
    let only_canon = only_this.canonicalize().unwrap().to_string_lossy().into_owned();
    let sibling_canon = sibling.canonicalize().unwrap().to_string_lossy().into_owned();
    assert!(extra_only.iter().any(|r| r.path == only_canon));
    assert!(!extra_only.iter().any(|r| r.path == sibling_canon));
}

#[cfg(unix)]
#[test]
fn fifo_named_head_does_not_block_and_is_rejected() {
    use std::ffi::CString;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("fifo-repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let head = repo.join(".git").join("HEAD");
    let c_path = CString::new(head.as_os_str().as_encoded_bytes()).unwrap();
    let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed");
    assert_eq!(read_git_head_branch(&repo), None);
}
