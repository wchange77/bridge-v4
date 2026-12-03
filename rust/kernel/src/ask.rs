//! 问舰桥（ask.py）：工具只读，每次最多六轮工具调用，第七轮请模型作答。
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::config::truthy;
use crate::llm;
use crate::py::{self, Fail, Res, py_str};

const SYSTEM: &str = "你是「舰桥」的问答助手。舰桥汇总局域网内各主机的环境、项目、存储和长任务。\n用户问现状时，先调工具拿数据再回答；只按工具给的数据说，不要编造；数字带单位；说清在哪台、哪个路径、该去舰桥哪一页做什么。\n问\"之前做到哪了、在哪、为什么这么定\"先查 records（可换几个说法多查）；问最新的外部资料、新闻、版本才用 web，答案里带来源网址。\n用中文，简短，先给结论再给依据；先看完数据再下结论，趋势按时间先后比（早的在前），结论和数据一致（降了就说降了）。拿不到数据就直说。";

fn tool(name: &str, desc: &str, props: Value, req: &[&str]) -> Value {
    json!({"type": "function", "function": {"name": name, "description": desc, "parameters": {
        "type": "object", "properties": props, "required": req, "additionalProperties": false
    }}})
}

static LOCAL_TOOLS: LazyLock<Value> = LazyLock::new(|| json!([
    tool("status", "各主机的在线状态、磁盘用量、内存和告警列表", json!({}), &[]),
    tool("space", "各台空间大头：缓存、数据集、重复、旧目录、系统占用的合计和最大的几项，最大的文件", json!({}), &[]),
    tool("history", "某台磁盘 / 内存的趋势（kit-history 每 6 小时一条）", json!({"host": {"type": "string"}, "days": {"type": "integer"}}), &["host", "days"]),
    tool("jobs", "长任务（kit-job）：各台在跑 / 排队 / 最近结束的", json!({}), &[]),
    tool("records", "工作记录库检索：公开仓的 HANDOFF、决定、agent-kit 决策、反馈、协作室结论、各机器 agent 会话摘要（每晚更新）。q 用关键词；src 可只查一类（HANDOFF / 决定 / 决策 / 反馈 / 房间 / 会话 / 审查，空 = 全部；审查 = 月底的整仓审查报告）",
         json!({"q": {"type": "string"}, "src": {"type": "string"}}), &["q"]),
]));

static CLOUD_TOOLS: LazyLock<Value> = LazyLock::new(|| {
    let mut v = LOCAL_TOOLS.clone();
    v.as_array_mut().unwrap().push(tool("web", "网页搜索（最新的外部资料、新闻、版本号）：回一段带来源的回答", json!({"q": {"type": "string"}}), &["q"]));
    v
});

pub(crate) trait AskEnv {
    fn chat(&self, c: &Map<String, Value>, msgs: &Value, tools: Option<&Value>, timeout: f64, viewer: Option<&str>) -> Result<(Value, i64), String>;
    fn web(&self, c: &Map<String, Value>, q: &str, viewer: Option<&str>) -> Result<(Value, i64), String>;
    fn data(&self, name: &str, args: &Value) -> Res<Value>;
    fn redact(&self, out: &Value, viewer: Option<&str>) -> Res<Value>;
    fn now(&self) -> f64 { crate::sign::now_f64() }
}

pub(crate) struct Ask {
    on: bool,
    cloud: Map<String, Value>,
    local: Map<String, Value>,
    audit_path: PathBuf,
    running: AtomicUsize,
}

struct Running<'a>(&'a AtomicUsize);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn strarg(v: Option<&Value>) -> String {
    v.filter(|x| truthy(Some(x))).map_or(String::new(), py_str)
}

impl Ask {
    pub fn new(c: Option<&Value>, state: &Path, hub: bool) -> Self {
        let cloud = llm::conf(c, Some("ask-sol"));
        let mut local = cloud.clone();
        local.insert("model".into(), c.and_then(|v| v.get("local_model")).cloned().unwrap_or(json!("local-qwen")));
        Self {
            on: hub || truthy(c.and_then(|v| v.get("on"))),
            cloud, local, audit_path: state.join("ask_audit.jsonl"), running: AtomicUsize::new(0),
        }
    }

    pub fn running(&self) -> usize {
        self.running.load(Ordering::Relaxed)
    }

    pub fn handle(&self, env: &dyn AskEnv, b: &Map<String, Value>, ip: &str, viewer: Option<&str>) -> Res<Value> {
        let q = strarg(b.get("q"));
        let q = py::strip(&q);
        if q.is_empty() || q.chars().count() > 1000 {
            return Err(Fail::value("问一句话（最多 1000 字）"));
        }
        if !self.on {
            return Err(Fail::value("问舰桥只在中枢那份舰桥上能用"));
        }
        let c = if b.get("local").and_then(Value::as_bool) == Some(true) { &self.local } else { &self.cloud };
        self.running.fetch_add(1, Ordering::Relaxed);
        let _running = Running(&self.running);
        self.ask(env, c, q, ip, viewer)
    }

