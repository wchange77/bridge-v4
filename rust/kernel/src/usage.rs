//! 办公室用量（usage.py 的 Rust 版，阶段 6 后半第 1 个，rust/PHASE6B.md）：整个办公室的 tokens 用量和速度。
//! 数据都是各处算好的数字（kit_cache 下 kit-speed-scan/<机器>.json、agent-speed/<名字>.json、litellm-usage.jsonl、llm-budget.json），没有对话内容。
//! 数字照 Python 的规矩加（整数加整数还是整数，碰到小数就是小数），排序照 sorted 的稳定排序，算一次留 30 秒。

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::config::Config;
use crate::py::{self, Fail, Res, py_str};

const NOTE: &str = "各台会话日志 + 沙箱推上来的 + 统一入口；协作室的调用已经在各台日志里，不另加。key 只出名字。";

fn agent_name(a: &str) -> String {
    match a {
        "codex" => "codex",
        "codex-api" => "codex（API key）",
        "claude" => "claude",
        "zcode" => "GLM（zcode）",
        "dsh" => "DeepSeek（dsh）",
        "litellm" => "统一入口（LiteLLM）",
        other => other,
    }
    .to_string()
}

/// Python 的数：整数和小数分开，加起来照 Python（int + int = int，有小数就是 float）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum N {
    I(i64),
    F(f64),
}

impl N {
    fn of(v: &Value) -> Res<N> {
        match v {
            Value::Number(n) => Ok(n.as_i64().map_or_else(|| N::F(n.as_f64().unwrap_or(0.0)), N::I)),
            Value::Bool(b) => Ok(N::I(*b as i64)),
            Value::Null => Err(Fail::other("TypeError", "unsupported operand type(s) for +=: 'int' and 'NoneType'")),
            _ => Err(Fail::other("TypeError", format!("unsupported operand type(s) for +=: 'int' and '{}'", py::py_type(v)))),
        }
    }
    fn add(self, o: N) -> N {
        match (self, o) {
            (N::I(a), N::I(b)) => N::I(a + b),
            (a, b) => N::F(a.f() + b.f()),
        }
    }
    pub fn f(self) -> f64 {
        match self {
            N::I(a) => a as f64,
            N::F(a) => a,
        }
    }
    fn json(self) -> Value {
        match self {
            N::I(a) => json!(a),
            N::F(a) => json!(a),
        }
    }
    fn truthy(self) -> bool {
        self.f() != 0.0
    }
}

/// round(x, 1)
fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

/// 一行：(机器, agent, 模型, key 名字, 这一小时开始的时刻, 请求, 输入, 输出, 响应秒, 首字秒和, 首字次数)
#[derive(Clone, Debug)]
pub struct Row {
    pub mach: String,
    pub agent: String,
    pub model: String,
    pub key: String,
    /// 原样留着：原版只在这一行落进某一段（或近 7 天）时才拿它算，坏的旧数不出错
    pub t: Value,
    pub v: [Value; 6],
}

/// datetime.strptime(hk, "%Y-%m-%dT%H")（UTC）的时间戳；格式不对、日期不存在回 None（原版的 ValueError → 跳过）
pub fn hour_key(hk: &str) -> Option<f64> {
    let (date, h) = hk.split_once('T')?;
    let mut it = date.splitn(3, '-');
    let (y, m, d) = (it.next()?, it.next()?, it.next()?);
    let num = |s: &str, lo: usize, hi: usize| (lo..=hi).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !(num(y, 4, 4) && num(m, 1, 2) && num(d, 1, 2) && num(h, 1, 2)) {
        return None;
    }
    let (y, m, d, h): (i64, i64, i64, i64) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?, h.parse().ok()?);
    if !(1..=12).contains(&m) || h > 23 || y < 1 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mdays = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(m - 1) as usize];
    if d < 1 || d > mdays {
        return None;
    }
    // days_from_civil
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = if yy >= 0 { yy } else { yy - 399 } / 400;
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86400 + h * 3600) as f64)
}

/// 本地时间的今天 0 点、本周一 0 点、本月 1 号 0 点（datetime.now() 那几步 .timestamp()）
pub fn starts(now: f64) -> [(&'static str, f64); 3] {
    let t = now.floor() as i64;
    let tm = crate::platform::local_tm(t);
    let at = |mday: i32| crate::platform::local_day_start(t, Some(mday)) as f64;
    let weekday = (tm.wday + 6) % 7;   // 周一 = 0
    [("today", at(tm.mday)), ("week", at(tm.mday - weekday)), ("month", at(1))]
}

pub struct Usage {
    pub cache: PathBuf,
    keys: Map<String, Value>,
    gateway: String,
    /// (算的时刻, 结果)：30 秒内再要就回这一份（导出总览要的额度也读这里，不另算）
    pub memo: Mutex<(f64, Option<Value>)>,
}

/// glob.glob(dir/*.json)：目录里的顺序（和 os.scandir 一样），不排序
fn jsons(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    rd.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".json") && !n.starts_with('.'))).collect()
}

