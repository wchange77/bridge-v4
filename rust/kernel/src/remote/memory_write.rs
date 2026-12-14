//! 项目记忆的 add 与协作室钩子，共用中枢的 kit-memory 和一份写入索引。
use super::{Remote, s_or};
use crate::config::truthy;
use crate::kitcall::CallErr;
use crate::py::{self, Fail, Res};
use serde_json::{Map, Value, json};

fn remote_error(e: CallErr) -> Fail {
    match e {
        CallErr::Value(s) => Fail::Value(s),
        CallErr::Runtime(s) => Fail::Remote(s),
    }
}

impl Remote {
    pub(crate) fn memory_add(&self, body: &Map<String, Value>, ip: &str, decode: &dyn Fn(&[u8]) -> String) -> Res<Value> {
        let text = s_or(body, "text");
        let text = py::strip(&text);
        if text.is_empty() { return Err(Fail::value("要 text")); }
        let caller = body.get("caller").filter(|v| truthy(Some(v))).map_or_else(|| ip.into(), py::py_str);
        self.memory_write(body.get("project"), &caller, text, decode)?;
        Ok(json!({"ok": true}))
    }

    pub(crate) fn memory_write(&self, project: Option<&Value>, caller: &str, text: &str, decode: &dyn Fn(&[u8]) -> String) -> Res<()> {
        let project = Self::check_project(project)?;
        self.mem_op(900, json!({"op": "add", "project": project,
            "caller": py::cut(caller, 120), "text": py::cut(text, 8000)}), decode).map_err(remote_error)?;
        self.note_write(project, caller)
    }

    pub(crate) fn memory_context(&self, project: Option<&Value>, goal: &str, decode: &dyn Fn(&[u8]) -> String) -> Res<Value> {
        let key = Self::check_project(project)?;
        let query = if goal.is_empty() { project.cloned().unwrap_or(Value::Null) } else { json!(py::cut(goal, 2000)) };
        self.mem_op(120, json!({"op": "context", "project": key, "query": query, "chars": 1500, "limit": 12}), decode)
            .map(|r| r.get("text").cloned().unwrap_or(json!(""))).map_err(remote_error)
    }

    fn note_write(&self, project: String, caller: &str) -> Res<()> {
        let _g = self.memory_projects.lock().unwrap();
        let path = self.state.join("memory_projects.json");
        let mut saved = py::load_json(&path).unwrap_or(json!({}));
        let m = saved.as_object_mut().ok_or_else(|| Fail::other("TypeError", "项目记忆索引要是字典"))?;
        let entry = m.entry(project).or_insert_with(|| json!({"n": 0, "callers": []}));
        if !entry.is_object() { return Err(Fail::other("TypeError", "项目记忆索引项要是字典")); }
        let old = &entry["n"];
        let next = if let Some(i) = old.as_i64().and_then(|i| i.checked_add(1)) {
            json!(i)
        } else if let Some(i) = old.as_u64().and_then(|i| i.checked_add(1)) {
            json!(i)
        } else if let Some(f) = old.as_f64() {
            json!(f + 1.0)
        } else if let Some(b) = old.as_bool() {
            json!(if b { 2 } else { 1 })
        } else {
            return Err(Fail::other("TypeError", "项目记忆条数要是数字"));
        };
        let old = entry.get("callers").ok_or_else(|| Fail::other("KeyError", "'callers'"))?;
        let mut callers: Vec<Value> = std::iter::once(json!(caller))
            .chain(py::py_iter(old)?.into_iter().filter(|x| x.as_str() != Some(caller))).collect();
        callers.truncate(12);
        entry["n"] = next;
        entry["at"] = json!(super::now());
        entry["callers"] = json!(callers);
        py::write_atomic(&path, &self.state.join("memory_projects.json.tmp"), &py::py_json(&saved)).map_err(|e| py::os_fail(&e, &path))
    }
}

