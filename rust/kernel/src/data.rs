//! 数据面（阶段 4，计划 4.3）：只碰文件、外部命令的那些读写接口，和 server.py 里同名的函数一一对应。
//! 写的一方搬过来（ADR-024：同一份文件一个写的人），原版别处还在读这些文件（一键检查读告警知道了、问舰桥读趋势），格式一个字节都不差。
//! 成员模式开着时全部转给原版，这里不管。

use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::config::{Config, expanduser};
use crate::py::{self, Fail, JsonFile, Res, as_dict, cut, py_int, py_str, squash, strip};

pub const STATUSES: [(&str, &str); 6] = [("active", "在做"), ("maintain", "维护"), ("archive", "归档"), ("delete", "删除"), ("upstream", "上游"), ("unsure", "待定")];
const FB_KINDS: [&str; 2] = ["bug", "want"];
const FB_STATUS: [(&str, &str); 5] = [("new", "新"), ("doing", "在做"), ("done", "已解决"), ("wontfix", "不做"), ("dup", "重复")];
const FB_SEV: [&str; 3] = ["crit", "normal", "minor"];
const INGEST: [&str; 6] = ["kit-agentd", "kit-env", "kit-projects", "kit-jobs", "kit-services", "kit-tools"];
const INVENTORY_FILES: [&str; 4] = ["bare_classification", "datasets", "projects_master", "copy_plan"];
const WORK_STALE: f64 = 12.0 * 3600.0;
const WORK_DROP: f64 = 7.0 * 86400.0;
const RESTRICT_GAP: &str = "受限范围过滤没就绪（agent-kit 里没有 bin/kitrestrict.py）：先更新 agent-kit";

/// 键、名称、单位、最小、最大、步长、说明（server.py SETTINGS_SPEC；数的类型照抄：整数是整数、小数是小数）
fn settings_spec() -> Value {
    json!([
        ["disk_warn_pct", "磁盘偏紧", "%", 50, 99, 1, "某块盘已用超过它，告警（黄）"],
        ["disk_crit_pct", "磁盘快满", "%", 51, 100, 1, "某块盘已用超过它，严重告警（红）；要比“磁盘偏紧”高"],
        ["mem_warn_pct", "内存紧张", "%", 50, 100, 1, "内存已用超过它，告警"],
        ["load_per_core", "负载很高", "× 核数", 0.2, 10, 0.1, "5 分钟平均负载超过“核数 × 它”时提示"],
        ["dirty_days", "未提交改动放太久", "天", 1, 365, 1, "有未提交改动、而最后一次提交已超过这么多天的仓库，告警"],
        ["handoff_days", "交接记录没更新", "天", 1, 365, 1, "最近 30 天有提交、但 docs/HANDOFF.md 超过这么多天没更新，提示"],
        ["env_stale_hours", "环境数据过期", "小时", 1, 168, 1, "某台的环境数据超过这么久没更新，告警（正常每 30 分钟采集一次）"],
        ["job_stuck_min", "长任务卡住", "分钟", 5, 1440, 1, "在跑的长任务日志超过这么久没有新输出，告警（同步数据时不算）"],
        ["gpu_idle_min", "GPU 空转", "分钟", 5, 240, 1, "长任务在跑、但它用的 GPU 占用低于 5% 持续这么久，告警"]
    ])
}

fn settings_default() -> Map<String, Value> {
    match json!({"disk_warn_pct": 85, "disk_crit_pct": 90, "mem_warn_pct": 90, "dirty_days": 14, "handoff_days": 7,
                 "env_stale_hours": 3, "load_per_core": 1.5, "job_stuck_min": 30, "gpu_idle_min": 15}) {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

struct Dups {
    stamp: Option<py::FileStamp>,
    mtime: Option<f64>,
    version: u64,
    data: Option<Arc<DupData>>,
}

struct HostsCache {
    stamp: Option<py::FileStamp>,
    hosts: Arc<Vec<Value>>,
    names: Arc<Vec<String>>,
}

pub struct DupData {
    pairs: Vec<Value>,
    by_id: HashMap<String, usize>,
    by_drive: Vec<Value>,
    groups: usize,
    cross: usize,
    total: i64,
    /// 每对的明细（[多余的路径, 保留的路径, 大小, 两边的修改时间, 组]），pairs[i] 里不带
    rows: Vec<Vec<Value>>,
    roots: Vec<Vec<String>>,
    view_slim: OnceLock<Arc<Value>>,
    view_full: OnceLock<Arc<Value>>,
}

pub struct Data {
    pub kit: PathBuf,
    pub state: PathBuf,
    kit_cache: PathBuf,
    history: PathBuf,
    dups_tsv: PathBuf,
    git: String,
    acks: JsonFile,
    cleanup: JsonFile,
    decisions: JsonFile,
    settings: JsonFile,
    feedback: JsonFile,
    work: JsonFile,
    hosts_cache: Mutex<HostsCache>,
    fb_rate: Mutex<HashMap<String, Vec<f64>>>,
    task_lock: Mutex<()>,
    addr: Mutex<HashMap<String, f64>>,
    ts: Mutex<HashMap<String, Value>>,
    dups: Mutex<Dups>,
    seq: std::sync::atomic::AtomicU64,
}

fn conf_path(cfg: &Config, key: &str, dflt: &str) -> PathBuf {
    expanduser(cfg.str(key).unwrap_or(dflt))
}

impl Data {
    pub fn new(cfg: &Config, kit: PathBuf, state: PathBuf) -> Data {
        let mut sd = Map::new();
        sd.insert("_说明".into(), json!("告警阈值（kit-status 读取，缺的项用默认值）。舰桥「设置」页可以改，保存后自动提交推送。"));
        sd.extend(settings_default());
        Data {
            acks: JsonFile::new(state.join("acks.json"), json!({})),
            cleanup: JsonFile::new(state.join("cleanup.json"), json!({"items": {}, "confirmed": null})),
            decisions: JsonFile::new(kit.join("inventory/project_decisions.json"),
                json!({"_说明": "项目的状态、优先级、备注。舰桥项目页写入，key 是根提交（root:<sha>）或名字（name:<小写名>）。", "projects": {}})),
            settings: JsonFile::new(kit.join("net/settings.json"), Value::Object(sd)),
            feedback: JsonFile::new(kit.join("inventory/feedback.json"),
                json!({"_说明": "舰桥「反馈」页、kit bug / kit want 写入：人和 agent 提的 bug、需求。items 的 key 是编号 FB-NNNN。", "items": {}})),
            work: JsonFile::new(state.join("work.json"), json!({"claims": {}})),
            kit_cache: conf_path(cfg, "kit_cache", "~/.cache/kit-status"),
            history: conf_path(cfg, "history_dir", "~/.cache/kit-status/history"),
            dups_tsv: conf_path(cfg, "dups_tsv", "~/work/inbox/dupscan/out/dups.tsv"),
            git: cfg.str("git").unwrap_or("git").to_string(),
            kit,
            state,
            hosts_cache: Mutex::new(HostsCache { stamp: None, hosts: Arc::new(vec![]), names: Arc::new(vec![]) }),
            fb_rate: Mutex::new(HashMap::new()),
            task_lock: Mutex::new(()),
            addr: Mutex::new(HashMap::new()),
            ts: Mutex::new(HashMap::new()),
            dups: Mutex::new(Dups { stamp: None, mtime: None, version: 0, data: None }),
            seq: Default::default(),
        }
    }

    fn kit_hosts_cached(&self) -> (Arc<Vec<Value>>, Arc<Vec<String>>) {
        let path = self.kit.join("net/hosts.conf");
        let stamp = py::path_stamp(&path);
        let mut g = self.hosts_cache.lock().unwrap();
        if g.stamp == stamp {
            return (g.hosts.clone(), g.names.clone());
        }
        let hosts: Vec<Value> = std::fs::read(&path).map(|raw| {
            let text = String::from_utf8_lossy(&raw);
            text.lines().filter_map(|line| {
                let p: Vec<&str> = line.split('#').next().unwrap_or("").split(py::py_space).filter(|w| !w.is_empty()).collect();
                (p.len() >= 3).then(|| {
                    let opt = |pre: &str| p[3..].iter().find_map(|x| x.strip_prefix(pre)).unwrap_or("").to_string();
                    json!({"name": p[0], "ip": p[1], "user": p[2], "shell": opt("shell="), "ts": opt("ts=")})
                })
            }).collect()
        }).unwrap_or_default();
        let names: Vec<String> = hosts.iter().map(|h| py_str(&h["name"])).collect();
        g.stamp = stamp;
        g.hosts = Arc::new(hosts);
        g.names = Arc::new(names);
        (g.hosts.clone(), g.names.clone())
    }

    /// agent-kit 的 net/hosts.conf：[{name, ip, user, shell, ts}]
    pub fn kit_hosts(&self) -> Vec<Value> {
        (*self.kit_hosts_cached().0).clone()
    }

    fn host_names(&self) -> Vec<String> {
        (*self.kit_hosts_cached().1).clone()
    }
}

/// 读接口出错回什么（server.py GetRoute 的 errors）
#[derive(Clone, Copy)]
pub enum Errs {
    /// DATA_ERRORS：读不到 / 参数不对回 200 带原因，别的 500 带异常名
    Data,
    /// 没登记：原版是没接住的异常（连接断掉）；这里回 500 带异常名
    None,
    /// /api/workflow：OSError 回 500「读不到流程：…」
    Workflow,
    /// ARG_ERRORS：参数不对（ValueError）回 200 带原因，别的 500
    Arg,
    /// FILE_ERRORS：索引不在回 200 带原因，别的 500（参数不是数时照旧以 ValueError 开头，DIFFS 第 3 条）
    File,
}

pub fn get_fail(f: &Fail, how: Errs) -> (u16, Value) {
    let e = |s: String| json!({"ok": false, "error": s});
    match (how, f) {
        (Errs::Data, Fail::Value(s) | Fail::NotFound(s) | Fail::Gone(s)) | (Errs::File, Fail::NotFound(s)) | (Errs::Arg, Fail::Value(s)) => (200, e(s.clone())),
        (Errs::File, Fail::Value(_)) => (500, e(f.named())),
        (_, Fail::Remote(s)) => (500, e(s.clone())),
        (_, Fail::Sql(..)) => (500, e(f.named())),
        (Errs::Workflow, Fail::NotFound(s)) => (500, e(format!("读不到流程：{s}"))),
        (Errs::Workflow, Fail::Other(k, s)) if k.ends_with("Error") && k != "AttributeError" && k != "TypeError" && k != "KeyError" => (500, e(format!("读不到流程：{s}"))),
        _ => (500, e(INTERNAL.into())),
    }
}

/// 没预料到的出错：仍回 500、{ok: false, error}，详情只写进内核日志，不再带内部的类型名（rust/DIFFS.md 第 3 条）
const INTERNAL: &str = "舰桥处理这个请求时出错了（详情在内核日志里）";

/// 没预料到的出错记一行日志（标准错误，systemd 收进 journal）
pub fn log_fail(method: &str, path: &str, f: &Fail) {
    if matches!(f, Fail::Other(..) | Fail::Remote(_) | Fail::Sql(..)) {
        eprintln!("bridge：{method} {path} 出错：{}", f.named());
    }
}

/// do_POST 的 except：TooMany 429，ValueError / FileNotFoundError 400，别的 500
pub fn post_fail(f: &Fail) -> (u16, Value) {
    let e = |s: String| json!({"ok": false, "error": s});
    match f {
        Fail::TooMany(s) => (429, e(s.clone())),
        Fail::Value(s) | Fail::NotFound(s) | Fail::Gone(s) => (400, e(s.clone())),
        Fail::Remote(s) => (500, e(s.clone())),
        Fail::Sql(..) => (500, e(f.named())),
        Fail::Other(..) => (500, e(INTERNAL.into())),
    }
}

fn now() -> f64 {
    crate::sign::now_f64()
}

fn get<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a Value> {
    m.get(k)
}

/// str(m.get(k) or "")
fn s_or(m: &Map<String, Value>, k: &str, dflt: &str) -> String {
    let v = m.get(k);
    if crate::config::truthy(v) { py_str(v.unwrap()) } else { dflt.to_string() }
}

fn status_name(k: &str) -> Res<&'static str> {
    FB_STATUS.iter().find(|(x, _)| *x == k).map(|(_, v)| *v).ok_or_else(|| Fail::other("KeyError", py::py_repr_str(k)))
}

/// 来访的是哪台（server.py who_is）
pub struct Who<'a> {
    pub gate: &'a crate::gate::Gate,
    pub data: &'a Data,
}