fn stem(p: &Path) -> String {
    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    n[..n.len() - 5].to_string()
}

impl Usage {
    pub fn new(cfg: &Config) -> Usage {
        let cache = PathBuf::from(crate::config::expanduser(cfg.str("kit_cache").unwrap_or("~/.cache/kit-status")));
        let keys = cfg.get("usage_codex_keys").and_then(Value::as_object).cloned().unwrap_or_default();
        let hub = cfg.hub();
        let machine = cfg.str("machine").filter(|name| !name.is_empty());
        let name = hub.get("name").and_then(Value::as_str).filter(|name| !name.is_empty());
        let gateway = if crate::config::truthy(hub.get("local")) { machine.or(name) } else { name };
        Usage { cache, keys, gateway: gateway.unwrap_or("gateway").into(), memo: Mutex::new((0.0, None)) }
    }

    pub fn rows(&self) -> Res<Vec<Row>> {
        let mut out = vec![];
        let mut files: Vec<(Option<String>, PathBuf)> = jsons(&self.cache.join("kit-speed-scan")).into_iter().map(|f| (Some(stem(&f)), f)).collect();
        files.extend(jsons(&self.cache.join("agent-speed")).into_iter().map(|f| (None, f)));
        for (host, f) in files {
            let Some(j) = std::fs::read_to_string(&f).ok().and_then(|t| py::json_loads(&t).ok()) else { continue };
            let get = |v: &Value, k: &str| v.as_object().and_then(|m| m.get(k)).cloned();
            if !j.is_object() {
                return Err(Fail::other("AttributeError", format!("'{}' object has no attribute 'get'", py::py_type(&j))));
            }
            let mach = host.unwrap_or_else(|| get(&j, "label").filter(|v| crate::config::truthy(Some(v))).map(|v| py_str(&v)).unwrap_or_else(|| stem(&f)));
            let agents = get(&j, "agents").filter(|v| crate::config::truthy(Some(v))).unwrap_or(json!({}));
            for (agent, ms) in py::as_dict(&agents, "items")? {
                let key = if agent == "codex-api" {
                    self.keys.get(&mach).and_then(Value::as_str).unwrap_or("")
                } else {
                    ""
                };
                let ms = if crate::config::truthy(Some(ms)) { ms.clone() } else { json!({}) };
                for (model, x) in py::as_dict(&ms, "items")? {
                    let hours = py::as_dict(x, "get")?.get("hours").filter(|v| crate::config::truthy(Some(v))).cloned().unwrap_or(json!({}));
                    for (hk, v) in py::as_dict(&hours, "items")? {
                        let mut v: Vec<Value> = v.as_array().cloned().ok_or_else(|| Fail::other("TypeError", "object of type has no len()"))?;
                        if v.len() < 6 {   // 旧格式（没有输入 tokens）
                            if v.is_empty() {
                                return Err(Fail::other("IndexError", "list index out of range"));
                            }
                            v.insert(1, json!(0));
                        }
                        let Some(t) = hour_key(hk) else { continue };
                        if v.len() < 6 {
                            return Err(Fail::value(format!("not enough values to unpack (expected 11, got {})", 5 + v.len())));
                        }
                        let v: [Value; 6] = std::array::from_fn(|i| v[i].clone());
                        out.push(Row { mach: mach.clone(), agent: agent.clone(), model: model.clone(), key: key.into(), t: json!(t), v });
                    }
                }
            }
        }
        if let Ok(text) = std::fs::read(self.cache.join("litellm-usage.jsonl")) {
            let text = String::from_utf8_lossy(&text);
            for line in text.split_inclusive('\n') {
                let Ok(d) = py::json_loads(line) else { continue };
                let Some(m) = d.as_object() else { return Err(Fail::other("AttributeError", "object has no attribute 'get'")) };
                if m.get("ok") == Some(&json!(false)) {
                    continue;
                }
                let s = |k: &str| m.get(k).filter(|v| crate::config::truthy(Some(v))).map(py_str);
                let or0 = |k: &str| m.get(k).filter(|v| crate::config::truthy(Some(v))).cloned().unwrap_or(json!(0));
                out.push(Row { mach: self.gateway.clone(), agent: "litellm".into(), model: s("group").or_else(|| s("model")).unwrap_or_else(|| "?".into()), key: s("key").unwrap_or_default(),
                               t: or0("t"), v: [json!(1), or0("in"), or0("out"), or0("secs"), or0("ttft"),
                                                json!(if m.get("ttft").is_some_and(|v| crate::config::truthy(Some(v))) { 1 } else { 0 })] });
            }
        }
        Ok(out)
    }

