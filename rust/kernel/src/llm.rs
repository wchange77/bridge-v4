//! 舰桥调模型的一处（llm.py 的 Rust 版）：配置（`conf`）、key（`key`）、发出去前打码、结构化输出（`json_call`）、对话一次（`chat`）、
//! 网页搜索（`web`）、记用量账（state/llm_usage.jsonl，原版也往这份追加；读的一半在 remote.rs）。
//! 后台默认走本机统一入口。HTTPS 出口使用内核的 TLS 传输。
//! 出错照原版回「类名: 说明」：没 key LookupError、HTTP 出错 RuntimeError、回的不是 JSON JSONDecodeError、连不上 URLError / TimeoutError。

#![allow(dead_code)]   // 整簇切换时接上

use std::io::Write;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use fancy_regex::Regex;
use serde_json::{Map, Value, json};

use crate::config::truthy;
use crate::py::{self, py_str};

pub const OPENAI: &str = "https://api.openai.com/v1";

static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^```(?:json)?\s*|\s*```$").unwrap());
static LOCK: Mutex<()> = Mutex::new(());

/// 后台配置的缺省：统一入口的 cloud-mini
pub fn background() -> Map<String, Value> {
    json!({"api": "chat", "api_base": "http://127.0.0.1:4000/v1", "key_file": "~/.config/agent-kit/llm.env", "key_var": "LITELLM_KEY", "model": "cloud-mini"})
        .as_object().unwrap().clone()
}

/// conf(c, model)：缺省是后台那份；model 是这个用途的默认别名；config 那一节写了的照用
pub fn conf(c: Option<&Value>, model: Option<&str>) -> Map<String, Value> {
    let mut d = background();
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        d.insert("model".into(), json!(m));
    }
    if let Some(c) = c.and_then(Value::as_object) {
        for (k, v) in c {
            if ["api", "api_base", "key_file", "key_var", "model", "effort"].contains(&k.as_str()) {
                d.insert(k.clone(), v.clone());
            }
        }
    }
    d
}

/// 发出去前的打码（VIS.scrub(x, viewer)、RESTRICT.mask(x)）：没接上的就不打
pub trait Scrub: Sync {
    fn scrub(&self, text: &str, viewer: Option<&str>) -> Option<String>;
    fn mask(&self, text: &str) -> Option<String>;
}

/// 什么都不打（VIS、RESTRICT 都没接上）
pub struct NoScrub;
impl Scrub for NoScrub {
    fn scrub(&self, _: &str, _: Option<&str>) -> Option<String> {
        None
    }
    fn mask(&self, _: &str) -> Option<String> {
        None
    }
}

/// 一个模型出口：打码的规矩、用量账、环境变量（测试换掉）
pub struct Llm<'a> {
    pub scrub: &'a dyn Scrub,
    /// 用量账（原版 USAGE；空就不记）
    pub usage: Option<PathBuf>,
    /// 读环境变量（std::env::var）
    pub env: &'a (dyn Fn(&str) -> Option<String> + Sync),
}

fn s(c: &Map<String, Value>, k: &str) -> String {
    c.get(k).filter(|v| truthy(Some(v))).map_or_else(String::new, py_str)
}

/// int(x or 0)
fn int0(v: Option<&Value>) -> i64 {
    match v.filter(|v| truthy(Some(v))) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::String(t)) => py::strip(t).parse().unwrap_or(0),
        _ => 0,
    }
}

