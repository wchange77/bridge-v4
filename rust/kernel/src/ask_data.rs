//! 接问舰桥的只读取数。单独回退的模块经签名入口取原版的裁剪结果。
use serde_json::{Map, Value, json};

use crate::ask::{AskEnv, strarg};
use crate::config::truthy;
use crate::modules::{ModuleEnv, fail_of};
use crate::py::{self, Fail, Res, py_str};

fn ary(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn pick(v: &Value, keys: &[&str]) -> Value {
    Value::Object(keys.iter().map(|&k| (k.to_string(), v[k].clone())).collect())
}

fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

fn status(d: &Value) -> Value {
    let hosts: Map<String, Value> = ary(&d["machines"]).iter().map(|m| {
        let name = py_str(&m["name"]);
        let e = &d["env"][&name];
        let disks: Vec<Value> = ary(&e["disks"]).iter().filter(|k| truthy(k.get("total"))).map(|k|
            json!({"mount": k["mount"], "used_pct": round1(100. * py::num_or0(k.get("used")) / py::num_or0(k.get("total"))),
                   "free_gb": round1(py::num_or0(k.get("free")) / (1u64 << 30) as f64)})
        ).collect();
        (name, json!({"online": m["reachable"] != json!(false), "mem_pct": e["mem"]["pct"], "disks": disks}))
    }).collect();
    let alerts: Vec<Value> = ary(&d["alerts"]).iter().take(60).map(|a| pick(a, &["level", "kind", "where", "title"])).collect();
    json!({"generated": d["generated"], "hosts": hosts, "alerts": alerts})
}

impl ModuleEnv<'_> {
    fn py_ask_data(&self, name: &str, args: &Value) -> Res<Value> {
        self.k.py.call("ask/data", &json!({"tool": name, "args": args}), 120).map_err(|e| fail_of(&e))
    }

    fn ask_history(&self, a: &Value) -> Res<Value> {
        let a = py::as_dict(a, "get")?;
        let days = a.get("days").filter(|x| truthy(Some(x))).map(py::py_int).transpose()?.unwrap_or(3).clamp(1, 30);
        let rows = self.k.data.history(&days.to_string())?;
        let rows = ary(&rows["metrics"]);
        let host = a.get("host").and_then(Value::as_str).unwrap_or("");
        let out: Vec<Value> = rows.iter().step_by((rows.len() / 40).max(1)).map(|r| {
            let t = py::local_time("%m-%d %H:%M", py::num_or0(r.get("t")) as i64);
            let mut p = Map::from_iter([("t".into(), json!(t))]);
            if let Some(fields) = r["hosts"][host].as_object() {
                p.extend(fields.iter().filter(|(k, _)| matches!(k.as_str(), "disks" | "mem_used" | "mem_total"))
                    .map(|(k, v)| (k.clone(), v.clone())));
            }
            Value::Object(p)
        }).collect();
        Ok(json!(out))
    }

    fn ask_space(&self) -> Res<Value> {
        let (cats, top, _, _, big) = self.k.files.summary()?;
        let keep = |rows, keys: &[&str]| self.rt.block_on(self.k.only_kept(rows, keys)).map_err(|e| fail_of(&e));
        let mut tops = Map::new();
        for (cat, rows) in top {
            let mut rows = keep(rows, &["path"])?;
            rows.truncate(8);
            tops.insert(cat, json!(rows));
        }
        let mut big = keep(big, &["dir", "name", "path"])?;
        big.truncate(10);
        Ok(json!({"cats": cats, "top": tops, "big": big}))
    }
}

impl AskEnv for ModuleEnv<'_> {
    fn chat(&self, c: &Map<String, Value>, msgs: &Value, tools: Option<&Value>, timeout: f64, viewer: Option<&str>) -> Result<(Value, i64), String> {
        self.llm().chat(c, msgs, tools, timeout, "问舰桥", viewer)
    }

    fn web(&self, c: &Map<String, Value>, q: &str, viewer: Option<&str>) -> Result<(Value, i64), String> {
        self.llm().web(c, q, 120.0, "问舰桥", viewer)
    }

    fn redact(&self, out: &Value, viewer: Option<&str>) -> Res<Value> {
        Ok(self.filter(json!({"op": "vredact", "obj": out, "who": viewer}))?["obj"].clone())
    }

    fn data(&self, name: &str, a: &Value) -> Res<Value> {
        match name {
            "status" => {
                let d = self.rt.block_on(self.k.status.get(false)).data;
                Ok(status(d.as_deref().unwrap_or(&Value::Null)))
            }
            "space" => self.ask_space(),
            "history" => self.ask_history(a),
            "records" if self.k.owns("records") => {
                let a = py::as_dict(a, "get")?;
                let q = strarg(a.get("q"));
                let src: Option<Vec<String>> = a.get("src").filter(|x| truthy(Some(x)))
                    .map(|x| vec![x.as_str().unwrap_or("\0").into()]);
                self.k.records.search(&q, &json!(8), src.as_deref()).map(|hits| json!(hits))
            }
            "jobs" => {
                let Some(live) = self.k.live.get() else { return self.py_ask_data(name, a); };
                let view = live.jobs_get(false);
                let hosts: Map<String, Value> = view["hosts"].as_object().into_iter().flatten().map(|(h, row)| {
                    let jobs: Vec<Value> = ary(&row["jobs"]).iter().take(15)
                        .map(|j| pick(j, &["id", "name", "state", "runtime", "last"])).collect();
                    (h.clone(), json!(jobs))
                }).collect();
                Ok(Value::Object(hosts))
            }
            "records" => self.py_ask_data(name, a),
            _ => Err(Fail::value("没有这个工具")),
        }
    }
}
