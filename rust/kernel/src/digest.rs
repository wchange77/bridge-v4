//! 月底消化（digest.py）：按第三把 key 的周期和留底逐仓审查，只处理公开正本。
use fancy_regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use crate::config::truthy;
use crate::py::{self, Fail, Res, py_str};
const SECRET_PATTERNS: [(&str, &str); 6] = [("(?i)\\b(bearer|basic|token)\\s+[A-Za-z0-9._~+/=-]{8,}", "${1} ***"), ("(?i)([a-z][a-z0-9+.-]*://)[^\\s/:@]+:[^\\s/@]*@", "${1}***@"), ("(?i)([\\w.-]*(?:token|secret|pass|pwd|key|auth|cred|sign)[\\w.-]*\\s*[=:]\\s*)(\\\"[^\\\"]*\\\"|'[^']*'|[^\\s;&|]+)", "${1}***"), ("(?i)(--?[\\w-]*(?:token|secret|pass|pwd|key|auth|cred)[\\w-]*\\s+)(\\\"[^\\\"]*\\\"|'[^']*'|[^\\s;&|-][^\\s;&|]*)", "${1}***"), ("(?<![\\w.+-])(?=[\\w+-]*\\d)(?=[\\w+-]*[A-Za-z])[\\w+-]{32,}", "***"), ("\\bsk-[A-Za-z0-9*_-]{6,}", "sk-***")];
static SECRETS: LazyLock<Vec<(fancy_regex::Regex, &'static str)>> =
    LazyLock::new(|| SECRET_PATTERNS.iter().map(|(p, r)| (fancy_regex::Regex::new(p).unwrap(), *r)).collect());

/// 脱敏（钥匙、口令、带账号的地址、长得像令牌的串、sk- 开头的钥匙）
fn redact(s: &str) -> String {
    let mut s = s.to_string();
    for (r, rep) in SECRETS.iter() {
        s = r.replace_all(&s, *rep).into_owned();
    }
    s
}


const EXT: &str = "py js ts tsx jsx mjs css html md sh ps1 json toml yaml yml ini cfg go rs java kt c h cpp hpp cs swift rb php sql txt vue svelte";
static TREE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+ blob (\w+) +(\d+)\t(.+)").unwrap());
static SKIP_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|/)(node_modules|vendor|dist|build|\.venv|venv|__pycache__|\.next|target|third_party|data|assets)/").unwrap());
static SKIP_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|/)(\.env[^/]*|[^/]*\.(pem|key|p12|pfx|lock)|package-lock\.json|yarn\.lock|[^/]*secret[^/]*|[^/]*credential[^/]*)$").unwrap());

pub(crate) const SYSTEM: &str = "你给一个仓库做整仓审查（月底用剩下的额度做的体检）。输入是仓名、文件列表、HANDOFF、按最近改动排的文件内容（可能截断）。\nfindings：真问题（正确性、安全、数据丢失、明显的维护坑），每条写 where（文件:行或函数）、issue、fix（具体怎么改），按严重程度 high / medium / low；\n别挑风格、别列没把握的。docs：该补的文档（缺什么、补在哪）。tests：最该补的测试（测什么）。summary 三五句：整体状况和最先该做的一两件事。\n只依据给你的内容，截断看不到的部分不要猜。用中文，简短。";

pub(crate) fn schema() -> Value {
    json!({"type": "object", "additionalProperties": false, "required": ["summary", "findings", "docs", "tests"], "properties": {
        "summary": {"type": "string"},
        "findings": {"type": "array", "items": {"type": "object", "additionalProperties": false, "required": ["severity", "where", "issue", "fix"], "properties": {
            "severity": {"type": "string", "enum": ["high", "medium", "low"]}, "where": {"type": "string"}, "issue": {"type": "string"}, "fix": {"type": "string"}}}},
        "docs": {"type": "array", "items": {"type": "string"}},
        "tests": {"type": "array", "items": {"type": "string"}}
    }})
}

pub(crate) trait DigestEnv: Sync {
    fn repos(&self) -> Res<Vec<(String, PathBuf)>>;
    fn git(&self, path: &Path, args: &[&str]) -> Res<String>;
    fn review(&self, conf: &Map<String, Value>, user: &Value) -> Result<(Value, Value), String>;
    fn refresh_records(&self) -> Res<()>;
    fn now(&self) -> f64 { crate::sign::now_f64() }
}

struct Preview {
    repo: String,
    path: PathBuf,
    files: usize,
    chars: usize,
    est: f64,
    done: bool,
}