impl Who<'_> {
    fn loopback(ip: &str) -> bool {
        ip == "127.0.0.1" || ip == "::1"
    }

    /// who_is(ip, claimed)：中枢上的 Clash 截下来再连的认不出来源，就信请求里报的机器名（只认 hosts.conf 里的）
    pub fn who_is(&self, ip: &str, claimed: &str) -> Option<String> {
        self.gate.listed(ip);   // ALLOW.get()：顺便重读
        let hosts = self.data.kit_hosts();
        let relay = hosts.iter().any(|h| py_str(&h["name"]) == self.gate.machine && !py_str(&h["ts"]).is_empty() && py_str(&h["ts"]) == ip);
        if !claimed.is_empty() && relay && hosts.iter().any(|h| py_str(&h["name"]) == claimed) {
            return Some(claimed.to_string());
        }
        if Self::loopback(ip) {
            return Some(self.gate.ip_names.get(ip).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| self.gate.machine.clone()));
        }
        self.gate.name_of(ip)
    }

    /// MACHINE if 本机 else ALLOW.names.get(ip) or ip
    pub fn name(&self, ip: &str) -> String {
        if Self::loopback(ip) {
            return self.gate.machine.clone();
        }
        self.gate.name_of(ip).filter(|n| !n.is_empty()).unwrap_or_else(|| ip.to_string())
    }
}

// ---------- 告警的「知道了 / 忽略」（state/acks.json） ----------

impl Data {
    pub fn acks_view(&self) -> Res<Value> {
        let t = now();
        let d = self.acks.read();
        let m = as_dict(&d, "items")?;
        let keep: Map<String, Value> = m.iter().filter(|(_, v)| v.is_object() && py::num_or0(v.get("until")) >= t).map(|(k, v)| (k.clone(), v.clone())).collect();
        Ok(json!({"ok": true, "acks": keep}))
    }

    pub fn ack(&self, body: &Map<String, Value>, ip: &str) -> Res<Value> {
        let items = match get(body, "items") {
            Some(Value::Array(a)) if !a.is_empty() && a.len() <= 500 => a.clone(),
            _ => return Err(Fail::value("items 要是 1–500 条的列表")),
        };
        let mode = if get(body, "mode") == Some(&json!("until")) { "until" } else { "same" };
        let days = if crate::config::truthy(get(body, "days")) { py_int(&body["days"])? } else { 30 }.clamp(1, 90);
        let t = now();
        let clear = crate::config::truthy(get(body, "clear"));
        let (d, _) = self.acks.update(|d| {
            let kind = py::py_type(d);
            let m = d.as_object_mut().ok_or_else(|| Fail::other("AttributeError", format!("'{kind}' object has no attribute 'items'")))?;
            let stale: Vec<String> = m.iter().filter(|(_, v)| !v.is_object() || py::num_or0(v.get("until")) < t).map(|(k, _)| k.clone()).collect();
            for k in stale {
                m.shift_remove(&k);
            }
            for it in &items {
                let it = as_dict(it, "get")?;
                let key = cut(&py_str(it.get("key").unwrap_or(&json!(""))), 500);
                if key.is_empty() {
                    continue;
                }
                if clear {
                    m.shift_remove(&key);
                } else {
                    m.insert(key, json!({"mode": mode, "sig": cut(&py_str(it.get("sig").unwrap_or(&json!(""))), 500),
                        "title": cut(&py_str(it.get("title").unwrap_or(&json!(""))), 200), "until": t + (days * 86400) as f64, "at": t, "by": ip}));
                }
            }
            Ok(())
        })?;
        Ok(json!({"ok": true, "acks": d}))
    }
}

// ---------- 项目的状态、优先级、备注（agent-kit inventory/project_decisions.json） ----------

fn statuses() -> Value {
    Value::Object(STATUSES.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
}

impl Data {
    pub fn decisions_version(&self) -> u64 {
        self.decisions.version()
    }

    pub fn decisions_view_versioned(&self, commit: Value) -> (u64, Value) {
        let (ver, doc) = self.decisions.read_arc();
        (ver, decisions_view((*doc).clone(), commit))
    }

    /// 回 (回应, 提交说明)
    pub fn decide(&self, body: &Map<String, Value>, ip: &str, check: impl FnOnce(&Value) -> Res<()>) -> Res<(Value, String)> {
        let items = decision_items(body)?;
        let (data, _) = self.decisions.update(|d| {
            check(&d["projects"])?;
            apply_decisions(d, items, ip)
        })?;
        let names: Vec<String> = items.iter().map(|it| { let m = it.as_object().unwrap(); if crate::config::truthy(m.get("name")) { py_str(&m["name"]) } else { py_str(&m["key"]) } }).collect();
        let msg = if names.len() == 1 { format!("项目决策 {}", names[0]) } else { format!("项目决策 {} 项", names.len()) };
        Ok((json!({"ok": true, "decisions": data}), msg))
    }
}

pub(crate) fn decisions_view(data: Value, commit: Value) -> Value {
    json!({"ok": true, "decisions": data, "commit": commit, "statuses": statuses()})
}

pub(crate) fn decision_items(body: &Map<String, Value>) -> Res<&[Value]> {
    let items = match get(body, "items") {
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= 2000 => a,
        _ => return Err(Fail::value("items 要是 1–2000 条的列表")),
    };
    for it in items {
        let it = as_dict(it, "get")?;
        if strip(&py_str(it.get("key").unwrap_or(&json!("")))).is_empty() {
            return Err(Fail::value("每条都要有 key"));
        }
        let ok = |v: Option<&Value>, allowed: &[&str]| matches!(v, None | Some(Value::Null)) || v.and_then(Value::as_str).is_some_and(|s| s.is_empty() || allowed.contains(&s));
        if !ok(it.get("status"), &STATUSES.map(|(k, _)| k)) {
            return Err(Fail::value(format!("状态只能是 {}", STATUSES.map(|(k, _)| k).join(", "))));
        }
        if !ok(it.get("priority"), &["P1", "P2", "P3"]) {
            return Err(Fail::value("优先级只能是 P1 / P2 / P3"));
        }
    }
    Ok(items)
}

pub(crate) fn apply_decisions(d: &mut Value, items: &[Value], actor: &str) -> Res<()> {
    let t = crate::sign::now() as i64;
    let projs = py::setdefault(d, "projects", json!({}))?;
    let projs = projs.as_object_mut().ok_or_else(|| Fail::other("AttributeError", "'list' object has no attribute 'pop'"))?;
    for it in items {
        let it = it.as_object().unwrap();
        let key = cut(&py_str(&it["key"]), 300);
        if crate::config::truthy(it.get("clear")) {
            projs.shift_remove(&key);
            continue;
        }
        let mut cur = match projs.get(&key) {
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return Err(Fail::other("TypeError", "'str' object does not support item assignment")),
            None => Map::new(),
        };
        for f in ["name", "status", "priority", "note"] {
            if let Some(v) = it.get(f) {
                cur.insert(f.into(), json!(cut(&if crate::config::truthy(Some(v)) { py_str(v) } else { String::new() }, 1000)));
            }
        }
        cur.insert("updated".into(), json!(t));
        cur.insert("by".into(), json!(actor));
        projs.insert(key, Value::Object(cur));
    }
    Ok(())
}

// ---------- 告警阈值（agent-kit net/settings.json） ----------

impl Data {
    fn settings_values(&self) -> Value {
        let cur = self.settings.read();
        Value::Object(settings_default().into_iter().map(|(k, v)| {
            let c = cur.get(&k);
            let x = match c {
                Some(Value::Number(_)) => c.unwrap().clone(),
                _ => v,
            };
            (k, x)
        }).collect())
    }

    pub fn settings_view(&self, commit: Value) -> Value {
        let scan: Vec<Value> = self.conf_rows("scan.conf").into_iter().map(|(h, v)| json!({"host": h, "roots": v.split('|').filter(|r| !r.is_empty()).collect::<Vec<_>>()})).collect();
        json!({"ok": true, "values": self.settings_values(), "defaults": Value::Object(settings_default()), "spec": settings_spec(),
               "exists": self.settings.path.exists(), "hosts": self.kit_hosts(), "scan": scan, "commit": commit})
    }

    /// agent-kit net/ 下「机器 + 制表符 + 内容」的配置
    fn conf_rows(&self, name: &str) -> Vec<(String, String)> {
        let Ok(raw) = std::fs::read(self.kit.join("net").join(name)) else { return vec![] };
        let Ok(text) = String::from_utf8(raw) else { return vec![] };
        text.replace("\r\n", "\n").replace('\r', "\n").split_inclusive('\n').filter(|l| !strip(l).is_empty() && !l.trim_start_matches(py::py_space).starts_with('#')).map(|l| {
            let l = l.strip_suffix('\n').unwrap_or(l);
            let (h, rest) = l.split_once('\t').unwrap_or((l, ""));
            (strip(h).to_string(), strip(rest).to_string())
        }).collect()
    }

    pub fn settings_save(&self, body: &Map<String, Value>) -> Res<(Value, String)> {
        let vals = match get(body, "values") {
            Some(Value::Object(m)) if !m.is_empty() => m.clone(),
            _ => return Err(Fail::value("values 要是 {项: 数字}")),
        };
        let spec = settings_spec();
        let spec = spec.as_array().unwrap();
        let mut clean = Map::new();
        for (k, v) in &vals {
            let Some(s) = spec.iter().find(|s| s[0] == json!(k)) else {
                return Err(Fail::value(format!("没有这一项：{}", cut(k, 50))));
            };
            let (label, unit, lo, hi, step) = (py_str(&s[1]), py_str(&s[2]), &s[3], &s[4], s[5].as_f64().unwrap());
            let Some(x) = v.as_f64().filter(|_| v.is_number()) else {
                return Err(Fail::value(format!("“{label}”要填数字")));
            };
            if step == 1.0 && x != x.trunc() {
                return Err(Fail::value(format!("“{label}”要填整数")));
            }
            if !(lo.as_f64().unwrap() <= x && x <= hi.as_f64().unwrap()) {
                return Err(Fail::value(format!("“{label}”要在 {}–{} {unit} 之间", py_str(lo), py_str(hi))));
            }
            clean.insert(k.clone(), if step == 1.0 { json!(v.as_i64().unwrap_or(x.trunc() as i64)) } else { json!(format!("{x:.2}").parse::<f64>().unwrap()) });
        }
        let mut merged = self.settings_values();
        for (k, v) in &clean {
            merged[k] = v.clone();
        }
        if merged["disk_crit_pct"].as_f64() <= merged["disk_warn_pct"].as_f64() {
            return Err(Fail::value("“磁盘快满”要比“磁盘偏紧”高"));
        }
        self.settings.update(|d| {
            let m = d.as_object_mut().ok_or_else(|| Fail::other("AttributeError", "'list' object has no attribute 'update'"))?;
            for (k, v) in &clean {
                m.insert(k.clone(), v.clone());
            }
            Ok(())
        })?;
        let msg = "告警阈值 ".to_string() + &clean.iter().map(|(k, v)| format!("{k}={}", py_str(v))).collect::<Vec<_>>().join("、");
        Ok((json!({"ok": true, "values": self.settings_values(), "exists": true}), msg))
    }
}

// ---------- 反馈（agent-kit inventory/feedback.json） ----------

impl Data {
    pub fn feedback_view(&self, status: &str, commit: Value) -> Res<Value> {
        let d = self.feedback.read();
        let items = as_dict(&d, "get")?.get("items").cloned().unwrap_or(json!({}));
        let mut items: Vec<Value> = as_dict(&items, "values")?.values().cloned().collect();
        let st = |x: &Value| x.get("status").cloned().unwrap_or(Value::Null);
        let counts: Map<String, Value> = FB_STATUS.iter().map(|(k, _)| (k.to_string(), json!(items.iter().filter(|x| st(x) == json!(k)).count()))).collect();
        if status == "open" {
            items.retain(|x| st(x) == json!("new") || st(x) == json!("doing"));
        } else if FB_STATUS.iter().any(|(k, _)| *k == status) {
            items.retain(|x| st(x) == json!(status));
        }
        let open = |x: &Value| st(x) == json!("new") || st(x) == json!("doing");
        items.sort_by(|a, b| (!open(a)).cmp(&!open(b)).then(py::num_or0(b.get("updated")).partial_cmp(&py::num_or0(a.get("updated"))).unwrap_or(std::cmp::Ordering::Equal)));
        Ok(json!({"ok": true, "items": items, "counts": counts, "commit": commit}))
    }

    /// op=new：提一条（同组件下一模一样的标题还没解决就记成「又遇到一次」）；op=update：改状态、留言。回 (回应, 提交说明)
    pub fn feedback_post(&self, body: &Map<String, Value>, ip: &str, who: &Who) -> Res<(Value, String)> {
        let host = s_or(body, "host", "");
        let me = who.who_is(ip, &host).filter(|w| !w.is_empty()).unwrap_or_else(|| ip.to_string());
        let agent = cut(&squash(&s_or(body, "agent", "人")), 40);
        let op = if crate::config::truthy(get(body, "op")) { body["op"].clone() } else { json!("new") };
        let t = now();
        let by = format!("{me} · {agent}");
        if op == json!("new") {
            let kind = s_or(body, "kind", "");
            let sev = s_or(body, "severity", "normal");
            let title = squash(&s_or(body, "title", ""));
            let text = strip(&s_or(body, "body", "").replace("\r\n", "\n")).to_string();
            let comp = cut(&squash(&s_or(body, "component", "其他")), 60);
            if !FB_KINDS.contains(&kind.as_str()) {
                return Err(Fail::value("kind 只能是 bug / want"));
            }
            if !FB_SEV.contains(&sev.as_str()) {
                return Err(Fail::value("severity 只能是 crit / normal / minor"));
            }
            if title.is_empty() || title.chars().count() > 120 || text.chars().count() > 8000 {
                return Err(Fail::value("要写标题（最多 120 字），内容最多 8000 字"));
            }
            let ctx = match get(body, "context") {
                Some(Value::Object(m)) => Value::Object(m.clone()),
                _ => json!({}),
            };
            let raw = py::py_json(&ctx);
            let ctx = if raw.chars().count() <= 4000 { ctx } else { json!({"截断": cut(&raw, 3900)}) };
            {
                let mut rate = self.fb_rate.lock().unwrap();
                let recent: Vec<f64> = rate.get(&me).map(|v| v.iter().copied().filter(|x| t - x < 3600.0).collect()).unwrap_or_default();
                if recent.len() >= 60 {
                    return Err(Fail::TooMany(format!("{me} 一小时里已经提了 60 条，先停一下（别的 agent 可能卡在循环里了）")));
                }
                let mut r = recent;
                r.push(t);
                rate.insert(me.clone(), r);
            }
            let (_, (fid, dup)) = self.feedback.update(|d| {
                let items = py::setdefault(d, "items", json!({}))?.as_object_mut().ok_or_else(|| Fail::other("AttributeError", "'list' object has no attribute 'values'"))?;
                let same = items.values_mut().find(|x| {
                    let s = x.get("status").cloned().unwrap_or(Value::Null);
                    (s == json!("new") || s == json!("doing")) && x.get("component") == Some(&json!(comp))
                        && x.get("title").map_or(String::new(), py_str).to_lowercase() == title.to_lowercase()
                });
                if let Some(x) = same {
                    let seen = x.get("seen").cloned().unwrap_or(json!(1));
                    x["seen"] = match seen.as_i64() { Some(n) => json!(n + 1), None => json!(seen.as_f64().unwrap_or(1.0) + 1.0) };
                    let c = json!({"at": t, "by": by, "text": format!("又遇到一次{}", if text.is_empty() { String::new() } else { format!("：{}", cut(&text, 2000)) })});
                    match x.as_object_mut().unwrap().entry("comments").or_insert(json!([])) {
                        Value::Array(a) => a.push(c),
                        _ => return Err(Fail::other("AttributeError", "object has no attribute 'append'")),
                    }
                    x["updated"] = json!(t);
                    return Ok((py_str(&x["id"]), true));
                }
                let n = items.keys().filter_map(|k| k.strip_prefix("FB-").filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())).and_then(|d| d.parse::<i64>().ok())).max().unwrap_or(0).max(0) + 1;
                let fid = format!("FB-{n:04}");
                items.insert(fid.clone(), json!({"id": fid, "kind": kind, "title": title, "body": text, "component": comp, "severity": sev, "status": "new",
                    "host": me, "agent": agent, "created": t, "updated": t, "seen": 1, "context": ctx, "comments": []}));
                Ok((fid, false))
            })?;
            let msg = format!("反馈 {fid}{}：{}", if dup { "（又遇到一次）" } else { "" }, cut(&title, 40));
            return Ok((json!({"ok": true, "id": fid, "dup": dup}), msg));
        }
        if op == json!("update") {
            let fid = s_or(body, "id", "");
            let st = get(body, "status").cloned().unwrap_or(Value::Null);
            let text = cut(strip(&s_or(body, "comment", "").replace("\r\n", "\n")), 4000);
            if !st.is_null() {
                py::as_key(&st)?;
                if !st.as_str().is_some_and(|s| FB_STATUS.iter().any(|(k, _)| *k == s)) {
                    return Err(Fail::value(format!("status 只能是 {}", FB_STATUS.map(|(k, _)| k).join(" / "))));
                }
            }
            let st = st.as_str().unwrap_or("").to_string();
            if st.is_empty() && text.is_empty() {
                return Err(Fail::value("要改状态或者留言"));
            }
            let (_, found) = self.feedback.update(|d| {
                let Some(x) = d.get_mut("items").and_then(|i| i.get_mut(&fid)).filter(|x| crate::config::truthy(Some(x))) else { return Ok(false) };
                let cur = x.get("status").map_or("new".to_string(), py_str);
                let push = |x: &mut Value, c: Value| -> Res<()> {
                    match x.as_object_mut().ok_or_else(|| Fail::other("AttributeError", "object has no attribute 'setdefault'"))?.entry("comments").or_insert(json!([])) {
                        Value::Array(a) => { a.push(c); Ok(()) }
                        _ => Err(Fail::other("AttributeError", "object has no attribute 'append'")),
                    }
                };
                if !st.is_empty() && json!(st) != x.get("status").cloned().unwrap_or(Value::Null) {
                    let line = format!("状态：{} → {}{}", status_name(&cur)?, status_name(&st)?, if text.is_empty() { String::new() } else { format!("。{text}") });
                    push(x, json!({"at": t, "by": by, "text": line}))?;
                    x["status"] = json!(st);
                } else if !text.is_empty() {
                    push(x, json!({"at": t, "by": by, "text": text}))?;
                }
                x["updated"] = json!(t);
                Ok(true)
            })?;
            if !found {
                return Err(Fail::value(format!("没有 {fid}")));
            }
            let msg = format!("反馈 {fid}：{}", if st.is_empty() { "留言" } else { status_name(&st)? });
            return Ok((json!({"ok": true, "id": fid}), msg));
        }
        Err(Fail::value("op 只能是 new / update"))
    }
}