impl Llm<'_> {
    /// key(c)：环境变量 key_var 优先，再看 key_file 里 VAR= 那一行
    pub fn key(&self, c: &Map<String, Value>) -> String {
        let var = { let v = s(c, "key_var"); if v.is_empty() { "OPENAI_API_KEY".to_string() } else { v } };
        if let Some(k) = (self.env)(&var).filter(|k| !k.is_empty()) {
            return k;
        }
        let file = { let f = s(c, "key_file"); if f.is_empty() { "~/.config/agent-kit/openai.env".to_string() } else { f } };
        let Ok(text) = py::read_text(&crate::config::expanduser(&file), None) else { return String::new() };
        let pre = format!("{var}=");
        for l in text.split_inclusive('\n') {
            if let Some(rest) = l.strip_prefix(&pre) {
                return py::strip(rest).trim_matches('"').to_string();
            }
        }
        String::new()
    }

    fn scrub_str(&self, x: &str, viewer: Option<&str>) -> String {
        let x = self.scrub.scrub(x, viewer).unwrap_or_else(|| x.to_string());
        self.scrub.mask(&x).unwrap_or(x)
    }

    /// _scrub_obj：字符串（含字典的键）都过一遍
    pub fn scrub_obj(&self, x: &Value, viewer: Option<&str>) -> Value {
        match x {
            Value::String(t) => json!(self.scrub_str(t, viewer)),
            Value::Array(a) => Value::Array(a.iter().map(|v| self.scrub_obj(v, viewer)).collect()),
            Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (self.scrub_str(k, viewer), self.scrub_obj(v, viewer))).collect()),
            o => o.clone(),
        }
    }

    /// POST 一次、回 JSON
    pub fn post(&self, c: &Map<String, Value>, path: &str, body: &Value, timeout: f64, viewer: Option<&str>) -> Result<Value, String> {
        let k = self.key(c);
        if k.is_empty() {
            let file = { let f = s(c, "key_file"); if f.is_empty() { "~/.config/agent-kit/openai.env".to_string() } else { f } };
            let var = { let v = s(c, "key_var"); if v.is_empty() { "OPENAI_API_KEY".to_string() } else { v } };
            return Err(format!("LookupError: 没有 key（{file} 的 {var}）"));
        }
        let mut data = py::py_json(&self.scrub_obj(body, viewer));
        if let Some(x) = self.scrub.scrub(&data, viewer) {   // 兜底：非字符串键转出的残余
            data = x;
        }
        if let Some(x) = self.scrub.mask(&data) {
            data = x;
        }
        let base = { let b = s(c, "api_base"); if b.is_empty() { OPENAI.to_string() } else { b } };
        let url = format!("{}{path}", base.trim_end_matches('/'));
        let (status, raw) = http_post(&url, data.as_bytes(), &k, timeout)?;
        if !(200..300).contains(&status) {
            let cut = &raw[..raw.len().min(300)];
            return Err(format!("RuntimeError: HTTP {status}：{}", String::from_utf8_lossy(cut)));
        }
        py::json_loads(&String::from_utf8_lossy(&raw)).map_err(|e| format!("JSONDecodeError: {e}"))
    }

    /// 记一行用量（带 who 才记）
    pub fn record(&self, who: &str, model: &Value, tokens: i64) {
        let Some(p) = self.usage.as_ref().filter(|_| !who.is_empty()) else { return };
        let _g = LOCK.lock().unwrap();
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", py::py_json(&json!({"t": crate::sign::now_f64(), "who": who, "model": model, "tokens": tokens})));
        }
    }

    /// 结构化输出：回 (对象, {model, tokens})。tools 是 Responses API 的内置工具（只在 api 是 responses 时带上）
    #[allow(clippy::too_many_arguments)]
    pub fn json_call(&self, c: &Map<String, Value>, system: &str, user: &Value, schema: &Value, name: &str, timeout: f64, who: &str, viewer: Option<&str>,
                     tools: Option<&Value>) -> Result<(Value, Value), String> {
        let model = { let m = s(c, "model"); if m.is_empty() { "gpt-5.4-mini".to_string() } else { m } };
        let content = match user { Value::String(t) => self.scrub_str(t, viewer), u => py::py_json(&self.scrub_obj(u, viewer)) };
        let msgs = json!([{"role": "system", "content": system}, {"role": "user", "content": content}]);
        let (d, txt, tokens) = if c.get("api") == Some(&json!("chat")) {
            let mut body = json!({"model": model, "messages": msgs, "response_format": {"type": "json_schema", "json_schema": {"name": name, "schema": schema, "strict": true}}});
            extra(c, &mut body);
            let d = self.post(c, "/chat/completions", &body, timeout, viewer)?;
            let txt = first_message(&d).get("content").filter(|v| truthy(Some(v))).map_or_else(String::new, py_str);
            let u = d.get("usage").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
            let t = int0(u.get("prompt_tokens")) + int0(u.get("completion_tokens"));
            (d, txt, t)
        } else {
            let mut req = json!({"model": model, "store": false, "input": msgs, "text": {"format": {"type": "json_schema", "name": name, "schema": schema, "strict": true}}});
            let effort = c.get("effort").cloned().unwrap_or(json!("low"));
            if truthy(Some(&effort)) {
                req["reasoning"] = json!({"effort": effort});
            }
            if let Some(t) = tools.filter(|t| truthy(Some(t))) {
                req["tools"] = t.clone();
            }
            let d = self.post(c, "/responses", &req, timeout, viewer)?;
            let txt: String = output_texts(&d).iter().map(|x| x.get("text").map_or_else(String::new, py_str)).collect();
            let u = d.get("usage").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
            let t = int0(u.get("input_tokens")) + int0(u.get("output_tokens"));
            (d, txt, t)
        };
        let txt = FENCE.replace_all(py::strip(&txt), "").into_owned();   // 有的本机模型会包一层代码块
        let used = d.get("model").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!(model));
        self.record(who, &used, tokens);
        let got = py::json_loads(&txt).map_err(|e| format!("JSONDecodeError: {e}"))?;
        Ok((got, json!({"model": used, "tokens": tokens})))
    }

    /// /chat/completions 一次（问舰桥的工具循环用）：回 (message, tokens)
    pub fn chat(&self, c: &Map<String, Value>, messages: &Value, tools: Option<&Value>, timeout: f64, who: &str, viewer: Option<&str>) -> Result<(Value, i64), String> {
        let model = { let m = s(c, "model"); if m.is_empty() { "cloud-mini".to_string() } else { m } };
        let mut body = json!({"model": model, "messages": messages});
        extra(c, &mut body);
        if let Some(t) = tools.filter(|t| truthy(Some(t))) {
            body["tools"] = t.clone();
        }
        let d = self.post(c, "/chat/completions", &body, timeout, viewer)?;
        let u = d.get("usage").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
        let n = int0(u.get("prompt_tokens")) + int0(u.get("completion_tokens"));
        self.record(who, &d.get("model").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!(model)), n);
        Ok((first_message(&d), n))
    }

    /// 网页搜索一次（Responses API 的 web_search）：回 ({answer, sources: [{title, url}]}, tokens)
    pub fn web(&self, c: &Map<String, Value>, q: &str, timeout: f64, who: &str, viewer: Option<&str>) -> Result<(Value, i64), String> {
        let model = { let m = s(c, "model"); if m.is_empty() { "cloud-mini".to_string() } else { m } };
        let d = self.post(c, "/responses", &json!({"model": model, "input": q, "tools": [{"type": "web_search"}], "store": false}), timeout, viewer)?;
        let msg = output_texts(&d);
        let mut src: Vec<(Value, Value)> = vec![];
        for x in &msg {
            for a in x.get("annotations").filter(|v| truthy(Some(v))).and_then(Value::as_array).cloned().unwrap_or_default() {
                if a.get("type") == Some(&json!("url_citation")) && truthy(a.get("url")) {
                    let t = a.get("title").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!(""));
                    match src.iter_mut().find(|(u, _)| Some(u) == a.get("url")) { Some(e) => e.1 = t, None => src.push((a["url"].clone(), t)) }
                }
            }
        }
        let u = d.get("usage").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
        let n = int0(u.get("input_tokens")) + int0(u.get("output_tokens"));
        self.record(who, &d.get("model").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!(model)), n);
        let answer: String = msg.iter().map(|x| x.get("text").map_or_else(String::new, py_str)).collect();
        Ok((json!({"answer": answer, "sources": src.into_iter().take(8).map(|(url, t)| json!({"title": t, "url": url})).collect::<Vec<_>>()}), n))
    }
}

