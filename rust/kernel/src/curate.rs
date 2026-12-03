//! 「待定」页的后端（curate.py）：数据集去留、无 git 目录逐个过的两张勾选表。阶段 4 最后一批（ADR-038）。
//! 两个 agent-kit 脚本（kit-datasets、kit-bare-review）在中枢本机直接跑、结果按它读过的文件（inputs）缓存；不在中枢就经 ssh 跑、缓存 5 分钟。
//! 选择写进 agent-kit 的 inventory/dataset_decisions.json / bare_decisions.json，交给内核的提交器。舰桥不执行任何操作。

use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::config::{Config, expanduser};
use crate::py::{self, Fail, JsonFile, Res, py_str};

const NOTE: &str = "舰桥「待定」页写入。items：每一处（key = 机器|路径）选的处理 choice，旁边记着当时的建议 recommend。confirmed：最近一次「确认这批」的快照（谁、什么时候、每项选的什么）。舰桥不执行任何操作，挪走、收 git 由协调者按快照做。";
const TTL_REMOTE: f64 = 300.0;

pub struct Kind {
    pub id: &'static str,
    tool: &'static str,
    pub file: &'static str,
    label: &'static str,
    choices: &'static [&'static str],
    removes: &'static [&'static str],
    keep: &'static [&'static str],
}

pub const KINDS: [Kind; 2] = [
    Kind { id: "datasets", tool: "kit-datasets", file: "inventory/dataset_decisions.json", label: "数据集去留",
           choices: &["保留", "归档到 ubuntu", "可删-可重下", "可删-重复"], removes: &["可删-可重下", "可删-重复"], keep: &["category", "keep_copy"] },
    Kind { id: "bare", tool: "kit-bare-review", file: "inventory/bare_decisions.json", label: "无 git 目录",
           choices: &["收进 git", "标为上游", "归档", "删除", "保留不动"], removes: &["删除"], keep: &["class"] },
];

type Sig = Vec<(String, Option<(i128, u64)>)>;

#[derive(Default)]
struct Review {
    res: Option<Arc<Value>>,
    sig: Option<Sig>,
    at: f64,
    took: Option<f64>,
}

pub struct Curate {
    kit: PathBuf,
    files_db: PathBuf,
    python: String,
    ssh: String,
    hub: Map<String, Value>,
    pub local: bool,
    reviews: [Mutex<Review>; 2],
    stores: [JsonFile; 2],
}

fn signature(paths: &[Value]) -> Sig {
    paths.iter().map(|p| {
        let s = py_str(p);
        let st = std::fs::metadata(&s).ok().map(|m| (crate::platform::mtime_ns(&m), m.len()));
        (s, st)
    }).collect()
}

fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

impl Curate {
    pub fn new(cfg: &Config, kit: PathBuf, python: &str) -> Curate {
        let hub = cfg.hub();
        let store = |k: &Kind| JsonFile::new(kit.join(k.file), json!({"_说明": NOTE, "items": {}, "confirmed": null, "history": []}));
        Curate {
            files_db: expanduser(cfg.str("files_db").unwrap_or("~/.cache/kit-status/files.db")),
            python: python.to_string(),
            ssh: cfg.str("ssh").unwrap_or("ssh").to_string(),
            local: crate::config::truthy(hub.get("local")),
            reviews: [Mutex::new(Review::default()), Mutex::new(Review::default())],
            stores: [store(&KINDS[0]), store(&KINDS[1])],
            hub,
            kit,
        }
    }

    pub fn kind(id: &str) -> Option<usize> {
        KINDS.iter().position(|k| k.id == id)
    }

    pub fn decisions(&self, i: usize) -> Value {
        self.stores[i].read()
    }