// ---------- 任务卡（agent-kit tasks/<机器>/NN-名字.md，回报在 reports/<机器>/同名文件） ----------

/// 跑外部命令、最多等 secs 秒（subprocess.run(timeout=…)）：超时杀掉、回 None；回标准输出
pub fn run_timeout(mut cmd: std::process::Command, secs: u64) -> Option<Vec<u8>> {
    crate::proc::run(&mut cmd, secs).ok().flatten().map(|d| d.out)
}

fn card_head(text: &str) -> Map<String, Value> {
    let mut head = Map::new();
    for line in py::splitlines(text).into_iter().take(12) {
        let (k, v) = line.split_once(':').unwrap_or((line, ""));
        let kk = strip(k);
        if strip(line).is_empty() || !line.contains(':') || kk.is_empty() || !kk.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_') {
            break;
        }
        head.insert(kk.to_lowercase(), json!(strip(v)));
    }
    head
}

/// ^(\d+)-（编号）
fn task_no(name: &str) -> Option<&str> {
    let n = name.bytes().take_while(u8::is_ascii_digit).count();
    (n > 0 && name[n..].starts_with('-')).then(|| &name[..n])
}

impl Data {
    /// tasks/ 和 reports/ 下每个文件第一次、最后一次进 git 的时间
    fn kit_file_times(&self) -> (HashMap<String, i64>, HashMap<String, i64>) {
        let (mut first, mut last) = (HashMap::new(), HashMap::new());
        let mut cmd = std::process::Command::new(&self.git);
        cmd.arg("-C").arg(&self.kit).args(["-c", "core.quotepath=false", "log", "--format=@%ct", "--name-only", "--", "tasks", "reports"]);
        if let Some(out) = run_timeout(cmd, 20) {
            let mut t = 0i64;
            for line in String::from_utf8_lossy(&out).replace("\r\n", "\n").lines() {
                if let Some(x) = line.strip_prefix('@') {
                    match py_int(&json!(if x.is_empty() { "0" } else { x })) {
                        Ok(v) => t = v,
                        Err(_) => break,   // 原版：int() 出错就停，已经读到的照用
                    }
                } else if !line.is_empty() {
                    last.entry(line.to_string()).or_insert(t);
                    first.insert(line.to_string(), t);
                }
            }
        }
        (first, last)
    }

    pub fn tasks_view(&self, pending: &[String], commit: Value) -> Res<Value> {
        let (first, last) = self.kit_file_times();
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(self.kit.join("tasks")).map(|r| r.filter_map(|e| e.ok()).map(|e| e.path())
            .filter(|p| p.is_dir() && !p.file_name().unwrap().to_string_lossy().starts_with('.')).collect()).unwrap_or_default();
        dirs.sort_by_key(|p| format!("{}/", p.display()));   // glob 出来的是「…/tasks/名字/」，按这个字符串排
        let mut cards = Vec::new();
        for d in dirs {
            let host = d.file_name().unwrap().to_string_lossy().into_owned();
            let mut names: Vec<String> = std::fs::read_dir(&d).map_err(|e| py::os_fail(&e, &d))?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            for name in names {
                let Some(no) = task_no(&name) else { continue };
                if !(name.ends_with(".md") && name.len() > no.len() + 1 + 3 && !name.contains('\n')) {
                    continue;
                }
                let path = d.join(&name);
                let rpath = self.kit.join("reports").join(&host).join(&name);
                let rel = format!("tasks/{host}/{name}");
                let rrel = format!("reports/{host}/{name}");
                let text = py::read_text(&path, Some(200_000))?;
                let head = card_head(&text);
                let report = if rpath.is_file() { Some(py::read_text(&rpath, Some(200_000))?) } else { None };
                let status = head.get("status").map(py_str).unwrap_or_default().to_uppercase();
                let heading = py::splitlines(&text).into_iter().find_map(|l| l.strip_prefix("# ").map(|x| strip(x).to_string())).unwrap_or_default();
                let stem = &name[..name.len() - 3];
                let title = [head.get("title").map(py_str).unwrap_or_default(), heading].into_iter().find(|x| !x.is_empty()).unwrap_or_else(|| stem.to_string());
                let state = if report.is_some() { "reported" } else if status == "DONE" { "done" } else { "waiting" };
                let created = match first.get(&rel) { Some(t) if *t != 0 => json!(t), _ => json!(py::mtime(&path).ok_or_else(|| py::no_file(&path))?) };
                let reported_at = if report.is_some() { match last.get(&rrel) { Some(t) if *t != 0 => json!(t), _ => json!(py::mtime(&rpath).ok_or_else(|| py::no_file(&rpath))?) } } else { Value::Null };
                cards.push(json!({"host": host, "no": no, "name": stem, "path": rel, "title": title, "status": status, "state": state,
                    "created": created, "pending": pending.contains(&rel), "body": text, "report": report, "reported_at": reported_at}));
            }
        }
        Ok(json!({"ok": true, "cards": cards, "hosts": self.host_names(), "commit": commit}))
    }

    /// 发一张任务卡：回 (回应, 提交说明, 路径)
    pub fn task_create(&self, body: &Map<String, Value>, ip: &str, who: &Who) -> Res<(Value, String, String)> {
        let hosts = self.host_names();
        let host = s_or(body, "host", "");
        let name_ok = host.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric) && host.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        if !hosts.contains(&host) || !name_ok {
            return Err(Fail::value(format!("机器要是 agent-kit net/hosts.conf 里的一台：{}", hosts.join("、"))));
        }
        let title = squash(&s_or(body, "title", ""));
        let text = strip(&s_or(body, "body", "").replace("\r\n", "\n")).to_string();
        if title.is_empty() {
            return Err(Fail::value("要写标题"));
        }
        if title.chars().count() > 120 || text.chars().count() > 20000 {
            return Err(Fail::value("标题最多 120 字，内容最多 2 万字"));
        }
        let low = title.to_lowercase();
        let words: Vec<&str> = low.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())).filter(|w| !w.is_empty()).collect();
        let slug = cut(&words.join("-"), 40).trim_matches('-').to_string();
        let slug = if slug.is_empty() { "task".to_string() } else { slug };
        let me = who.name(ip);
        let name = {
            let _g = self.task_lock.lock().unwrap();
            let td = self.kit.join("tasks").join(&host);
            let rd = self.kit.join("reports").join(&host);
            let used = [&td, &rd].iter().filter(|d| d.is_dir()).flat_map(|d| std::fs::read_dir(d).into_iter().flatten().filter_map(|e| e.ok()))
                .filter_map(|e| task_no(&e.file_name().to_string_lossy()).and_then(|n| n.parse::<i64>().ok())).max().unwrap_or(0);
            let name = format!("{:02}-{slug}.md", used + 1);
            std::fs::create_dir_all(&td).map_err(|e| py::os_fail(&e, &td))?;
            let p = td.join(&name);
            let date = py::local_time("%Y-%m-%d %H:%M", crate::sign::now() as i64);
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists { Fail::other("FileExistsError", format!("[Errno 17] File exists: {}", py::py_repr_str(&p.to_string_lossy()))) } else { py::os_fail(&e, &p) }
            })?;
            f.write_all(format!("status: TODO\nmachine: {host}\ntitle: {title}\ndate: {date}\nfrom: 舰桥（{me}）\n\n{text}\n").as_bytes()).map_err(|e| py::os_fail(&e, &p))?;
            name
        };
        let rel = format!("tasks/{host}/{name}");
        let stem = name[..name.len() - 3].to_string();
        Ok((json!({"ok": true, "path": rel, "name": stem}), format!("任务卡 {host}/{stem}"), rel))
    }
}

