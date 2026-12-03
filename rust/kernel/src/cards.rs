//! 审批卡（cards.py 的 Rust 版，阶段 6 第 2 步，ADR-042）：要人拍板的事做成卡，人点了才往下走。
//! 卡的状态是枚举（`CardState`），状态怎么变照 TLA+ 规格（`tools/tla/RoomCards.tla`）守的几条：
//! 点卡先记成处理过、再调处理函数；处理函数说「等的事已经过去了」（`Gone`）卡留在处理过、记一句没用上，别的错卡退回打开。
//! 存盘的格式和原版一样（state/cards.json，id → 卡；json.dump 的写法），整簇切换那天内核接着用原版留下的文件。
//! 现在还没接到路由上：协作室、值班员、一键检查是一整簇，一次切换（rust/PHASE6.md）。

#![allow(dead_code)]   // 整簇切换时接上

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::config::truthy;
use crate::py::{self, Fail, Res, cut, py_str, strip};

const KEEP: f64 = 14.0 * 86400.0;   // 处理过的卡留两周
pub const BATCH_MAX: usize = 200;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum CardState {
    Open,
    Done,
}

/// 一张卡：前面这些字段原版每张都有；别处补上的（动作卡的执行结果、协作室的暂停编号、ask 的推荐……）在 `extra`，原样存、原样出
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Card {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub source: Value,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub reason: Value,
    #[serde(default)]
    pub options: Vec<Value>,
    #[serde(default)]
    pub link: String,
    pub state: CardState,
    #[serde(default)]
    pub choice: Value,
    #[serde(default)]
    pub text: Value,
    /// 原样存（原版的卡里有整数也有小数：重启前留下的卡是整数，新开的是 time.time()）
    #[serde(default)]
    pub created: Value,
    #[serde(default)]
    pub decided_at: Value,
    #[serde(default)]
    pub decided_by: Value,
    #[serde(default)]
    pub note: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Card {
    fn keys(&self) -> Vec<String> {
        self.options.iter().map(|o| o.get("key").map(py_str).unwrap_or_default()).collect()
    }
    fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    /// 原版的 dict（交给原版那边登记的处理函数用）
    pub fn to_json(&self) -> Value {
        self.json()
    }

    /// 原版 dict.update 的一项：前面那几个字段改字段本身，别的进 extra（不会出两个同名的键）
    fn set(&mut self, k: String, v: Value) {
        match k.as_str() {
            "id" => self.id = py_str(&v),
            "kind" => self.kind = py_str(&v),
            "ref" => self.reference = py_str(&v),
            "source" => self.source = v,
            "title" => self.title = py_str(&v),
            "reason" => self.reason = v,
            "options" => self.options = v.as_array().cloned().unwrap_or_default(),
            "link" => self.link = py_str(&v),
            "state" => self.state = if v == json!("open") { CardState::Open } else { CardState::Done },
            "choice" => self.choice = v,
            "text" => self.text = v,
            "created" => self.created = v,
            "decided_at" => self.decided_at = v,
            "decided_by" => self.decided_by = v,
            "note" => self.note = v,
            _ => {
                self.extra.insert(k, v);
            }
        }
    }
}

/// 处理函数的出错：`Gone` = 这张卡等的事已经过去了（原版的 cards.Gone）；`Value` = 拒绝（卡退回打开）；`Other` = 没预料到的
#[derive(Debug, Clone)]
pub enum HandlerErr {
    Gone(String),
    Value(String),
    Other(String, String),
}

/// 处理函数里调协作室的操作：Gone 照旧是 Gone，ValueError 一类是拒绝，别的是没预料到的
impl From<Fail> for HandlerErr {
    fn from(f: Fail) -> HandlerErr {
        match f {
            Fail::Gone(s) => HandlerErr::Gone(s),
            Fail::Value(s) | Fail::NotFound(s) | Fail::TooMany(s) => HandlerErr::Value(s),
            other => HandlerErr::Other(other.named().split(':').next().unwrap_or("Error").to_string(), other.text()),
        }
    }
}

impl HandlerErr {
    fn fail(&self) -> Fail {
        match self {
            HandlerErr::Gone(s) | HandlerErr::Value(s) => Fail::Value(s.clone()),
            HandlerErr::Other(k, s) => Fail::Other(k.clone(), s.clone()),
        }
    }
}

pub type Handler = Arc<dyn Fn(&Card, &str, &str, &str) -> Result<(), HandlerErr> + Send + Sync>;
/// 回一段人话（侧栏「待你决定」用）；None 就用标题 + 理由
pub type Sayer = Arc<dyn Fn(&Card) -> Option<String> + Send + Sync>;
/// 回 (group_key, group_label)；None 当它出错了，按卡种归
pub type Grouper = Arc<dyn Fn(&Card) -> Option<(String, String)> + Send + Sync>;
/// 开卡、撤卡前查全文（受限清单、禁词）：命中回 Err（原版的 check 抛 ValueError）
pub type Check<'a> = &'a dyn Fn(&str) -> Result<(), String>;
/// 回 (推荐的选项, 一句理由)；None = 不推荐
pub type Recommender = Arc<dyn Fn(&Card) -> Option<(String, String)> + Send + Sync>;
type ChoiceGuard = Box<dyn Fn(&Card, &str) -> Res<()> + Send + Sync>;

#[derive(Default)]
struct Hooks {
    handlers: HashMap<String, Handler>,
    sayers: HashMap<String, Sayer>,
    groupers: HashMap<String, Grouper>,
    batch: HashMap<String, BTreeSet<String>>,
    recs: HashMap<String, Recommender>,
    choice_guard: Option<ChoiceGuard>,
}

pub struct Cards {
    pub file: PathBuf,
    cards: Mutex<Vec<Card>>,   // 原版的 dict：插入的顺序就是存盘的顺序
    hooks: Mutex<Hooks>,
    notify: Arc<dyn Fn(String, String) + Send + Sync>,
    base_url: Arc<dyn Fn() -> String + Send + Sync>,
}

fn now() -> f64 {
    crate::sign::now_f64()
}

/// str(body.get(k) or "")
fn sv(body: &Map<String, Value>, k: &str) -> String {
    body.get(k).filter(|v| truthy(Some(v))).map(py_str).unwrap_or_default()
}

/// re.fullmatch(r"#[\w/?=&.-]{1,200}", link)
fn anchor_ok(link: &str) -> bool {
    let Some(rest) = link.strip_prefix('#') else { return false };
    let n = rest.chars().count();
    (1..=200).contains(&n) && rest.chars().all(|c| c.is_alphanumeric() || c == '_' || "/?=&.-".contains(c))
}

/// ^[a-z0-9][a-z0-9_-]{0,19}$
fn ask_key_ok(k: &str) -> bool {
    let b = k.as_bytes();
    (1..=20).contains(&b.len()) && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}

impl Cards {
    pub fn new(state_dir: &std::path::Path, notify: Arc<dyn Fn(String, String) + Send + Sync>, base_url: Arc<dyn Fn() -> String + Send + Sync>) -> Cards {
        let file = state_dir.join("cards.json");
        let cards = py::load_json(&file).and_then(|v| v.as_object().cloned()).map(|m| m.into_iter().filter_map(|(_, c)| serde_json::from_value::<Card>(c).ok()).collect()).unwrap_or_default();
        Cards { file, cards: Mutex::new(cards), hooks: Mutex::new(Hooks::default()), notify, base_url }
    }

    pub fn on(&self, kind: &str, h: Handler) {
        self.hooks.lock().unwrap().handlers.insert(kind.into(), h);
    }
    pub fn guard_choices(&self, check: impl Fn(&Card, &str) -> Res<()> + Send + Sync + 'static) {
        self.hooks.lock().unwrap().choice_guard = Some(Box::new(check));
    }
    pub fn say_with(&self, kind: &str, f: Sayer) {
        self.hooks.lock().unwrap().sayers.insert(kind.into(), f);
    }
    pub fn group_with(&self, kind: &str, f: Grouper) {
        self.hooks.lock().unwrap().groupers.insert(kind.into(), f);
    }
    pub fn batchable(&self, kind: &str, choices: &[&str]) {
        self.hooks.lock().unwrap().batch.insert(kind.into(), choices.iter().map(|s| s.to_string()).collect());
    }
    pub fn recommend_with(&self, kind: &str, f: Recommender) {
        self.hooks.lock().unwrap().recs.insert(kind.into(), f);
    }

    /// 存盘（调用方持锁）：处理过两周的扔掉；先写临时文件再替换
    fn save(&self, cards: &mut Vec<Card>) {
        let t = now();
        cards.retain(|c| c.state == CardState::Open || t - c.decided_at.as_f64().unwrap_or(t) < KEEP);
        let m: Map<String, Value> = cards.iter().map(|c| (c.id.clone(), c.json())).collect();
        let dir = self.file.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        let tmp = dir.join(format!(".cards.{}{}", std::process::id(), crate::sign::hex(&crate::sign::random(4))));
        if let Err(e) = py::write_atomic(&self.file, &tmp, &py::py_json(&Value::Object(m))) {
            let _ = std::fs::remove_file(&tmp);
            eprintln!("bridge：审批卡存不了盘：{e}");
        }
    }

    /// 全部卡（原版 cards.cards：id → 卡，插入的顺序）
    pub fn all(&self) -> Value {
        Value::Object(self.cards.lock().unwrap().iter().map(|c| (c.id.clone(), c.json())).collect())
    }

    pub fn open_refs(&self) -> BTreeSet<String> {
        self.cards.lock().unwrap().iter().filter(|c| c.state == CardState::Open).map(|c| c.reference.clone()).collect()
    }

    /// 这张卡现在推荐选哪项：{key, label, why}；没登记、算不出来或推荐的不是它的选项就是 None。不要持锁调（推荐函数会去拿房间的锁）
    pub fn rec_of(&self, c: &Card) -> Value {
        let f = self.hooks.lock().unwrap().recs.get(&c.kind).cloned();
        let Some((key, why)) = f.and_then(|f| f(c)) else { return Value::Null };
        match c.options.iter().find(|o| o.get("key").map(py_str) == Some(key.clone())) {
            Some(o) => json!({"key": key, "label": o.get("label").cloned().unwrap_or(Value::Null), "why": cut(&why, 200)}),
            None => Value::Null,
        }
    }

    fn find(cards: &mut [Card], kind: &str, reference: &str) -> Option<usize> {
        cards.iter().position(|c| c.kind == kind && c.reference == reference && c.state == CardState::Open)
    }

    /// 同一 (kind, ref) 开着就只更新文字；新开的推一条通知（标题 + 舰桥链接）
    #[allow(clippy::too_many_arguments)]
    pub fn open(&self, kind: &str, reference: &str, title: &str, reason: &str, options: Vec<Value>, source: &str, link: &str, extra: Map<String, Value>) -> Card {
        let c = {
            let mut cards = self.cards.lock().unwrap();
            if let Some(i) = Self::find(&mut cards, kind, reference) {
                let c = &mut cards[i];
                (c.title, c.reason, c.options, c.link) = (title.into(), json!(reason), options, link.into());
                for (k, v) in extra {
                    c.set(k, v);
                }
                let out = c.clone();
                self.save(&mut cards);
                return out;
            }
            let id = format!("{}-{}", py::local_time("%m%d%H%M%S", crate::sign::now() as i64), crate::sign::hex(&crate::sign::random(2)));
            let c = Card { id, kind: kind.into(), reference: reference.into(), source: json!(source), title: title.into(), reason: json!(reason), options, link: link.into(),
                           state: CardState::Open, choice: Value::Null, text: Value::Null, created: json!(now()), decided_at: Value::Null, decided_by: Value::Null, note: Value::Null, extra: Map::new() };
            let mut c = c;
            for (k, v) in extra {
                c.set(k, v);
            }
            cards.push(c.clone());
            self.save(&mut cards);
            c
        };
        let url = if link.starts_with('#') { format!("{}{link}", (self.base_url)()) } else { link.to_string() };
        let (notify, t, m) = (self.notify.clone(), cut(&format!("待你决定：{title}"), 200), format!("{}{}", cut(reason, 800), if url.is_empty() { String::new() } else { format!("\n{url}") }));
        std::thread::spawn(move || notify(t, m));
        c
    }

    /// agent 开一张「待你决定」：2–4 个选项、必须带推荐。check(全文) 命中受限清单 / 禁词时回 Err（卡会推到手机，不能带出去）
    pub fn ask(&self, body: &Map<String, Value>, _ip: &str, check: Option<Check>) -> Res<Value> {
        let [title, reason, source, why] = ["title", "reason", "source", "why"].map(|k| strip(&sv(body, k)).to_string());
        let r = strip(&sv(body, "ref")).to_string();
        let reference = if r.is_empty() { title.clone() } else { r };
        let link = strip(&sv(body, "link")).to_string();
        let n = |s: &str| s.chars().count();
        if title.is_empty() || n(&title) > 120 || n(&reason) > 1500 || n(&source) > 60 || n(&reference) > 120 || n(&why) > 300 {
            return Err(Fail::value("要有标题（≤120 字）；说明 ≤1500、推荐理由 ≤300、来源 ≤60、ref ≤120 字"));
        }
        if !link.is_empty() && !anchor_ok(&link) {
            return Err(Fail::value("link 只能是舰桥里的页面锚点（#页面…）"));
        }
        let opts = match body.get("options") {
            Some(Value::Array(a)) if (2..=4).contains(&a.len()) && a.iter().all(Value::is_object) => a.clone(),
            _ => return Err(Fail::value("选项要 2–4 个 {key, label, desc?}")),
        };
        let mut options = Vec::new();
        for o in &opts {
            let o = o.as_object().unwrap();
            let [key, label, desc] = ["key", "label", "desc"].map(|k| strip(&sv(o, k)).to_string());
            if !ask_key_ok(&key) || label.is_empty() || n(&label) > 40 || n(&desc) > 200 {
                return Err(Fail::value("选项的 key 是小写字母数字（≤20），label ≤40 字，desc ≤200 字"));
            }
            let mut x = Map::new();
            x.insert("key".into(), json!(key));
            x.insert("label".into(), json!(label));
            if !desc.is_empty() {
                x.insert("desc".into(), json!(desc));
            }
            if o.get("danger") == Some(&json!(true)) {
                x.insert("danger".into(), json!(true));
            }
            options.push(Value::Object(x));
        }
        let keys: Vec<String> = options.iter().map(|o| py_str(&o["key"])).collect();
        if keys.iter().collect::<BTreeSet<_>>().len() != keys.len() {
            return Err(Fail::value("选项的 key 重复了"));
        }
        let rec = sv(body, "rec");
        if !keys.contains(&rec) {
            return Err(Fail::value("要给推荐：rec 是其中一个选项的 key（用户 11-13：每件要你定的事都带推荐）"));
        }
        if let Some(check) = check {
            let mut words = vec![title.clone(), reason.clone(), reference.clone(), why.clone(), source.clone()];
            words.extend(options.iter().map(|o| format!("{} {}", py_str(&o["label"]), o.get("desc").map(py_str).unwrap_or_default())));
            check(&words.join(" ")).map_err(Fail::Value)?;
        }
        let mut extra = Map::new();
        extra.insert("ask_rec".into(), json!({"key": rec, "why": why}));
        let c = self.open("ask", &reference, &title, &reason, options, if source.is_empty() { "agent" } else { &source }, &link, extra);
        Ok(json!({"ok": true, "id": c.id}))
    }

    /// 用户在对话里已经直接拍板时，agent 撤回那张还开着的 ask 卡（别的卡种不许走这里关）
    pub fn ask_close(&self, body: &Map<String, Value>, ip: &str, check: Option<Check>) -> Res<Value> {
        let pick = |a: &str, b: &str| { let x = sv(body, a); strip(&if x.is_empty() { sv(body, b) } else { x }).to_string() };
        let (target, comment, source) = (pick("id", "ref"), pick("comment", "note"), strip(&sv(body, "source")).to_string());
        let n = |s: &str| s.chars().count();
        if target.is_empty() || n(&target) > 120 || n(&comment) > 500 || n(&source) > 60 {
            return Err(Fail::value("要有卡号或 ref（≤120 字），说明 ≤500 字，来源 ≤60 字"));
        }
        if let Some(check) = check.filter(|_| !comment.is_empty() || !source.is_empty()) {
            check(&format!("{comment} {source}")).map_err(Fail::Value)?;
        }
        let mut cards = self.cards.lock().unwrap();
        let by_id = cards.iter().position(|c| c.id == target && c.kind == "ask" && c.state == CardState::Open);
        let Some(i) = by_id.or_else(|| Self::find(&mut cards, "ask", &target)) else {
            return Err(Fail::value("没有找到这张还开着的「待你决定」卡（可能已处理过或卡号不对）"));
        };
        let prefix = if source.is_empty() { "已撤回".to_string() } else { format!("已撤回（{source}）") };
        let c = &mut cards[i];
        c.state = CardState::Done;
        (c.decided_at, c.decided_by, c.choice) = (json!(now()), json!(ip), Value::Null);
        c.text = if comment.is_empty() { Value::Null } else { json!(comment) };
        c.note = json!(cut(&if comment.is_empty() { prefix } else { format!("{prefix}：{comment}") }, 200));
        let out = json!({"ok": true, "id": c.id, "title": c.title, "ref": c.reference});
        self.save(&mut cards);
        Ok(out)
    }

    /// 往一张卡上补字段（动作卡回填执行结果）：处理状态不让这样改。卡不在了回 false
    pub fn annotate(&self, cid: &str, fields: Map<String, Value>) -> Res<bool> {
        let fixed = ["id", "kind", "ref", "state", "choice", "text", "decided_at", "decided_by"];
        let bad: BTreeSet<&str> = fields.keys().map(String::as_str).filter(|k| fixed.contains(k)).collect();
        if !bad.is_empty() {
            return Err(Fail::value(format!("这些字段不能这样改：{}", bad.into_iter().collect::<Vec<_>>().join("、"))));
        }
        let mut cards = self.cards.lock().unwrap();
        let Some(c) = cards.iter_mut().find(|c| c.id == cid) else { return Ok(false) };
        for (k, v) in fields {   // 原版 dict.update：前面那几个字段也能补（title、note……）
            c.set(k, v);
        }
        self.save(&mut cards);
        Ok(true)
    }

    /// 别处已经处理了（房间页直接点了继续 / 停）就关
    pub fn close(&self, kind: &str, reference: &str, by: &str, note: &str, choice: Option<&str>) {
        let mut cards = self.cards.lock().unwrap();
        if let Some(i) = Self::find(&mut cards, kind, reference) {
            let c = &mut cards[i];
            c.state = CardState::Done;
            (c.decided_at, c.decided_by, c.note) = (json!(now()), json!(by), json!(note));
            if let Some(ch) = choice.filter(|s| !s.is_empty()) {
                c.choice = json!(ch);
            }
            self.save(&mut cards);
        }
    }

    /// 还开着的、类别在 kinds 里的卡：(类别, 指向)
    pub fn open_of(&self, kinds: &[&str]) -> Vec<(String, String)> {
        self.cards.lock().unwrap().iter().filter(|c| c.state == CardState::Open && kinds.contains(&c.kind.as_str())).map(|c| (c.kind.clone(), c.reference.clone())).collect()
    }

    pub fn view(&self) -> Value {
        let cs: Vec<Card> = self.cards.lock().unwrap().clone();
        let (sayers, groupers, batch) = { let h = self.hooks.lock().unwrap(); (h.sayers.clone(), h.groupers.clone(), h.batch.clone()) };
        let mut op: Vec<&Card> = cs.iter().filter(|c| c.state == CardState::Open).collect();
        let made = |c: &Card| c.created.as_f64().unwrap_or(0.0);
        op.sort_by(|a, b| made(b).partial_cmp(&made(a)).unwrap_or(std::cmp::Ordering::Equal));
        let mut done: Vec<&Card> = cs.iter().filter(|c| c.state != CardState::Open).collect();
        let at = |c: &Card| c.decided_at.as_f64().unwrap_or(0.0);
        done.sort_by(|a, b| at(b).partial_cmp(&at(a)).unwrap_or(std::cmp::Ordering::Equal));
        let open: Vec<Value> = op.iter().map(|c| {
            let mut v = c.json();
            let m = v.as_object_mut().unwrap();
            m.insert("say".into(), sayers.get(&c.kind).and_then(|f| f(c)).map_or(Value::Null, |s| json!(s)));
            let fallback = || (c.kind.clone(), if truthy(Some(&c.source)) { py_str(&c.source) } else { c.kind.clone() });
            let (gk, gl) = groupers.get(&c.kind).map_or_else(fallback, |f| f(c).unwrap_or_else(fallback));
            m.insert("group_key".into(), json!(gk));
            m.insert("group_label".into(), json!(gl));
            let keys: BTreeSet<String> = c.keys().into_iter().collect();
            let b: Vec<&String> = batch.get(&c.kind).map(|s| s.intersection(&keys).collect()).unwrap_or_default();
            m.insert("batch".into(), json!(b));
            m.insert("rec".into(), self.rec_of(c));
            v
        }).collect();
        let recent: Vec<Value> = done.iter().take(30).map(|c| c.json()).collect();
        json!({"ok": true, "count": open.len(), "open": open, "recent": recent})
    }

    /// 点一张卡：先记成处理过、再调处理函数（房间继续后会自己来关）；Gone 留在处理过、记一句没用上；别的错退回打开
    pub fn decide(&self, body: &Map<String, Value>, ip: &str) -> Res<Value> {
        let (cid, choice, text) = (sv(body, "id"), sv(body, "choice"), strip(&sv(body, "text")).to_string());
        if text.chars().count() > 2000 {
            return Err(Fail::value("最多 2000 字"));
        }
        let (card, f) = {
            let mut cards = self.cards.lock().unwrap();
            let Some(i) = cards.iter().position(|c| c.id == cid && c.state == CardState::Open) else {
                return Err(Fail::value("这张卡已经处理过了或不存在"));
            };
            if !cards[i].keys().contains(&choice) {
                return Err(Fail::value("没有这个选项"));
            }
            let f = {
                let hooks = self.hooks.lock().unwrap();
                let f = hooks.handlers.get(&cards[i].kind).cloned()
                    .ok_or_else(|| Fail::value("这一类卡没有处理函数（舰桥重启后还没接上？）"))?;
                if let Some(check) = &hooks.choice_guard { check(&cards[i], &choice)?; }
                f
            };
            let mut card = cards[i].clone();
            if let Some(chk) = body.get("check").filter(|v| !v.is_null() && *v != &json!("")) {
                card.extra.insert("req_check".into(), chk.clone());
            }
            let c = &mut cards[i];
            c.state = CardState::Done;
            (c.choice, c.decided_at, c.decided_by) = (json!(choice), json!(now()), json!(ip));
            c.text = if text.is_empty() { Value::Null } else { json!(text) };
            self.save(&mut cards);
            (card, f)
        };
        if let Err(e) = f(&card, &choice, &text, ip) {
            let mut cards = self.cards.lock().unwrap();
            if let Some(c) = cards.iter_mut().find(|c| c.id == cid) {
                match &e {
                    HandlerErr::Gone(why) => c.note = json!(cut(&format!("没用上：{why}"), 200)),   // 等的事已经过去了：退回打开就成了一张没人关的卡
                    _ => {
                        c.state = CardState::Open;
                        (c.choice, c.text, c.decided_at, c.decided_by) = (Value::Null, Value::Null, Value::Null, Value::Null);
                    }
                }
                self.save(&mut cards);
            }
            return Err(e.fail());
        }
        Ok(self.view())
    }

    /// 同一个选项批量处理：先整批核对（都开着、这一类卡这个选项登记过能批量），有一张不行就整批拒绝；然后逐张 decide
    pub fn decide_many(&self, body: &Map<String, Value>, ip: &str) -> Res<Value> {
        let choice = sv(body, "choice");
        let ids: Vec<String> = match body.get("ids") {
            Some(Value::Array(a)) if !a.is_empty() && a.len() <= BATCH_MAX => a.iter().map(py_str).collect(),
            _ => vec![],
        };
        if ids.is_empty() || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(Fail::value(format!("ids 要是 1–{BATCH_MAX} 个不重复的卡号")));
        }
        {
            let cards = self.cards.lock().unwrap();
            let batch = self.hooks.lock().unwrap().batch.clone();
            for cid in &ids {
                let Some(c) = cards.iter().find(|c| &c.id == cid && c.state == CardState::Open) else {
                    return Err(Fail::value(format!("卡 {cid} 已经处理过了或不存在：整批没动")));
                };
                if !batch.get(&c.kind).is_some_and(|b| b.contains(&choice)) || !c.keys().contains(&choice) {
                    return Err(Fail::value(format!("「{}」不能批量选这一项（合并、丢弃、收工这类要逐张点）：整批没动", cut(&c.title, 40))));
                }
            }
        }
        let (mut done, mut failed) = (vec![], vec![]);
        for cid in &ids {
            let mut b = Map::new();
            b.insert("id".into(), json!(cid));
            b.insert("choice".into(), json!(choice));
            match self.decide(&b, ip) {
                Ok(_) => done.push(json!(cid)),
                Err(e) => failed.push(json!({"id": cid, "error": cut(&e.text(), 200)})),   // 一张没处理成：记下，接着处理别的
            }
        }
        let mut v = self.view();
        v["done"] = json!(done);
        v["failed"] = json!(failed);
        Ok(v)
    }

    /// 全部按推荐：每张的 choice 必须等于它现在的推荐（推荐变了整批拒绝）；然后逐张 decide
    pub fn decide_rec(&self, body: &Map<String, Value>, ip: &str) -> Res<Value> {
        let items = match body.get("items") {
            Some(Value::Array(a)) if !a.is_empty() && a.len() <= BATCH_MAX && a.iter().all(Value::is_object) => a.clone(),
            _ => return Err(Fail::value(format!("items 要是 1–{BATCH_MAX} 个 {{id, choice}}"))),
        };
        let ids: Vec<String> = items.iter().map(|x| sv(x.as_object().unwrap(), "id")).collect();
        if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(Fail::value("卡号重复了"));
        }
        let cs: Vec<Card> = { let cards = self.cards.lock().unwrap(); cards.iter().filter(|c| ids.contains(&c.id) && c.state == CardState::Open).cloned().collect() };
        for (x, cid) in items.iter().zip(&ids) {
            let Some(c) = cs.iter().find(|c| &c.id == cid) else {
                return Err(Fail::value(format!("卡 {cid} 已经处理过了或不存在：整批没动")));
            };
            let rec = self.rec_of(c);
            if rec.is_null() {
                return Err(Fail::value(format!("「{}」没有推荐，要你自己选：整批没动", cut(&c.title, 40))));
            }
            if py_str(&rec["key"]) != sv(x.as_object().unwrap(), "choice") {
                return Err(Fail::value(format!("「{}」的推荐变了（现在是「{}」）：整批没动，刷新再看", cut(&c.title, 40), py_str(&rec["label"]))));
            }
        }
        let (mut done, mut failed) = (vec![], vec![]);
        for (x, cid) in items.iter().zip(&ids) {
            let mut b = Map::new();
            b.insert("id".into(), json!(cid));
            b.insert("choice".into(), x["choice"].clone());
            match self.decide(&b, ip) {
                Ok(_) => done.push(json!({"id": cid, "choice": x["choice"]})),
                Err(e) => failed.push(json!({"id": cid, "error": cut(&e.text(), 200)})),
            }
        }
        let mut v = self.view();
        v["done"] = json!(done);
        v["failed"] = json!(failed);
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("bridge-cards-{}", crate::sign::hex(&crate::sign::random(6))));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn new_cards() -> (Cards, PathBuf) {
        let d = tmpdir();
        (Cards::new(&d, Arc::new(|_, _| {}), Arc::new(String::new)), d)
    }

    type Calls = Arc<Mutex<Vec<Value>>>;

    /// 和 tests-data/cards_scenarios.py 的 setup 一样的处理函数、人话、归并、批量、推荐
    fn setup(c: &Cards) -> Calls {
        let calls: Calls = Arc::default();
        for kind in ["k-ok", "ask"] {
            let calls = calls.clone();
            c.on(kind, Arc::new(move |card: &Card, ch: &str, text: &str, ip: &str| {
                calls.lock().unwrap().push(json!([kind, card.reference, ch, text, ip, card.extra.get("req_check")]));
                Ok(())
            }));
        }
        c.on("k-bad", Arc::new(|_: &Card, _: &str, _: &str, _: &str| Err(HandlerErr::Value("处理不了".into()))));
        c.on("k-gone", Arc::new(|_: &Card, _: &str, _: &str, _: &str| Err(HandlerErr::Gone("房间已经结束了".into()))));
        c.on("k-boom", Arc::new(|_: &Card, _: &str, _: &str, _: &str| Err(HandlerErr::Other("RuntimeError".into(), "炸了".into()))));
        c.say_with("k-ok", Arc::new(|card: &Card| Some(format!("说：{}", card.title))));
        c.say_with("k-bad", Arc::new(|_: &Card| None));
        c.group_with("k-ok", Arc::new(|card: &Card| {
            let p = card.reference.split('-').next().unwrap_or("").to_string();
            Some((format!("g:{p}"), format!("组 {p}")))
        }));
        c.group_with("k-boom", Arc::new(|_: &Card| None));
        c.batchable("k-ok", &["keep"]);
        c.batchable("k-bad", &["keep"]);
        c.recommend_with("k-ok", Arc::new(|card: &Card| Some(if card.reference.ends_with('1') { ("keep".into(), "先留着".into()) } else { ("go".into(), "可以走".into()) })));
        c.recommend_with("ask", Arc::new(|card: &Card| {
            let r = card.extra.get("ask_rec")?;
            Some((py_str(r.get("key")?), r.get("why").map(py_str).unwrap_or_default()))
        }));
        c.recommend_with("k-boom", Arc::new(|_: &Card| Some(("nope".into(), "不是它的选项".into()))));
        calls
    }

    fn norm(x: &Value, ids: &[String], key: Option<&str>) -> Value {
        match x {
            Value::String(s) => {
                let mut s = s.clone();
                for (i, id) in ids.iter().enumerate() {
                    s = s.replace(id, &format!("#{}", i + 1));
                }
                json!(s)
            }
            Value::Number(_) if matches!(key, Some("created" | "decided_at")) => json!("T"),
            Value::Array(a) => Value::Array(a.iter().map(|v| norm(v, ids, None)).collect()),
            Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (py_str(&norm(&json!(k), ids, None)), norm(v, ids, Some(k)))).collect()),
            other => other.clone(),
        }
    }

    fn real(x: &Value, ids: &[String]) -> Value {
        match x {
            Value::String(s) if s.starts_with('#') && s[1..].parse::<usize>().is_ok() => json!(ids[s[1..].parse::<usize>().unwrap() - 1]),
            Value::Array(a) => Value::Array(a.iter().map(|v| real(v, ids)).collect()),
            Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), real(v, ids))).collect()),
            other => other.clone(),
        }
    }

    /// tests-data/cards_scenarios.jsonl 是 cards_scenarios.py 在原版上跑出来的：每一步的结果、存盘的文件都要一样
    #[test]
    fn same_as_python() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/cards_scenarios.jsonl")).expect("先跑 tests-data/cards_scenarios.py");
        let mut steps_n = 0;
        for line in text.lines() {
            let sc: Value = serde_json::from_str(line).unwrap();
            let (c, dir) = new_cards();
            let calls = setup(&c);
            let mut ids: Vec<String> = Vec::new();
            for st in sc["steps"].as_array().unwrap() {
                let s = |k: &str| st[k].as_str().unwrap_or("").to_string();
                let words: Vec<String> = st["deny"].as_array().map(|a| a.iter().map(py_str).collect()).unwrap_or_default();
                let deny = |t: &str| if words.iter().any(|w| t.contains(w.as_str())) { Err("命中受限清单".to_string()) } else { Ok(()) };
                let check: Option<Check> = if words.is_empty() { None } else { Some(&deny) };
                let body = || real(&st["body"], &ids).as_object().cloned().unwrap_or_default();
                let res: Res<Value> = match st["op"].as_str().unwrap() {
                    "open" => {
                        let card = c.open(&s("kind"), &s("ref"), &s("title"), &s("reason"), st["options"].as_array().unwrap().clone(), &s("source"), &s("link"),
                                          st["extra"].as_object().cloned().unwrap_or_default());
                        if !ids.contains(&card.id) {
                            ids.push(card.id.clone());
                        }
                        Ok(card.json())
                    }
                    "ask" => c.ask(&body(), &s("ip"), check).inspect(|v| {
                        let id = py_str(&v["id"]);
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }),
                    "ask_close" => c.ask_close(&body(), &s("ip"), check),
                    "annotate" => c.annotate(&py_str(&real(&st["id"], &ids)), st["fields"].as_object().cloned().unwrap()).map(|b| json!(b)),
                    "close" => {
                        c.close(&s("kind"), &s("ref"), &s("by"), &s("note"), st["choice"].as_str());
                        Ok(Value::Null)
                    }
                    "decide" => c.decide(&body(), &s("ip")),
                    "decide_many" => c.decide_many(&body(), &s("ip")),
                    "decide_rec" => c.decide_rec(&body(), &s("ip")),
                    "view" => Ok(c.view()),
                    "open_refs" => Ok(json!(c.open_refs())),
                    "calls" => Ok(json!(*calls.lock().unwrap())),
                    "file" => Ok(py::load_json(&c.file).unwrap()),
                    other => panic!("不认识 {other}"),
                };
                let got = match res {
                    Ok(v) => json!({"ok": norm(&v, &ids, None)}),
                    Err(f) => {
                        let kind = match &f { Fail::Value(_) => "ValueError".to_string(), Fail::Other(k, _) => k.clone(), _ => "?".into() };
                        json!({"err": kind, "msg": norm(&json!(f.text()), &ids, None)})
                    }
                };
                assert_eq!(got, st["out"], "{} 的这一步：{}", sc["name"], st);
                steps_n += 1;
            }
            let _ = std::fs::remove_dir_all(dir);
        }
        assert!(steps_n > 60, "步数太少：{steps_n}");
    }

    // ---- tools/test_cards.py 的每一项（审批卡的归并、批量处理、推荐、agent 开的卡） ----

    fn merge_opts() -> Vec<Value> {
        vec![json!({"key": "merge", "label": "合并到 main"}), json!({"key": "keep", "label": "留着分支"}), json!({"key": "discard", "label": "丢弃", "danger": true})]
    }

    struct T {
        c: Cards,
        calls: Calls,
        dir: PathBuf,
    }

    impl T {
        fn new() -> T {
            let (c, dir) = new_cards();
            let calls: Calls = Arc::default();
            for kind in ["room-merge", "duty-finish"] {
                let calls = calls.clone();
                c.on(kind, Arc::new(move |card: &Card, ch: &str, _: &str, _: &str| {
                    calls.lock().unwrap().push(json!([card.reference, ch]));
                    Ok(())
                }));
            }
            c.group_with("room-merge", Arc::new(|card: &Card| {
                let p = card.reference.split('-').next().unwrap_or("").to_string();
                Some((format!("room-merge:{p}"), format!("房间分支 · {p}")))
            }));
            c.batchable("room-merge", &["keep"]);
            T { c, calls, dir }
        }
        fn merge(&self, r: &str) -> String {
            self.c.open("room-merge", r, &format!("「{r}」的改动"), "要不要合并", merge_opts(), "协作室", &format!("#rooms?id={r}"), Map::new()).id
        }
        fn finish(&self, opts: Value) -> String {
            self.c.open("duty-finish", "mac:/x", "收工", "要不要提交", opts.as_array().unwrap().clone(), "值班员", "", Map::new()).id
        }
        fn recs(&self) {
            self.c.recommend_with("room-merge", Arc::new(|card: &Card| Some(if card.reference.ends_with("ok") { ("merge".into(), "验收过了".into()) } else { ("keep".into(), "先留着".into()) })));
            self.c.recommend_with("duty-finish", Arc::new(|_: &Card| Some(("finish".into(), "收工保住改动".into()))));
        }
        fn calls(&self) -> Vec<Value> {
            let mut v = self.calls.lock().unwrap().clone();
            v.sort_by_key(|x| x.to_string());
            v
        }
    }

    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn view_groups_cards_and_lists_batch_choices() {
        let t = T::new();
        let (a, b) = (t.merge("player-1"), t.merge("player-2"));
        let f = t.finish(json!([{"key": "finish", "label": "收工"}, {"key": "skip", "label": "不了"}]));
        let v = t.c.view();
        let get = |id: &str| v["open"].as_array().unwrap().iter().find(|x| x["id"] == json!(id)).unwrap().clone();
        assert_eq!((get(&a)["group_key"].clone(), get(&b)["group_key"].clone()), (json!("room-merge:player"), json!("room-merge:player")));
        assert_eq!(get(&a)["batch"], json!(["keep"]));
        assert_eq!((get(&f)["group_key"].clone(), get(&f)["group_label"].clone(), get(&f)["batch"].clone()), (json!("duty-finish"), json!("值班员"), json!([])));
    }

    #[test]
    fn batch_keep_closes_all_and_calls_handler_for_each() {
        let t = T::new();
        let ids: Vec<String> = (0..5).map(|i| t.merge(&format!("player-{i}"))).collect();
        let out = t.c.decide_many(&obj(json!({"ids": ids, "choice": "keep"})), "127.0.0.1").unwrap();
        assert_eq!((out["done"].clone(), out["failed"].clone(), out["count"].clone()), (json!(ids), json!([]), json!(0)));
        assert_eq!(t.calls(), (0..5).map(|i| json!([format!("player-{i}"), "keep"])).collect::<Vec<_>>());
    }

    #[test]
    fn mixed_or_unbatchable_batch_is_rejected_whole() {
        let t = T::new();
        let (a, b) = (t.merge("player-1"), t.merge("player-2"));
        let f = t.finish(json!([{"key": "finish", "label": "收工"}, {"key": "keep", "label": "留着"}]));
        for body in [json!({"ids": [a, b], "choice": "merge"}), json!({"ids": [a, b], "choice": "discard"}), json!({"ids": [a, f], "choice": "keep"}),
                     json!({"ids": [a, "没有"], "choice": "keep"}), json!({"ids": [a, a], "choice": "keep"}), json!({"ids": [], "choice": "keep"}), json!({"ids": "x", "choice": "keep"})] {
            assert!(t.c.decide_many(&obj(body.clone()), "127.0.0.1").is_err(), "{body}");
        }
        assert!(t.calls().is_empty());
        assert_eq!(t.c.view()["count"], json!(3));
    }

    #[test]
    fn already_decided_card_rejects_batch() {
        let t = T::new();
        let (a, b) = (t.merge("player-1"), t.merge("player-2"));
        t.c.decide(&obj(json!({"id": a, "choice": "keep"})), "127.0.0.1").unwrap();
        assert!(t.c.decide_many(&obj(json!({"ids": [a, b], "choice": "keep"})), "127.0.0.1").is_err());
        assert_eq!(t.calls(), vec![json!(["player-1", "keep"])]);
    }

    #[test]
    fn disabled_suite_does_not_record_a_choice_or_call_the_handler() {
        let t = T::new();
        let id = t.merge("player-1");
        let before = std::fs::read(&t.c.file).unwrap();
        t.c.guard_choices(|_, _| Err(Fail::value("套件已关闭")));
        let choice = obj(json!({"id": id, "choice": "keep"}));
        assert!(t.c.decide(&choice, "127.0.0.1").is_err());
        assert!(t.calls().is_empty());
        assert_eq!(std::fs::read(&t.c.file).unwrap(), before);
        t.c.guard_choices(|_, _| Ok(()));
        t.c.decide(&choice, "127.0.0.1").unwrap();
        assert_eq!(t.calls(), vec![json!(["player-1", "keep"])]);
    }

    #[test]
    fn one_handler_failure_is_reported_and_that_card_stays_open() {
        let t = T::new();
        let ids: Vec<String> = (0..3).map(|i| t.merge(&format!("player-{i}"))).collect();
        let calls = t.calls.clone();
        t.c.on("room-merge", Arc::new(move |card: &Card, ch: &str, _: &str, _: &str| {
            if card.reference == "player-1" {
                return Err(HandlerErr::Value("房间没了".into()));
            }
            calls.lock().unwrap().push(json!([card.reference, ch]));
            Ok(())
        }));
        let out = t.c.decide_many(&obj(json!({"ids": ids, "choice": "keep"})), "127.0.0.1").unwrap();
        assert_eq!(out["done"], json!([ids[0], ids[2]]));
        let failed = out["failed"].as_array().unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["id"], json!(ids[1]));
        assert!(py_str(&failed[0]["error"]).contains("房间没了"));
        let open: Vec<Value> = t.c.view()["open"].as_array().unwrap().iter().map(|x| x["id"].clone()).collect();
        assert_eq!(open, vec![json!(ids[1])]);
    }

    #[test]
    fn batch_limit() {
        let t = T::new();
        let ids: Vec<String> = (0..=BATCH_MAX).map(|i| i.to_string()).collect();
        assert!(t.c.decide_many(&obj(json!({"ids": ids, "choice": "keep"})), "127.0.0.1").is_err());
    }

    #[test]
    fn view_carries_recommendation_with_label_and_why() {
        let t = T::new();
        t.recs();
        let (a, b) = (t.merge("p-ok"), t.merge("p-bad"));
        let f = t.finish(json!([{"key": "finish", "label": "收工"}, {"key": "skip", "label": "不了"}]));
        let v = t.c.view();
        let get = |id: &str| v["open"].as_array().unwrap().iter().find(|x| x["id"] == json!(id)).unwrap().clone();
        assert_eq!(get(&a)["rec"], json!({"key": "merge", "label": "合并到 main", "why": "验收过了"}));
        assert_eq!(get(&b)["rec"]["key"], json!("keep"));
        assert_eq!(get(&f)["rec"]["label"], json!("收工"));
    }

    #[test]
    fn no_or_broken_or_foreign_recommendation_is_none() {
        let t = T::new();
        let a = t.merge("p-1");
        assert!(t.c.view()["open"][0]["rec"].is_null());   // 没登记
        t.c.recommend_with("room-merge", Arc::new(|_: &Card| None));
        assert!(t.c.view()["open"][0]["rec"].is_null());   // 算不出来
        t.c.recommend_with("room-merge", Arc::new(|_: &Card| Some(("nuke".into(), "不是它的选项".into()))));
        assert!(t.c.view()["open"][0]["rec"].is_null());
        assert!(t.c.decide_rec(&obj(json!({"items": [{"id": a, "choice": "nuke"}]})), "127.0.0.1").is_err());   // 没有推荐的卡不能「按推荐」
        assert!(t.calls().is_empty());
    }

    #[test]
    fn decide_rec_applies_each_cards_own_recommendation() {
        let t = T::new();
        t.recs();
        let (a, b) = (t.merge("p-ok"), t.merge("p-bad"));
        let f = t.finish(json!([{"key": "finish", "label": "收工"}, {"key": "skip", "label": "不了"}]));
        let out = t.c.decide_rec(&obj(json!({"items": [{"id": a, "choice": "merge"}, {"id": b, "choice": "keep"}, {"id": f, "choice": "finish"}]})), "127.0.0.1").unwrap();
        let chosen: Vec<Value> = out["done"].as_array().unwrap().iter().map(|x| x["choice"].clone()).collect();
        assert_eq!(chosen, vec![json!("merge"), json!("keep"), json!("finish")]);
        assert_eq!((out["failed"].clone(), out["count"].clone()), (json!([]), json!(0)));
        assert_eq!(t.calls(), vec![json!(["mac:/x", "finish"]), json!(["p-bad", "keep"]), json!(["p-ok", "merge"])]);
    }

    #[test]
    fn decide_rec_rejects_whole_batch_when_a_recommendation_changed() {
        let t = T::new();
        t.recs();
        let (a, b) = (t.merge("p-ok"), t.merge("p-bad"));
        for body in [json!({"items": [{"id": a, "choice": "merge"}, {"id": b, "choice": "merge"}]}), json!({"items": [{"id": a, "choice": "merge"}, {"id": "没有", "choice": "keep"}]}),
                     json!({"items": [{"id": a, "choice": "merge"}, {"id": a, "choice": "merge"}]}), json!({"items": []}), json!({"items": "x"}), json!({})] {
            assert!(t.c.decide_rec(&obj(body.clone()), "127.0.0.1").is_err(), "{body}");
        }
        assert!(t.calls().is_empty());
        assert_eq!(t.c.view()["count"], json!(2));
    }

    #[test]
    fn annotate_backfills_fields_but_not_the_decision() {
        let t = T::new();
        let cid = t.merge("r1-a");
        let mut run = json!({"state": "running", "steps": [{"state": "doing"}]});
        assert!(t.c.annotate(&cid, obj(json!({"run": run.clone(), "note2": "x"}))).unwrap());
        run["steps"][0]["state"] = json!("ok");   // 调用方后来改的不影响卡上存的
        let c = t.c.view()["open"][0].clone();
        assert_eq!((c["run"]["steps"][0]["state"].clone(), c["note2"].clone(), c["state"].clone()), (json!("doing"), json!("x"), json!("open")));
        for bad in [json!({"state": "done"}), json!({"choice": "keep"}), json!({"id": "y"}), json!({"decided_by": "1.2.3.4"})] {
            assert!(t.c.annotate(&cid, obj(bad)).is_err());
        }
        assert!(!t.c.annotate("nope", obj(json!({"run": run}))).unwrap());
        assert!(t.c.file.exists());
    }

    #[test]
    fn agent_ask_card_needs_options_and_recommendation() {
        let t = T::new();
        t.c.on("ask", Arc::new(|_: &Card, _: &str, _: &str, _: &str| Ok(())));
        t.c.recommend_with("ask", Arc::new(|card: &Card| {
            let r = card.extra.get("ask_rec")?;
            Some((py_str(r.get("key")?), r.get("why").map(py_str).unwrap_or_default()))
        }));
        let body = json!({"title": "T9 怎么办", "reason": "94%", "source": "claude@win-laptop", "ref": "t9",
                          "options": [{"key": "move", "label": "挪走", "desc": "今晚挪"}, {"key": "wait", "label": "等着"}], "rec": "move", "why": "最省事"});
        let with = |k: &str, v: Value| { let mut b = body.clone(); b[k] = v; obj(b) };
        for (bad, msg) in [(with("rec", json!("")), "要给推荐"), (with("options", json!([{"key": "move", "label": "挪走"}])), "2–4"), (with("title", json!("")), "标题"),
                           (with("options", json!([{"key": "A B", "label": "x"}, {"key": "b", "label": "y"}])), "key"), (with("link", json!("javascript:x")), "锚点")] {
            let e = t.c.ask(&bad, "10.0.0.1", None).unwrap_err();
            assert!(e.text().contains(msg), "{} 里没有 {msg}", e.text());
        }
        let cid = t.c.ask(&obj(body.clone()), "10.0.0.1", None).unwrap()["id"].clone();
        assert_eq!(t.c.ask(&with("reason", json!("95%")), "10.0.0.1", None).unwrap()["id"], cid);   // 同一个 ref：只更新
        let v = t.c.view()["open"].clone();
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!((v[0]["kind"].clone(), v[0]["reason"].clone(), v[0]["rec"]["key"].clone(), v[0]["rec"]["why"].clone(), v[0]["options"][0]["desc"].clone()),
                   (json!("ask"), json!("95%"), json!("move"), json!("最省事"), json!("今晚挪")));
        let no = |s: &str| if s.contains("机密") { Err("命中受限清单".to_string()) } else { Ok(()) };
        let mut secret = body.clone();
        secret["ref"] = json!("x");
        secret["options"] = json!([{"key": "a", "label": "看机密目录"}, {"key": "b", "label": "不看"}]);
        secret["rec"] = json!("b");
        assert!(t.c.ask(&obj(secret), "10.0.0.1", Some(&no)).is_err());
        t.c.decide(&obj(json!({"id": cid, "choice": "wait", "text": "先不动"})), "10.0.0.1").unwrap();
        let done = t.c.view()["recent"][0].clone();
        assert_eq!((done["kind"].clone(), done["choice"].clone(), done["text"].clone()), (json!("ask"), json!("wait"), json!("先不动")));
    }

    #[test]
    fn fb0041_ask_close_by_id_or_ref_only_closes_ask_cards() {
        let t = T::new();
        let rm = t.merge("p-protect");
        let opts = json!([{"key": "a", "label": "A"}, {"key": "b", "label": "B"}]);
        let a1 = py_str(&t.c.ask(&obj(json!({"title": "选哪个", "options": opts, "rec": "a", "ref": "ref-1"})), "127.0.0.1", None).unwrap()["id"]);
        let a2 = py_str(&t.c.ask(&obj(json!({"title": "第二张", "options": opts, "rec": "b", "ref": "ref-2"})), "127.0.0.1", None).unwrap()["id"]);
        assert!(t.c.ask_close(&obj(json!({"id": rm, "comment": "越权"})), "127.0.0.1", None).is_err());   // 别的卡种不能这样关
        let hit = |s: &str| if s.contains("badword") { Err("hit".to_string()) } else { Ok(()) };
        assert!(t.c.ask_close(&obj(json!({"id": a1, "comment": "badword"})), "127.0.0.1", Some(&hit)).is_err());
        assert_eq!(t.c.ask_close(&obj(json!({"id": a1, "source": "spoof-agent", "comment": "用户在对话里已定只派 codex"})), "127.0.0.1", None).unwrap()["ok"], json!(true));
        assert_eq!(t.c.ask_close(&obj(json!({"ref": "ref-2"})), "127.0.0.1", None).unwrap()["id"], json!(a2));
        let v = t.c.view();
        let open: Vec<Value> = v["open"].as_array().unwrap().iter().map(|x| x["id"].clone()).collect();
        assert_eq!(open, vec![json!(rm)]);
        let d1 = v["recent"].as_array().unwrap().iter().find(|x| x["id"] == json!(a1)).unwrap().clone();
        assert!(d1["choice"].is_null());
        assert_eq!(d1["decided_by"], json!("127.0.0.1"));
        assert!(py_str(&d1["note"]).contains("已撤回（spoof-agent）"));
    }

    /// TLA+ 规格守的那条（NoReopenedOrphan、AllClosedAtEnd 的代码那一半）：Gone 不退回打开，别的错退回打开
    #[test]
    fn gone_stays_done_other_errors_reopen() {
        let t = T::new();
        let (g, b) = (t.merge("g-1"), t.merge("b-1"));
        t.c.on("room-merge", Arc::new(|card: &Card, _: &str, _: &str, _: &str| {
            if card.reference == "g-1" { Err(HandlerErr::Gone("房间已经结束了".into())) } else { Err(HandlerErr::Value("没在等".into())) }
        }));
        assert!(t.c.decide(&obj(json!({"id": g, "choice": "keep"})), "h").is_err());
        assert!(t.c.decide(&obj(json!({"id": b, "choice": "keep"})), "h").is_err());
        let v = t.c.view();
        assert_eq!(v["open"].as_array().unwrap().iter().map(|x| x["id"].clone()).collect::<Vec<_>>(), vec![json!(b)]);
        assert_eq!(v["recent"][0]["note"], json!("没用上：房间已经结束了"));
    }
}