    fn ask(&self, env: &dyn AskEnv, c: &Map<String, Value>, q: &str, ip: &str, viewer: Option<&str>) -> Res<Value> {
        let t0 = env.now();
        let local = llm::is_local(c);
        let tools = if local { &*LOCAL_TOOLS } else { &*CLOUD_TOOLS };
        let hosts = env.data("status", &json!({})).ok().and_then(|status| {
            let names: Vec<_> = status["hosts"].as_object().into_iter().flatten().map(|(h, _)| h).collect();
            env.redact(&json!(names), viewer).ok().filter(Value::is_array)
        }).unwrap_or_else(|| json!([]));
        let system = format!("{SYSTEM}\n当前可见主机（JSON 名单）：{hosts}");
        let mut msgs = json!([{"role": "system", "content": system}, {"role": "user", "content": q}]);
        let mut used = Vec::new();
        let mut tokens = 0;
        let mut answer = json!("");
        let mut error = None;
        for i in 0..7 {
            let (msg, n) = match env.chat(c, &msgs, (i < 6).then_some(tools), if local { 300.0 } else { 120.0 }, viewer) {
                Ok(v) => v,
                Err(e) => {
                    error = Some(model_error(&e, local)?);
                    break;
                }
            };
            tokens += n;
            let content = msg.get("content").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!(""));
            let Some(calls) = msg["tool_calls"].as_array().filter(|xs| !xs.is_empty()) else {
                answer = content;
                break;
            };
            let list = msgs.as_array_mut().unwrap();
            list.push(json!({"role": "assistant", "content": content, "tool_calls": calls}));
            for call in calls {
                let f = &call["function"];
                let name = f["name"].as_str().unwrap_or("");
                let out = tool_result(env, c, local, name, f.get("arguments"), viewer, &mut tokens)
                    .unwrap_or_else(|e| json!({"error": py::cut(&e.named(), 300)}));
                used.push(name.to_string());
                let id = call.get("id").filter(|x| truthy(Some(x))).cloned().unwrap_or(json!(name));
                list.push(json!({"role": "tool", "tool_call_id": id, "content": py::cut(&py::py_json(&out), 12000)}));
            }
        }
        let model = &c["model"];
        let finished = env.now();
        let secs = format!("{:.1}", env.now() - t0).parse::<f64>().unwrap_or(0.0);
        self.audit(&json!({"t": finished, "by": ip, "q": q, "model": model, "tools": used, "tokens": tokens, "secs": secs, "error": error}))?;
        if let Some(e) = error { return Err(Fail::value(e)); }
        Ok(json!({"ok": true, "answer": answer, "tools": used, "model": model, "local": local, "tokens": tokens, "secs": secs}))
    }

    fn audit(&self, rec: &Value) -> Res<()> {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(self.audit_path.parent().unwrap())?;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.audit_path)?;
            f.write_all(format!("{}\n", py::py_json(rec)).as_bytes())
        };
        write().map_err(|e| py::os_fail(&e, &self.audit_path))
    }
}

fn tool_result(env: &dyn AskEnv, c: &Map<String, Value>, local: bool, name: &str, raw: Option<&Value>, viewer: Option<&str>, tokens: &mut i64) -> Res<Value> {
    let args = match raw.filter(|v| truthy(Some(v))) {
        Some(Value::String(s)) => py::json_loads(s).map_err(|e| Fail::other("JSONDecodeError", e))?,
        Some(v) => return Err(Fail::other("TypeError", format!("the JSON object must be str, bytes or bytearray, not {}", py::py_type(v)))),
        None => json!({}),
    };
    let out = if name == "web" && !local {
        if !args.is_object() {
            return Err(Fail::other("AttributeError", format!("'{}' object has no attribute 'get'", py::py_type(&args))));
        }
        let q = py::cut(&strarg(args.get("q")), 500);
        let (v, n) = env.web(c, &q, viewer).map_err(|e| crate::modules::fail_of(&e))?;
        *tokens += n;
        v
    } else if LOCAL_TOOLS.as_array().unwrap().iter().any(|t| t["function"]["name"].as_str() == Some(name)) {
        env.data(name, &args)?
    } else {
        json!({"error": format!("没有工具 {name}")})
    };
    env.redact(&out, viewer)
}