// ---------- 流程、开工登记（读）、计划、趋势、整理表 ----------

/// 一行一条 JSON；坏行跳过；文件不在回 None
fn read_jsonl(p: &Path, limit: usize) -> Option<Vec<Value>> {
    let raw = match std::fs::read(p) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(vec![]),
    };
    let text = String::from_utf8_lossy(&raw).replace("\r\n", "\n").replace('\r', "\n");
    let rows: Vec<Value> = text.split_inclusive('\n').filter_map(|l| serde_json::from_str::<Value>(l.trim_end_matches('\n')).ok())
        .filter(|x| x.is_object() && py::as_num(x.get("t")).is_some()).collect();
    let n = rows.len();
    Some(rows.into_iter().skip(n.saturating_sub(limit)).collect())
}

impl Data {
    pub fn workflow(&self) -> Res<Value> {
        let p = self.kit.join("docs/WORKFLOW.md");
        let md = py::read_utf8(&p)?;
        Ok(json!({"ok": true, "md": md, "mtime": py::mtime(&p).ok_or_else(|| py::no_file(&p))?}))
    }

    pub fn plan(&self) -> Res<Value> {
        let p = self.kit.join("docs/PLAN.md");
        let md = py::read_utf8(&p)?;
        let progress = JsonFile::new(self.kit.join("inventory/plan_progress.json"), json!({})).read();
        Ok(json!({"ok": true, "md": md, "progress": progress, "mtime": py::mtime(&p).ok_or_else(|| py::no_file(&p))?}))
    }

    pub fn work_view(&self) -> Res<Value> {
        let t = now();
        let d = self.work.read();
        let claims = as_dict(&d, "get")?.get("claims").cloned().unwrap_or(json!({}));
        let mut out: Vec<Value> = Vec::new();
        for (k, c) in as_dict(&claims, "items")? {
            let seen = py::num_or0(as_dict(c, "get")?.get("seen"));
            if t - seen < WORK_DROP {
                let mut m = c.as_object().unwrap().clone();
                m.insert("key".into(), json!(k));
                m.insert("stale".into(), json!(t - seen > WORK_STALE));
                out.push(Value::Object(m));
            }
        }
        out.sort_by(|a, b| py::num_or0(b.get("since")).partial_cmp(&py::num_or0(a.get("since"))).unwrap_or(std::cmp::Ordering::Equal));
        Ok(json!({"ok": true, "claims": out, "now": t}))
    }

    /// POST /api/work（server.py api_work_post）：op=claim 开工登记（同一台、同一份、同一个 agent 再登记就是刷新）；op=release 收工注销。只收四台报它们自己的。
    /// 阶段 6 整簇切换起在内核：一键修复也要注销登记（work_release），work.json 只有内核一个人写
    pub fn work_post(&self, body: &Map<String, Value>, ip: &str, who: &Who) -> Res<Value> {
        let op = body.get("op").cloned().unwrap_or(Value::Null);
        if op != json!("claim") && op != json!("release") {
            return Err(Fail::value("op 只能是 claim / release"));
        }
        let s = |k: &str, n: usize| py::cut(&body.get(k).filter(|v| crate::config::truthy(Some(v))).map(py_str).unwrap_or_default(), n);
        let host = body.get("host").filter(|v| crate::config::truthy(Some(v))).map(py_str).unwrap_or_default();
        let w = who.who_is(ip, &host);
        if w.as_deref() != Some(host.as_str()) {
            return Err(Fail::value(format!("地址 {ip} 是 {}，只能登记它自己的", w.filter(|x| !x.is_empty()).unwrap_or_else(|| "不认识的机器".into()))));
        }
        let (project, path, agent) = (s("project", 100), s("path", 500), s("agent", 40));
        if project.is_empty() || path.is_empty() {
            return Err(Fail::value("要有 project 和 path"));
        }
        let key = format!("{host}|{path}|{agent}");
        let release = op == json!("release");
        let (branch, task) = (s("branch", 200), s("task", 200));
        let (_, gone) = self.work.update(|d| {
            let cl = py::setdefault(d, "claims", json!({}))?;
            let Some(cl) = cl.as_object_mut() else { return Err(Fail::other("AttributeError", "'list' object has no attribute 'pop'")) };
            let t = now();
            let mut gone = false;
            if release {
                gone = cl.shift_remove(&key).is_some();
            } else {
                let since = cl.get(&key).and_then(|c| c.get("since")).filter(|v| crate::config::truthy(Some(v))).cloned().unwrap_or(json!(t));
                cl.insert(key.clone(), json!({"project": project, "host": host, "path": path, "agent": agent, "branch": branch, "task": task, "since": since, "seen": t}));
            }
            cl.retain(|_, c| t - py::num_or0(c.get("seen")) <= WORK_DROP);
            Ok(gone)
        })?;
        let all = self.work_view()?;
        let others: Vec<Value> = all["claims"].as_array().cloned().unwrap_or_default().into_iter()
            .filter(|c| py_str(&c["project"]).to_lowercase() == project.to_lowercase() && py_str(&c["key"]) != key).collect();
        let mut out = json!({"ok": true, "others": others});
        if release {
            out["released"] = json!(gone);
        }
        Ok(out)
    }

    /// 一键修复：在中枢上直接注销开工登记（server.py work_release）：回注销掉几条
    pub fn work_release(&self, host: &str, path: &str, agents: &[Value]) -> i64 {
        self.work.update(|d| {
            let cl = py::setdefault(d, "claims", json!({}))?;
            let mut n = 0;
            if let Some(cl) = cl.as_object_mut() {
                for a in agents {
                    if cl.shift_remove(&format!("{host}|{path}|{}", py_str(a))).is_some() {
                        n += 1;
                    }
                }
            }
            Ok(n)
        }).map_or(0, |(_, n)| n)
    }

    pub fn history(&self, days: &str) -> Res<Value> {
        let days = if days.is_empty() { 0.0 } else { py::py_float_parse(days)? };
        let metrics = read_jsonl(&self.history.join("metrics.jsonl"), 800);
        let changes = read_jsonl(&self.history.join("env_changes.jsonl"), 500);
        let missing = metrics.is_none() && changes.is_none();
        let mut metrics = metrics.unwrap_or_default();
        if days != 0.0 {
            let since = now() - days * 86400.0;
            metrics.retain(|m| py::num_or0(m.get("t")) >= since);
        }
        Ok(json!({"ok": true, "metrics": metrics, "changes": changes.unwrap_or_default(), "missing": missing}))
    }

    /// 整理表（agent-kit inventory/<名>.csv）：回 (表名, 行, 修改时间)，受限的行由调用方去掉
    pub fn inventory(&self, name: &str) -> Res<(Vec<Value>, f64)> {
        if !INVENTORY_FILES.contains(&name) {
            return Err(Fail::value("没有这张表"));
        }
        let p = self.kit.join("inventory").join(format!("{name}.csv"));
        let raw = std::fs::read(&p).map_err(|e| py::os_fail(&e, &p))?;
        let text = String::from_utf8(raw).map_err(|_| Fail::value("'utf-8' codec can't decode bytes"))?;
        let rows = py::dict_rows(&text, ',').into_iter().map(Value::Object).collect();
        Ok((rows, py::mtime(&p).ok_or_else(|| py::no_file(&p))?))
    }

    pub fn tools(&self) -> Value {
        let out: Map<String, Value> = self.host_names().into_iter().map(|h| {
            let j = py::load_json(&self.kit_cache.join("kit-tools").join(format!("{h}.json"))).unwrap_or(Value::Null);
            (h, j)
        }).collect();
        json!({"ok": true, "reports": out})
    }

    pub fn agentd(&self) -> Res<Value> {
        let mut out = Map::new();
        for h in self.host_names() {
            let Some(j) = py::load_json(&self.kit_cache.join("kit-agentd").join(format!("{h}.json"))) else {
                out.insert(h, Value::Null);
                continue;
            };
            let jm = as_dict(&j, "get")?;
            let g = |k: &str| jm.get(k).cloned().unwrap_or(Value::Null);
            let or_obj = |k: &str| if crate::config::truthy(jm.get(k)) { jm[k].clone() } else { json!({}) };
            let sub = |k: &str| -> Res<Map<String, Value>> {
                let v = or_obj(k);
                Ok(as_dict(&v, "items")?.clone())
            };
            let mut collect = Map::new();
            for (k, v) in sub("collect")? {
                let v = as_dict(&v, "get")?;
                collect.insert(k, json!({"ok": v.get("ok"), "at": v.get("at"), "error": v.get("error")}));
            }
            let mut push = Map::new();
            for (k, v) in sub("push")? {
                let v = as_dict(&v, "get")?;
                push.insert(k, json!({"ok": v.get("ok"), "at": v.get("at")}));
            }
            let sync = or_obj("sync");
            let sync = as_dict(&sync, "get")?;
            let csync = sub("collect")?.get("sync").filter(|v| crate::config::truthy(Some(v))).cloned().unwrap_or(json!({}));
            let summary = as_dict(&csync, "get")?.get("summary").cloned().unwrap_or(Value::Null);
            let repos = sync.get("repos").filter(|v| crate::config::truthy(Some(v))).cloned().unwrap_or(json!({}));
            out.insert(h, json!({"at": g("ingested_at"), "version": g("version"), "started": g("started"), "hub_ok": g("hub_ok"),
                "hub": g("hub"), "hub_via": g("hub_via"), "collect": collect, "push": push, "backup": or_obj("backup"),
                "sync": {"at": sync.get("at").cloned().unwrap_or(Value::Null), "summary": summary, "repos": repos},
                "nightly": or_obj("nightly"), "offload": or_obj("offload")}));
        }
        Ok(json!({"ok": true, "agentd": out, "now": now()}))
    }
}

// ---------- ubuntu 本机所有文件（plocate 的索引） ----------

const PLOCATE_DB: &str = "/var/lib/plocate/plocate.db";

/// shutil.which(name)
fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name))
        .find(|f| crate::platform::is_executable_file(f)))
}

impl Data {
    /// api_locate 查 plocate 的那段（词、受限范围由调用方先看过）：回 (行, 索引的时间) 或者给页面看的原因
    pub fn locate(&self, words: &[String], limit: i64) -> Result<Vec<Value>, Value> {
        let Some(exe) = which("plocate") else { return Err(json!({"ok": false, "error": "ubuntu 上还没装 plocate（agent-kit ops/runs/ubuntu-index.sh）"})) };
        let mut cmd = std::process::Command::new(exe);
        cmd.args(["-i", "-l", &limit.to_string(), "--"]).args(words);
        let Some(out) = run_timeout(cmd, 20) else { return Err(json!({"ok": false, "error": "plocate 超时"})) };
        let text = String::from_utf8_lossy(&out).into_owned();
        Ok(py::splitlines(&text).into_iter().map(|p| match std::fs::metadata(p) {
            Ok(m) => {
                json!({"path": p, "size": m.len(), "mtime": crate::platform::mtime_f64(&m), "dir": m.is_dir()})
            }
            Err(_) => json!({"path": p, "gone": true}),   // 索引之后删掉 / 挪走了
        }).collect())
    }
}

// ---------- 上报（各台 kit-agentd 推上来的采集结果）、Tailscale 历史、因地址被拒的上报 ----------

/// re.match(r"DERP\((\w+)\)", via)
fn derp(via: &str) -> Option<String> {
    let rest = via.strip_prefix("DERP(")?;
    let n: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    (!n.is_empty() && rest[n.len()..].starts_with(')')).then_some(n)
}

