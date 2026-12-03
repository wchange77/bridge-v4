//! 接入中心动作卡。只有按卡确认后才执行重新计算的步骤。
mod plan;
mod run;

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::runtime::Handle;

use crate::Kernel;
use crate::cards::{Card, HandlerErr};
use crate::config::{Config, truthy};
use crate::modules::fail_of;
use crate::py::{self, Fail, JsonFile, Res};
use crate::sign::now_f64;

use plan::{ACTIONS, CLI, FOUR, list, reason, s, sorted};

const OFF: &str = "没开：接入中心会真的改机器，要用时在舰桥的 config.json 把 onboard_enabled 设成 true 再重启";
pub(crate) const KIND: &str = "action";

pub(crate) struct Onboard {
    enabled: bool,
    file: JsonFile,
    writes: Mutex<()>,
}

impl Onboard {
    pub(crate) fn new(cfg: &Config, state: &Path) -> Self {
        Self { enabled: cfg.truthy("onboard_enabled"), file: JsonFile::new(state.join("onboard.json"), json!({})), writes: Mutex::new(()) }
    }
}

pub(crate) struct Onboarding<'a> {
    k: &'a Arc<Kernel>,
    app: &'a Onboard,
    rt: Handle,
}

impl Kernel {
    pub(crate) fn onboarding(self: &Arc<Self>, rt: Handle) -> Option<Onboarding<'_>> {
        self.onboard.as_ref().map(|app| Onboarding { k: self, app, rt })
    }

    pub(crate) fn onboard_hooks(self: &Arc<Self>, rt: &Handle) {
        if self.onboard.is_none() { return; }
        let Some(cluster) = self.cluster.get() else { return };
        cluster.cards.recommend_with(KIND, Arc::new(|c: &Card| {
            Some(("go".into(), c.extra.get("rec_why").and_then(Value::as_str).filter(|s| !s.is_empty())
                .unwrap_or("照着卡上的步骤做，不删东西").into()))
        }));
        let weak = Arc::downgrade(self);
        let rt = rt.clone();
        cluster.cards.on(KIND, Arc::new(move |card, choice, _, ip| {
            let k = weak.upgrade().ok_or_else(|| HandlerErr::Value("舰桥在关".into()))?;
            let app = k.onboarding(rt.clone()).ok_or_else(|| HandlerErr::Value(OFF.into()))?;
            app.decide(&card.to_json(), choice, ip).map_err(|e| match e {
                Fail::Value(s) => HandlerErr::Value(s),
                Fail::Other(k, s) => HandlerErr::Other(k, s),
                _ => HandlerErr::Other("RuntimeError".into(), e.text()),
            })
        }));
    }
}