struct Snapshot {
    files: Vec<String>,
    content: String,
    handoff: String,
}

struct State {
    saved: Map<String, Value>,
    running: bool,
    step: String,
}

pub struct Digest {
    pub on: bool,
    conf: Map<String, Value>,
    days_before: f64,
    min_left: f64,
    reserve: f64,
    max_chars: usize,
    price: [f64; 2],
    budget: PathBuf,
    dir: PathBuf,
    state_file: PathBuf,
    st: Mutex<State>,
}

fn round2(n: f64) -> f64 {
    format!("{n:.2}").parse().unwrap_or(n)
}

fn getstr(v: &Value, k: &str) -> String {
    v.get(k).filter(|x| truthy(Some(x))).map_or(String::new(), py_str)
}

fn ary(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

impl Digest {
    pub fn new(c: Option<&Value>, state: &Path, cache: &Path, hub: bool) -> Self {
        let get = |k| c.and_then(|x| x.get(k));
        let num = |k, d| get(k).and_then(|x| py::as_num(Some(x)).or_else(|| x.as_str().and_then(|s| py::py_float_parse(s).ok()))).unwrap_or(d);
        let dir = state.join("digest");
        let state_file = dir.join("state.json");
        let saved = py::load_json(&state_file).and_then(|x| x.as_object().cloned()).unwrap_or_default();
        let price = [0,1].map(|i| py::as_num(get("price_per_m").and_then(|v| v.get(i))).unwrap_or([10.0,50.0][i]));
        Self {
            on: get("on").map_or(hub, |v| truthy(Some(v))),
            conf: crate::llm::conf(c, Some("cloud-max")),
            days_before: num("days_before", 3.0),
            min_left: num("min_left_usd", 30.0),
            reserve: num("reserve_usd", 10.0),
            max_chars: num("max_chars", 300000.0) as usize,
            price, budget: cache.join("llm-budget.json"), dir, state_file,
            st: Mutex::new(State { saved, running: false, step: String::new() })
        }
    }

    fn key_view(&self) -> (Option<String>, Value) {
        let b = py::load_json(&self.budget).unwrap_or(Value::Null);
        b.get("keys").and_then(Value::as_object).and_then(|keys| {
            keys.iter().find(|(_, v)| ary(&v["groups"]).contains(&self.conf["model"]))
                .map(|(k, v)| (Some(k.clone()), v.clone()))
        }).unwrap_or((None, json!({})))
    }

    fn cycle(v: &Value) -> i64 {
        v.get("cycle_start").filter(|x| truthy(Some(x))).and_then(|x| py::py_int(x).ok()).unwrap_or(0)
    }

    fn due(&self, now: f64) -> (bool, Option<String>, Value) {
        let (key, v) = self.key_view();
        let end = py::num_or0(v.get("cycle_end"));
        (end != 0.0 && end - now <= self.days_before * 86400.0 && py::num_or0(v.get("left_usd")) >= self.min_left, key, v)
    }

    pub fn auto_due(&self, now: f64) -> bool {
        let (due, _, v) = self.due(now);
        let st = self.st.lock().unwrap();
        self.on && due && !st.saved.get(&Self::cycle(&v).to_string()).is_some_and(|s| truthy(s.get("ended")))
    }

    pub fn view(&self, now: f64) -> Value {
        let (due, key, v) = self.due(now);
        let st = self.st.lock().unwrap();
        let end = py::num_or0(v.get("cycle_end"));
        json!({"ok": true, "on": self.on, "running": st.running, "step": st.step, "model": self.conf["model"], "key": key,
               "left_usd": v["left_usd"], "cycle_end": v["cycle_end"], "runs_from": (end != 0.0).then(|| end - self.days_before * 86400.0),
               "due": due, "min_left_usd": self.min_left, "reserve_usd": self.reserve, "this_cycle": st.saved.get(&Self::cycle(&v).to_string())})
    }

    pub fn summary(&self) -> Value {
        json!({"on": self.on, "running": self.st.lock().unwrap().running})
    }

    fn snapshot(&self, env: &dyn DigestEnv, path: &Path) -> Res<Snapshot> {
        let tree = env.git(path, &["ls-tree", "-r", "-l", "-z", "HEAD"])?;
        let mut files = Vec::new();
        for line in tree.split('\0') {
            let Some(c) = TREE.captures(line).ok().flatten() else { continue };
            let (sha, size, name) = (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str(), c.get(3).unwrap().as_str());
            let ext = name.rsplit('/').next().and_then(|f| f.rsplit_once('.'))
                .filter(|(base, _)| base.chars().any(|ch| ch != '.'))
                .map_or(String::new(), |(_, ext)| ext.to_ascii_lowercase());
            if size.parse::<u64>().is_ok_and(|n| n <= 80000) && EXT.split_whitespace().any(|x| x == ext)
                && !SKIP_DIR.is_match(name).unwrap_or(false) && !SKIP_FILE.is_match(name).unwrap_or(false) {
                files.push((name, sha));
            }
        }
        let log = env.git(path, &["log", "-n", "300", "--name-only", "--format=@%ct", "HEAD"])?;
        let mut when = HashMap::new();
        let mut t = 0;
        for line in py::splitlines(&log) {
            if let Some(raw) = line.strip_prefix('@') {
                t = if raw.is_empty() { 0 } else { py::py_int(&json!(raw))? };
            } else if !py::strip(line).is_empty() {
                when.entry(py::strip(line)).or_insert(t);
            }
        }
        files.sort_by_key(|(f, _)| std::cmp::Reverse(when.get(f).copied().unwrap_or(0)));
        let mut out = Vec::new();
        let mut n = 0;
        for (name, sha) in &files {
            if n >= self.max_chars { break; }
            let body = py::cut(&redact(&env.git(path, &["cat-file", "blob", sha])?), self.max_chars - n);
            n += body.chars().count() + name.chars().count() + 12;
            out.push(format!("===== {name} =====\n{body}"));
        }
        let handoff = match ["docs/HANDOFF.md", "HANDOFF.md"].into_iter().find(|h| files.iter().any(|(f, _)| f == h)) {
            Some(h) => py::cut(&redact(&env.git(path, &["show", &format!("HEAD:{h}")])?), 8000),
            None => String::new(),
        };
        Ok(Snapshot { files: files.into_iter().map(|(f, _)| f.to_string()).collect(), content: out.join("\n"), handoff })
    }

    fn plan(&self, env: &dyn DigestEnv) -> Res<(i64, Vec<Preview>)> {
        let cycle = Self::cycle(&self.key_view().1);
        let done = self.st.lock().unwrap().saved.get(&cycle.to_string())
            .map(|v| ary(&v["done"]).to_vec()).unwrap_or_default();
        let mut previews = Vec::new();
        for (repo, path) in env.repos()? {
            let snap = self.snapshot(env, &path)?;
            if !snap.files.is_empty() {
                let chars = snap.content.chars().count() + snap.handoff.chars().count();
                let est = round2(chars as f64 / 3.0 / 1e6 * self.price[0] + 6000.0 / 1e6 * self.price[1]);
                let processed = done.iter().any(|x| x.as_str() == Some(&repo));
                previews.push(Preview { repo, path, files: snap.files.len(), chars, est, done: processed });
            }
        }
        Ok((cycle, previews))
    }

    pub(crate) fn request(&self, env: &dyn DigestEnv, body: &Map<String, Value>) -> Res<Option<Value>> {
        if truthy(body.get("dry")) {
            let (cycle, plan) = self.plan(env)?;
            let total = round2(plan.iter().filter(|p| !p.done).map(|p| p.est).sum());
            let plan: Vec<Value> = plan.iter().map(|p| json!({"repo": p.repo, "files": p.files, "chars": p.chars, "est_usd": p.est, "done": p.done})).collect();
            return Ok(Some(json!({"ok": true, "cycle": cycle.to_string(), "plan": plan, "est_usd": total})));
        }
        if !truthy(body.get("force")) && !self.due(env.now()).0 {
            return Err(Fail::value(format!("还没到月底消化的时候（离续费日 ≤ {} 天、还剩 ≥ ${} 才跑）；要马上跑传 force", py::py_general(self.days_before), py::py_general(self.min_left))));
        }
        Ok(None)
    }

    pub fn begin(&self) -> bool {
        let mut st = self.st.lock().unwrap();
        if st.running { return false; }
        st.running = true;
        true
    }

    pub fn release(&self) {
        let mut st = self.st.lock().unwrap();
        st.running = false;
        st.step.clear();
    }

    pub(crate) fn run(&self, env: &dyn DigestEnv, why: &str) -> Res<bool> {
        if !self.begin() { return Ok(false); }
        self.run_started(env, why).map(|_| true)
    }

    pub(crate) fn run_started(&self, env: &dyn DigestEnv, why: &str) -> Res<()> {
        let result = self.run_inner(env, why);
        self.release();
        result
    }

    fn save_cycle(&self, key: &str, cycle: &Value, save: bool) -> Res<()> {
        let mut st = self.st.lock().unwrap();
        st.saved.insert(key.to_string(), cycle.clone());
        if save {
            let tmp = self.dir.join("state.json.tmp");
            py::write_atomic(&self.state_file, &tmp, &py::py_json(&json!(st.saved))).map_err(|e| py::os_fail(&e, &self.state_file))?;
        }
        Ok(())
    }

    fn run_inner(&self, env: &dyn DigestEnv, why: &str) -> Res<()> {
        let (cycle, todo) = self.plan(env)?;
        let key = cycle.to_string();
        let mut state = self.st.lock().unwrap().saved.get(&key).cloned()
            .unwrap_or_else(|| json!({"done": [], "spent_est": 0.0, "started": env.now(), "why": why}));
        self.save_cycle(&key, &state, false)?;
        for p in todo.into_iter().filter(|p| !p.done) {
            let left = py::num_or0(self.key_view().1.get("left_usd"));
            if left - p.est < self.reserve {
                state["stopped"] = json!(format!("剩 ${left:.2}，审 {} 估 ${} 后会低于留底 ${}，停了", p.repo, py::py_float(p.est), py::py_general(self.reserve)));
                break;
            }
            self.st.lock().unwrap().step = format!("审查 {}", p.repo);
            let mut snap = self.snapshot(env, &p.path)?;
            snap.files.truncate(1500);
            let user = json!({"repo": p.repo, "files": snap.files, "handoff": snap.handoff, "content": snap.content});
            let (got, meta) = match env.review(&self.conf, &user) {
                Ok(what) => what,
                Err(e) if crate::records::caught(e.split_once(": ").map_or("RuntimeError", |x| x.0)) => {
                    state["error"] = json!(py::cut(&format!("{}：{e}", p.repo), 300));
                    self.save_cycle(&key, &state, false)?;
                    if e.contains("上限") { break; }
                    continue;
                }
                Err(e) => return Err(crate::modules::fail_of(&e)),
            };
            self.write_report(cycle, env.now(), &p.repo, &got, &meta["model"])?;
            state["done"].as_array_mut().ok_or_else(|| Fail::other("AttributeError", "done 要是列表"))?.push(json!(p.repo));
            state["spent_est"] = json!(round2(py::num_or0(state.get("spent_est")) + p.est));
            state["tokens"] = json!(state["tokens"].as_i64().unwrap_or(0) + py::py_int(&meta["tokens"])?);
            self.save_cycle(&key, &state, true)?;
        }
        state["ended"] = json!(env.now());
        self.save_cycle(&key, &state, true)?;
        if !ary(&state["done"]).is_empty() {
            env.refresh_records()?;
        }
        Ok(())
    }

    fn write_report(&self, cycle: i64, now: f64, repo: &str, got: &Value, model: &Value) -> Res<()> {
        let day = py::local_time("%Y-%m-%d", now as i64);
        let mut md = format!("# 整仓审查 · {repo}（{day}，月底消化，{}）\n\n## 概况\n{}\n\n## 问题和修法\n", py_str(model), getstr(got, "summary"));
        for f in ary(&got["findings"]) {
            let sev = match f["severity"].as_str() { Some("high") => "高".into(), Some("medium") => "中".into(), Some("low") => "低".into(), _ => py_str(&f["severity"]) };
            md.push_str(&format!("- 【{sev}】{}：{}\n  - 改：{}\n", py_str(&f["where"]), py_str(&f["issue"]), py_str(&f["fix"])));
        }
        for (title, key) in [("该补的文档", "docs"), ("该补的测试", "tests")] {
            md.push_str(&format!("\n## {title}\n"));
            for x in ary(&got[key]) {
                md.push_str(&format!("- {}\n", py_str(x)));
            }
        }
        let dir = self.dir.join(py::local_time("%Y-%m-%d", cycle));
        let file: String = repo.chars().map(|c| if c.is_alphanumeric() || "_.-".contains(c) { c } else { '_' }).collect();
        let path = dir.join(format!("{file}.md"));
        py::write_atomic(&path, &dir.join(format!("{file}.md.tmp")), &md).map_err(|e| py::os_fail(&e, &path))
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Tape<'a> {
        git: &'a Value,
        mode: &'a str,
        clock: f64,
        reviews: Mutex<Vec<Value>>,
        rebuilds: Mutex<Vec<String>>,
    }

    impl DigestEnv for Tape<'_> {
        fn repos(&self) -> Res<Vec<(String, PathBuf)>> {
            Ok(["alpha", "beta", "empty"].into_iter().map(|n| (n.to_string(), PathBuf::from(n))).collect())
        }

        fn git(&self, path: &Path, args: &[&str]) -> Res<String> {
            if path == Path::new("empty") {
                return Ok(if args[0] == "ls-tree" { "100644 blob 111 10\tfavicon.ico\0".into() } else { String::new() });
            }
            let call = args.join(" ");
            Ok(self.git[&call].as_str().unwrap_or_else(|| panic!("原版没有 Git 调用 {call}")).into())
        }

        fn review(&self, conf: &Map<String, Value>, user: &Value) -> Result<(Value, Value), String> {
            assert_eq!(conf["model"], json!("cloud-max"));
            self.reviews.lock().unwrap().push(user.clone());
            if user["repo"] == json!("alpha") && self.mode != "ok" {
                return Err(if self.mode == "limit" { "RuntimeError: 已达上限".into() } else { "RuntimeError: 模拟错误".into() });
            }
            Ok((json!({"summary": "概况甲", "findings": [{"severity": "medium", "where": "src/check.py:2",
                        "issue": "问题甲", "fix": "修法甲"}], "docs": ["文档甲"], "tests": ["测试甲"]}),
                json!({"model": "cloud-max", "tokens": 220})))
        }

        fn refresh_records(&self) -> Res<()> {
            self.rebuilds.lock().unwrap().push("月底消化".into());
            Ok(())
        }

        fn now(&self) -> f64 {
            self.clock
        }
    }

    #[test]
    fn same_as_python() {
        let spec: Value = serde_json::from_str(include_str!("../tests-data/digest_cases.json")).unwrap();
        let now = spec["time"].as_f64().unwrap();
        let base = std::env::temp_dir().join(format!("bridge-digest-{}", crate::sign::hex(&crate::sign::random(8))));
        for case in ary(&spec["cases"]) {
            let scene = &case["scenario"];
            let name = scene["name"].as_str().unwrap();
            let dir = base.join(name);
            let (state, cache) = (dir.join("state"), dir.join("cache"));
            fs::create_dir_all(&cache).unwrap();
            let tape = Tape { git: &spec["git"], mode: scene["model"].as_str().unwrap(), clock: now,
                reviews: Mutex::new(vec![]), rebuilds: Mutex::new(vec![]) };
            let c = json!({"max_chars": 120, "on": false});
            let d = Digest::new(Some(&c), &state, &cache, true);
            assert_eq!(d.view(now), case["before"], "{name} 启动");
            let budget = json!({"keys": {
                "unrelated": {"groups": ["cloud-mini"], "left_usd": 900},
                "K3": {"groups": ["cloud-max"], "left_usd": scene["left"], "cycle_start": now - 27.0 * 86400.0, "cycle_end": now + 86400.0},
            }});
            fs::write(cache.join("llm-budget.json"), py::py_json(&budget)).unwrap();
            let dry = json!({"dry": true});
            assert_eq!(d.request(&tape, dry.as_object().unwrap()).unwrap().unwrap(), case["plan"], "{name} dry");
            assert!(tape.reviews.lock().unwrap().is_empty());
            let unavailable = d.request(&tape, &Map::new()).err().map(|e| e.text());
            assert_eq!(json!(unavailable), case["not_due"], "{name} 到期条件");
            assert_eq!(json!(d.run(&tape, "手动").unwrap()), case["ran"]);
            if truthy(scene.get("twice")) {
                assert!(d.run(&tape, "再次").unwrap());
            }
            assert_eq!(d.view(now), case["view"], "{name} view");
            assert_eq!(py::load_json(&d.state_file).unwrap(), case["saved"], "{name} 状态文件");
            assert_eq!(json!(*tape.reviews.lock().unwrap()), case["reviews"], "{name} 模型输入");
            assert_eq!(json!(*tape.rebuilds.lock().unwrap()), case["rebuilds"], "{name} 建库");
            let when = Digest::cycle(&budget["keys"]["K3"]);
            let day = py::local_time("%Y-%m-%d", when);
            let reports = case["reports"].as_object().unwrap();
            let dir = d.dir.join(day);
            assert_eq!(fs::read_dir(&dir).map(|rd| rd.count()).unwrap_or(0), reports.len(), "{name} 报告数");
            for (path, want) in reports {
                let (_, report) = path.split_once('/').unwrap();
                let got = fs::read_to_string(dir.join(report)).unwrap();
                assert_eq!(&got, want.as_str().unwrap(), "{name} {path}");
            }
        }
        fs::remove_dir_all(base).unwrap();
    }
}