impl Data {
    /// 上报因为地址被拒：记下 地址 → 自称的机器（不是四台之一就记空）；每个地址每分钟最多一次，只留一天
    pub fn note_addr(&self, ip: &str, host: &str) {
        let host = if self.host_names().iter().any(|h| h == host) { host } else { "" };
        let t = now();
        let mut last = self.addr.lock().unwrap();
        if t - last.get(ip).copied().unwrap_or(0.0) < 60.0 {
            return;
        }
        last.insert(ip.to_string(), t);
        let p = self.state.join("addr_seen.json");
        let seen = py::load_json(&p).unwrap_or(json!({}));
        let mut keep: Map<String, Value> = seen.as_object().map(|m| m.iter().filter(|(_, v)| v.is_object() && t - py::num_or0(v.get("at")) < 86400.0).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        keep.insert(ip.to_string(), json!({"host": host, "at": t}));
        let _ = py::write_atomic(&p, &self.state.join("addr_seen.json.tmp"), &py::py_json_ascii(&Value::Object(keep)));
    }

    /// api_ingest；受限的仓由调用方先去掉（keep_repos）
    pub fn ingest(&self, body: &Map<String, Value>, ip: &str, who: &Who, keep_repos: Option<Vec<bool>>) -> Res<Value> {
        let host = s_or(body, "host", "");
        let coll = s_or(body, "collector", "");
        if !self.host_names().contains(&host) {
            return Err(Fail::value("机器要是 agent-kit net/hosts.conf 里的一台"));
        }
        if !INGEST.contains(&coll.as_str()) {
            return Err(Fail::value(format!("采集器只收 {}", INGEST.join("、"))));
        }
        let me = who.who_is(ip, &host);
        if me.as_deref() != Some(host.as_str()) {
            self.note_addr(ip, &host);
            return Err(Fail::value(format!("地址 {ip} 是 {}，只能报它自己的", me.filter(|w| !w.is_empty()).unwrap_or_else(|| "不认识的机器".into()))));
        }
        let Some(Value::Object(mut data)) = body.get("data").cloned() else { return Err(Fail::value("data 要是 JSON 对象")) };
        data.insert("host".into(), json!(host));
        data.insert("via".into(), json!("kit-agentd"));
        data.insert("ingested_at".into(), json!(now()));
        if let (Some(keep), Some(Value::Array(repos))) = (keep_repos, data.get_mut("repos")) {
            let mut i = 0;
            repos.retain(|_| { i += 1; keep.get(i - 1).copied().unwrap_or(true) });
        }
        let d = self.kit_cache.join(&coll);
        std::fs::create_dir_all(&d).map_err(|e| py::os_fail(&e, &d))?;
        let n = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = d.join(format!(".{host}.ingest.{}.{n}.tmp", std::process::id()));
        let dst = d.join(format!("{host}.json"));
        py::write_atomic(&dst, &tmp, &py::py_json(&Value::Object(data.clone()))).map_err(|e| py::os_fail(&e, &dst))?;
        let _ = std::fs::remove_file(d.join(format!("{host}.error")));
        if coll == "kit-agentd" {
            self.ts_record(&host, data.get("tailscale"));
        }
        Ok(json!({"ok": true}))
    }

    /// 收到一台的 Tailscale 段：和上一次不是同一次采集就记一行历史（state/tailscale.jsonl，超过 4 MB 只留最近 7 天）
    fn ts_record(&self, host: &str, ts: Option<&Value>) {
        let Some(Value::Object(ts)) = ts else { return };
        let Some(at) = ts.get("at").filter(|v| crate::config::truthy(Some(v))).cloned() else { return };
        let mut last = self.ts.lock().unwrap();
        if last.get(host) == Some(&at) {
            return;
        }
        last.insert(host.to_string(), at.clone());
        let mut pings = Map::new();
        if let Some(Value::Object(ps)) = ts.get("pings").filter(|v| crate::config::truthy(Some(v))) {
            for (n, pg) in ps {
                let ok = pg.as_object().is_some_and(|m| crate::config::truthy(m.get("ok")));
                if !crate::config::truthy(Some(pg)) || !ok {
                    pings.insert(n.clone(), json!([null, "fail"]));
                } else {
                    let via = pg.get("via").filter(|v| crate::config::truthy(Some(v))).map(py_str).unwrap_or_default();
                    let mut row = vec![pg.get("ms").cloned().unwrap_or(Value::Null), pg.get("kind").cloned().unwrap_or(Value::Null)];
                    if let Some(r) = derp(&via) {
                        row.push(json!(r));
                    }
                    pings.insert(n.clone(), Value::Array(row));
                }
            }
        }
        let t = match &at {
            Value::Number(n) if n.is_f64() => json!(n.as_f64().unwrap().round_ties_even() as i64),
            other => other.clone(),
        };
        let st = ts.get("state").filter(|v| crate::config::truthy(Some(v))).cloned()
            .unwrap_or_else(|| json!(if ts.get("installed") == Some(&json!(false)) { "没装" } else { "出错" }));
        let mut on = Map::new();
        if let Some(Value::Array(peers)) = ts.get("peers") {
            for x in peers {
                if let Some(name) = x.get("name").filter(|v| crate::config::truthy(Some(v))) {
                    on.insert(py_str(name), json!(crate::config::truthy(x.get("online"))));
                }
            }
        }
        let row = json!({"t": t, "h": host, "st": st, "p": pings, "on": on});
        let p = self.state.join("tailscale.jsonl");
        let _ = std::fs::create_dir_all(&self.state);
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            let _ = writeln!(f, "{}", py::py_json(&row));
        }
        if std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0) > 4 << 20 {
            let since = now() - 7.0 * 86400.0;
            let keep: String = read_jsonl(&p, 1_000_000).unwrap_or_default().into_iter().filter(|x| py::num_or0(x.get("t")) >= since).map(|x| py::py_json(&x) + "\n").collect();
            let _ = py::write_atomic(&p, &self.state.join("tailscale.jsonl.tmp"), &keep);
        }
    }

    /// 监控页：每台最近一次的 Tailscale 段；最近 hours 小时每对机器的 ping；变化记录
    pub fn tailscale(&self, hours: &str, machine: &str) -> Value {
        let hours = py_int(&json!(hours)).map(|h| h.clamp(1, 168)).unwrap_or(24);
        let mut nodes = Map::new();
        for h in self.kit_hosts() {
            let name = py_str(&h["name"]);
            let j = py::load_json(&self.kit_cache.join("kit-agentd").join(format!("{name}.json"))).filter(Value::is_object).unwrap_or(json!({}));
            nodes.insert(name, json!({"at": j.get("ingested_at"), "ts_ip": h["ts"], "ts": j.get("tailscale")}));
        }
        let t0 = now();
        let since = t0 - (hours * 3600) as f64;
        let rows: Vec<Value> = read_jsonl(&self.state.join("tailscale.jsonl"), 1_000_000).unwrap_or_default().into_iter().filter(|x| py::num_or0(x.get("t")) >= since - 3600.0).collect();
        let mut series: Map<String, Value> = Map::new();
        let mut events: Vec<Value> = Vec::new();
        let mut last: HashMap<String, Value> = HashMap::new();
        let mut change = |key: String, cur: Value, t: &Value, ev: Vec<(&str, Value)>| {
            let prev = last.insert(key, cur.clone()).filter(|p| !p.is_null());
            if let Some(prev) = prev {
                if prev != cur && py::num_or0(Some(t)) >= since {
                    let mut m = Map::new();
                    m.insert("t".into(), t.clone());
                    for (k, v) in ev {
                        m.insert(k.into(), v);
                    }
                    m.insert("from".into(), prev);
                    m.insert("to".into(), cur);
                    events.push(Value::Object(m));
                }
            }
        };
        for x in &rows {
            let h = x.get("h").cloned().unwrap_or(Value::Null);
            let t = x["t"].clone();
            let hs = py::py_repr(&h);
            change(format!("st|{hs}"), x.get("st").cloned().unwrap_or(Value::Null), &t, vec![("host", h.clone()), ("what", json!("state"))]);
            if let Some(Value::Object(p)) = x.get("p").filter(|v| crate::config::truthy(Some(v))) {
                for (peer, v) in p {
                    let v = v.as_array().cloned().unwrap_or_default();
                    if py::num_or0(Some(&t)) >= since {
                        let mut row = vec![t.clone()];
                        row.extend(v.iter().cloned());
                        match series.entry(format!("{}>{peer}", py_str(&h))).or_insert(json!([])) {
                            Value::Array(a) => a.push(Value::Array(row)),
                            _ => unreachable!(),
                        }
                    }
                    change(format!("p|{hs}|{peer}"), v.get(1).cloned().unwrap_or(Value::Null), &t,
                           vec![("host", h.clone()), ("peer", json!(peer)), ("what", json!("path")), ("region", v.get(2).cloned().unwrap_or(Value::Null))]);
                }
            }
            if h == json!(machine) {
                if let Some(Value::Object(on)) = x.get("on").filter(|v| crate::config::truthy(Some(v))) {
                    for (dev, o) in on {
                        change(format!("on|{dev}"), o.clone(), &t, vec![("host", json!(dev)), ("what", json!("online"))]);
                    }
                }
            }
        }
        events.reverse();
        events.truncate(300);
        json!({"ok": true, "now": t0, "hours": hours, "machine": machine, "nodes": nodes, "series": series, "events": events})
    }
}

// ---------- 查重结果（dupscan 的 dups.tsv）和清理单（state/cleanup.json、确认时展开成 state/cleanup_plan.json） ----------

/// ^(\d{4}-\d{2}-\d{2}[_ T]\d{6}|\d{8}[_-]?\d{6}|\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2})$
fn stamp(x: &str) -> bool {
    let pat = |p: &str| x.len() == p.len() && x.bytes().zip(p.bytes()).all(|(c, q)| match q {
        b'9' => c.is_ascii_digit(),
        b'?' => c == b'_' || c == b' ' || c == b'T',
        b'~' => c == b'_' || c == b'-',
        other => c == other,
    });
    pat("9999-99-99?999999") || pat("99999999999999") || pat("99999999~999999") || pat("9999-99-99_99-99-99")
}

fn dup_kind(path: &str) -> &'static str {
    let p = path.to_lowercase();
    for (k, words) in [("快照", &["snapshot"][..]), ("恢复校验", &["restore-check", "restore_check"]), ("备份", &["backup", "备份"]),
                       ("下载", &["download", "下载", "compressed"]), ("数据", &["dataset", "data/", "数据"])] {
        if words.iter().any(|w| p.contains(w)) {
            return k;
        }
    }
    ""
}

fn drive_of(host: &str, path: &str) -> String {
    let c: Vec<char> = path.chars().take(2).collect();
    if host.starts_with("win") && path.chars().count() > 1 && c[1] == ':' { format!("{host}:{}", c[0].to_uppercase()) } else { host.to_string() }
}