/// 本机模型（local-*）默认先思考：这里关掉
fn extra(c: &Map<String, Value>, body: &mut Value) {
    if s(c, "model").starts_with("local-") {
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
}

/// (d.get("choices") or [{}])[0].get("message") or {}
fn first_message(d: &Value) -> Value {
    d.get("choices").filter(|v| truthy(Some(v))).and_then(|c| c.get(0)).and_then(|m| m.get("message")).filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}))
}

/// Responses API 回的 output 里 message 的 output_text 那几段
fn output_texts(d: &Value) -> Vec<Value> {
    let mut out = vec![];
    for o in d.get("output").filter(|v| truthy(Some(v))).and_then(Value::as_array).cloned().unwrap_or_default() {
        if o.get("type") != Some(&json!("message")) {
            continue;
        }
        for x in o.get("content").filter(|v| truthy(Some(v))).and_then(Value::as_array).cloned().unwrap_or_default() {
            if x.get("type") == Some(&json!("output_text")) {
                out.push(x);
            }
        }
    }
    out
}

/// 统一入口在本机（不走代理）
pub fn local_base(c: &Map<String, Value>) -> bool {
    let base = { let b = s(c, "api_base"); if b.is_empty() { OPENAI.to_string() } else { b } };
    matches!(host_of(&base).as_deref(), Some("127.0.0.1" | "localhost" | "::1"))
}

/// 本机模型：统一入口在本机、模型名 local-*（项目内容只能给它）
pub fn is_local(c: &Map<String, Value>) -> bool {
    local_base(c) && s(c, "model").starts_with("local-")
}

