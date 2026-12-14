//! 工作记录库（records.py 的 Rust 版，阶段 6 后半第 2 个，rust/PHASE6B.md）：公开仓的 HANDOFF / 决定、agent-kit 的决策 / 反馈 / 协作室结论、
//! 月底消化的整仓审查、各台的会话摘要（模型压成几行）建库；英文词 + 中文二元组的 BM25 检索，全在本机。
//! 外面的东西经 `RecEnv`：git（读公开正本 HEAD 上的文档）、仓库可见性（VIS.visible / VIS.scrub，未知身份）、模型（会话摘要）。

use fancy_regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use crate::config::truthy;
use crate::py::{self, Fail, Res, py_str};

pub const CHUNK: usize = 1500;
pub const SESSION_CAP: usize = 120;
static TOK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9][a-z0-9_.-]+|[一-鿿]+").unwrap());
static ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n(?=\d+\. \*\*)").unwrap());
static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+)\. \*\*(.+?)\*\*").unwrap());
pub const SUM_SYSTEM: &str = "你给一次 agent 会话写工作记录（以后有人问\"之前做到哪了、在哪\"时检索用）。输入是会话的目录、开头和最后几句问话、最后一次回答、压缩摘要。\n写 3–6 行中文：做了什么、在哪个项目 / 目录 / 机器、结论或结果、没做完的。只按输入说，别编；不写 key、口令。";

pub fn sum_schema() -> Value {
    json!({"type": "object", "additionalProperties": false, "required": ["summary"], "properties": {"summary": {"type": "string"}}})
}

/// 外面的东西
pub trait RecEnv: Sync {
    /// git --git-dir <repo> <args…> 的标准输出（UTF-8，坏字节替换）
    fn git(&self, repo: &Path, args: &[&str]) -> Res<String>;
    /// VIS.visible(name, None)；VIS 没接上回 true
    fn visible(&self, name: &str) -> Res<bool>;
    /// VIS.scrub(text, None)；VIS 没接上回 None（不打码）
    fn scrub(&self, text: &str) -> Res<Option<String>>;
    /// llm.json_call(conf(records), SUM_SYSTEM, user, SUM_SCHEMA, "record_session", timeout=120, who="工作记录库") 的结果；出错回 "类名: 说明"
    fn llm(&self, user: &Value) -> Result<Value, String>;
}

fn chars(s: &str) -> Vec<char> {
    s.chars().collect()
}

/// 英文词 + 中文字二元组（单个汉字不算）
pub fn words(text: &str) -> Vec<String> {
    let low = text.to_lowercase();
    let mut out = vec![];
    for m in TOK.find_iter(&low).flatten() {
        let w = m.as_str();
        let c = chars(w);
        if ('一'..='鿿').contains(&c[0]) {
            out.extend((0..c.len().saturating_sub(1)).map(|i| c[i..i + 2].iter().collect::<String>()));
        } else {
            out.push(w.to_string());
        }
    }
    out
}

/// markdown 按 ## 切，每块 ≤ CHUNK 字；块标题 = 文档标题 · 小节标题
pub fn chunks(text: &str, src: &str, title: &str, date: Value, place: &str) -> Vec<Value> {
    let mut parts: Vec<(String, Vec<&str>)> = vec![];
    let mut cur: Vec<&str> = vec![];
    let mut head = String::new();
    for line in py::splitlines(text) {
        if let Some(rest) = line.strip_prefix("## ") {
            if !cur.is_empty() {
                parts.push((head.clone(), std::mem::take(&mut cur)));
            }
            cur = vec![line];
            head = py::strip(rest).to_string();
        } else {
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        parts.push((head, cur));
    }
    let mut out = vec![];
    for (h, lines) in parts {
        let body = py::strip(&lines.join("\n")).to_string();
        if !py::splitlines(&body).iter().any(|l| !py::strip(l).is_empty() && !l.starts_with('#')) {   // 只有标题行
            continue;
        }
        let c = chars(&body);
        let t = if h.is_empty() { title.to_string() } else { format!("{title} · {h}") };
        for i in (0..c.len()).step_by(CHUNK) {
            let piece: String = c[i..(i + CHUNK).min(c.len())].iter().collect();
            if !py::strip(&piece).is_empty() {
                out.push(json!({"src": src, "title": t, "date": date, "where": place, "text": piece}));
            }
        }
    }
    out
}

/// glob(dir/pattern)：目录里的顺序，不要点开头的
fn listdir(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| !n.starts_with('.'))).collect()).unwrap_or_default()
}