fn build_dups(text: &str) -> Res<DupData> {
    let mut groups: Vec<(String, Vec<Map<String, Value>>)> = Vec::new();
    let mut gi: HashMap<String, usize> = HashMap::new();
    for r in py::dict_rows(text, '\t') {
        let g = match r.get("group") {
            Some(v) => py_str(v),
            None => return Err(Fail::other("KeyError", "'group'")),
        };
        let i = *gi.entry(g.clone()).or_insert_with(|| { groups.push((g, vec![])); groups.len() - 1 });
        groups[i].1.push(r);
    }
    let col = |r: &Map<String, Value>, k: &str| -> Res<String> { r.get(k).map(py_str).ok_or_else(|| Fail::other("KeyError", py::py_repr_str(k))) };
    let mut pairs: Vec<Value> = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut roots: Vec<std::collections::BTreeSet<String>> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let mut by_drive: Vec<Value> = Vec::new();
    let mut n_cross = 0;
    for (gid, rs) in &groups {
        let mut keep = None;
        for r in rs {
            if col(r, "action")? == "keep" {
                keep = Some(r);
                break;
            }
        }
        let Some(keep) = keep else { continue };
        let mut hosts = std::collections::HashSet::new();
        for r in rs {
            hosts.insert(col(r, "host")?);
        }
        if hosts.len() > 1 {
            n_cross += 1;
        }
        let kpath = col(keep, "path")?.replace('\\', "/");
        let kp: Vec<&str> = kpath.split('/').collect();
        let khost = col(keep, "host")?;
        for r in rs {
            if col(r, "action")? != "dup" {
                continue;
            }
            let sz = r.get("size").cloned().ok_or_else(|| Fail::other("KeyError", "'size'"))?;
            let size = if crate::config::truthy(Some(&sz)) { py_int(&sz)? } else { 0 };
            let rhost = col(r, "host")?;
            let rpath = col(r, "path")?;
            let dpath = rpath.replace('\\', "/");
            let dp: Vec<&str> = dpath.split('/').collect();
            let mut i = 0;
            while i + 1 < dp.len().min(kp.len()) && dp[dp.len() - 1 - i] == kp[kp.len() - 1 - i] {
                i += 1;
            }
            let i = i.max(1);
            let droot = dp[..dp.len().saturating_sub(i)].join("/");
            let kroot = kp[..kp.len().saturating_sub(i)].join("/");
            let shown = droot.split('/').map(|x| if stamp(x) { "*" } else { x }).collect::<Vec<_>>().join("/");
            let pid = cut(&py::sha1_hex(format!("{rhost}|{shown}|{khost}|{kroot}").as_bytes()), 12);
            let idx = match by_id.get(&pid) {
                Some(&j) => j,
                None => {
                    pairs.push(json!({"id": pid, "host": rhost, "dir": shown, "keep_host": khost, "keep_dir": kroot, "drive": drive_of(&rhost, &droot),
                        "keep_drive": drive_of(&khost, &kroot), "kind": dup_kind(&droot), "bytes": 0, "files": 0}));
                    rows.push(vec![]);
                    roots.push(Default::default());
                    by_id.insert(pid.clone(), pairs.len() - 1);
                    pairs.len() - 1
                }
            };
            let p = &mut pairs[idx];
            p["bytes"] = json!(p["bytes"].as_i64().unwrap() + size);
            p["files"] = json!(p["files"].as_i64().unwrap() + 1);
            roots[idx].insert(droot.clone());
            let mt = |m: &Map<String, Value>| m.get("mtime").cloned().unwrap_or(json!(""));
            rows[idx].push(json!([rpath, col(keep, "path")?, size, mt(r), mt(keep), gid]));
            let drive = py_str(&p["drive"]);
            let d = match by_drive.iter().position(|d| d["drive"] == json!(drive)) {
                Some(j) => j,
                None => {
                    by_drive.push(json!({"drive": drive, "dup_bytes": 0, "dup_files": 0}));
                    by_drive.len() - 1
                }
            };
            by_drive[d]["dup_bytes"] = json!(by_drive[d]["dup_bytes"].as_i64().unwrap() + size);
            by_drive[d]["dup_files"] = json!(by_drive[d]["dup_files"].as_i64().unwrap() + 1);
        }
    }
    for r in rows.iter_mut() {
        r.sort_by_key(|x| -x[2].as_i64().unwrap_or(0));
    }
    let mut order: Vec<usize> = (0..pairs.len()).collect();
    order.sort_by_key(|&i| -pairs[i]["bytes"].as_i64().unwrap_or(0));
    by_drive.sort_by_key(|d| -d["dup_bytes"].as_i64().unwrap_or(0));
    let total = pairs.iter().map(|p| p["bytes"].as_i64().unwrap_or(0)).sum();
    let roots: Vec<Vec<String>> = roots.into_iter().map(|s| s.into_iter().collect()).collect();
    // 按大小排好的顺序重新编号（pairs 是 order 的顺序，by_id 指到排好后的下标）
    let pairs2: Vec<Value> = order.iter().map(|&i| pairs[i].clone()).collect();
    let rows2 = order.iter().map(|&i| rows[i].clone()).collect();
    let roots2 = order.iter().map(|&i| roots[i].clone()).collect();
    let by_id2 = order.iter().enumerate().map(|(j, &i)| (py_str(&pairs[i]["id"]), j)).collect();
    Ok(DupData { pairs: pairs2, by_id: by_id2, by_drive, groups: groups.len(), cross: n_cross, total, rows: rows2, roots: roots2,
                 view_slim: OnceLock::new(), view_full: OnceLock::new() })
}

