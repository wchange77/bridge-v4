//! 重启前的忙碌判断和按本地日期统计的每日成就。
use serde_json::{Value, json};

use crate::Kernel;
use crate::config::truthy;
use crate::modules::fail_of;
use crate::py::{self, Res, py_str};

fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_object().into_iter().flat_map(|m| m.values())
}

fn busy(digest: bool, ask: usize, cards: &Value) -> Value {
    let mut why = Vec::new();
    if digest { why.push("月底消化".into()); }
    if ask != 0 { why.push(format!("问舰桥 {ask} 个")); }
    for c in rows(cards).filter(|c| c["kind"] == "action" && c["run"]["state"] == "running") {
        why.push(format!("接入中心：{}", py_str(&c["title"])));
    }
    json!({"ok": true, "busy": why})
}

fn named(v: &Value) -> String {
    py_str(v.get("name").filter(|n| truthy(Some(n))).unwrap_or(&v["id"]))
}

fn wins(agents: &Value, jobs: &Value, day: &str, day0: i64) -> Value {
    let today = |v: &Value| py::num_or0(v.get("ended")) >= day0 as f64;
    let mut items = Vec::new();
    for j in rows(agents).filter(|j| j["state"] == "completed" && !truthy(j.get("suspect")) && today(j)) {
        let text = j.get("text").filter(|v| truthy(Some(v))).map(py_str).unwrap_or_default();
        let title = py::cut(&text.split_whitespace().collect::<Vec<_>>().join(" "), 60);
        let id = py_str(&j["id"]);
        items.push(json!({"kind": "agent", "title": if title.is_empty() { &id } else { &title }, "at": j["ended"], "link": format!("#nodes?job={id}")}));
    }
    let agent_count = items.len();
    for (host, batch) in jobs.as_object().into_iter().flatten() {
        let finished = batch["jobs"].as_array().into_iter().flatten().filter(|j| j["state"] == "finished" && today(j));
        for j in finished {
            items.push(json!({"kind": "job", "title": format!("{host} · {}", py::cut(&named(j), 60)), "at": j["ended"], "link": "#live"}));
        }
    }
    items.sort_by(|a, b| py::num_or0(b.get("at")).total_cmp(&py::num_or0(a.get("at"))));
    let count = items.len();
    let by = json!({"agent": agent_count, "job": count - agent_count});
    items.truncate(12);
    json!({"ok": true, "day": day, "count": count, "by": by, "items": items})
}

fn midnight(now: i64) -> i64 {
    // mktime 会按当天的时区规则计算零点，切换夏令时的日子也适用。
    crate::platform::local_day_start(now, None)
}

impl Kernel {
    pub(crate) fn busy_view(&self) -> Res<Value> {
        let empty = json!({});
        let digest = if self.owns("digest") { self.digest.summary() } else {
            self.py.call("digest/view", &empty, 30).map_err(|e| fail_of(&e))?
        };
        let ask = if self.owns("ask") { self.ask.running() } else {
            let raw = self.py.call("ask/running", &empty, 30).map_err(|e| fail_of(&e))?;
            raw.as_u64().ok_or_else(|| py::Fail::value("问舰桥状态不可用"))? as usize
        };
        let cards = self.cluster.get().map_or(empty, |c| c.cards.all());
        Ok(busy(truthy(digest.get("running")), ask, &cards))
    }

    pub(crate) fn wins_view(&self) -> Res<Value> {
        let jobs = if let Some(live) = self.live.get() { live.jobs_cached() } else {
            self.py.call("live/jobs_cached", &json!({}), 30).map_err(|e| fail_of(&e))?
        };
        let agents = if self.cfg.truthy("node_agents_enabled") && self.cfg.raw.get("nodes_enabled").is_none_or(|v| truthy(Some(v))) {
            py::load_json(&self.state.join("agents.json")).unwrap_or_default()
        } else { Value::Null };
        let t = crate::sign::now() as i64;
        Ok(wins(&agents["jobs"], &jobs["jobs"], &py::local_time("%Y-%m-%d", t), midnight(t)))
    }
}

#[test]
fn active_work_and_local_day() {
    let cards = json!({"a": {"kind": "action", "run": {"state": "running"}, "title": "setup"}});
    assert_eq!(busy(true, 2, &cards), json!({"ok": true, "busy": ["月底消化", "问舰桥 2 个", "接入中心：setup"]}));
    let agents = json!({"a": {"id": "a", "state": "completed", "text": "done", "ended": 11},
                        "b": {"id": "b", "state": "completed", "suspect": true, "ended": 12}});
    let jobs = json!({"fixture": {"jobs": [{"name": "old", "state": "finished", "ended": 9}]}});
    let got = wins(&agents, &jobs, "2030-01-01", 10);
    assert_eq!(got["by"], json!({"agent": 1, "job": 0}));
    assert_eq!(got["items"][0]["link"], "#nodes?job=a");
    let t = crate::sign::now() as i64;
    assert_eq!(py::local_time("%Y-%m-%d %H:%M:%S", midnight(t)), format!("{} 00:00:00", py::local_time("%Y-%m-%d", t)));
}