fn ends(p: &Path, suf: &str) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(suf))
}

fn base_strip(p: &Path, n: usize) -> String {
    let s = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    s[..s.len() - n].to_string()
}

fn read_replace(p: &Path) -> Option<String> {
    std::fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// 原版 from_sessions 接住的那几类（LookupError、RuntimeError、ValueError、OSError 和它们的子类）
pub(crate) fn caught(kind: &str) -> bool {
    matches!(kind, "LookupError" | "KeyError" | "IndexError" | "RuntimeError" | "NotImplementedError" | "ValueError" | "JSONDecodeError" | "UnicodeDecodeError"
        | "OSError" | "URLError" | "HTTPError" | "TimeoutError" | "ConnectionError" | "ConnectionRefusedError" | "ConnectionResetError" | "RemoteDisconnected"
        | "FileNotFoundError" | "PermissionError" | "BrokenPipeError")
}

pub struct St {
    pub docs: Vec<Value>,
    pub meta: Map<String, Value>,
    post: HashMap<String, Vec<(usize, i64)>>,
    lens: Vec<i64>,
    avg: f64,
}

pub struct Records {
    pub git_root: PathBuf,
    pub kit: PathBuf,
    pub cache: PathBuf,
    pub hour: i64,
    pub on: bool,
    pub file: PathBuf,
    pub sums_file: PathBuf,
    pub digest_dir: PathBuf,
    pub building: Mutex<bool>,
    pub st: Mutex<St>,
}

impl Records {
    /// c 是 config 的 records 段
    pub fn new(c: &Value, state_dir: &Path, kit: &Path, kit_cache: &Path, hub_local: bool) -> Records {
        let g = |k: &str| c.get(k);
        let mut st = St { docs: vec![], meta: Map::new(), post: HashMap::new(), lens: vec![], avg: 1.0 };
        let file = state_dir.join("records.json");
        if let Some(Value::Object(d)) = py::load_json(&file) {
            st.docs = d.get("docs").filter(|v| truthy(Some(v))).and_then(Value::as_array).cloned().unwrap_or_default();
            st.meta = d.get("meta").filter(|v| truthy(Some(v))).and_then(Value::as_object).cloned().unwrap_or_default();
        }
        reindex(&mut st);
        Records { git_root: g("git_root").map(|v| PathBuf::from(py_str(v))).unwrap_or_else(crate::platform::default_git_root), kit: kit.to_path_buf(), cache: kit_cache.to_path_buf(),
                  hour: g("hour").map_or(4, |v| py::num_or0(Some(v)) as i64), on: hub_local || truthy(g("on")), file, sums_file: state_dir.join("records_sessions.json"),
                  digest_dir: state_dir.join("digest"), building: Mutex::new(false), st: Mutex::new(st) }
    }

    /// git_root 下未知身份看得见的公开正本（按名字排、同一个实际目录只算一次、读不了的跳过）
    pub fn repos(&self, env: &dyn RecEnv) -> Res<Vec<(String, PathBuf)>> {
        let mut ps: Vec<PathBuf> = listdir(&self.git_root).into_iter().filter(|p| ends(p, ".git")).collect();
        ps.sort();
        let mut seen = vec![];
        let mut out = vec![];
        for p in ps {
            let name = base_strip(&p, 4);
            let real = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            let ok = crate::platform::access_read_exec_dir(&real);
            if seen.contains(&real) || !env.visible(&name)? || !ok {
                continue;
            }
            seen.push(real);
            out.push((name, p));
        }
        Ok(out)
    }

    fn from_repos(&self, env: &dyn RecEnv) -> Res<Vec<Value>> {
        let mut out = vec![];
        for (name, p) in self.repos(env)? {
            let ls = env.git(&p, &["ls-tree", "-r", "-z", "--name-only", "HEAD", "--", "HANDOFF.md", "docs/HANDOFF.md", "docs/decisions"])?;
            for f in ls.split('\0').filter(|f| f.ends_with(".md")) {
                let when = env.git(&p, &["log", "-1", "--format=%ct", "HEAD", "--", f])?;
                let when = py::strip(&when);
                let date = if when.is_empty() { 0.0 } else { py::py_float_parse(when)? };
                let kind = if f.ends_with("HANDOFF.md") { "HANDOFF" } else { "决定" };
                out.extend(chunks(&env.git(&p, &["show", &format!("HEAD:{f}")])?, kind, &format!("{name} {f}"), json!(date), &name));
            }
        }
        Ok(out)
    }

    fn from_kit(&self) -> Res<Vec<Value>> {
        let mut out = vec![];
        let f = self.kit.join("inventory").join("decisions.md");
        if let Ok(raw) = std::fs::read(&f) {   // 读不了跳过（OSError）；不是 UTF-8 原版抛 UnicodeDecodeError、这次建库就没成
            let text = String::from_utf8(raw).map_err(|_| Fail::other("UnicodeDecodeError", "'utf-8' codec can't decode bytes"))?;
            let when = py::mtime(&f).unwrap_or(0.0);
            let items: Vec<&str> = { let mut v = vec![]; let mut last = 0; for m in ITEM.find_iter(&text).flatten() { v.push(&text[last..m.start()]); last = m.end(); } v.push(&text[last..]); v };
            for it in items.iter().skip(1) {
                let t = match HEAD.captures(it).ok().flatten() {
                    Some(c) => format!("agent-kit 决策 {} {}", c.get(1).unwrap().as_str(), py::cut(c.get(2).unwrap().as_str(), 60)),
                    None => "agent-kit 决策".into(),
                };
                out.extend(chunks(it, "决策", &t, json!(when), "agent-kit"));
            }
        }
        // 反馈的 ValueError / AttributeError 只截断反馈；TypeError 中止此次建库。
        if let Some(Value::Object(items)) = py::load_json(&self.kit.join("inventory/feedback.json")).and_then(|d| d.get("items").cloned()) {
            for x in items.values() {
                let Some(x) = x.as_object() else { break };
                let s = |k: &str| x.get(k).filter(|v| truthy(Some(v))).map(py_str).unwrap_or_default();
                let cm = x.get("comments").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!([]));
                let cm = cm.as_array().cloned().unwrap_or_default();
                let mut body = format!("{}\n", s("body"));
                for c in cm.iter().filter_map(Value::as_object) {
                    let text = c.get("text").filter(|v| truthy(Some(v))).or(c.get("body").filter(|v| truthy(Some(v)))).map(py_str).unwrap_or_default();
                    body += &format!("\n- {}：{text}", c.get("by").map_or(String::new(), py_str));
                }
                let date = match x.get("updated").filter(|v| truthy(Some(v))).or(x.get("created").filter(|v| truthy(Some(v)))) {
                    None => 0.0,
                    Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                    Some(Value::Bool(b)) => f64::from(*b),
                    Some(Value::String(s)) => match py::py_float_parse(s) {
                        Ok(n) => n,
                        Err(_) => break,
                    },
                    Some(v) => return Err(Fail::other("TypeError", format!("float() argument must be a string or a real number, not '{}'", py::py_type(v)))),
                };
                out.extend(chunks(&body, "反馈", &format!("{} {}（{}）", x.get("id").map_or("None".into(), py_str), s("title"), s("status")), json!(date), &s("host")));
            }
        }
        let mut digests = vec![];
        for d in listdir(&self.digest_dir).into_iter().filter(|p| p.is_dir()) {
            digests.extend(listdir(&d).into_iter().filter(|p| ends(p, ".md")));
        }
        for f in digests {   // 月底消化的整仓审查
            let Some(t) = read_replace(&f) else { continue };
            let first = py::splitlines(&t).first().map(|l| py::strip(l.trim_start_matches(['#', ' '])).to_string()).unwrap_or_default();
            out.extend(chunks(&t, "审查", &first, json!(py::mtime(&f).unwrap_or(0.0)), &base_strip(&f, 3)));
        }
        for f in listdir(&self.kit.join("reports").join("rooms")).into_iter().filter(|p| ends(p, ".md")) {
            let Some(t) = read_replace(&f) else { continue };
            let first = py::splitlines(&t).first().map(|l| py::strip(l.trim_start_matches(['#', ' '])).to_string()).unwrap_or_default();
            out.extend(chunks(&t, "房间", &format!("{} {first}", base_strip(&f, 3)), json!(py::mtime(&f).unwrap_or(0.0)), "agent-kit"));
        }
        Ok(out)
    }

    /// 会话摘要：没变的不重压，一次最多 SESSION_CAP 条。回 (文档, 这次压了几条, 要压的一共几条)
    fn from_sessions(&self, env: &dyn RecEnv) -> Res<(Vec<Value>, usize, usize)> {
        let mut sums: Map<String, Value> = py::load_json(&self.sums_file).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let mut todo: Vec<(String, String, Value)> = vec![];
        let mut files: Vec<PathBuf> = listdir(&self.cache.join("kit-session-digest")).into_iter().filter(|p| ends(p, ".json")).collect();
        files.extend(listdir(&self.cache.join("session-digest")).into_iter().filter(|p| ends(p, ".json")));
        for f in files {
            let Some(d) = std::fs::read_to_string(&f).ok().and_then(|t| py::json_loads(&t).ok()) else { continue };
            let dm = py::as_dict(&d, "get")?;
            let place = dm.get("label").filter(|v| truthy(Some(v))).map(py_str).unwrap_or_else(|| base_strip(&f, 5));
            if !truthy(dm.get("ready")) {
                continue;
            }
            let ss = dm.get("sessions").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!([]));
            for s in py::py_iter(&ss)? {
                let sm = py::as_dict(&s, "get")?;
                let g = |k: &str| sm.get(k).map_or("None".into(), py_str);
                let k = format!("{place}|{}|{}", g("cli"), g("id"));
                if sums.get(&k).filter(|v| truthy(Some(v))).and_then(|v| v.get("end")).unwrap_or(&Value::Null) != sm.get("end").unwrap_or(&Value::Null) {
                    todo.push((k, place.clone(), s.clone()));
                }
            }
        }
        let total = todo.len();
        let end_of = |s: &Value| s.get("end").filter(|v| truthy(Some(v))).and_then(Value::as_f64).unwrap_or(0.0);
        todo.sort_by(|a, b| (-end_of(&a.2)).partial_cmp(&-end_of(&b.2)).unwrap_or(std::cmp::Ordering::Equal));
        let mut n = 0;
        for (k, place, s) in todo.into_iter().take(SESSION_CAP) {
            let user: Map<String, Value> = ["cli", "cwd", "title", "turns", "asks", "answer", "summary"].iter().map(|k2| (k2.to_string(), s.get(*k2).cloned().unwrap_or(Value::Null))).collect();
            let got = match env.llm(&Value::Object(user)) {
                Ok(g) => g,
                Err(e) => {
                    let kind = e.split_once(": ").map_or("RuntimeError", |x| x.0);
                    if caught(kind) {
                        continue;
                    }
                    return Err(crate::modules::fail_of(&e));
                }
            };
            n += 1;
            let summary = py::cut(&got.as_object().ok_or_else(|| Fail::other("AttributeError", "object has no attribute 'get'"))?.get("summary").filter(|v| truthy(Some(v))).map(py_str).unwrap_or_default(), 1500);
            let asks = s.get("asks").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!([""]));
            let ask0 = asks.get(0).cloned().ok_or_else(|| Fail::other("IndexError", "list index out of range"))?;
            let ask = py::cut(ask0.as_str().ok_or_else(|| Fail::other("TypeError", "object is not subscriptable"))?, 200);
            sums.insert(k, json!({"end": s.get("end"), "where": place, "cli": s.get("cli"), "cwd": s.get("cwd"),
                                  "title": s.get("title").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!("")), "summary": summary, "ask": ask}));
        }
        if let Some(dir) = self.sums_file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| py::os_fail(&e, dir))?;
        }
        let tmp = PathBuf::from(format!("{}.tmp", self.sums_file.display()));
        std::fs::write(&tmp, py::py_json(&Value::Object(sums.clone()))).map_err(|e| py::os_fail(&e, &tmp))?;
        std::fs::rename(&tmp, &self.sums_file).map_err(|e| py::os_fail(&e, &self.sums_file))?;
        let mut out = vec![];
        for v in sums.values() {
            let g = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
            let end = g("end");
            let end_t = if truthy(Some(&end)) { end.as_f64().unwrap_or(0.0) } else { 0.0 };
            let title = py_str(&g("title"));
            let t = format!("{} · {} · {} · {}{}", py_str(&g("where")), py_str(&g("cli")), py::local_time("%m-%d %H:%M", end_t as i64), py_str(&g("cwd")),
                            if truthy(Some(&g("title"))) { format!(" · {title}") } else { String::new() });
            out.push(json!({"src": "会话", "title": t, "date": if truthy(Some(&end)) { end.clone() } else { json!(0) }, "where": g("where"),
                            "text": format!("{}\n问：{}", py_str(&g("summary")), py_str(&g("ask")))}));
        }
        Ok((out, n, total))
    }

    /// 建库（建不成不影响旧库）：回建成了没有。正在建就回 false
    pub fn build(&self, env: &dyn RecEnv, why: &str) -> bool {
        self.begin() && self.build_started(env, why)
    }

    pub fn begin(&self) -> bool {
        let mut b = self.building.lock().unwrap();
        if *b {
            return false;
        }
        *b = true;
        true
    }

    pub fn release(&self) {
        *self.building.lock().unwrap() = false;
    }

    pub fn build_started(&self, env: &dyn RecEnv, why: &str) -> bool {
        let t0 = crate::sign::now_f64();
        let res = (|| -> Res<()> {
            let mut docs = self.from_repos(env)?;
            docs.extend(self.from_kit()?);
            let (sess, n, todo) = self.from_sessions(env)?;
            docs.extend(sess);
            for d in docs.iter_mut() {   // 打码：文档里碰到的私有仓名换成"私有仓"（VIS 没接上就不打）
                for k in ["title", "text", "where"] {
                    let t = d.get(k).filter(|v| k != "where" || truthy(Some(v))).map(py_str).unwrap_or_default();
                    if let Some(x) = env.scrub(&t)? {
                        d[k] = json!(x);
                    } else {
                        break;
                    }
                }
            }
            let mut by = Map::new();
            for d in &docs {
                let s = py_str(&d["src"]);
                let c = by.get(&s).and_then(Value::as_i64).unwrap_or(0) + 1;
                by.insert(s, json!(c));
            }
            let secs = format!("{:.1}", crate::sign::now_f64() - t0).parse::<f64>().unwrap_or(0.0);
            let meta = json!({"at": crate::sign::now_f64(), "why": why, "secs": secs, "n": docs.len(), "by_src": by, "sessions_new": n, "sessions_left": todo.saturating_sub(n)});
            let tmp = PathBuf::from(format!("{}.tmp", self.file.display()));
            std::fs::write(&tmp, py::py_json(&json!({"meta": meta, "docs": docs}))).map_err(|e| py::os_fail(&e, &tmp))?;
            std::fs::rename(&tmp, &self.file).map_err(|e| py::os_fail(&e, &self.file))?;
            let mut st = self.st.lock().unwrap();
            st.docs = docs;
            st.meta = meta.as_object().cloned().unwrap_or_default();
            reindex(&mut st);
            Ok(())
        })();
        let ok = res.is_ok();
        if let Err(e) = res {
            let err = py::cut(&e.named(), 300);
            let mut st = self.st.lock().unwrap();
            st.meta.insert("error".into(), json!(err));
            st.meta.insert("error_at".into(), json!(crate::sign::now_f64()));
        }
        self.release();
        ok
    }

    /// BM25；同分新的在前。src 只要这几类
    pub fn search(&self, q: &str, k: &Value, src: Option<&[String]>) -> Res<Vec<Value>> {
        let k = if truthy(Some(k)) { py::py_int(k)? } else { 8 };
        let st = self.st.lock().unwrap();
        let n_docs = st.docs.len() as f64;
        let mut ws: Vec<String> = vec![];
        for w in words(q) {
            if !ws.contains(&w) {
                ws.push(w);
            }
        }
        let mut score: Vec<(usize, f64)> = vec![];
        for w in ws {
            let Some(ps) = st.post.get(&w).filter(|p| !p.is_empty()) else { continue };
            let idf = (1.0 + (n_docs - ps.len() as f64 + 0.5) / (ps.len() as f64 + 0.5)).ln();
            for &(i, n) in ps {
                let add = idf * n as f64 * 2.2 / (n as f64 + 1.2 * (0.25 + 0.75 * st.lens[i] as f64 / st.avg));
                match score.iter_mut().find(|(j, _)| *j == i) {
                    Some(x) => x.1 += add,
                    None => score.push((i, add)),
                }
            }
        }
        let date = |i: usize| st.docs[i].get("date").filter(|v| truthy(Some(v))).and_then(Value::as_f64).unwrap_or(0.0);
        let mut hits: Vec<(usize, f64)> = score.into_iter().filter(|(i, _)| src.is_none_or(|s| s.is_empty() || s.contains(&py_str(&st.docs[*i]["src"])))).collect();
        hits.sort_by(|a, b| (-a.1).partial_cmp(&-b.1).unwrap_or(std::cmp::Ordering::Equal).then((-date(a.0)).partial_cmp(&-date(b.0)).unwrap_or(std::cmp::Ordering::Equal)));
        let take = k.clamp(1, 20) as usize;
        Ok(hits.into_iter().take(take).map(|(i, s)| {
            let mut d = st.docs[i].as_object().cloned().unwrap_or_default();
            d.insert("score".into(), json!(format!("{s:.2}").parse::<f64>().unwrap_or(s)));
            let t = py::cut(&d.get("text").map(py_str).unwrap_or_default(), 900);
            d.insert("text".into(), json!(t));
            Value::Object(d)
        }).collect())
    }

    pub fn view(&self) -> Value {
        let st = self.st.lock().unwrap();
        let mut m = Map::new();
        m.insert("ok".into(), json!(true));
        m.insert("on".into(), json!(self.on));
        m.insert("building".into(), json!(*self.building.lock().unwrap()));
        m.insert("hour".into(), json!(self.hour));
        for (k, v) in &st.meta {
            m.insert(k.clone(), v.clone());
        }
        Value::Object(m)
    }

    /// 后台：每天 hour 点以后建一次（重启后当天已经建过就不重建），十分钟看一次
    pub fn due(&self) -> bool {
        let now = crate::sign::now() as i64;
        let at = self.st.lock().unwrap().meta.get("at").filter(|v| truthy(Some(v))).and_then(Value::as_f64).unwrap_or(0.0) as i64;
        self.on && py::local_time("%H", now).parse::<i64>().unwrap_or(0) >= self.hour && py::local_time("%Y-%m-%d", at) != py::local_time("%Y-%m-%d", now)
    }

    /// GET /api/records*
    pub fn handle_get(&self, path: &str, qs: &Map<String, Value>) -> Res<Value> {
        match path {
            "/api/records" => Ok(self.view()),
            "/api/records/search" => {
                let q = py::cut(py::strip(&qs.get("q").filter(|v| truthy(Some(v))).map(py_str).unwrap_or_default()), 300);
                if q.is_empty() {
                    return Err(Fail::value("要检索什么（q）"));
                }
                let hits = self.search(&q, qs.get("k").unwrap_or(&Value::Null), None)?;
                let at = self.st.lock().unwrap().meta.get("at").cloned().unwrap_or(Value::Null);
                Ok(json!({"ok": true, "q": q, "hits": hits, "at": at}))
            }
            _ => Err(Fail::value("没有这个接口")),
        }
    }
}