impl Data {
    fn dups_stat(&self) -> Res<(py::FileStamp, f64)> {
        let meta = match std::fs::metadata(&self.dups_tsv) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut g = self.dups.lock().unwrap();
                if g.data.is_some() {
                    g.data = None;
                    g.stamp = None;
                    g.mtime = None;
                    g.version = g.version.wrapping_add(1);
                }
                return Err(Fail::NotFound(format!("还没有查重结果：dupscan match 跑完后会生成 {}", self.dups_tsv.display())));
            }
            Err(_) => return Err(py::no_file(&self.dups_tsv)),
        };
        Ok((py::file_stamp(&meta), crate::platform::mtime_f64(&meta)))
    }

    /// 返回当前已缓存查重数据的版本号；若文件已更新但尚未重建则返回 None，确保上层缓存立即可知失效。
    pub fn dups_cached_version(&self) -> Res<Option<u64>> {
        let (stamp, _) = self.dups_stat()?;
        let g = self.dups.lock().unwrap();
        Ok((g.data.is_some() && g.stamp == Some(stamp)).then_some(g.version))
    }

    fn dups_get(&self) -> Res<(Arc<DupData>, f64, u64)> {
        let (stamp, m) = self.dups_stat()?;
        let mut g = self.dups.lock().unwrap();
        if g.data.is_none() || g.stamp != Some(stamp) {
            let raw = std::fs::read(&self.dups_tsv).map_err(|e| py::os_fail(&e, &self.dups_tsv))?;
            g.data = Some(Arc::new(build_dups(&String::from_utf8_lossy(&raw))?));
            g.stamp = Some(stamp);
            g.mtime = Some(m);
            g.version = g.version.wrapping_add(1);
        }
        Ok((g.data.clone().unwrap(), g.mtime.unwrap(), g.version))
    }

    fn pair_full(d: &DupData, i: usize, rows: bool) -> Value {
        let mut p = d.pairs[i].clone();
        p["roots"] = json!(d.roots[i]);
        if rows {
            p["rows"] = json!(d.rows[i]);
        }
        p
    }

    /// 清理页的目录对列表：默认不带每对的样例和合并前的目录（?full=1 带），按查重文件版本缓存整棵视图。
    pub fn dups_cached(&self, full: bool) -> Res<(u64, Arc<Value>)> {
        let (d, mtime, ver) = self.dups_get()?;
        let slot = if full { &d.view_full } else { &d.view_slim };
        let view = slot.get_or_init(|| {
            let slim: Vec<Value> = (0..d.pairs.len().min(600)).map(|i| {
                let mut p = d.pairs[i].clone();
                p["n_roots"] = json!(d.roots[i].len());
                if full {
                    p["roots"] = json!(d.roots[i].iter().take(3).collect::<Vec<_>>());
                    p["sample"] = json!(d.rows[i].iter().take(3).collect::<Vec<_>>());
                }
                p
            }).collect();
            Arc::new(json!({"ok": true, "pairs": slim, "n_pairs": d.pairs.len(), "by_drive": d.by_drive, "groups": d.groups, "cross": d.cross, "total": d.total, "generated": mtime}))
        }).clone();
        Ok((ver, view))
    }

    pub fn dups_pair(&self, pid: &str) -> Res<Value> {
        let (d, _, _) = self.dups_get()?;
        let Some(&i) = d.by_id.get(pid) else { return Err(Fail::value("没有这一对目录（查重结果可能刚更新过，刷新页面）")) };
        Ok(json!({"ok": true, "pair": Self::pair_full(&d, i, false), "rows": d.rows[i].iter().take(3000).collect::<Vec<_>>()}))
    }

    pub fn cleanup_view(&self) -> Value {
        json!({"ok": true, "cleanup": self.cleanup.read()})
    }

    pub fn cleanup_post(&self, body: &Map<String, Value>, ip: &str) -> Res<Value> {
        let (d, mtime, _) = self.dups_get()?;
        let t = now();
        let list = |k: &str| -> Res<Vec<Value>> { if crate::config::truthy(body.get(k)) { py::py_iter(&body[k]) } else { Ok(vec![]) } };
        let (res, _) = self.cleanup.update(|c| {
            let items = py::setdefault(c, "items", json!({}))?.as_object_mut().ok_or_else(|| Fail::other("AttributeError", "'list' object has no attribute 'get'"))?;
            for pid in list("add")? {
                let Some(k) = py::as_key(&pid)? else { continue };
                if let Some(&i) = d.by_id.get(&k) {
                    if !items.contains_key(&k) {
                        let p = &d.pairs[i];
                        items.insert(k, json!({"host": p["host"], "dir": p["dir"], "keep_host": p["keep_host"], "keep_dir": p["keep_dir"],
                            "bytes": p["bytes"], "files": p["files"], "swap": false, "at": t, "by": ip}));
                    }
                }
            }
            for pid in list("remove")? {
                if let Some(k) = py::as_key(&pid)? {
                    items.shift_remove(&k);
                }
            }
            if crate::config::truthy(body.get("swap")) {
                for (pid, v) in as_dict(&body["swap"], "items")? {
                    if let Some(Value::Object(it)) = items.get_mut(pid) {
                        it.insert("swap".into(), json!(crate::config::truthy(Some(v))));
                    } else if items.contains_key(pid) {
                        return Err(Fail::other("TypeError", "'str' object does not support item assignment"));
                    }
                }
            }
            let n = items.len();
            let confirm = crate::config::truthy(body.get("confirm"));
            let mut bytes = 0i64;
            if confirm {
                for v in items.values() {
                    bytes += v.get("bytes").and_then(Value::as_i64).ok_or_else(|| Fail::other("KeyError", "'bytes'"))?;
                }
            }
            let cm = c.as_object_mut().unwrap();
            if body.contains_key("confirm") {
                cm.insert("confirmed".into(), if confirm { json!({"at": t, "by": ip, "n": n, "bytes": bytes}) } else { Value::Null });
            } else if ["add", "remove", "swap"].iter().any(|k| crate::config::truthy(body.get(*k))) {
                cm.insert("confirmed".into(), Value::Null);
            }
            Ok(())
        })?;
        self.write_plan(&res, &d, mtime).map_err(|e| py::os_fail(&e, &self.state.join("cleanup_plan.json")))?;
        Ok(json!({"ok": true, "cleanup": res}))
    }

    /// 确认时把清理单展开成逐个文件的执行清单（kit-trash 只按这份执行）；撤销确认就删掉
    fn write_plan(&self, c: &Value, d: &DupData, mtime: f64) -> std::io::Result<()> {
        let path = self.state.join("cleanup_plan.json");
        if !crate::config::truthy(c.get("confirmed")) {
            if path.exists() {
                std::fs::remove_file(&path)?;
            }
            return Ok(());
        }
        let mut items = Vec::new();
        if let Some(Value::Object(its)) = c.get("items") {
            for (pid, it) in its {
                let Some(&i) = d.by_id.get(pid) else { continue };
                let p = &d.pairs[i];
                let swap = crate::config::truthy(it.get("swap"));
                let files: Vec<Value> = d.rows[i].iter().map(|r| {
                    let (mv, kp) = if swap { ((&p["keep_host"], &r[1]), (&p["host"], &r[0])) } else { ((&p["host"], &r[0]), (&p["keep_host"], &r[1])) };
                    json!({"host": mv.0, "path": mv.1, "keep_host": kp.0, "keep_path": kp.1, "size": r[2], "group": r[5]})
                }).collect();
                items.push(json!({"id": pid, "kind": p["kind"], "dir": p["dir"], "keep_dir": p["keep_dir"], "swap": swap, "files": files}));
            }
        }
        let plan = json!({"confirmed": c["confirmed"], "dups_tsv": self.dups_tsv.to_string_lossy(), "dups_mtime": mtime, "items": items});
        py::write_atomic(&path, &PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id())), &py::py_pretty(&plan, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_and_kinds() {
        for ok in ["2026-11-28_123456", "2026-11-28T123456", "20261128123456", "20261128_123456", "20261128-123456", "2026-11-28_12-34-56"] {
            assert!(stamp(ok), "{ok}");
        }
        for bad in ["2026-11-28", "x20261128123456", "2026-11-28_12345"] {
            assert!(!stamp(bad), "{bad}");
        }
        assert_eq!(dup_kind("/data/Backup/x"), "备份");
        assert_eq!(drive_of("win-laptop", "d:/x"), "win-laptop:D");
        assert_eq!(derp("DERP(tok)"), Some("tok".into()));
        assert_eq!(derp("DERP(t-k)"), None);
    }

    #[test]
    fn heads() {
        let h = card_head("status: TODO\nmachine: mac\n\nbody: no");
        assert_eq!(Value::Object(h), json!({"status": "TODO", "machine": "mac"}));
        assert_eq!(task_no("02-x.md"), Some("02"));
        assert_eq!(task_no("x.md"), None);
    }

    #[test]
    fn dups_and_hosts_caches_hit_and_invalidate_on_change() {
        let base = crate::platform::preferred_tmp_dir().join(format!("bridge-data-cache-{}", crate::sign::hex(&crate::sign::random(8))));
        let kit = base.join("kit");
        let state = base.join("state");
        std::fs::create_dir_all(kit.join("net")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _clean = Clean(base.clone());

        let dups_path = base.join("dups.tsv");
        let mut raw_cfg = Map::new();
        raw_cfg.insert("dups_tsv".into(), json!(dups_path.display().to_string()));
        let cfg = Config { raw: raw_cfg, app: base.clone() };
        let data = Data::new(&cfg, kit.clone(), state);

        // hosts.conf cache hits when unchanged and invalidates on atomic update.
        let hosts_file = kit.join("net/hosts.conf");
        py::write_atomic(&hosts_file, &kit.join("net/.hosts.tmp"), "ubuntu 10.0.0.1 u1\n").unwrap();
        let (h1, n1) = data.kit_hosts_cached();
        let (h2, n2) = data.kit_hosts_cached();
        assert!(Arc::ptr_eq(&h1, &h2));
        assert!(Arc::ptr_eq(&n1, &n2));
        assert_eq!(n1.as_slice(), ["ubuntu"]);
        py::write_atomic(&hosts_file, &kit.join("net/.hosts.tmp"), "ubuntu 10.0.0.1 u1\nmac 10.0.0.2 u2\n").unwrap();
        let (_, n3) = data.kit_hosts_cached();
        assert_eq!(n3.as_slice(), ["ubuntu", "mac"]);

        // dups.tsv cache hits exact Arc<Value> and invalidates immediately when rewritten or removed.
        let tsv1 = "group\taction\thost\tpath\tsize\tmtime\n1\tkeep\tubuntu\t/a/file.bin\t100\t1\n1\tdup\tmac\t/b/file.bin\t100\t1\n";
        py::write_atomic(&dups_path, &base.join(".dups.tmp"), tsv1).unwrap();
        let (v1, d1) = data.dups_cached(false).unwrap();
        let (v1_hit, d1_hit) = data.dups_cached(false).unwrap();
        assert_eq!(v1, v1_hit);
        assert!(Arc::ptr_eq(&d1, &d1_hit));
        assert_eq!(d1["total"], 100);
        assert_eq!(data.dups_cached_version().unwrap(), Some(v1));

        let tsv2 = "group\taction\thost\tpath\tsize\tmtime\n1\tkeep\tubuntu\t/a/file.bin\t250\t2\n1\tdup\tmac\t/b/file.bin\t250\t2\n";
        py::write_atomic(&dups_path, &base.join(".dups.tmp"), tsv2).unwrap();
        assert_eq!(data.dups_cached_version().unwrap(), None);
        let (v2, d2) = data.dups_cached(false).unwrap();
        assert_ne!(v1, v2);
        assert_eq!(d2["total"], 250);

        std::fs::remove_file(&dups_path).unwrap();
        assert!(matches!(data.dups_cached(false), Err(Fail::NotFound(_))));
    }
}

// ---------- 路由：插件清单里 handler 叫这些名字的，交到这里 ----------

use crate::plugins::{Req, parse_qs};
use axum::body::Body;
use http::Response;

/// 查询参数，每个只取第一个值（server.py qs1）
fn qs1(r: &Req) -> HashMap<String, String> {
    parse_qs(&r.query).into_iter().map(|(k, v)| (k, v.into_iter().next().unwrap_or_default())).collect()
}

fn with_commit(mut v: Value, commit: Value) -> Value {
    if let Value::Object(m) = &mut v {
        m.insert("commit".into(), commit);
    }
    v
}

impl crate::Kernel {
    fn who_of(&self) -> Who<'_> {
        Who { gate: &self.gate, data: &self.data }
    }

    /// 每行留不留：how = restricted（server.py restricted_rows）/ project（project_hidden 取反）。过滤没就绪回 Err（拒绝输出）。
    pub async fn keep_rows(&self, rows: &[Value], keys: &[&str], how: &str) -> Result<Vec<bool>, String> {
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let v = self.filter.ask(&json!({"op": "rows", "rows": rows, "keys": keys, "how": how})).await?;
        let keep: Vec<bool> = v["keep"].as_array().map(|a| a.iter().map(|x| x.as_bool().unwrap_or(false)).collect()).unwrap_or_default();
        if keep.len() != rows.len() {
            return Err("过滤子进程回的行数不对".into());
        }
        Ok(keep)
    }

    /// 只留过滤子进程说能出去的行（restricted_rows）
    pub(crate) async fn only_kept(&self, rows: Vec<Value>, keys: &[&str]) -> Result<Vec<Value>, String> {
        let keep = self.keep_rows(&rows, keys, "restricted").await?;
        Ok(rows.into_iter().zip(keep).filter(|(_, k)| *k).map(|(x, _)| x).collect())
    }

    /// api_search：回 Ok(回应)，Err(Ok(出错)) 照 FILE_ERRORS 回，Err(Err(回应)) 原样回（过滤没就绪）
    async fn search(&self, qs: &HashMap<String, String>) -> Result<Value, Result<Fail, Response<Body>>> {
        let g = |k: &str, d: &str| qs.get(k).cloned().unwrap_or_else(|| d.to_string());
        let limit = py_int(&json!(g("limit", "200"))).map_err(Ok)?.min(1000);
        let fl = |k: &str| -> Res<f64> { match qs.get(k).filter(|s| !s.is_empty()) { Some(s) => py::py_float_parse(s), None => Ok(0.0) } };
        let (min_mb, days) = (fl("min_mb").map_err(Ok)?, fl("days").map_err(Ok)?);
        let q = crate::files::Query { q: strip(&g("q", "")).to_string(), host: g("host", ""), limit, ext: strip(&g("ext", "")).trim_start_matches('*').to_string(), min_mb, days, sort: g("sort", "mtime") };
        if q.q.is_empty() && q.ext.is_empty() {
            return Ok(json!({"ok": true, "rows": [], "total": 0}));
        }
        let v = self.filter.ask(&json!({"op": "query", "words": [q.q, q.ext]})).await.map_err(|e| Err(crate::proxy::text(503, &format!("输出过滤没就绪：{e}"))))?;
        if v["gap"] == json!(true) {
            return Ok(json!({"ok": false, "error": RESTRICT_GAP}));
        }
        if v["hit"] == json!(true) {   // 搜的是受限的词、受限目录的名字或受限后缀：不查，回 0 行（也不说为什么）
            return Ok(json!({"ok": true, "rows": [], "total": 0, "exact": true, "more": false, "cap": null, "partial": false, "specials": [], "scans": {}}));
        }
        let key = serde_json::to_string(&json!([q.q, q.host, q.limit, q.ext, q.min_mb, q.days, q.sort])).unwrap();
        if let Some(mut hit) = self.files.cached(&key) {
            hit["cached"] = json!(true);
            return Ok(hit);
        }
        let rs = crate::files::Restrict { active: v["active"] == json!(true) };
        let found = match tokio::task::block_in_place(|| self.files.slot(|| self.files.search(&q, rs))) {
            None => return Ok(json!({"ok": false, "error": "中枢上已经有 2 个搜索在跑，过一会儿再试"})),
            Some(Err(f)) => return Err(Ok(f)),
            Some(Ok(f)) => f,
        };
        let n = found.rows.len();
        let rows = self.only_kept(found.rows, &["dir", "name", "path"]).await.map_err(|e| Err(crate::proxy::text(503, &format!("输出过滤没就绪：{e}"))))?;
        let dropped = n - rows.len();
        let mut rows: Vec<Value> = rows.into_iter().take(q.limit.max(0) as usize).collect();
        let (mut total, mut exact) = (found.total, found.exact);
        if dropped > 0 {
            if let Some(t) = total {   // 总数里还算着受限的：不再说准确
                total = Some((rows.len() as i64).max(t - dropped as i64));
                exact = false;
            }
        }
        let mut specials = self.only_kept(found.specials, &["dir", "name", "path"]).await.map_err(|e| Err(crate::proxy::text(503, &format!("输出过滤没就绪：{e}"))))?;
        for x in rows.iter_mut() {
            x["dir"] = json!(crate::files::rel_path(&x["dir"], found.roots.get(&py_str(&x["host"]))));
        }
        for x in specials.iter_mut() {
            x["path"] = json!(crate::files::rel_path(&x["path"], found.roots.get(&py_str(&x["host"]))));
        }
        let res = json!({"ok": true, "rows": rows, "total": total, "exact": exact, "more": found.more, "cap": if found.more { json!(self.files.cap()) } else { Value::Null },
                         "partial": found.partial, "specials": specials, "scans": found.scans});
        self.files.remember(key, &res);
        Ok(res)
    }

    pub(crate) async fn reply(&self, r: &Req, res: Res<Value>, how: Errs) -> Response<Body> {
        let (code, v) = match res {
            Ok(v) => (200, v),
            Err(f) => {
                log_fail(&r.method, &r.path, &f);
                get_fail(&f, how)
            }
        };
        self.send_json(r, code, &v, &[]).await
    }

    pub async fn data_get(self: &std::sync::Arc<Self>, handler: &str, r: Req) -> Response<Body> {
        let q = qs1(&r);
        let d = &self.data;
        let commit = || self.committer.state();
        let arg = |k: &str| q.get(k).cloned().unwrap_or_default();
        match handler {
            "acks" => self.reply(&r, d.acks_view(), Errs::Data).await,
            "decisions" => self.decisions_api(r).await,
            "settings" => self.reply(&r, Ok(d.settings_view(commit())), Errs::Data).await,
            "feedback" => self.reply(&r, d.feedback_view(&arg("status"), commit()), Errs::None).await,
            "tasks" => {
                let res = tokio::task::block_in_place(|| d.tasks_view(&self.committer.pending(), commit()));
                self.reply(&r, res, Errs::Data).await
            }
            "work" => self.reply(&r, d.work_view(), Errs::None).await,
            "workflow" => self.reply(&r, d.workflow(), Errs::Workflow).await,
            "plan" => self.reply(&r, d.plan(), Errs::Data).await,
            "local_flow" => self.reply(&r, Ok(json!({"ok": false, "absent": true, "error": "这里不是本机舰桥"})), Errs::None).await,
            "history" => self.reply(&r, tokio::task::block_in_place(|| d.history(&arg("days"))), Errs::Data).await,
            "inventory" => {
                let name = arg("name");
                let res = match d.inventory(&name) {
                    Ok((rows, mtime)) => match self.keep_rows(&rows, &["path", "name", "project"], "restricted").await {
                        Ok(keep) => {
                            let kept: Vec<Value> = rows.into_iter().zip(&keep).filter(|(_, k)| **k).map(|(x, _)| x).collect();
                            let hidden = keep.iter().filter(|k| !**k).count();
                            Ok(json!({"ok": true, "name": name, "rows": kept, "hidden": hidden, "mtime": mtime}))
                        }
                        Err(e) => return crate::proxy::text(503, &format!("输出过滤没就绪：{e}")),
                    },
                    Err(f) => Err(f),
                };
                self.reply(&r, res, Errs::Data).await
            }
            "tools" => self.reply(&r, Ok(d.tools()), Errs::None).await,
            "agentd" => self.reply(&r, d.agentd(), Errs::None).await,
            "tailscale" => {
                let hours = parse_qs(&r.query).get("hours").and_then(|v| v.first().cloned()).unwrap_or_else(|| "24".into());
                let v = tokio::task::block_in_place(|| d.tailscale(&hours, &self.gate.machine));
                self.reply(&r, Ok(v), Errs::None).await
            }
            "dups" => {
                let full = parse_qs(&r.query).contains_key("full");
                self.dups_api(r, full).await
            }
            "dups_pair" => self.reply(&r, tokio::task::block_in_place(|| d.dups_pair(&arg("id"))), Errs::Data).await,
            "cleanup" => self.reply(&r, Ok(d.cleanup_view()), Errs::Data).await,
            "locate" => {
                let limit = match py_int(&json!(q.get("limit").cloned().unwrap_or_else(|| "100".into()))) {
                    Ok(n) => n.min(2000),
                    Err(f) => return self.reply(&r, Err(f), Errs::File).await,
                };
                let words: Vec<String> = arg("q").split(py::py_space).filter(|w| !w.is_empty()).map(str::to_string).collect();
                if words.is_empty() || words.concat().chars().count() < 2 {
                    return self.reply(&r, Ok(json!({"ok": true, "rows": [], "total": 0})), Errs::File).await;
                }
                let v = match self.filter.ask(&json!({"op": "query", "words": words})).await {
                    Ok(v) => v,
                    Err(e) => return crate::proxy::text(503, &format!("输出过滤没就绪：{e}")),
                };
                if v["gap"] == json!(true) {
                    return self.reply(&r, Ok(json!({"ok": false, "error": RESTRICT_GAP})), Errs::File).await;
                }
                if v["hit"] == json!(true) {   // 受限的词 / 目录名 / 后缀：不查
                    return self.reply(&r, Ok(json!({"ok": true, "rows": [], "total": 0})), Errs::File).await;
                }
                let rows = match tokio::task::block_in_place(|| d.locate(&words, limit)) {
                    Ok(rows) => rows,
                    Err(why) => return self.reply(&r, Ok(why), Errs::File).await,
                };
                let keep = match self.keep_rows(&rows, &["path"], "restricted").await {
                    Ok(k) => k,
                    Err(e) => return crate::proxy::text(503, &format!("输出过滤没就绪：{e}")),
                };
                let rows: Vec<Value> = rows.into_iter().zip(keep).filter(|(_, k)| *k).map(|(x, _)| x).collect();
                let updated = py::mtime(Path::new(PLOCATE_DB)).map_or(Value::Null, |m| json!(m));
                self.reply(&r, Ok(json!({"ok": true, "rows": rows, "updated": updated})), Errs::File).await
            }
            "proxy" => {
                let force = parse_qs(&r.query).contains_key("force");
                let dec = self.gbk();
                let recent = if force { None } else { self.remote.proxy_recent() };
                let value = if let Some((value, expired)) = recent {
                    if expired {
                        self.refresh_read("proxy", |k, rt| {
                            k.remote.refresh_proxy(&|b| k.decode_kit_error(&rt, b));
                        });
                    }
                    value
                } else {
                    tokio::task::block_in_place(|| self.remote.proxy_view(force, &dec))
                };
                self.reply(&r, value, Errs::None).await
            }
            "roles" => {
                let force = parse_qs(&r.query).contains_key("force");
                let dec = self.gbk();
                let recent = if force { None } else { tokio::task::block_in_place(|| self.remote.roles_recent()) };
                let value = if let Some((value, expired)) = recent {
                    if expired {
                        self.refresh_read("roles", |k, rt| {
                            k.remote.refresh_roles(&|b| k.decode_kit_error(&rt, b));
                        });
                    }
                    value
                } else {
                    tokio::task::block_in_place(|| self.remote.roles_view(force, &dec))
                };
                self.reply(&r, Ok(value), Errs::None).await
            }
            "memory_get" => {
                let dec = self.gbk();
                let (code, v) = tokio::task::block_in_place(|| self.remote.memory_get(&r.path, &q, &dec));
                self.send_json(&r, code, &v, &[]).await
            }
            "llm_usage" => self.reply(&r, Ok(tokio::task::block_in_place(|| self.remote.llm_usage())), Errs::None).await,
            "search" => {
                let res = self.search(&q).await;
                match res {
                    Ok(v) => self.reply(&r, Ok(v), Errs::File).await,
                    Err(Ok(f)) => self.reply(&r, Err(f), Errs::File).await,
                    Err(Err(resp)) => resp,
                }
            }
            "copies" => {
                let size = match py_int(&json!(q.get("size").cloned().unwrap_or_else(|| "0".into()))) {
                    Ok(n) => n,
                    Err(f) => return self.reply(&r, Err(f), Errs::File).await,
                };
                let name = arg("name");
                match self.filter.ask(&json!({"op": "query", "words": [name]})).await {
                    Ok(v) if v["hit"] == json!(true) => return self.reply(&r, Ok(json!({"ok": true, "same": [], "renamed": []})), Errs::File).await,
                    Ok(_) => {}
                    Err(e) => return crate::proxy::text(503, &format!("输出过滤没就绪：{e}")),
                }
                let (same, renamed, roots) = match tokio::task::block_in_place(|| self.files.copies(&name, size)) {
                    Ok(x) => x,
                    Err(f) => return self.reply(&r, Err(f), Errs::File).await,
                };
                let (Ok(same), Ok(renamed)) = (self.only_kept(same, &["dir", "name", "path"]).await, self.only_kept(renamed, &["dir", "name", "path"]).await) else {
                    return crate::proxy::text(503, "输出过滤没就绪");
                };
                let fix = |v: Vec<Value>| v.into_iter().map(|mut x| { let p = crate::files::rel_path(&x["dir"], roots.get(&py_str(&x["host"]))); x["dir"] = json!(p); x }).collect::<Vec<_>>();
                self.reply(&r, Ok(json!({"ok": true, "same": fix(same), "renamed": fix(renamed)})), Errs::File).await
            }
            "space" => {
                let (host, path) = (arg("host"), arg("path"));
                let got = match tokio::task::block_in_place(|| self.files.space(&host, &path)) {
                    Ok(Err(whole)) => return self.reply(&r, Ok(whole), Errs::File).await,
                    Ok(Ok(x)) => x,
                    Err(f) => return self.reply(&r, Err(f), Errs::File).await,
                };
                let (me, children, specials, big) = got;
                let inside = match self.keep_rows(&[json!({"path": path})], &["path"], "restricted").await {
                    Ok(k) => !k[0],
                    Err(e) => return crate::proxy::text(503, &format!("输出过滤没就绪：{e}")),
                };
                if inside {   // 受限范围里面：什么都不给
                    return self.reply(&r, Ok(json!({"ok": true, "host": host, "path": path, "self": null, "children": [], "specials": [], "big": []})), Errs::File).await;
                }
                let (Ok(children), Ok(specials), Ok(big)) = (self.only_kept(children, &["path"]).await, self.only_kept(specials, &["path"]).await, self.only_kept(big, &["dir", "name", "path"]).await) else {
                    return crate::proxy::text(503, "输出过滤没就绪");
                };
                self.reply(&r, Ok(json!({"ok": true, "host": host, "path": path, "self": me, "children": children, "specials": specials, "big": big})), Errs::File).await
            }
            "space_summary" => {
                let (cats, top, roots, scans, big) = match tokio::task::block_in_place(|| self.files.summary()) {
                    Ok(x) => x,
                    Err(f) => return self.reply(&r, Err(f), Errs::File).await,
                };
                let mut tops = Map::new();
                for (cat, rows) in top {
                    match self.only_kept(rows, &["path"]).await {
                        Ok(v) => { tops.insert(cat, json!(v)); }
                        Err(e) => return crate::proxy::text(503, &format!("输出过滤没就绪：{e}")),
                    }
                }
                let Ok(big) = self.only_kept(big, &["dir", "name", "path"]).await else { return crate::proxy::text(503, "输出过滤没就绪") };
                self.reply(&r, Ok(json!({"ok": true, "cats": cats, "top": tops, "roots": roots, "scans": scans, "big": big})), Errs::File).await
            }
            "curate_get" => {
                let kind = r.path.rsplit('/').next().unwrap_or("");
                let Some(i) = crate::curate::Curate::kind(kind) else {
                    return self.send_json(&r, 404, &json!({"ok": false, "error": "没有这个接口"}), &[]).await;
                };
                let (all_rows, force) = (q.get("all").map(String::as_str) == Some("1"), q.contains_key("force"));
                let v = match tokio::task::block_in_place(|| self.curate.view(i, all_rows, force, commit())) {
                    Ok(v) => v,
                    Err(e) => json!({"ok": false, "error": e, "decisions": self.curate.decisions(i), "commit": commit()}),
                };
                self.send_json(&r, 200, &v, &[]).await
            }
            _ => crate::proxy::text(500, "内核里没有这个处理"),
        }
    }

    /// 远端报错不是 UTF-8 时（Windows 的 cmd 输出是 GBK）交给过滤子进程的 Python 去解，和原版 live.text 一样
    fn gbk(&self) -> impl Fn(&[u8]) -> String + Sync + '_ {
        let h = tokio::runtime::Handle::current();
        move |b: &[u8]| self.decode_kit_error(&h, b)
    }

    pub(crate) fn decode_kit_error(&self, rt: &tokio::runtime::Handle, b: &[u8]) -> String {
        let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
        rt.block_on(self.filter.ask(&json!({"op": "text", "hex": hex}))).ok().and_then(|v| v["text"].as_str().map(str::to_string))
            .unwrap_or_else(|| String::from_utf8_lossy(b).into_owned())
    }

    /// 写接口（门已经过了）：出错照 do_POST 的 except 回 400 / 429 / 500；改了 agent-kit 的登记给提交器
    pub async fn data_post(&self, handler: &str, r: Req, body: Map<String, Value>) -> Response<Body> {
        let d = &self.data;
        let who = self.who_of();
        let kick = |res: Res<(Value, String)>, path: &str| -> Res<Value> {
            let (v, msg) = res?;
            let state = self.committer.kick(&msg, path).map_err(Fail::Value)?;
            Ok(with_commit(v, state))
        };
        let res: Res<Value> = match handler {
            "ack" => d.ack(&body, &r.ip),
            "decisions_post" => kick(d.decide(&body, &r.ip, |_| Ok(())), "inventory/project_decisions.json"),
            "settings_post" => kick(d.settings_save(&body), "net/settings.json"),
            "feedback_post" => {
                let mut b = body.clone();
                let kit_host = r.header("x-kit-host").filter(|h| !h.is_empty());
                if !crate::config::truthy(b.get("host")) {
                    if let Some(h) = kit_host {   // 经各台本机舰桥（kit-agentd）转过来的：它带上自己是哪台
                        b.insert("host".into(), json!(h));
                    }
                }
                kick(d.feedback_post(&b, &r.ip, &who), "inventory/feedback.json")
            }
            "tasks_post" => tokio::task::block_in_place(|| d.task_create(&body, &r.ip, &who)).and_then(|(v, msg, rel)| {
                let state = self.committer.kick(&msg, &rel).map_err(Fail::Value)?;
                Ok(with_commit(v, state))
            }),
            "cleanup_post" => tokio::task::block_in_place(|| d.cleanup_post(&body, &r.ip)),
            "proxy_post" => { let dec = self.gbk(); tokio::task::block_in_place(|| self.remote.proxy_post(&r.path, &body, &dec)) }
            "tailscale_post" => { let dec = self.gbk(); tokio::task::block_in_place(|| self.remote.tailscale_post(&r.path, &body, &dec)) }
            "roles_post" => { let dec = self.gbk(); tokio::task::block_in_place(|| self.remote.roles_post(&r.path, &body, &dec)) }
            "memory_post" => { let dec = self.gbk(); tokio::task::block_in_place(|| self.remote.memory_post(&r.path, &body, &dec)) }
            "curate_post" => tokio::task::block_in_place(|| self.curate.save(&body, &r.ip, &who.name(&r.ip))).and_then(|(v, msg, file)| {
                let state = self.committer.kick(&msg, file).map_err(Fail::Value)?;
                Ok(with_commit(v, state))
            }),
            "ingest" => {
                let projects = body.get("collector") == Some(&json!("kit-projects"));
                let keep = match body.get("data").and_then(|x| x.get("repos")) {
                    Some(Value::Array(repos)) if projects => match self.keep_rows(repos, &["name", "path", "origin", "hub"], "project").await {
                        Ok(k) => Some(k),
                        Err(e) => return crate::proxy::text(503, &format!("输出过滤没就绪：{e}")),
                    },
                    _ => None,
                };
                tokio::task::block_in_place(|| d.ingest(&body, &r.ip, &who, keep))
            }
            _ => return crate::proxy::text(500, "内核里没有这个处理"),
        };
        let (code, v) = match res {
            Ok(v) => (200, v),
            Err(f) => {
                log_fail(&r.method, &r.path, &f);
                post_fail(&f)
            }
        };
        self.send_json(&r, code, &v, &[]).await
    }

    /// 上报只收四台：不在白名单的多半是哪台换了地址，记下自称哪台再拒绝（server.py do_POST 开头那段，排在登录之前）
    pub async fn ingest_reject(&self, r: Req, body: Body) -> Response<Body> {
        use http_body_util::BodyExt;
        let n: u64 = r.header("content-length").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        let mut host = String::new();
        if r.header("x-bridge") == Some("1") && 0 < n && n <= 256 << 10 {
            let raw = body.collect().await.map(|b| b.to_bytes()).unwrap_or_default();
            let raw = raw.slice(..raw.len().min(n as usize));
            if let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&raw) {
                host = s_or(&m, "host", "");
            }
        }
        tokio::task::block_in_place(|| self.data.note_addr(&r.ip, &host));
        let msg = format!("地址 {} 不在白名单（net/hosts.conf）：只收四台机器自己的上报", r.ip);
        self.send_json(&r, 403, &json!({"ok": false, "error": msg}), &[]).await
    }
}