    fn command(&self, tool: &str) -> Vec<String> {
        if self.local {
            return vec![self.python.clone(), self.kit.join("bin").join(tool).to_string_lossy().into_owned(), "--json".into(), "--kit".into(),
                        self.kit.to_string_lossy().into_owned(), "--db".into(), self.files_db.to_string_lossy().into_owned()];
        }
        let mut cmd: Vec<String> = [&self.ssh, "-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "StrictHostKeyChecking=accept-new"].iter().map(|s| s.to_string()).collect();
        let opt = |k: &str| self.hub.get(k).filter(|v| crate::config::truthy(Some(v))).map(|v| expanduser(&py_str(v)).to_string_lossy().into_owned());
        if let Some(f) = opt("ssh_config") {
            cmd.extend(["-F".into(), f]);
        }
        if let Some(f) = opt("identity") {
            cmd.extend(["-i".into(), f]);
        }
        if let Some(f) = opt("known_hosts") {
            cmd.extend(["-o".into(), format!("UserKnownHostsFile={f}")]);
        }
        cmd.push(self.hub.get("ssh_target").map_or("ubuntu".into(), py_str));
        cmd.push(format!("python3 {}/bin/{tool} --json", self.hub.get("kit").map_or("~/work/agent-kit".into(), py_str)));
        cmd
    }

    /// 跑脚本：出错回 Err（原版的 RuntimeError，GET 回 200 带原因、POST 回 400）
    fn run(&self, tool: &str) -> Result<Value, String> {
        let argv = self.command(tool);
        let done = crate::proc::run(std::process::Command::new(&argv[0]).args(&argv[1..]), 180).map_err(|e| format!("{tool} 出错：{e}"))?
            .ok_or_else(|| format!("{tool} 180 秒内没有算完"))?;
        let (st, out, err) = (done.status, done.out, done.err);
        if !st.success() {
            let e = String::from_utf8_lossy(&err);
            let e = py::strip(&e);
            let n = e.chars().count();
            let tail: String = e.chars().skip(n.saturating_sub(400)).collect();
            return Err(format!("{tool} 出错：{}", if tail.is_empty() { format!("退出码 {}", st.code().unwrap_or(-1)) } else { tail }));
        }
        let mut res: Value = std::str::from_utf8(&out).ok().and_then(|t| serde_json::from_str(t).ok())
            .ok_or_else(|| format!("{tool} 的输出不是 JSON（agent-kit 是不是旧版本？）"))?;
        if let Some(Value::Array(rows)) = res.get_mut("rows") {
            for row in rows.iter_mut() {
                if let Value::Object(m) = row {
                    if !m.contains_key("key") {
                        let k = format!("{}|{}", m.get("host").map(py_str).unwrap_or_default(), m.get("path").map(py_str).unwrap_or_default());
                        m.insert("key".into(), json!(k));
                    }
                }
            }
        }
        Ok(res)
    }

    /// 一张勾选表：本机运行时脚本读过的文件没变就不重算；经 ssh 缓存 5 分钟。同一时间只算一次。
    fn review(&self, i: usize, force: bool) -> Result<(Arc<Value>, f64, Option<f64>), String> {
        let mut g = self.reviews[i].lock().unwrap();
        if let (Some(res), false) = (&g.res, force) {
            let inputs = res.get("inputs").and_then(Value::as_array).cloned().unwrap_or_default();
            if self.local && Some(signature(&inputs)) == g.sig {
                return Ok((res.clone(), g.at, g.took));
            }
            if !self.local && crate::sign::now_f64() - g.at < TTL_REMOTE {
                return Ok((res.clone(), g.at, g.took));
            }
        }
        let t0 = crate::sign::now_f64();
        let prev = g.res.as_ref().and_then(|r| r.get("inputs")).and_then(Value::as_array).cloned().unwrap_or_default();
        let before = signature(&prev);   // 算的时候输入又变了：记算之前的样子，下次再算一遍
        let res = Arc::new(self.run(KINDS[i].tool)?);
        g.res = Some(res.clone());
        g.at = t0;
        g.took = Some(round2(crate::sign::now_f64() - t0));
        let inputs = res.get("inputs").and_then(Value::as_array).cloned().unwrap_or_default();
        g.sig = self.local.then(|| if inputs == prev { before } else { signature(&inputs) });
        Ok((res, g.at, g.took))
    }

    /// GET /api/curate/<种类>：回 Ok(回应) 或 Err(原因)（原版回 200 带原因、选择和提交状态）
    pub fn view(&self, i: usize, all_rows: bool, force: bool, commit: Value) -> Result<Value, String> {
        let (res, at, took) = self.review(i, force)?;
        let dec = self.stores[i].read();
        let rows = res.get("rows").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let total = rows.len();
        let rows: Vec<Value> = if KINDS[i].id == "datasets" && !all_rows {   // 「不是数据集」的上千行默认不发，勾过的除外
            let picked = dec.get("items");
            rows.iter().filter(|r| r.get("category").and_then(Value::as_str) != Some("不是数据集")
                || r.get("key").and_then(Value::as_str).is_some_and(|k| picked.and_then(|v| v.get(k)).is_some()))
                .cloned().collect()
        } else {
            rows.to_vec()
        };
        let hidden = total - rows.len();
        let mut m = Map::new();
        m.insert("ok".into(), json!(true));
        if let Value::Object(r) = res.as_ref() {
            for (k, v) in r {
                if !["rows", "inputs", "ok"].contains(&k.as_str()) {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        m.insert("kind".into(), json!(KINDS[i].id));
        m.insert("rows".into(), Value::Array(rows));
        m.insert("hidden".into(), json!(hidden));
        m.insert("choices".into(), json!(KINDS[i].choices));
        m.insert("removes".into(), json!(KINDS[i].removes));
        m.insert("decisions".into(), dec);
        m.insert("commit".into(), commit);
        m.insert("computed".into(), json!({"at": at, "took": took, "where": if self.local { "本机" } else { "中枢（ssh）" }}));
        Ok(Value::Object(m))
    }

    /// POST /api/curate：回 (回应, 提交说明, 改的文件)
    pub fn save(&self, body: &Map<String, Value>, ip: &str, who: &str) -> Res<(Value, String, &'static str)> {
        let Some(i) = body.get("kind").and_then(Value::as_str).and_then(Self::kind) else { return Err(Fail::value("kind 要是 datasets 或 bare")) };
        let spec = &KINDS[i];
        let pick = |k: &str| if crate::config::truthy(body.get(k)) { body[k].clone() } else { json!([]) };
        let (sets, unsets) = (pick("set"), pick("unset"));
        let confirm = body.get("confirm").cloned().unwrap_or(Value::Null);
        let (Some(sets), Some(unsets)) = (sets.as_array().cloned(), unsets.as_array().cloned()) else { return Err(Fail::value("set / unset 要是列表，合起来最多 5000 项")) };
        if sets.len() + unsets.len() > 5000 {
            return Err(Fail::value("set / unset 要是列表，合起来最多 5000 项"));
        }
        let ctrue = confirm == json!(true);
        let in_tf = confirm.is_boolean() || confirm.as_f64().is_some_and(|x| x == 0.0 || x == 1.0);   // confirm not in (True, False)：1、0 也算
        if sets.is_empty() && unsets.is_empty() && !in_tf {
            return Err(Fail::value("没有要改的"));
        }
        let mut rows: Vec<(String, Value)> = Vec::new();
        if !sets.is_empty() || ctrue {
            let (res, _, _) = self.review(i, false).map_err(Fail::Value)?;   // 脚本跑不起来：当成请求不能完成（400）
            for r in res.get("rows").and_then(Value::as_array).cloned().unwrap_or_default() {
                let k = r.get("key").map(py_str).unwrap_or_default();
                match rows.iter_mut().find(|(x, _)| *x == k) {
                    Some(x) => x.1 = r,
                    None => rows.push((k, r)),
                }
            }
        }
        let row = |k: &str| rows.iter().find(|(x, _)| x == k).map(|(_, r)| r);
        for it in &sets {
            let key = it.get("key").and_then(Value::as_str);
            if !it.is_object() || key.is_none_or(|k| row(k).is_none()) {
                let shown = if it.is_object() { it.get("key").map(py_str).unwrap_or_else(|| "None".into()) } else { py_str(it) };
                return Err(Fail::value(format!("清单里没有这一处（清单可能刚重算过，刷新页面再选）：{}", py::cut(&shown, 200))));
            }
            if !it.get("choice").and_then(Value::as_str).is_some_and(|c| spec.choices.contains(&c)) {
                return Err(Fail::value(format!("处理只能是：{}", spec.choices.join(" / "))));
            }
        }
        let t = crate::sign::now() as i64;
        let (data, _) = self.stores[i].update(|d| {
            let items = py::setdefault(d, "items", json!({}))?.as_object_mut().ok_or_else(|| Fail::other("AttributeError", "'list' object has no attribute 'pop'"))?;
            for it in &sets {
                let k = it["key"].as_str().unwrap();
                let r = row(k).unwrap();
                let g = |f: &str| r.get(f).cloned().unwrap_or(json!(""));
                let mut v = json!({"host": r.get("host").cloned().unwrap_or(Value::Null), "path": r.get("path").cloned().unwrap_or(Value::Null), "choice": it["choice"],
                                   "recommend": g("recommend"), "size_gb": g("size_gb"), "group": g("group"), "updated": t, "by": who});
                for f in spec.keep {
                    v[*f] = g(f);
                }
                items.insert(k.to_string(), v);
            }
            for k in &unsets {
                items.shift_remove(&py_str(k));
            }
            let items = items.clone();
            let mut hist = py::setdefault(d, "history", json!([]))?.clone();
            let push = |h: &mut Value, x: Value| -> Res<()> { h.as_array_mut().ok_or_else(|| Fail::other("AttributeError", "object has no attribute 'append'"))?.push(x); Ok(()) };
            if ctrue {
                if items.is_empty() {
                    return Err(Fail::value("还没有勾选任何一处"));
                }
                let mut counts = Map::new();
                for v in items.values() {
                    let c = py_str(v.get("choice").unwrap_or(&Value::Null));
                    let e = counts.entry(c).or_insert(json!({"n": 0, "gb": 0.0}));
                    let gb = match v.get("size_gb") {
                        Some(x) if crate::config::truthy(Some(x)) => x.as_f64().ok_or_else(|| Fail::other("TypeError", "unsupported operand type(s) for +: 'float' and 'str'"))?,
                        _ => 0.0,
                    };
                    e["n"] = json!(e["n"].as_i64().unwrap() + 1);
                    e["gb"] = json!(round2(e["gb"].as_f64().unwrap() + gb));
                }
                let last = last_copies(&rows, &items, spec.removes);
                let snap: Map<String, Value> = items.iter().map(|(k, v)| (k.clone(), v.get("choice").cloned().unwrap_or(Value::Null))).collect();
                d["confirmed"] = json!({"at": t, "by": who, "ip": ip, "n": items.len(), "counts": counts, "last_copy": last, "items": snap});
                push(&mut hist, json!({"at": t, "by": who, "action": "确认", "n": items.len()}))?;
            } else if confirm == json!(false) && crate::config::truthy(d.get("confirmed")) {
                d["confirmed"] = Value::Null;
                push(&mut hist, json!({"at": t, "by": who, "action": "撤销确认"}))?;
            }
            let h = hist.as_array().cloned().unwrap_or_default();
            d["history"] = json!(h[h.len().saturating_sub(50)..]);
            d["_说明"] = json!(NOTE);
            Ok(())
        })?;
        let msg = if ctrue {
            format!("{}：确认这批（{} 处）", spec.label, data["confirmed"]["n"])
        } else if confirm == json!(false) {
            format!("{}：撤销确认", spec.label)
        } else {
            format!("{} {} 处", spec.label, sets.len() + unsets.len())
        };
        Ok((json!({"ok": true, "kind": spec.id, "decisions": data}), msg, spec.file))
    }
}

/// 按现在的选择，哪几组（同一份数据的几处；没有副本的单独一组）一处都不剩：[{key, n, public}]
fn last_copies(rows: &[(String, Value)], items: &Map<String, Value>, removes: &[&str]) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<&Value>)> = Vec::new();
    for (k, r) in rows {
        let g = r.get("group").filter(|v| crate::config::truthy(Some(v))).map(py_str).unwrap_or_else(|| k.clone());
        match groups.iter_mut().find(|(x, _)| *x == g) {
            Some(x) => x.1.push(r),
            None => groups.push((g, vec![r])),
        }
    }
    groups.into_iter().filter(|(_, ms)| ms.iter().all(|m| {
        let k = m.get("key").map(py_str).unwrap_or_default();
        items.get(&k).and_then(|v| v.get("choice")).and_then(Value::as_str).is_some_and(|c| removes.contains(&c))
    })).map(|(_, ms)| {
        let m0 = ms[0];
        json!({"key": m0.get("key"), "n": ms.len(), "public": crate::config::truthy(m0.get("public")) || m0.get("class") == Some(&json!("vendor-sdk"))})
    }).collect()
}
