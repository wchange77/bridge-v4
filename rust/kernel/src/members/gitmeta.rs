use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{proc, py, sign};
use super::registry::{low, map, repo_of, valid_project};

pub(super) struct GitMeta {
    pub(super) root: PathBuf,
    git: String,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
}

impl GitMeta {
    pub(super) fn new(root: PathBuf, git: &str) -> Self {
        Self { root, git: if git.is_empty() { "git" } else { git }.into(), cache: Mutex::new(HashMap::new()) }
    }

    fn read_git(&self, path: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new(&self.git);
        cmd.arg("--git-dir").arg(path).args(args);
        proc::run(&mut cmd, 20).ok().flatten().filter(|p| p.status.success())
            .map_or_else(String::new, |p| String::from_utf8_lossy(&p.out).into_owned())
    }

    fn meta(&self, repo: &str, force: bool) -> Value {
        let now = Instant::now();
        if !force {
            let hit = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(repo).filter(|(at, _)| now.saturating_duration_since(*at) < Duration::from_secs(60)).cloned();
            if let Some((_, value)) = hit { return value; }
        }
        let path = self.root.join(format!("{repo}.git"));
        let missing = !valid_project(repo) || !path.symlink_metadata().is_ok_and(|s| s.is_dir());
        let mut out = json!({"repo": repo, "missing": missing, "branches": 0, "size": 0, "default_branch": "", "head": "", "head_time": 0});
        if !missing {
            let tips = self.read_git(&path, &["for-each-ref", "--format=%(objectname)%09%(committerdate:raw)", "refs/heads"]);
            let tips = tips.lines().filter_map(|row| {
                let (head, when) = row.split_once('\t')?;
                Some((when.split_whitespace().next()?.parse::<i64>().ok()?, head))
            });
            let (n, newest) = tips.fold((0, None), |(n, last), row| (n + 1, last.max(Some(row))));
            let (t, head) = newest.unwrap_or((0, ""));
            out["branches"] = json!(n);
            out["size"] = json!(dir_size(&path));
            out["default_branch"] = json!(py::strip(&self.read_git(&path, &["symbolic-ref", "--short", "-q", "HEAD"])));
            out["head"] = json!(head);
            out["head_time"] = json!(t);
        }
        let mut cache = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.len() >= 4096 { cache.retain(|_, (at, _)| now.saturating_duration_since(*at) < Duration::from_secs(60)); }
        if cache.len() < 4096 { cache.insert(repo.into(), (now, out.clone())); }
        out
    }

    pub(super) fn status(&self, d: &Value, version: &str, force: bool) -> Value {
        let start = sign::now_f64();
        let mut projects: Vec<_> = map(&d["projects"]).map(|(k, _)| k).collect();
        projects.sort_by_key(|name| low(name));
        let repos: Vec<_> = projects.into_iter().map(|name| {
            let repo = repo_of(d, name);
            let g = self.meta(repo, force);
            json!({"name": name, "path": format!("{repo}.git"), "branch": g["default_branch"], "head": g["head"], "head_time": g["head_time"],
                "gitmeta": {"repo": repo, "missing": g["missing"], "branches": g["branches"], "size": g["size"]}})
        }).collect();
        json!({"ok": true, "error": null, "fetched_at": start, "took": ((sign::now_f64() - start) * 100.0).round_ties_even() / 100.0,
            "app_version": version, "data": {"generated": py::local_time("%Y-%m-%d %H:%M", start as i64), "kit_version": "—",
                "projects_from": "git", "projects": [], "alerts": [], "projects_live": {"git": {"collected_at": start, "repos": repos}}}})
    }
}

fn dir_size(path: &Path) -> u64 {
    let mut dirs = vec![path.to_path_buf()];
    let mut total: u64 = 0;
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_dir() { dirs.push(entry.path()); }
                else { total = total.saturating_add(meta.len()); }
            }
        }
    }
    total
}
