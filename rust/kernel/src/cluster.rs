//! 个人舰桥审批卡、通知与禁词检查。
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use fancy_regex::Regex;
use serde_json::{Value, json};

use crate::{Kernel, cards::{Card, Cards, HandlerErr}, config::{expanduser, truthy}, llm, py::{self, Fail, py_str}};

pub struct Cluster {
    pub cards: Cards,
    k: Arc<Kernel>,
    rt: tokio::runtime::Handle,
    deny: Deny,
}

impl Cluster {
    pub fn build(k: Arc<Kernel>) -> Arc<Self> {
        let n = Arc::downgrade(&k);
        let b = n.clone();
        let notify = Arc::new(move |title: String, message: String| {
            if let Some(k) = n.upgrade() { let _ = notify(&k, &title, &message); }
        });
        let base = Arc::new(move || b.upgrade().map(|k| hub_url(&k)).unwrap_or_default());
        Arc::new(Self {
            cards: Cards::new(&k.state, notify, base),
            deny: Deny::new(expanduser(k.cfg.str("room_deny").unwrap_or("~/.config/agent-kit/room-deny.txt"))),
            k,
            rt: tokio::runtime::Handle::current(),
        })
    }

    pub fn start(&self) {
        let owner = Arc::downgrade(&self.k);
        self.cards.guard_choices(move |card, choice| {
            let k = owner.upgrade().ok_or_else(|| Fail::value("舰桥在关"))?;
            k.check_card_choice(&card.kind, choice)
        });
        self.cards.on("ask", Arc::new(|_, _, _, _| Ok(())));
        self.cards.recommend_with("ask", Arc::new(|c| {
            let r = c.extra.get("ask_rec").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
            let key = r.get("key").filter(|v| !v.is_null()).map(py_str)?;
            Some((key, r.get("why").filter(|v| !v.is_null()).map(py_str).unwrap_or_default()))
        }));
    }

    pub fn ask_check(&self, text: &str) -> Result<(), String> {
        let restricted = self.rt.block_on(self.k.filter.ask(&json!({"op": "restricted", "text": text})));
        if restricted.map_or(true, |v| v["hit"] != json!(false)) {
            return Err("命中受限清单：这件事不开卡（卡会推到手机），换个不带具体名字的说法".into());
        }
        if self.deny.hits(text) > 0 {
            return Err("命中禁词表：这件事不开卡".into());
        }
        Ok(())
    }

    pub fn notify(&self, title: &str, message: &str) -> String {
        notify(&self.k, title, message)
    }

    pub fn py_kind(self: &Arc<Self>, kind: &str, what: &str, batch: &[String]) {
        let hook = |op: &'static str| {
            let w = Arc::downgrade(self);
            move |c: &Card, ch: &str, text: &str, ip: &str| -> Result<Value, String> {
                let Some(cl) = w.upgrade() else { return Err("RuntimeError: 舰桥在关".into()) };
                cl.k.py.call("cards/hook", &json!({"op": op, "kind": c.kind, "card": c.to_json(), "choice": ch, "text": text, "ip": ip}), 600)
            }
        };
        match what {
            "on" => {
                let f = hook("decide");
                self.cards.on(kind, Arc::new(move |c, ch, text, ip| f(c, ch, text, ip).map(|_| ()).map_err(|e| {
                    let (k, m) = e.split_once(": ").unwrap_or(("RuntimeError", e.as_str()));
                    match k { "Gone" => HandlerErr::Gone(m.into()), "ValueError" => HandlerErr::Value(m.into()), k => HandlerErr::Other(k.into(), m.into()) }
                })));
            }
            "rec" => {
                let f = hook("rec");
                self.cards.recommend_with(kind, Arc::new(move |c| {
                    let v = f(c, "", "", "").ok()?;
                    let key = v.get(0).filter(|x| !x.is_null()).map(py_str)?;
                    Some((key, v.get(1).filter(|x| !x.is_null()).map(py_str).unwrap_or_default()))
                }));
            }
            "say" => {
                let f = hook("say");
                self.cards.say_with(kind, Arc::new(move |c| f(c, "", "", "").ok().filter(|v| !v.is_null()).map(|v| py_str(&v))));
            }
            "group" => {
                let f = hook("group");
                self.cards.group_with(kind, Arc::new(move |c| {
                    let v = f(c, "", "", "").ok()?;
                    Some((py_str(v.get(0)?), py_str(v.get(1)?)))
                }));
            }
            "batch" => self.cards.batchable(kind, &batch.iter().map(String::as_str).collect::<Vec<_>>()),
            _ => {}
        }
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("禁词正则")
}