    /// GET /api/usage 的用量那一半（原版 Usage.view；server.py 再并上月底消化的 view）
    pub fn view(&self) -> Res<Value> {
        let now = crate::sign::now_f64();
        {
            let m = self.memo.lock().unwrap();
            if now - m.0 < 30.0 && m.1.as_ref().is_some_and(|v| crate::config::truthy(Some(v))) {
                return Ok(m.1.clone().unwrap());
            }
        }
        let res = self.compute(now, &starts(now))?;
        *self.memo.lock().unwrap() = (crate::sign::now_f64(), Some(res.clone()));
        Ok(res)
    }

    /// 算一份（now、各段从几点起由调用方给：测试里换成录下的）
    pub fn compute(&self, now: f64, starts: &[(&str, f64)]) -> Res<Value> {
        type Acc = Vec<(String, [N; 3])>;
        struct Per {
            req: N,
            inp: N,
            out: N,
            by: [Acc; 4],
        }
        let mut per: Vec<(String, Per)> = starts.iter().map(|(p, _)| (p.to_string(), Per { req: N::I(0), inp: N::I(0), out: N::I(0), by: Default::default() })).collect();
        let cut = now - 7.0 * 86400.0;
        let mut sp: Vec<((String, String, String), [N; 5])> = vec![];
        let num = |v: &Value| -> Res<f64> { v.as_f64().ok_or_else(|| Fail::other("TypeError", format!("'<' not supported between instances of '{}' and 'float'", py::py_type(v)))) };
        for r in self.rows()? {
            let t = num(&r.t)?;
            for (i, (_, s0)) in starts.iter().enumerate() {
                if t < *s0 {
                    continue;
                }
                let (n, tin, tout) = (N::of(&r.v[0])?, N::of(&r.v[1])?, N::of(&r.v[2])?);
                let x = &mut per[i].1;
                (x.req, x.inp, x.out) = (x.req.add(n), x.inp.add(tin), x.out.add(tout));
                let names = [r.mach.clone(), format!("{}·{}", r.mach, agent_name(&r.agent)), r.model.clone(), r.key.clone()];
                for (k, name) in names.into_iter().enumerate() {
                    if k == 3 && name.is_empty() {
                        continue;
                    }
                    let acc = &mut x.by[k];
                    let y = match acc.iter_mut().position(|(nm, _)| *nm == name) {
                        Some(j) => &mut acc[j].1,
                        None => {
                            acc.push((name, [N::I(0); 3]));
                            &mut acc.last_mut().unwrap().1
                        }
                    };
                    *y = [y[0].add(n), y[1].add(tin), y[2].add(tout)];
                }
            }
            if t >= cut {
                let (n, tout, secs, tts, ttn) = (N::of(&r.v[0])?, N::of(&r.v[2])?, N::of(&r.v[3])?, N::of(&r.v[4])?, N::of(&r.v[5])?);
                let k = (r.mach.clone(), r.agent.clone(), r.model.clone());
                let y = match sp.iter_mut().position(|(x, _)| *x == k) {
                    Some(j) => &mut sp[j].1,
                    None => {
                        sp.push((k, [N::I(0), N::I(0), N::F(0.0), N::F(0.0), N::I(0)]));
                        &mut sp.last_mut().unwrap().1
                    }
                };
                *y = [y[0].add(n), y[1].add(tout), y[2].add(secs), y[3].add(tts), y[4].add(ttn)];
            }
        }
        let mut periods = Map::new();
        for (p, x) in per {
            let mut m = Map::new();
            m.insert("requests".into(), x.req.json());
            m.insert("input".into(), x.inp.json());
            m.insert("output".into(), x.out.json());
            for (k, mut acc) in ["by_machine", "by_agent", "by_model", "by_key"].into_iter().zip(x.by) {
                acc.sort_by(|a, b| { let s = |v: &[N; 3]| -(v[1].add(v[2]).f()); s(&a.1).partial_cmp(&s(&b.1)).unwrap_or(std::cmp::Ordering::Equal) });
                m.insert(k.into(), Value::Array(acc.into_iter().map(|(n, v)| json!({"name": n, "requests": v[0].json(), "input": v[1].json(), "output": v[2].json()})).collect()));
            }
            periods.insert(p, Value::Object(m));
        }
        let mut speeds: Vec<(String, String, N, Value)> = sp.into_iter().filter(|(_, v)| v[1].truthy()).map(|((m, a, md), v)| {
            let tps = if v[2].f() > 0.0 { json!(round1(v[1].f() / v[2].f())) } else { Value::Null };
            let ttft = if v[4].truthy() { json!(round1(v[3].f() / v[4].f())) } else { Value::Null };
            let an = agent_name(&a);
            (m.clone(), an.clone(), v[0], json!({"machine": m, "agent": an, "model": md, "requests": v[0].json(), "output": v[1].json(), "tps": tps, "ttft": ttft}))
        }).collect();
        speeds.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then((-a.2.f()).partial_cmp(&-b.2.f()).unwrap_or(std::cmp::Ordering::Equal)));
        let mut upd = Map::new();
        for sub in ["kit-speed-scan", "agent-speed"] {
            for f in jsons(&self.cache.join(sub)) {
                if let Some(t) = py::mtime(&f) {
                    upd.insert(stem(&f), json!(t));
                }
            }
        }
        let budget = std::fs::read_to_string(self.cache.join("llm-budget.json")).ok().and_then(|t| py::json_loads(&t).ok()).unwrap_or(Value::Null);
        Ok(json!({"ok": true, "at": crate::sign::now_f64(), "periods": periods, "speeds": speeds.into_iter().map(|x| x.3).collect::<Vec<_>>(),
                  "updated": upd, "budget": budget, "note": NOTE}))
    }

    /// 导出总览要的额度（server.py mcp_room_overview：(USAGE.memo[1] or {}).get("budget") 的 keys；只看手上那份，不去算）
    pub fn memo_keys(&self) -> Value {
        let m = self.memo.lock().unwrap();
        let budget = m.1.as_ref().and_then(|v| v.get("budget")).cloned().unwrap_or(Value::Null);
        if budget.is_object() { budget.get("keys").cloned().unwrap_or(Value::Null) } else { Value::Null }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests-data/usage_cases.json 是 usage_cases.py 在原版上跑的（kit_cache 的文件、now、各段的起点都录在里面）
    #[test]
    fn same_as_python() {
        let case: Value = serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/usage_cases.json")).expect("先跑 tests-data/usage_cases.py")).unwrap();
        let tmp = std::env::temp_dir().join(format!("usage-rs-{}", crate::sign::hex(&crate::sign::random(4))));
        for c in case["cases"].as_array().unwrap() {
            let _ = std::fs::remove_dir_all(&tmp);
            for (rel, body) in c["files"].as_object().unwrap() {
                let p = tmp.join(rel);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, py_str(body)).unwrap();
            }
            let mut raw = Map::new();
            raw.insert("kit_cache".into(), json!(tmp.to_string_lossy()));
            if let Some(k) = c.get("keys") {
                raw.insert("usage_codex_keys".into(), k.clone());
            }
            if let Some(hub) = c.get("hub") {
                raw.insert("hub".into(), hub.clone());
            }
            let u = Usage::new(&Config { raw, app: tmp.clone() });
            let st: Vec<(&str, f64)> = ["today", "week", "month"].iter().map(|p| (*p, c["starts"][p].as_f64().unwrap())).collect();
            let got = u.compute(c["now"].as_f64().unwrap(), &st);
            let want = &c["want"];
            match got {
                Ok(mut g) => {
                    g["at"] = json!("T");
                    let mut names: Vec<&String> = g["updated"].as_object().unwrap().keys().collect();
                    names.sort();
                    g["updated"] = json!(names);
                    assert_eq!(py::py_json(&g), py::py_json(want), "{}", c["name"]);
                }
                Err(e) => assert_eq!(json!(e.named().split(':').next().unwrap()), want["error"], "{}", c["name"]),
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
        // 本地时间的各段起点：录的时候这台机器的时区和现在一样才比（容器、ubuntu 各自录各自比）
        let tz = std::process::Command::new("date").arg("+%Z%z").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        if case["tz"] == json!(tz) {
            for s in case["starts"].as_array().unwrap() {
                let got: Map<String, Value> = starts(s["now"].as_f64().unwrap()).iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                assert_eq!(Value::Object(got), s["want"], "now={}", s["now"]);
            }
        }
        for (hk, want) in case["hours"].as_object().unwrap() {
            assert_eq!(hour_key(hk).map_or(Value::Null, |t| json!(t)), *want, "{hk}");
        }
    }
}
