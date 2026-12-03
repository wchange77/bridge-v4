//! 往 agent-kit 的提交器（阶段 3，ADR-024：主人是内核；原版的 COMMITTER 在 --behind-kernel 时是薄壳，经 /_kernel/commit 来要）。
//! 和 server.py 的 KitCommitter 一样：只提交登记过的路径；连续修改合并成一次，最后一次修改 15 秒后提交；
//! 提交信息「舰桥：<最后一条>[ 等 N 次修改]」，正文逐条列出、带 Machine / Agent；推不上去先变基再推；没提交成功的路径留着下次再试。

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FILES: [&str; 5] = ["inventory/project_decisions.json", "net/settings.json", "inventory/dataset_decisions.json", "inventory/bare_decisions.json", "inventory/feedback.json"];
const DEBOUNCE: Duration = Duration::from_secs(15);

struct Inner {
    msgs: Vec<String>,
    paths: BTreeSet<String>,
    seq: u64,
    state_ver: u64,
    state: Value,
}

pub struct Committer {
    kit: PathBuf,
    git: String,
    machine: String,
    inner: Mutex<Inner>,
    /// 起它时的 tokio（协作室一簇的线程不在 tokio 里，从那边 kick 时用这个起等待的任务）
    rt: Option<tokio::runtime::Handle>,
}