struct DenyState {
    mtime: Option<f64>,
    res: Vec<Regex>,
}

/// 禁词表：一行一个词，# 开头是注释。含中文的按子串匹配，纯英文的按整词、不分大小写。文件改了自动重读。
pub struct Deny {
    path: PathBuf,
    st: Mutex<DenyState>,
}

impl Deny {
    pub fn new(path: PathBuf) -> Deny {
        Deny { path, st: Mutex::new(DenyState { mtime: None, res: vec![] }) }
    }

    /// 文件在就读（改了才重读），回 true；不在回 false、清空
    pub fn load(&self) -> bool {
        let mut g = self.st.lock().unwrap();
        let Some(m) = crate::py::mtime(&self.path) else {
            *g = DenyState { mtime: None, res: vec![] };
            return false;
        };
        if Some(m) != g.mtime {
            let text = std::fs::read_to_string(&self.path).unwrap_or_default();
            let res = crate::py::splitlines(&text).into_iter().map(crate::py::strip).filter(|w| !w.is_empty() && !w.starts_with('#')).map(|w| {
                let e = fancy_regex::escape(w);
                re(&if w.is_ascii() { format!("(?i)(?<![A-Za-z0-9]){e}(?![A-Za-z0-9])") } else { format!("(?i){e}") })
            }).collect();
            *g = DenyState { mtime: Some(m), res };
        }
        true
    }
    /// 命中几处
    pub fn hits(&self, text: &str) -> usize {
        self.load();
        self.st.lock().unwrap().res.iter().map(|r| r.find_iter(text).flatten().count()).sum()
    }
}

fn hub_url(k: &Kernel) -> String {
        if let Some(u) = k.cfg.get("public_url").filter(|v| truthy(Some(v))) {
            return format!("{}/", py_str(u).trim_end_matches('/'));
        }
        let name = k.cfg.get("hub").and_then(|h| h.get("name")).filter(|v| truthy(Some(v))).map(py_str).unwrap_or_else(|| k.gate.machine.clone());
        let hosts = k.data.kit_hosts();
        let ip = hosts.iter().filter(|h| py_str(&h["name"]) == name).flat_map(|h| [py_str(&h["ip"]), py_str(&h["ts"])])
            .find(|ip| !ip.is_empty() && !ip.contains(':') && !ip.starts_with("127."));
        let port = k.cfg.get("port").map_or("8765".to_string(), py_str);
        ip.map_or(String::new(), |ip| format!("http://{ip}:{port}/"))
}

fn notify(k: &Kernel, title: &str, message: &str) -> String {
    let notify_file = k.filter.kit.join("net/notify.json");
    let token_file = expanduser("~/.config/agent-kit/notify.token");
        let Some(cfg) = py::read_text(&notify_file, None).ok().and_then(|t| py::json_loads(&t).ok()) else { return "没有配置 agent-kit 的 net/notify.json".into() };
        if !truthy(cfg.get("url")) || !truthy(cfg.get("topic")) || cfg.get("enabled") == Some(&json!(false)) {
            return "net/notify.json 没开".into();
        }
        let body = py::py_json(&json!({"topic": cfg["topic"], "title": py::cut(title, 250), "message": py::cut(message, 3000), "tags": ["satellite"], "priority": 3}));
        let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        if let Ok(tok) = std::fs::read_to_string(&token_file) {
            let tok = py::strip(&tok).to_string();
            if !tok.is_empty() {
                headers.push(("Authorization".into(), format!("Bearer {tok}")));
            }
        }
        let mut err = String::new();
        let urls: Vec<String> = std::iter::once(py_str(&cfg["url"])).chain(cfg.get("tailscale_url").filter(|v| truthy(Some(v))).map(py_str)).collect();
        for u in urls {   // ntfy 在局域网 / Tailscale：不走代理
            match llm::post_raw(&format!("{}/", u.trim_end_matches('/')), body.as_bytes(), &headers, 10.0, false) {
                Ok((code, _, _)) if (200..300).contains(&code) => return String::new(),
                Ok((code, reason, _)) => err = py::cut(&format!("{u}：HTTP {code} {reason}"), 200),
                Err(e) => err = py::cut(&format!("{u}：{e}"), 200),
            }
        }
        err
}
