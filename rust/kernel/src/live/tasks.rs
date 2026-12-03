use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::{Value, json};

use crate::config::truthy;
use crate::py::{self, py_str};
use super::{Live, arr, number, strarg, time_or_null};

static OPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"ops/runs/([\w.-]+)\.(?:py|sh)\b|bin/(kit-scan|kit-index|kit-trash|kit-consolidate|git-adopt|git-collect|hub-backup|hub-protect|kit-datasets|kit-bare-review|kit-capacity)\b|/(restore_\w+)\.py"
).unwrap());
static DATE_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{8}-").unwrap());
static LOG_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\s*").unwrap());

#[derive(Default)]
pub(super) struct Tasks {
    seen: HashMap<String, (String, f64)>,
    ops_cache: Vec<Value>,
    ops_at: f64,
}

impl Tasks {
    fn pulse(&mut self, id: &str, sig: String, now: f64) -> f64 {
        let v = self.seen.entry(id.into()).or_insert_with(|| (sig.clone(), now));
        if v.0 != sig { *v = (sig, now); }
        v.1
    }

    pub(super) fn ops(&mut self, root: &Path, hub: &str, now: f64) -> &[Value] {
        if now - self.ops_at < 4.0 { return &self.ops_cache; }
        let Some(start) = fs::read_to_string(root.join("stat")).ok().and_then(|s|
            s.lines().find_map(|l| l.strip_prefix("btime ").and_then(|d| d.trim().parse::<f64>().ok()))) else { return &[]; };
        // Unix 下返回每秒时钟滴答数；非 Unix 无 /proc
        let Some(ticks) = crate::platform::clk_tck() else { return &[]; };
        let mut procs = HashMap::new();
        let mut order = vec![];
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for ent in fs::read_dir(root).into_iter().flatten().flatten() {
            let Ok(pid) = ent.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Some(p) = Proc::read(&ent.path(), start, ticks as f64) else { continue };
            children.entry(p.ppid).or_default().push(pid);
            procs.insert(pid, p);
            order.push(pid);
        }
        let mut values = vec![];
        for pid in order {
            let p = &procs[&pid];
            let Some(tool) = &p.tool else { continue };
            if now - p.started < 30.0 || has_tool_parent(p.ppid, &procs) { continue; }
            let host = p.ssh_host().unwrap_or(hub);
            let log = fs::read_link(root.join(format!("{pid}/fd/1"))).ok();
            let (size, detail) = log.as_deref().map(log_tail).unwrap_or_default();
            let id = format!("ops:{pid}:{}", p.started as i64);
            let activity = activity(root, pid, &children);
            let pulse = self.pulse(&id, format!("{activity}|{size}"), now);
            let name = DATE_PREFIX.replace(tool, "");
            values.push(json!({"id": id, "kind": "ops", "host": host, "name": label(&name), "detail": detail, "state": "running",
                "started": p.started, "pulse": pulse, "node": null, "progress": null}));
        }
        self.ops_cache = values;
        self.ops_at = now;
        &self.ops_cache
    }
}

struct Proc {
    ppid: u32,
    argv: Vec<String>,
    started: f64,
    tool: Option<String>,
}

impl Proc {
    fn read(path: &Path, btime: f64, ticks: f64) -> Option<Self> {
        let raw = fs::read(path.join("cmdline")).ok()?;
        let argv: Vec<String> = raw.split(|&c| c == 0).filter(|x| !x.is_empty()).map(|b| String::from_utf8_lossy(b).into_owned()).collect();
        let stat = fs::read_to_string(path.join("stat")).ok()?;
        let (_, tail) = stat.rsplit_once(')')?;
        let fields: Vec<_> = tail.split_whitespace().collect();
        let ppid = fields.get(1)?.parse().ok()?;
        let started = btime + fields.get(19)?.parse::<f64>().ok()? / ticks;
        let args = argv.join(" ");
        let tool = OPS.captures(&args).ok().flatten().and_then(|m| (1..=3).find_map(|i| m.get(i).map(|x| x.as_str().to_string())));
        Some(Self { ppid, argv, started, tool })
    }