fn ascii_name(s: &str, first_alnum: bool) -> bool {
    !s.is_empty() && (!first_alnum || s.as_bytes()[0].is_ascii_alphanumeric()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// tasks/<机器>/NN-名字.md
fn task_path(p: &str) -> bool {
    let parts: Vec<&str> = p.split('/').collect();
    let [t, host, file] = parts[..] else { return false };
    let Some(stem) = file.strip_suffix(".md") else { return false };
    let digits = stem.bytes().take_while(u8::is_ascii_digit).count();
    t == "tasks" && ascii_name(host, true) && digits > 0 && stem[digits..].strip_prefix('-').is_some_and(|rest| ascii_name(rest, false))
}

/// 房间号 20261128-1229-d23c
fn room_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 18 && b[..8].iter().all(u8::is_ascii_digit) && b[8] == b'-' && b[9..13].iter().all(u8::is_ascii_digit) && b[13] == b'-'
        && b[14..].iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

/// 协作室的归档（含房间文件区）：rooms/<号>/(room.json|facts.json|NOTES.md|settlement.md|files/<名>.(md|txt|json|csv))、reports/rooms/<号>.md
fn room_path(p: &str) -> bool {
    if let Some(id) = p.strip_prefix("reports/rooms/").and_then(|r| r.strip_suffix(".md")) {
        return room_id(id);
    }
    let Some(rest) = p.strip_prefix("rooms/") else { return false };
    let Some((id, f)) = rest.split_once('/') else { return false };
    if !room_id(id) {
        return false;
    }
    if ["room.json", "facts.json", "NOTES.md", "settlement.md"].contains(&f) {
        return true;
    }
    let Some(name) = f.strip_prefix("files/") else { return false };
    let Some((stem, ext)) = name.rsplit_once('.') else { return false };
    let n = stem.chars().count();
    ["md", "txt", "json", "csv"].contains(&ext) && (1..=64).contains(&n)
        && stem.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '-' || ('\u{4e00}'..='\u{9fff}').contains(&c))
}

/// 接入中心会写的（onboard.py KIT_PATH）：net/(hosts|kitenv|scan).conf、net/keys/<名>.pub
fn onboard_path(p: &str) -> bool {
    if ["net/hosts.conf", "net/kitenv.conf", "net/scan.conf"].contains(&p) {
        return true;
    }
    let Some(k) = p.strip_prefix("net/keys/").and_then(|r| r.strip_suffix(".pub")) else { return false };
    let b = k.as_bytes();
    (2..=31).contains(&b.len()) && b[0].is_ascii_lowercase() && b[1..].iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

pub fn allowed(p: &str) -> bool {
    FILES.contains(&p) || task_path(p) || room_path(p) || onboard_path(p)
}

impl Committer {
    pub fn new(kit: PathBuf, git: String, machine: String) -> Committer {
        Committer { kit, git, machine, inner: Mutex::new(Inner { msgs: vec![], paths: BTreeSet::new(), seq: 0, state_ver: 0, state: json!({"state": "idle", "at": 0, "error": null, "commit": null}) }),
                    rt: tokio::runtime::Handle::try_current().ok() }
    }

    pub fn state(&self) -> Value {
        self.inner.lock().unwrap().state.clone()
    }

    pub fn state_version(&self) -> u64 {
        self.inner.lock().unwrap().state_ver
    }

    pub fn state_with_version(&self) -> (u64, Value) {
        let g = self.inner.lock().unwrap();
        (g.state_ver, g.state.clone())
    }

    pub fn pending(&self) -> Vec<String> {
        self.inner.lock().unwrap().paths.iter().cloned().collect()
    }

    /// 登记一次修改；15 秒内再有修改就往后推。路径没登记过回 Err（原版的 ValueError → 400）。
    pub fn kick(self: &Arc<Self>, msg: &str, path: &str) -> Result<Value, String> {
        if !allowed(path) {
            return Err(format!("舰桥不提交这个路径：{path}"));
        }
        let seq = {
            let mut i = self.inner.lock().unwrap();
            i.msgs.push(msg.to_string());
            i.paths.insert(path.to_string());
            i.seq += 1;
            i.state_ver += 1;
            if let Some(m) = i.state.as_object_mut() {
                m.insert("state".into(), json!("pending"));
                m.insert("at".into(), json!(crate::sign::now_f64()));
            }
            i.seq
        };
        let me = self.clone();
        let rt = tokio::runtime::Handle::try_current().ok().or_else(|| self.rt.clone()).expect("提交器要在 tokio 里起");
        rt.spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            if me.inner.lock().unwrap().seq == seq {
                let _ = tokio::task::spawn_blocking(move || me.run()).await;
            }
        });
        Ok(self.state())
    }

    fn git(&self, args: &[&str]) -> (bool, String, String) {
        match Command::new(&self.git).arg("-C").arg(&self.kit).args(args).output() {
            Ok(o) => (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()),
            Err(e) => (false, String::new(), e.to_string()),
        }
    }

    fn set(&self, state: &str, error: Option<String>, commit: Option<String>) {
        let mut i = self.inner.lock().unwrap();
        i.state_ver += 1;
        if let Some(m) = i.state.as_object_mut() {
            m.insert("state".into(), json!(state));
            m.insert("at".into(), json!(crate::sign::now_f64()));
            m.insert("error".into(), json!(error));
            if commit.is_some() {
                m.insert("commit".into(), json!(commit));
            }
        }
    }

    fn run(&self) {
        let (msgs, paths) = {
            let mut i = self.inner.lock().unwrap();
            (std::mem::take(&mut i.msgs), std::mem::take(&mut i.paths).into_iter().collect::<Vec<_>>())
        };
        if paths.is_empty() {
            return;
        }
        let tail = |s: &str| { let s = s.trim(); let n = s.chars().count(); s.chars().skip(n.saturating_sub(300)).collect::<String>() };
        let p: Vec<&str> = paths.iter().map(String::as_str).collect();
        let res: Result<Option<String>, String> = (|| {
            let mut added = false;
            let mut err = String::new();
            for _ in 0..5 {   // kit-status 每次都会 git pull，碰上 index.lock 就等一下再试
                let (ok, _, e) = self.git(&[&["add", "--"][..], &p].concat());
                if ok {
                    added = true;
                    break;
                }
                err = e;
                std::thread::sleep(Duration::from_secs(3));
            }
            if !added {
                return Err(format!("git add 失败：{}", tail(&err)));
            }
            if self.git(&[&["diff", "--cached", "--quiet", "--"][..], &p].concat()).0 {
                return Ok(None);   // 没有要提交的
            }
            let last = msgs.last().cloned().unwrap_or_default();
            let title = if msgs.len() == 1 { last } else { format!("{last} 等 {} 次修改", msgs.len()) };
            let body = if msgs.len() > 1 { msgs.iter().map(|m| format!("- {m}\n")).collect::<String>() + "\n" } else { String::new() };
            let m1 = format!("舰桥：{title}");
            let m2 = format!("{body}Machine: {}\nAgent: bridge", self.machine);
            let (ok, out, e) = self.git(&[&["commit", "-q", "-m", &m1, "-m", &m2, "--"][..], &p].concat());
            if !ok {
                return Err(format!("git commit 失败：{}", tail(if e.trim().is_empty() { &out } else { &e })));
            }
            let head = self.git(&["rev-parse", "--short", "HEAD"]).1.trim().to_string();
            let mut push = self.git(&["push", "-q", "origin", "HEAD"]);
            if !push.0 {   // 正本有新提交：先变基再推一次（工作区有别的没提交的改动时要 --autostash）
                self.git(&["pull", "--rebase", "--autostash", "-q"]);
                push = self.git(&["push", "-q", "origin", "HEAD"]);
            }
            if !push.0 {
                return Err(format!("已在本机提交，推送失败：{}", tail(&push.2)));
            }
            Ok(Some(head))
        })();
        match res {
            Ok(None) => self.set("idle", None, None),
            Ok(Some(head)) => self.set("pushed", None, Some(head)),
            Err(e) => {
                if !e.contains("已在本机提交") {   // 没提交成功的路径留着，下一次修改时一起再试
                    self.inner.lock().unwrap().paths.extend(paths);
                }
                self.set("error", Some(e), None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::allowed;

    #[test]
    fn only_registered_paths() {
        for ok in ["inventory/feedback.json", "tasks/mac/02-upgrade-codex.md", "tasks/win-laptop/10-x.y.md", "rooms/20261128-1229-d23c/room.json",
                   "rooms/20261128-1229-d23c/files/结论-v1.md", "reports/rooms/20261128-1229-d23c.md", "net/hosts.conf", "net/keys/mac-2.pub"] {
            assert!(allowed(ok), "{ok}");
        }
        for bad in ["inventory/other.json", "tasks/mac/x.md", "tasks/-mac/01-x.md", "tasks/mac/01-.md", "rooms/2026-1229-d23c/room.json",
                    "rooms/20261128-1229-d23c/files/x.exe", "net/keys/Mac.pub", "../etc/passwd", "net/hosts.conf.bak"] {
            assert!(!allowed(bad), "{bad}");
        }
    }
}