impl Onboarding<'_> {
    fn hosts(&self) -> Vec<String> {
        let hosts = self.k.remote.kc.hosts();
        let names = hosts.names();
        if names.is_empty() { FOUR.iter().map(|v| v.to_string()).collect() }
        else { names.into_iter().filter(|h| hosts.route(h) != "off").collect() }
    }

    fn cards_view(&self) -> Res<Value> {
        if let Some(c) = self.k.cluster.get() { return Ok(c.cards.view()); }
        self.k.py.call("cards/view", &json!({}), 30).map_err(|e| fail_of(&e))
    }

    fn cards_all(&self) -> Res<Value> {
        if let Some(c) = self.k.cluster.get() { return Ok(c.cards.all()); }
        self.k.py.call("cards/all", &json!({}), 30).map_err(|e| fail_of(&e))
    }

    fn card_annotate(&self, id: &str, fields: Value) -> Res<()> {
        if let Some(c) = self.k.cluster.get() {
            c.cards.annotate(id, fields.as_object().cloned().unwrap_or_default())?;
        } else {
            self.k.py.call("cards/annotate", &json!({"id": id, "fields": fields}), 30).map_err(|e| fail_of(&e))?;
        }
        Ok(())
    }

    fn status(&self, force: bool) -> Arc<Value> {
        self.rt.block_on(self.k.status.get(force)).data.unwrap_or_default()
    }

    pub(crate) fn view(&self) -> Res<Value> {
        let cards = self.cards_view()?;
        let rows: Vec<_> = list(&cards["open"]).iter().chain(list(&cards["recent"])).filter(|v| v["kind"] == KIND).take(20)
            .map(|card| ["id", "title", "state", "choice", "created", "decided_at", "action", "params", "plan", "run"]
                .into_iter().map(|k| (k.to_owned(), card[k].clone())).collect::<Map<_, _>>()).collect();
        let agents: Vec<_> = CLI.into_iter().map(|(id, _, _)| id).collect();
        Ok(json!({"ok": true, "enabled": self.app.enabled, "actions": ACTIONS, "agents": agents, "hosts": self.hosts(),
            "cards": rows}))
    }

    pub(crate) fn busy(&self) -> Res<Value> {
        let all = self.cards_all()?;
        let active: Vec<_> = all.as_object().into_iter().flat_map(|m| m.values()).filter(|c| c["kind"] == KIND && c["run"]["state"] == "running")
            .map(|c| format!("接入中心：{}", s(&c["title"]))).collect();
        Ok(json!(active))
    }

    fn plan(&self, action: &Value, params: &Value) -> Res<Value> {
        let action = s(action);
        if !ACTIONS.contains(&action.as_str()) { return Err(Fail::value("没有这个动作：只有 add-agent、upgrade-node")); }
        let empty = json!({});
        let params = if truthy(Some(params)) { params } else { &empty };
        if !params.is_object() { return Err(Fail::value("params 要是对象")); }
        let hosts = self.hosts();
        if action == "add-agent" {
            return plan::add(params, &hosts, &self.status(false));
        }
        let nodes = if let Some(n) = &self.k.nodes { n.view() }
            else { self.k.py.call("nodes/view", &json!({}), 30).map_err(|e| fail_of(&e))? };
        let data = self.app.file.read_checked()?;
        let guests = match self.k.cfg.get("guest_cidrs") {
            Some(Value::String(s)) => vec![s.clone()],
            _ => self.k.cfg.strings("guest_cidrs"),
        };
        let known = self.k.remote.kc.hosts().names();
        let hub = &self.k.remote.kc.hub;
        plan::upgrade(params, &nodes, plan::Network { hub, kit: &self.k.filter.kit, guests: &guests,
            hosts: &hosts, known: &known, stage1: &data["stage1_done"] })
    }

    pub(crate) fn post(&self, path: &str, body: &Value, ip: &str) -> Res<Value> {
        match path {
            "/api/onboard/plan" => Ok(json!({"ok": true, "enabled": self.app.enabled, "plan": self.plan(&body["action"], &body["params"])?})),
            "/api/onboard/card" => self.open(&body["action"], &body["params"], ip),
            _ => Err(Fail::value("没有这个接口")),
        }
    }

    fn open(&self, action: &Value, params: &Value, ip: &str) -> Res<Value> {
        if !self.app.enabled { return Err(Fail::value(OFF)); }
        let plan = self.plan(action, params)?;
        let ref_ = py::cut(&format!("{}:{}", s(action), py::py_json(&sorted(&plan["params"]))), 300);
        let title = s(&plan["title"]);
        let reason = reason(&plan);
        let options = vec![json!({"key": "go", "label": "照做"}), json!({"key": "no", "label": "不做"})];
        let extra = json!({"action": action, "params": plan["params"], "plan": plan["steps"], "plan_sha": plan["sha"],
            "rec_why": plan["rec_why"], "run": null, "by": ip});
        let id = if let Some(c) = self.k.cluster.get() {
            c.cards.open(KIND, &ref_, &title, &reason, options, "接入中心", "#nodes", extra.as_object().unwrap().clone()).id
        } else {
            let card = self.k.py.call("cards/open", &json!({"kind": KIND, "ref": ref_, "title": title, "reason": reason,
                "options": options, "source": "接入中心", "link": "#nodes", "extra": extra}), 30).map_err(|e| fail_of(&e))?;
            s(&card["id"])
        };
        Ok(json!({"ok": true, "id": id, "plan": plan}))
    }

    pub(crate) fn decide(&self, card: &Value, choice: &str, ip: &str) -> Res<()> {
        if choice != "go" { return Ok(()); }
        if !self.app.enabled { return Err(Fail::value(OFF)); }
        // 审批卡落盘前已通过套件检查，受理后的操作继续完成。
        let pl = self.plan(&card["action"], &card["params"])?;
        let id = s(&card["id"]);
        if pl["sha"] != card["plan_sha"] {
            self.card_annotate(&id, json!({"plan": pl["steps"], "plan_sha": pl["sha"], "reason": reason(&pl)}))?;
            return Err(Fail::value("出卡以后情况变了，步骤已经换成新的：再看一眼再点"));
        }
        let steps = list(&pl["steps"]).to_vec();
        let rows = vec![json!({"state": "wait", "msg": ""}); steps.len()];
        let run = json!({"state": "running", "started": now_f64(), "by": ip, "steps": rows});
        self.card_annotate(&id, json!({"run": run}))?;
        let k = Arc::clone(self.k);
        let rt = self.rt.clone();
        let task_id = id.clone();
        std::thread::Builder::new().name("onboard-action".into()).spawn(move || {
            if let Some(onboard) = k.onboarding(rt) {
                if let Err(e) = onboard.execute(&task_id, &pl, &steps, run) {
                    eprintln!("接入中心：{}", e.named());
                    let _ = onboard.card_annotate(&task_id, json!({"run": {"state": "fail", "done": now_f64(), "note": "没做完，详情见内核日志"}}));
                }
            }
        }).map_err(|e| {
            let _ = self.card_annotate(&id, json!({"run": null}));
            Fail::other("RuntimeError", format!("接入工作未能启动：{e}"))
        })?;
        Ok(())
    }

    pub(crate) fn recover(&self) -> Res<()> {
        let cards = self.cards_all()?;
        for (id, c) in cards.as_object().into_iter().flatten().filter(|(_, c)| c["kind"] == KIND && c["run"]["state"] == "running") {
            let mut run = c["run"].clone();
            if let Some(steps) = run["steps"].as_array_mut() {
                for row in steps.iter_mut().filter(|r| matches!(r["state"].as_str(), Some("wait" | "doing"))) {
                    row["state"] = json!("skip");
                    row["msg"] = json!("舰桥重启，这一步没做完 / 没做");
                }
            }
            run["state"] = json!("fail");
            run["done"] = json!(now_f64());
            run["note"] = json!("舰桥重启，没做完");
            self.card_annotate(id, json!({"run": run}))?;
        }
        Ok(())
    }
}