fn reindex(st: &mut St) {
    let mut post: HashMap<String, Vec<(usize, i64)>> = HashMap::new();
    let mut lens = vec![];
    for (i, d) in st.docs.iter().enumerate() {
        let ws = words(&format!("{} {}", d.get("title").map(py_str).unwrap_or_default(), d.get("text").map(py_str).unwrap_or_default()));
        lens.push(if ws.is_empty() { 1 } else { ws.len() as i64 });
        let mut tf: Vec<(String, i64)> = vec![];
        for w in ws {
            match tf.iter_mut().find(|(x, _)| *x == w) {
                Some(x) => x.1 += 1,
                None => tf.push((w, 1)),
            }
        }
        for (w, n) in tf {
            post.entry(w).or_default().push((i, n));
        }
    }
    st.avg = if lens.is_empty() { 1.0 } else { lens.iter().sum::<i64>() as f64 / lens.len() as f64 };
    st.post = post;
    st.lens = lens;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    struct Tape<'a> {
        git: &'a Value,
        vis: bool,
        llm: Mutex<Vec<Value>>,
    }

    impl RecEnv for Tape<'_> {
        fn git(&self, repo: &Path, args: &[&str]) -> Res<String> {
            let key = format!("{}\0{}", repo.file_name().unwrap().to_string_lossy(), args.join("\0"));
            Ok(self.git[&key].as_str().unwrap_or_else(|| panic!("原版没有运行 {key:?}")).into())
        }
        fn visible(&self, name: &str) -> Res<bool> {
            Ok(!self.vis || name != "secret")
        }
        fn scrub(&self, text: &str) -> Res<Option<String>> {
            Ok(self.vis.then(|| text.replace("secret", "私有仓")))
        }
        fn llm(&self, user: &Value) -> Result<Value, String> {
            self.llm.lock().unwrap().push(user.clone());
            let title = user["title"].as_str().unwrap_or("");
            if title.contains("boom") {
                return Err("RuntimeError: HTTP 500：坏".into());
            }
            if title.contains("typeerr") {
                return Err("TypeError: 坏的类型".into());
            }
            let title = if title.is_empty() { "（无题）" } else { title };
            Ok(json!({"summary": format!("摘要：{title} {}", "长".repeat(2000))}))
        }
    }

    fn normalize(v: &Value, same_zone: bool) -> Value {
        match v {
            Value::Array(a) => Value::Array(a.iter().map(|x| normalize(x, same_zone)).collect()),
            Value::Object(o) => Value::Object(o.iter().map(|(k, x)| {
                let y = match k.as_str() {
                    "at" | "error_at" | "secs" if x.is_number() => json!("T"),
                    "title" if !same_zone && o.get("src").and_then(Value::as_str) == Some("会话") => {
                        let mut title: Vec<&str> = x.as_str().unwrap().splitn(4, " · ").collect();
                        if title.len() == 4 {
                            title[2] = "T";
                        }
                        json!(title.join(" · "))
                    }
                    _ => normalize(x, same_zone),
                };
                (k.clone(), y)
            }).collect()),
            other => other.clone(),
        }
    }

    #[test]
    fn same_as_python() {
        let case: Value = serde_json::from_str(include_str!("../tests-data/records_cases.json")).unwrap();
        let base = std::env::temp_dir().join(format!("bridge-records-{}", crate::sign::hex(&crate::sign::random(8))));
        let (git, kit, cache, state) = (base.join("git"), base.join("kit"), base.join("cache"), base.join("state"));
        for repo in case["repos"].as_array().unwrap() {
            fs::create_dir_all(git.join(format!("{}.git", repo.as_str().unwrap()))).unwrap();
        }
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir as symlink;
        symlink(git.join("alpha.git"), git.join(format!("{}.git", case["dup"].as_str().unwrap()))).unwrap();
        for (rel, body) in case["files"].as_object().unwrap() {
            let path = base.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body.as_str().unwrap()).unwrap();
            fs::File::options().write(true).open(&path).unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(case["mtime"].as_u64().unwrap())).unwrap();
        }
        for (text, want) in case["words"].as_object().unwrap() {
            assert_eq!(&json!(words(text)), want, "{text}");
        }
        for row in case["chunks"].as_array().unwrap() {
            let a = &row["args"];
            assert_eq!(json!(chunks(a[0].as_str().unwrap(), a[1].as_str().unwrap(), a[2].as_str().unwrap(), a[3].clone(), a[4].as_str().unwrap())), row["want"]);
        }

        // Windows 没有 Unix date，使用与非同一时区相同的时间归一化比较。
        #[cfg(windows)]
        let same_zone = false;
        #[cfg(unix)]
        let same_zone = {
            let zone = std::process::Command::new("date").arg("+%Z%z").output().unwrap();
            assert!(zone.status.success());
            case["tz"].as_str() == Some(std::str::from_utf8(&zone.stdout).unwrap().trim())
        };
        let mut tape = Tape { git: &case["git"], vis: false, llm: Mutex::new(vec![]) };
        let mut records = None;
        let feedback = kit.join("inventory/feedback.json");
        for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
            let op = step["op"].as_str().unwrap();
            if op == "build" && step.get("sums").is_some() {
                tape.vis = step["vis"].as_bool().unwrap();
                let dir = state.join(if tape.vis { "有 VIS" } else { "没 VIS" });
                fs::create_dir_all(&dir).unwrap();
                records = Some(Records::new(&json!({"git_root": git, "hour": 3}), &dir, &kit, &cache, true));
            }
            let r = records.as_ref().unwrap();
            tape.llm.lock().unwrap().clear();
            let mut got = step.clone();
            match op {
                "build" => {
                    let why = step["view"]["why"].as_str().unwrap();
                    got["ok"] = json!(r.build(&tape, why));
                    got["llm"] = json!(*tape.llm.lock().unwrap());
                    got["file"] = py::load_json(&r.file).unwrap_or(Value::Null);
                    got["view"] = r.view();
                    if step.get("sums").is_some() {
                        got["sums"] = py::load_json(&r.sums_file).unwrap_or(Value::Null);
                    }
                }
                "search" => {
                    let src: Option<Vec<String>> = step["src"].as_array().map(|a| a.iter().map(py_str).collect());
                    got["want"] = json!(r.search(step["q"].as_str().unwrap(), &step["k"], src.as_deref()).unwrap());
                }
                "get" => {
                    got["want"] = r.handle_get(step["path"].as_str().unwrap(), step["qs"].as_object().unwrap())
                        .unwrap_or_else(|e| json!({"error": e.text()}));
                }
                "bad_date" => {
                    let fixtures = json!({"items": {"FB-3": {"created": step["date"], "body": "坏日期"}}});
                    fs::write(&feedback, fixtures.to_string()).unwrap();
                    let before = fs::read(&r.file).unwrap();
                    got["ok"] = json!(r.build(&tape, "手动"));
                    got["view"] = r.view();
                    got["llm"] = json!(*tape.llm.lock().unwrap());
                    got["kept"] = json!(fs::read(&r.file).unwrap() == before);
                    got["hits"] = json!(r.search("bridge", &Value::Null, None).unwrap());
                    fs::write(&feedback, case["files"]["kit/inventory/feedback.json"].as_str().unwrap()).unwrap();
                }
                "build_bad" => {
                    tape.vis = true;
                    let dir = state.join("坏");
                    let cache = base.join("cache2");
                    fs::create_dir_all(&dir).unwrap();
                    fs::create_dir_all(cache.join("kit-session-digest")).unwrap();
                    fs::write(cache.join("kit-session-digest/w.json"), r#"{"ready":true,"sessions":[{"cli":"x","id":"t","end":5,"title":"typeerr"}]}"#).unwrap();
                    let r = Records::new(&json!({"git_root": git}), &dir, &kit, &cache, false);
                    got["ok"] = json!(r.build(&tape, "手动"));
                    got["view"] = r.view();
                    got["exists"] = json!(r.file.exists());
                }
                _ => panic!("未知录制步骤 {op}"),
            }
            for (k, want) in step.as_object().unwrap() {
                assert_eq!(normalize(&got[k], same_zone), normalize(want, same_zone), "步骤 {i} {op} 的 {k}");
            }
        }
        fs::remove_dir_all(base).unwrap();
    }
}