#[cfg(test)]
mod tests {
    const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };
    use super::*;
    use crate::config::Config;
    use crate::kitcall::KitCall;
    use sha2::{Digest, Sha256};
    use std::fs;

    #[test]
    fn same_as_python() {
        let spec: Value = serde_json::from_str(include_str!("../../tests-data/memory_cases.json")).unwrap();
        let base = std::env::temp_dir().join(format!("bridge-memory-{}", crate::sign::hex(&crate::sign::random(8))));
        let kit = base.join("kit");
        fs::create_dir_all(kit.join("bin")).unwrap();
        fs::create_dir_all(kit.join("net")).unwrap();
        fs::write(kit.join("net/kitenv.conf"), "hub1\tkit-env\n").unwrap();
        fs::write(kit.join("bin/kit-memory"), r#"import base64, json, pathlib, sys
root = pathlib.Path(__file__).parents[1]
arg = sys.argv[2]
data = json.loads(base64.urlsafe_b64decode(arg + "=" * (-len(arg) % 4)))
with (root / "calls.jsonl").open("a") as f:
    f.write(json.dumps([sys.argv[1], data], ensure_ascii=False) + "\n")
if data["op"] == "context":
    print(json.dumps({"ok": True, "text": "记录中的背景"}))
elif data["text"] == "已拒绝":
    print(json.dumps({"ok": False, "error": "中枢拒绝"}))
else:
    print(json.dumps({"ok": True, "id": "mock"}))
"#).unwrap();
        let mut cfg = Config { app: base.clone(), raw: json!({"hub": {"local": true}}).as_object().unwrap().clone() };
        let state = base.join("state");
        fs::create_dir_all(&state).unwrap();
        let f = state.join("memory_projects.json");
        fs::write(&f, spec["initial"].to_string()).unwrap();
        let rc = Remote::new(KitCall::new(&cfg, kit.clone(), PYTHON, "hub1"), state.clone());
        let decode = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let calls_path = kit.join("calls.jsonl");
        let mut previous = spec["initial"].clone();
        let mut previous_raw = previous.clone();
        let mut calls = 0;
        for (i, s) in spec["steps"].as_array().unwrap().iter().enumerate() {
            let b: Map<String, Value> = s["body"].as_object().unwrap().iter().map(|(k, v)| {
                let v = if let Some(repeated) = v.as_array() {
                    json!(repeated[0].as_str().unwrap().repeat(repeated[1].as_u64().unwrap() as usize))
                } else { v.clone() };
                (k.clone(), v)
            }).collect();
            let t0 = super::super::now();
            let got = match s["op"].as_str().unwrap() {
                "add" => rc.memory_add(&b, spec["ip"].as_str().unwrap(), &decode),
                "context" => rc.memory_context(b.get("project"), &s_or(&b, "goal"), &decode),
                _ => rc.memory_write(b.get("project"), &s_or(&b, "caller"), &s_or(&b, "text"), &decode).map(|_| Value::Null),
            }.unwrap_or_else(|e| json!({"error": e.text()}));
            assert_eq!(got, s["result"], "step {i} result");
            let raw = py::load_json(&f).unwrap();
            let mut view = raw.clone();
            for (k, p) in s["projects"].as_object().unwrap() {
                let t = raw[k]["at"].as_f64().unwrap();
                if p["n"] != previous[k]["n"] {
                    assert!(t >= t0 && t <= super::super::now(), "step {i} clock");
                } else {
                    assert_eq!(raw[k]["at"], previous_raw[k]["at"], "step {i} no write");
                }
                view[k]["at"] = p["at"].clone();
            }
            assert_eq!(view, s["projects"], "step {i} project index");
            previous = view;
            previous_raw = raw;
            let hist = fs::read_to_string(&calls_path).unwrap_or_default();
            if !s["call"].is_null() {
                calls += 1;
                let mut argv: Value = serde_json::from_str(hist.lines().last().unwrap()).unwrap();
                for v in argv[1].as_object_mut().unwrap().values_mut() {
                    if let Some(t) = v.as_str() && t.chars().count() > 1000 {
                        *v = json!({"chars": t.chars().count(), "sha256": crate::sign::hex(&Sha256::digest(t.as_bytes()))});
                    }
                }
                assert_eq!(argv, s["call"]["args"], "step {i} call args");
            }
            assert_eq!(hist.lines().count(), calls, "step {i} call count");
        }
        cfg.raw.insert("live_hosts".into(), json!({"hub1":"off"}));
        let off = Remote::new(KitCall::new(&cfg, kit, PYTHON, "hub1"), state);
        let error = off.memory_add(json!({"project": "name:demo", "text":"样例"}).as_object().unwrap(), "192.0.2.4", &decode);
        assert!(matches!(error, Err(Fail::Value(e)) if e.contains("没有接入")));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn concurrent_writes_keep_every_count() {
        let base = std::env::temp_dir().join(format!("bridge-memory-{}", crate::sign::hex(&crate::sign::random(8))));
        let cfg = Config { app: base.clone(), raw: Map::new() };
        let remote = Remote::new(KitCall::new(&cfg, base.clone(), PYTHON, "hub1"), base.clone());
        let ready = std::sync::Barrier::new(12);
        std::thread::scope(|s| {
            for id in 0..12 {
                let (ready, remote) = (&ready, &remote);
                s.spawn(move || {
                    ready.wait();
                    remote.note_write("name:demo".into(), &format!("caller-{id}")).unwrap();
                });
            }
        });
        let saved = py::load_json(&base.join("memory_projects.json")).unwrap();
        let row = &saved["name:demo"];
        assert_eq!(row["n"], 12);
        let callers = row["callers"].as_array().unwrap();
        assert!((0..12).all(|i| callers.contains(&json!(format!("caller-{i}")))));
        fs::remove_dir_all(base).unwrap();
    }
}