    fn ssh_host(&self) -> Option<&str> {
        if Path::new(self.argv.first()?).file_name()?.to_str()? != "ssh" { return None; }
        let skip: HashSet<&str> = self.argv.windows(2).filter(|w| matches!(w[0].as_str(), "-o" | "-i" | "-F" | "-p" | "-l"))
            .map(|w| w[1].as_str()).collect();
        self.argv.iter().skip(1).map(String::as_str).find(|x| !x.starts_with('-') && !skip.contains(x))
    }
}

fn has_tool_parent(mut pid: u32, procs: &HashMap<u32, Proc>) -> bool {
    let mut traversed = 0;
    while pid > 1 && let Some(parent) = procs.get(&pid) {
        if parent.tool.is_some() { return true; }
        pid = parent.ppid;
        traversed += 1;
        if traversed >= procs.len() { break; }
    }
    false
}

fn activity(root: &Path, pid: u32, kids: &HashMap<u32, Vec<u32>>) -> u64 {
    let mut found = HashSet::new();
    let mut stack = vec![pid];
    let mut n = 0u64;
    while let Some(p) = stack.pop() {
        if !found.insert(p) { continue; }
        if let Ok(io) = fs::read_to_string(root.join(format!("{p}/io"))) {
            for l in io.lines().filter(|l| l.starts_with("rchar") || l.starts_with("wchar")) {
                if let Some(x) = l.split_whitespace().nth(1).and_then(|a| a.parse::<u64>().ok()) {
                    n = n.saturating_add(x);
                }
            }
        }
        if let Some(k) = kids.get(&p) { stack.extend(k); }
    }
    n
}

fn log_tail(path: &Path) -> (u64, String) {
    let Ok(meta) = fs::metadata(path) else { return (0, String::new()); };
    if !meta.is_file() { return (0, String::new()); }
    let size = meta.len();
    let read = || -> io::Result<String> {
        let mut f = crate::platform::open_readonly_nonblock(path)?;
        if !f.metadata()?.is_file() { return Ok(String::new()); }
        f.seek(SeekFrom::Start(size.saturating_sub(4096)))?;
        let mut raw = Vec::new();
        f.take(4096).read_to_end(&mut raw)?;
        let text = String::from_utf8_lossy(&raw);
        let lines: Vec<_> = py::splitlines(&text).into_iter().map(py::strip).filter(|l| !l.is_empty()).collect();
        let step = lines.iter().rev().find_map(|l| l.split_once("== ").map(|(_, s)| s))
            .or_else(|| lines.last().copied()).unwrap_or("");
        Ok(py::cut(&LOG_TIME.replace(step, ""), 120))
    };
    (size, read().unwrap_or_default())
}

fn label(tool: &str) -> &str {
    match tool {
        "desktop-finish" => "台式机收尾", "ubuntu-scan" => "ubuntu 补扫", "kit-scan" => "文件扫描",
        "kit-index" => "重建文件索引", "kit-trash" => "查重清理", "kit-consolidate" => "项目收口",
        "git-adopt" => "收进 git", "git-collect" => "收集仓库", "hub-backup" => "冻结备份",
        "hub-protect" => "中枢保护", "kit-datasets" => "数据集勾选表", "kit-bare-review" => "无 git 目录清单",
        "kit-capacity" => "容量报告", "restore_risky" | "restore_extra" => "恢复误删文件", _ => tool,
    }
}

impl Live {
    fn stuck_min(&self) -> f64 {
        py::load_json(&self.kit.join("net/settings.json")).and_then(|v| {
            let d = v.get("job_stuck_min")?;
            py::as_num(Some(d)).or_else(|| d.as_str().and_then(|s| py::py_float_parse(s).ok()))
        }).unwrap_or(30.0)
    }

    pub(super) fn tasks(&self) -> Value {
        self.tasks_at(Path::new("/proc"))
    }