/// urlparse(url).hostname（小写、去掉方括号和端口）
fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit_once('@').map_or(auth, |x| x.1);
    let h = if let Some(r) = auth.strip_prefix('[') { r.split(']').next().unwrap_or("") } else { auth.split(':').next().unwrap_or("") };
    (!h.is_empty()).then(|| h.to_lowercase())
}

/// 模型出口的一次 POST：回 (状态码, 正文)
fn http_post(url: &str, body: &[u8], key: &str, timeout: f64) -> Result<(u16, Vec<u8>), String> {
    let headers = [("Content-Type".to_string(), "application/json".to_string()), ("Authorization".to_string(), format!("Bearer {key}"))];
    let proxy = !matches!(host_of(url).as_deref(), Some("127.0.0.1" | "localhost" | "::1"));   // 原版：本机别走代理，出网照环境变量的代理
    post_raw(url, body, &headers, timeout, proxy).map(|(code, _, data)| (code, data))
}

/// 一次 POST：HTTP 直连，HTTPS 可按模型配置走代理，通知直连。
pub fn post_raw(url: &str, body: &[u8], headers: &[(String, String)], timeout: f64, proxy: bool) -> Result<crate::http_client::Reply, String> {
    crate::http_client::request(http::Method::POST, url, body, headers, timeout, proxy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Arc;

    struct VisRestrict;
    impl Scrub for VisRestrict {
        fn scrub(&self, t: &str, _: Option<&str>) -> Option<String> {
            Some(t.replace("secretrepo", "■■"))
        }
        fn mask(&self, t: &str) -> Option<String> {
            Some(t.replace("/secret/", "/■■/"))
        }
    }

    /// 本机的假模型接口：按队列回，记下收到的请求（路径、Authorization、Content-Type、原样的正文）
    fn serve(replies: Arc<Mutex<Vec<Value>>>, got: Arc<Mutex<Vec<Value>>>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let mut buf = vec![];
                let mut tmp = [0u8; 4096];
                let (head, body) = loop {
                    let n = s.read(&mut tmp).unwrap_or(0);
                    if n == 0 { break (String::new(), vec![]); }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).into_owned();
                        let len: usize = head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse().ok())).unwrap_or(0);
                        let mut body = buf[i + 4..].to_vec();
                        while body.len() < len {
                            let n = s.read(&mut tmp).unwrap_or(0);
                            if n == 0 { break; }
                            body.extend_from_slice(&tmp[..n]);
                        }
                        break (head, body);
                    }
                };
                let h = |name: &str| head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()));
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                got.lock().unwrap().push(json!({"path": path, "auth": h("authorization"), "ctype": h("content-type"), "body": String::from_utf8_lossy(&body)}));
                let r = { let mut q = replies.lock().unwrap(); if q.is_empty() { json!({"status": 200, "body": "{}"}) } else { q.remove(0) } };
                let data = py_str(&r["body"]).into_bytes();
                let _ = write!(s, "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", r["status"], data.len());
                let _ = s.write_all(&data);
            }
        });
        port
    }

    /// tests-data/llm_cases.json 是 llm_cases.py 在原版上跑的
    #[test]
    fn same_as_python() {
        let case: Value = serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/llm_cases.json")).expect("先跑 tests-data/llm_cases.py")).unwrap();
        let tmp = crate::platform::preferred_tmp_dir();
        let base = tmp.join(format!("tmp{}", crate::sign::hex(&crate::sign::random(4))));
        std::fs::create_dir_all(&base).unwrap();
        let base = std::fs::canonicalize(&base).unwrap();
        // 路径作为 JSON 字符串的一部分替换，Windows 反斜线也要转义。
        let path_json = serde_json::to_string(&base).unwrap();
        let d = path_json[1..path_json.len()-1].to_owned();
        std::fs::write(base.join("k.env"), case["keyfile"].as_str().unwrap()).unwrap();
        type Q = Arc<Mutex<Vec<Value>>>;
        let (replies, got): (Q, Q) = Default::default();
        let port = serve(replies.clone(), got.clone());
        let dead = { let l = TcpListener::bind("127.0.0.1:0").unwrap(); l.local_addr().unwrap().port() };
        let env = |k: &str| (k == "BRIDGE_TEST_KEY_ENV").then(|| "envkey".to_string());
        let lm = Llm { scrub: &VisRestrict, usage: Some(base.join("usage.jsonl")), env: &env };
        let fix = |v: &Value| -> Value { serde_json::from_str(&serde_json::to_string(v).unwrap().replace("{PORT}", &port.to_string()).replace("{DEAD}", &dead.to_string()).replace("{D}", &d)).unwrap() };
        let unfix = |v: &Value| -> Value { serde_json::from_str(&serde_json::to_string(v).unwrap().replace(&d, "{D}").replace(&format!(":{port}"), ":{PORT}").replace(&format!(":{dead}"), ":{DEAD}")).unwrap() };
        let schema = json!({"type": "object", "properties": {"a": {"type": "integer"}}});
        let err = |e: String| { let (k, m) = e.split_once(": ").unwrap_or(("RuntimeError", &e)); json!({"err": k, "msg": m}) };
        for (i, call) in case["calls"].as_array().unwrap().iter().enumerate() {
            let mut c = json!({"api_base": format!("http://127.0.0.1:{port}/v1"), "key_file": base.join("k.env").to_string_lossy(), "key_var": "BRIDGE_TEST_KEY"}).as_object().unwrap().clone();
            for (k, v) in fix(&call[1]).as_object().unwrap() {
                c.insert(k.clone(), v.clone());
            }
            let a = &call[2];
            *replies.lock().unwrap() = call[3].as_array().unwrap().clone();
            let g0 = got.lock().unwrap().len();
            let who = py_str(&a["who"]);
            let ret = match call[0].as_str().unwrap() {
                "json_call" => lm.json_call(&c, a["system"].as_str().unwrap(), &a["user"], &schema, a["name"].as_str().unwrap(), 180.0, &who, None, a.get("tools")).map(|(x, m)| json!([x, m])),
                "chat" => lm.chat(&c, &a["messages"], a.get("tools"), 120.0, &who, None).map(|(m, n)| json!([m, n])),
                _ => lm.web(&c, a["q"].as_str().unwrap(), 120.0, &who, None).map(|(x, n)| json!([x, n])),
            }.unwrap_or_else(err);
            let gotv = json!({"ret": ret, "got": got.lock().unwrap()[g0..].to_vec()});
            let mut actual = unfix(&gotv);
            // 夹具录自 Linux。只将系统明确返回的连接拒绝映射到夹具的同类错误。
            if cfg!(windows) && actual["ret"]["err"] == "URLError" &&
                actual["ret"]["msg"].as_str().is_some_and(|msg| msg.starts_with("<urlopen error [Errno 10061] ")) {
                actual["ret"]["msg"] = json!("<urlopen error [Errno 111] Connection refused>");
            }
            assert_eq!(actual, case["ops"][i]["want"], "第 {i} 次调用 {}", call[0]);
        }
        let usage: Vec<Value> = std::fs::read_to_string(base.join("usage.jsonl")).unwrap().lines().map(|l| {
            let mut v: Value = serde_json::from_str(l).unwrap();
            v.as_object_mut().unwrap().shift_remove("t");
            v
        }).collect();
        assert_eq!(json!(usage), case["fn"]["usage"], "用量账");
        let kf = base.join("k.env").to_string_lossy().into_owned();
        let keys: Vec<String> = [("BRIDGE_TEST_KEY", kf.clone()), ("BRIDGE_TEST_KEY_ENV", kf.clone()), ("OTHER", kf.clone()), ("BRIDGE_TEST_NOKEY", base.join("none.env").to_string_lossy().into_owned())]
            .iter().map(|(v, f)| lm.key(json!({"key_var": v, "key_file": f}).as_object().unwrap())).collect();
        assert_eq!(json!(keys), case["fn"]["key"], "key");
        let confs: Vec<Value> = case["confs"].as_array().unwrap().iter().map(|x| Value::Object(conf(Some(&x[0]).filter(|v| !v.is_null()), x[1].as_str()))).collect();
        assert_eq!(json!(confs), case["fn"]["conf"], "conf");
        let bases: Vec<Value> = case["bases"].as_array().unwrap().iter().map(|b| { let m = b.as_object().unwrap(); json!([local_base(m), is_local(m)]) }).collect();
        assert_eq!(json!(bases), case["fn"]["bases"], "local_base / is_local");
        let unsupported = json!({"api": "chat", "api_base": "ftp://fixture.invalid/v1", "key_var": "BRIDGE_TEST_KEY_ENV"});
        let e = lm.json_call(unsupported.as_object().unwrap(), "s", &json!({}), &schema, "n", 5.0, "", None, None).unwrap_err();
        assert!(e.starts_with("OSError: 模型和通知出口只接 HTTP 或 HTTPS"), "{e}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