fn model_error(e: &str, local: bool) -> Res<String> {
    let (kind, text) = e.split_once(": ").unwrap_or(("RuntimeError", e));
    let os = matches!(kind, "OSError" | "TimeoutError" | "URLError" | "HTTPError" | "ConnectionError" |
        "ConnectionRefusedError" | "ConnectionResetError" | "FileNotFoundError" | "PermissionError");
    if !os && !matches!(kind, "RuntimeError" | "LookupError" | "KeyError" | "IndexError") {
        return Err(crate::modules::fail_of(e));
    }
    let msg = py::cut(e, 300);
    Ok(if local {
        format!("本机大模型这会儿起不来（可能显卡被训练占着，或冷启动还没完）。可以稍后再问，或不勾「本地模型」用云端。原因：{msg}")
    } else if os || text.to_lowercase().contains("connect") {
        format!("云端模型这会儿连不上。可以稍后再问。原因：{msg}")
    } else {
        msg
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct Tape<'a> {
        name: &'a str,
        hosts: &'a Value,
        rounds: Cell<usize>,
        calls: RefCell<Vec<Value>>,
        reads: RefCell<Vec<Value>>,
    }

    fn tc(name: &str, args: &str, id: &str) -> Value {
        json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})
    }

    impl AskEnv for Tape<'_> {
        fn chat(&self, c: &Map<String, Value>, msgs: &Value, tools: Option<&Value>, timeout: f64, viewer: Option<&str>) -> Result<(Value, i64), String> {
            let names = tools.map(|v| v.as_array().unwrap().iter().map(|t| &t["function"]["name"]).collect::<Vec<_>>());
            self.calls.borrow_mut().push(json!(["chat", c["model"], msgs, names, timeout as i64, "问舰桥", viewer]));
            let round = self.rounds.get() + 1;
            self.rounds.set(round);
            match (self.name, round) {
                ("error-local", _) => Err("LookupError: 模拟没有 key".into()),
                ("error-cloud", _) => Err("OSError: 模拟连接".into()),
                ("cloud", 1) => Ok((json!({"tool_calls": [tc("status", "", "a"), tc("web", r#"{"q":"hi"}"#, "b"),
                    tc("unknown", "{}", ""), tc("records", "[]", ""), tc("space", "{", "")]}), 2)),
                ("local", 1) => Ok((json!({"tool_calls": [tc("web", "{}", ""), tc("status", "{}", "")]}), 2)),
                ("max", n) if n <= 6 => Ok((json!({"content": "还要看看", "tool_calls": [tc("status", "{}", "")]}), 1)),
                _ => Ok((json!({"content": "完成"}), 3)),
            }
        }
        fn web(&self, c: &Map<String, Value>, q: &str, viewer: Option<&str>) -> Result<(Value, i64), String> {
            self.calls.borrow_mut().push(json!(["web", c["model"], q, "问舰桥", viewer]));
            Ok((json!({"answer": "网页", "sources": [{"url": "https://example.invalid/"}]}), 5))
        }
        fn data(&self, name: &str, args: &Value) -> Res<Value> {
            if name == "status" && self.rounds.get() == 0 {
                if self.name == "error-local" { return Err(Fail::value("模拟状态不可用")); }
                return Ok(json!({"hosts": self.hosts}));
            }
            self.reads.borrow_mut().push(json!([name, args]));
            if name == "records" { return Err(Fail::value("模拟读出错")); }
            if name == "status" { return Ok(json!({"echo": "zzz私有段"})); }
            panic!("不该读取 {name}");
        }
        fn redact(&self, out: &Value, viewer: Option<&str>) -> Res<Value> {
            assert_eq!(viewer, Some("ops"));
            if let Some(names) = out.as_array() {
                return Ok(json!(names.iter().filter(|h| *h != "sealed-box").collect::<Vec<_>>()));
            }
            Ok(if out.get("echo").is_some() { json!({"echo": "zzz[redacted]"}) } else { out.clone() })
        }
        fn now(&self) -> f64 { 1700000123.25 }
    }

    #[test]
    fn same_as_python() {
        let base = std::env::temp_dir().join(format!("bridge-ask-{}", crate::sign::hex(&crate::sign::random(8))));
        let cfg = json!({"api_base": "http://127.0.0.1:12345/v1"});
        for line in include_str!("../tests-data/ask_cases.jsonl").lines() {
            let s: Value = serde_json::from_str(line).unwrap();
            let name = s["case"].as_str().unwrap();
            let path = base.join(name);
            let a = Ask::new(Some(&cfg), &path, truthy(s.get("on")));
            let tape = Tape { name, hosts: &s["hosts"], rounds: Cell::default(), calls: RefCell::default(), reads: RefCell::default() };
            let got = a.handle(&tape, s["body"].as_object().unwrap(), "192.0.2.3", Some("ops"))
                .unwrap_or_else(|e| json!({"error": e.text()}));
            assert_eq!(got, s["result"], "{name} result");
            assert_eq!(py::load_json(&a.audit_path).unwrap_or(Value::Null), s["audit"], "{name} audit");
            assert_eq!(json!(tape.calls.into_inner()), s["calls"], "{name} calls");
            assert_eq!(json!(tape.reads.into_inner()), s["reads"], "{name} reads");
            assert_eq!(a.running(), 0);
        }
        std::fs::remove_dir_all(base).unwrap();
    }
}