    pub(super) fn tasks_at(&self, proc_root: &Path) -> Value {
        let now = self.now();
        let stuck_min = self.stuck_min();
        let cutoff = stuck_min * 60.0;
        let (jobs, live, at) = {
            let st = self.st.lock().unwrap();
            (st.jobs.rows.clone().unwrap_or_default(),
             st.nodes.iter().map(|(h, n)| (h.clone(), n.last.clone())).collect::<HashMap<_, _>>(), st.jobs.at)
        };
        let mut tasks = self.tasks.lock().unwrap();
        let mut out = vec![];
        for (h, d) in &jobs {
            for j in arr(&d["jobs"]) {
                let st = &j["state"];
                let word = st.as_str().unwrap_or("");
                let recent = matches!(word, "finished" | "failed" | "stopped") && now - number(&j["ended"]) < 600.0;
                if !matches!(word, "queued" | "running") && !recent { continue; }
                let p = &j["progress"];
                let id = format!("j:{h}:{}", py_str(&j["id"]));
                let sig = format!("{}|{}|{}|{}|{}|{}", py_str(st), py_str(&p["cur"]), py_str(&p["pct"]),
                    strarg(j.get("last")), strarg(j.get("phase")), strarg(j.get("act_mtime")));
                let pulse = tasks.pulse(&id, sig, now);
                let started = j.get("started").filter(|x| truthy(Some(x))).map_or(now, number);
                let state = match word {
                    "finished" | "stopped" => "done",
                    "running" if !truthy(j.get("phase")) && now - pulse > cutoff && now - started > cutoff => "stuck",
                    _ => word,
                };
                let pct = &p["pct"];
                let detail = if word == "queued" {
                    format!("排队第 {} 位", py_str(&j["position"]))
                } else if !pct.is_null() { format!("{:.0}%", number(pct)) }
                else { py::cut(&strarg(j.get("last")), 80) };
                let name = j.get("name").filter(|v| truthy(Some(v))).unwrap_or(&j["id"]);
                out.push(json!({"id": id, "kind": "job", "host": h, "name": name, "detail": detail, "state": state,
                    "started": j["started"], "pulse": pulse, "node": id, "progress": (!pct.is_null()).then(|| number(pct) / 100.0)}));
            }
            for p in arr(&d["procs"]) {
                if truthy(p.get("job")) { continue; }
                let gpu = &p["gpu"];
                let g = live.get(h).and_then(|n| arr(&n["gpus"]).iter().find(|x| &x["index"] == gpu))
                    .or_else(|| arr(&d["gpus"]).iter().find(|x| &x["index"] == gpu));
                let util = g.and_then(|g| g.get("util")).unwrap_or(&Value::Null);
                let id = format!("p:{h}:{}", py_str(&p["pid"]));
                let busy = !util.is_null() && number(util) >= 10.0;
                let pulse = tasks.pulse(&id, if busy { format!("{}", (now / 5.0).floor()) } else { "0".into() }, now);
                let gpu = py_str(gpu);
                let name = p.get("name").filter(|v| truthy(Some(v))).map_or_else(|| "进程".into(), py_str);
                let util = if util.is_null() { "—".into() } else { py_str(util) };
                let mut detail = format!("GPU{gpu} {util}%");
                if truthy(p.get("mem")) { detail.push_str(&format!(" · {:.1} GB", number(&p["mem"]) / 1073741824.0)); }
                out.push(json!({"id": id, "kind": "gpu", "host": h, "name": format!("{name}（GPU{gpu}）"), "detail": detail,
                    "state": if busy { "running" } else { "idle" }, "started": now - number(&p["elapsed"]),
                    "pulse": pulse, "node": id, "progress": null}));
            }
        }
        if self.hub_local {
            out.extend(tasks.ops(proc_root, &self.hub, now).iter().cloned().map(|mut v| {
                if now - number(&v["pulse"]) > cutoff { v["state"] = json!("stuck"); }
                v
            }));
        }
        let ids: HashSet<_> = out.iter().filter_map(|t| t["id"].as_str()).collect();
        tasks.seen.retain(|id, (_, t)| ids.contains(id.as_str()) || now - *t <= 3600.0);
        json!({"ok": true, "now": now, "stuck_min": stuck_min, "jobs_at": time_or_null(at), "tasks": out})
    }
}
