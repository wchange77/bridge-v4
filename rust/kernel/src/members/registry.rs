use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use fancy_regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{auth::NodeScope, config, kitcall, py, sign};
use super::password;
use super::store::{self, Audit, Error, Result, Table, invalid};

const ROLES: [(&str, &str); 3] = [("owner", "管理员"), ("member", "成员"), ("guest", "访客")];
const LEVELS: [(&str, &str); 5] = [("ro", "只读"), ("handback", "交卷"), ("merge", "合并"), ("owner", "项目所有者"), ("rw", "读写")];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level { Read, Handback, Merge, Owner }

impl Level {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Read => "ro",
            Self::Handback => "handback",
            Self::Merge => "merge",
            Self::Owner => "owner",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "ro" => Some(Self::Read),
            "handback" => Some(Self::Handback),
            "rw" | "merge" => Some(Self::Merge),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }

    pub(crate) fn owns_handback(member: &str, path: &str) -> bool {
        valid_id(member) && path.strip_prefix("handback/").and_then(|p| p.split_once('/'))
            .is_some_and(|(owner, rest)| owner == member && !rest.is_empty())
    }
}
static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[a-z][a-z0-9_-]{1,31}\z").unwrap());
static PROJECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]{1,99}\z").unwrap());
static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"\A(ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp(?:256|384|521)|sk-ssh-ed25519@openssh\.com|sk-ecdsa-sha2-nistp256@openssh\.com) ([A-Za-z0-9+/]{40,}={0,3})(?: ([A-Za-z0-9_.@+-]{1,80}))?\z"
).unwrap());

pub(crate) fn valid_id(s: &str) -> bool { ID.is_match(s).unwrap_or(false) }
pub(crate) fn valid_project(s: &str) -> bool { PROJECT.is_match(s).unwrap_or(false) }
pub(crate) fn valid_key(s: &str) -> bool { KEY.is_match(s).unwrap_or(false) }
pub(super) fn role_name(s: &str) -> &'static str { ROLES.iter().find(|(k, _)| *k == s).map_or("?", |(_, v)| v) }
pub(super) fn level_name(s: &str) -> &'static str {
    LEVELS.iter().find(|(k, _)| *k == s).map_or("", |(_, name)| name)
}

pub(crate) fn val(v: &Value) -> String {
    if config::truthy(Some(v)) { py::py_str(v) } else { String::new() }
}
pub(crate) fn low(s: &str) -> String { py::strip(s).to_lowercase() }
pub(super) fn lower(v: &Value) -> String { low(&val(v)) }
pub(crate) fn map(v: &Value) -> impl Iterator<Item = (&String, &Value)> { v.as_object().into_iter().flatten() }
pub(crate) fn list(v: &Value) -> &[Value] { v.as_array().map(Vec::as_slice).unwrap_or(&[]) }

fn sha(s: &str) -> String { sign::hex(&Sha256::digest(s.as_bytes())) }
fn object<'a>(v: &'a mut Value, k: &str) -> &'a mut Map<String, Value> {
    v[k].as_object_mut().expect("validated members table")
}
pub(crate) fn project_key<'a>(d: &'a Value, name: &str) -> Option<&'a String> {
    let name = low(name);
    map(&d["projects"]).map(|(k, _)| k).find(|k| low(k) == name)
}
pub(crate) fn active<'a>(d: &'a Value, mid: &str) -> Option<&'a Value> {
    let m = d["members"].get(mid)?;
    (m["status"] == "active" && m["role"].as_str().is_some_and(|s| role_name(s) != "?")).then_some(m)
}

pub(crate) fn grants(d: &Value, mid: &str) -> Option<BTreeMap<String, String>> {
    let Some(m) = active(d, mid) else { return Some(BTreeMap::new()); };
    if m["role"] == "owner" { return None; }
    Some(map(&d["grants"][mid]).filter_map(|(p, v)| {
        let lv = v.as_str().filter(|lv| !level_name(lv).is_empty())?;
        Some((low(p), if m["role"] == "guest" { "ro" } else { lv }.to_string()))
    }).collect())
}

pub(crate) fn level(d: &Value, mid: &str, project: &str) -> Option<Level> {
    grants(d, mid).map_or(Some(Level::Owner), |g| g.get(&low(project)).and_then(|v| Level::parse(v)))
}

pub(crate) fn repo_of<'a>(d: &'a Value, project: &str) -> &'a str {
    let repo = &d["projects"][project]["repo"];
    if config::truthy(Some(repo)) { return repo.as_str().unwrap_or(""); }
    d["projects"].as_object().and_then(|ps| ps.get_key_value(project)).map_or("", |(key, _)| key)
}

#[test]
fn invalid_repo_name_does_not_grant_the_default_repository() {
    let d = json!({"projects": {"invalid": {"repo": 17}, "default": {"repo": ""}}});
    assert_eq!(repo_of(&d, "invalid"), "");
    assert_eq!(repo_of(&d, "default"), "default");
}

pub(crate) struct Registry {
    root: PathBuf,
    data: Table,
    sessions: Table,
    pub(super) session_secs: i64,
    token_secs: i64,
    fails: Mutex<HashMap<String, Vec<f64>>>,
    audit: Audit,
    now: fn() -> f64,
}

#[derive(Clone, Copy)]
pub(crate) enum WriteBy<'a> {
    Local,
    Member { id: &'a str, token: &'a str, bearer: bool, owner_required: bool },
}

impl<'a> WriteBy<'a> {
    fn id(self) -> &'a str {
        match self { Self::Local => "cli", Self::Member { id, .. } => id }
    }
}

impl Registry {
    pub(crate) fn new(state: &Path, hours: f64, days: f64) -> Self {
        let root = state.join("members");
        let data = Table::new(&root, "members.json", json!({"version": 1, "members": {}, "projects": {}, "grants": {}}),
                              &["members", "projects", "grants"]);
        let sessions = Table::new(&root, "sessions.json", json!({"sessions": {}, "tokens": {}}), &["sessions", "tokens"]);
        Self { root, data, sessions, session_secs: (hours * 3600.0) as i64, token_secs: (days * 86400.0) as i64,
            fails: Mutex::new(HashMap::new()), audit: Audit::default(), now: sign::now_f64 }
    }

    pub(crate) fn data(&self) -> Result<Arc<Value>> { self.data.read() }

    pub(super) fn snapshot(&self) -> Result<(Arc<Value>, Arc<Value>)> {
        Ok((self.data.read()?, self.sessions.read()?))
    }

    pub(crate) fn audit(&self, who: &str, ip: &str, action: &str, what: &str, ok: bool, dedupe: u64) {
        self.audit.write(&self.root, (self.now)(), who, ip, action, what, ok, dedupe);
    }

    pub(super) fn audit_tail(&self, n: usize, mid: &str) -> Vec<Value> {
        Audit::tail(&self.root, n, &low(mid))
    }

    pub(super) fn authorized_write(&self, by: WriteBy<'_>) -> Result<std::fs::File> {
        let lock = store::lock(&self.root)?;
        if let WriteBy::Member { id, token, bearer, owner_required } = by {
            let (d, s) = self.snapshot()?;
            let (_, m) = self.identify(&d, &s, token, bearer).filter(|(active, _)| *active == id)
                .ok_or(Error::AuthenticationChanged)?;
            if owner_required && m["role"] != "owner" { return Err(Error::OwnerRequired); }
        }
        Ok(lock)
    }

    pub(super) fn authorized_link(&self, token: &str) -> Result<(std::fs::File, String, String)> {
        let lock = store::lock(&self.root)?;
        let (data, sessions) = self.snapshot()?;
        let (member, device) = self.identify_link(&data, &sessions, token).ok_or(Error::AuthenticationChanged)?;
        Ok((lock, member.to_string(), device.to_string()))
    }

    pub(crate) fn add_member(&self, mid: &str, name: &str, role: &str, pw: &str, by: WriteBy<'_>) -> Result<()> {
        let mid = low(mid);
        let name = py::cut(py::strip(name), 40);
        if !valid_id(&mid) { return Err(invalid("账号要 2–32 个字：小写字母开头，只用小写字母、数字、- 和 _")); }
        let label = role_name(role);
        if label == "?" { return Err(invalid("角色只能是 owner / member / guest")); }
        check_length(pw)?;
        let hash = password::hash(pw);
        let _lock = self.authorized_write(by)?;
        self.data.change(|d| {
            let members = object(d, "members");
            if members.contains_key(&mid) { return Err(invalid("这个账号已经有了")); }
            members.insert(mid.clone(), self.member_record(&mid, &name, role, hash));
            Ok(())
        })?;
        self.audit(by.id(), "", "add", &format!("{mid}（{label}）"), true, 0);
        Ok(())
    }

    fn member_record(&self, id: &str, name: &str, role: &str, hash: Value) -> Value {
        json!({"name": if name.is_empty() { id } else { name }, "role": role, "status": "active",
            "created": (self.now)(), "revoked_at": 0, "pw": hash, "keys": []})
    }

    #[cfg(unix)]
    pub(crate) fn bootstrap_owner(&self, id: &str, project: Option<&str>,
        password: impl FnOnce() -> Result<String>) -> Result<Arc<Value>> {
        let initial = self.data()?;
        let hash = if needs_first_owner(&initial, id)? {
            let password = password()?;
            check_length(&password)?;
            Some(password::hash(&password))
        } else { None };
        let _lock = self.authorized_write(WriteBy::Local)?;
        let current = self.data()?;
        let add_owner = needs_first_owner(&current, id)?;
        let project = project.filter(|name| project_key(&current, name).is_none());
        if add_owner || project.is_some() {
            self.data.change(|d| {
                if add_owner {
                    let hash = hash.ok_or_else(|| invalid("管理员已变化，请重新执行初始化"))?;
                    object(d, "members").insert(id.to_string(), self.member_record(id, id, "owner", hash));
                }
                if let Some(name) = project { self.register_in(d, name.to_owned(), name)?; }
                Ok(())
            })?;
            self.audit(WriteBy::Local.id(), "", "init-vessel", id, true, 0);
        }
        // Retry the directory sync even when the preceding run already published members.json.
        std::fs::File::open(&self.root).and_then(|dir| dir.sync_all())
            .map_err(|_| Error::Unavailable("成员目录无法同步".into()))?;
        self.data()
    }

    pub(super) fn set_password(&self, mid: &str, pw: &str, by: WriteBy<'_>, old: Option<&str>) -> Result<()> {
        let mid = low(mid);
        let d = self.data()?;
        let old_rec = &d["members"][&mid]["pw"];
        if old.is_some_and(|p| !password::matches(p, old_rec)) { return Err(invalid("旧密码不对")); }
        check_length(pw)?;
        let hash = password::hash(pw);
        let _lock = self.authorized_write(by)?;
        self.data.change(|d| {
            let rec = object(d, "members").get_mut(&mid).filter(|v| v.is_object()).ok_or_else(|| invalid("没有这个成员"))?;
            if old.is_some() && &rec["pw"] != old_rec { return Err(invalid("旧密码不对")); }
            rec["pw"] = hash;
            Ok(())
        })?;
        self.audit(by.id(), "", "password", &mid, true, 0);
        Ok(())
    }

    pub(super) fn set_active(&self, mid: &str, on: bool, by: WriteBy<'_>) -> Result<()> {
        let mid = low(mid);
        let _lock = self.authorized_write(by)?;
        self.data.change(|d| {
            let owners = map(&d["members"]).filter(|(_, m)| m["role"] == "owner" && m["status"] == "active").count();
            let m = object(d, "members").get_mut(&mid).filter(|v| v.is_object()).ok_or_else(|| invalid("没有这个成员"))?;
            if !on && m["role"] == "owner" && owners <= 1 {
                return Err(invalid("这是最后一个管理员，不能停用（先加一个管理员）"));
            }
            m["status"] = json!(if on { "active" } else { "disabled" });
            if !on { m["revoked_at"] = json!((self.now)()); }
            Ok(())
        })?;
        if !on {
            self.sessions.change(|d| {
                for kind in ["sessions", "tokens"] {
                    object(d, kind).retain(|_, v| v["member"] != mid);
                }
                Ok(())
            })?;
        }
        self.audit(by.id(), "", if on { "enable" } else { "disable" }, &mid, true, 0);
        Ok(())
    }

    pub(super) fn register(&self, name: &str, repo: &str, by: WriteBy<'_>, remove: bool) -> Result<()> {
        let name = py::strip(name);
        let repo = py::strip(repo);
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        if !valid_project(name) || (!repo.is_empty() && !valid_project(repo)) {
            return Err(invalid("项目名 / 仓名只用字母、数字、. - _，2–100 个字"));
        }
        let repo = if repo.is_empty() { name } else { repo };
        let _lock = self.authorized_write(by)?;
        self.data.change(|d| {
            let key = project_key(d, name).cloned().unwrap_or_else(|| name.to_string());
            if remove {
                object(d, "projects").shift_remove(&key);
                for g in object(d, "grants").values_mut().filter_map(Value::as_object_mut) {
                    g.retain(|p, _| low(p) != low(name));
                }
            } else {
                self.register_in(d, key, repo)?;
            }
            Ok(())
        })?;
        self.audit(by.id(), "", if remove { "project-remove" } else { "project" }, name, true, 0);
        Ok(())
    }

    fn register_in(&self, d: &mut Value, key: String, repo: &str) -> Result<()> {
        if map(&d["projects"]).any(|(k, _)| k != &key && low(repo_of(d, k)) == low(repo)) {
            return Err(invalid("这个 git 仓已经登记给别的项目了"));
        }
        let project = object(d, "projects").entry(key).or_insert_with(|| json!({"added": (self.now)()}));
        if !project.is_object() { return Err(Error::Unavailable("members.json 的格式不对".into())); }
        // A queued run belongs to this registration, even if the same name is
        // later assigned to another repository and then restored.
        if project["repo"] != repo {
            project["run_revision"] = json!(sign::hex(&sign::random(16)));
        }
        project["repo"] = json!(repo);
        Ok(())
    }

    pub(super) fn grant(&self, mid: &str, name: &str, lv: &str, by: WriteBy<'_>) -> Result<()> {
        let (mid, name) = (low(mid), py::strip(name));
        if !lv.is_empty() && level_name(lv).is_empty() {
            return Err(invalid("权限只能是 ro、handback、merge、owner 或空（收回），旧 rw 等同 merge"));
        }
        if !valid_project(name) { return Err(invalid("项目名只用字母、数字、. - _，2–100 个字")); }
        let _lock = self.authorized_write(by)?;
        let added = self.data.change(|d| {
            let m = d["members"].get(&mid).filter(|v| v.is_object()).ok_or_else(|| invalid("没有这个成员"))?;
            if m["role"] == "owner" { return Err(invalid("管理员本来就看得到全部项目")); }
            let existing = project_key(d, name).cloned();
            let added = !lv.is_empty() && existing.is_none();
            let key = existing.unwrap_or_else(|| name.to_string());
            if added { self.register_in(d, key.clone(), name)?; }
            let g = object(d, "grants").entry(mid.clone()).or_insert_with(|| json!({})).as_object_mut()
                .ok_or_else(|| Error::Unavailable("members.json 的格式不对".into()))?;
            let changed = g.iter().any(|(p, old)| low(p) == low(name) && old != lv);
            g.retain(|p, _| low(p) != low(name));
            if !lv.is_empty() { g.insert(key.clone(), json!(lv)); }
            // Re-granting access must never reactivate a previously queued instruction.
            if changed && let Some(project) = d["projects"].get_mut(&key) {
                if !project.is_object() || !(project["run_grants"].is_null() || project["run_grants"].is_object()) {
                    return Err(Error::Unavailable("项目授权记录异常".into()));
                }
                project["run_grants"][&mid] = json!(sign::hex(&sign::random(16)));
            }
            Ok(added)
        })?;
        if added { self.audit(by.id(), "", "project", name, true, 0); }
        let what = if lv.is_empty() { format!("{mid} · {name}") } else { format!("{mid} · {name} · {}", level_name(lv)) };
        self.audit(by.id(), "", if lv.is_empty() { "revoke" } else { "grant" }, &what, true, 0);
        Ok(())
    }

    pub(super) fn add_key(&self, mid: &str, key: &str, by: WriteBy<'_>, project: &str) -> Result<String> {
        let mid = low(mid);
        let key = key.split_whitespace().collect::<Vec<_>>().join(" ");
        let c = KEY.captures(&key).ok().flatten().ok_or_else(|| invalid("不像 ssh 公钥（要一整行：类型 + 内容 + 可选备注，不能带选项）"))?;
        let ty = c.get(1).unwrap().as_str();
        let data = c.get(2).unwrap().as_str();
        let id = &sha(data)[..12];
        let project = py::strip(project);
        let _lock = self.authorized_write(by)?;
        let scope = self.data.change(|d| {
            let m = d["members"].get(&mid).filter(|v| v.is_object()).ok_or_else(|| invalid("没有这个成员"))?;
            if m["role"] == "guest" { return Err(invalid("访客不能用 git")); }
            if map(&d["members"]).any(|(_, m)| list(&m["keys"]).iter().any(|k| k["id"] == id)) { return Err(invalid("这把钥匙已经登记过了")); }
            let mut rec = json!({"id": id, "type": ty, "key": format!("{ty} {data}"), "comment": c.get(3).map_or("", |m| m.as_str()), "added": (self.now)()});
            let mut scope = String::new();
            if !project.is_empty() {
                let pk = project_key(d, project).ok_or_else(|| invalid("没有这个项目"))?;
                if m["role"] != "owner" && !map(&d["grants"][&mid]).any(|(p, _)| low(p) == low(pk)) {
                    return Err(invalid("这个人没有这个项目的授权：先给项目，再发笼钥匙"));
                }
                scope.clone_from(pk);
                rec["project"] = json!(pk);
            }
            let member = object(d, "members").get_mut(&mid).unwrap().as_object_mut().unwrap();
            member.entry("keys").or_insert_with(|| json!([])).as_array_mut()
                .ok_or_else(|| Error::Unavailable("members.json 的格式不对".into()))?.push(rec);
            Ok(scope)
        })?;
        let what = if scope.is_empty() { format!("{mid} · {id}") } else { format!("{mid} · {id} · 只给 {scope}") };
        self.audit(by.id(), "", "key", &what, true, 0);
        Ok(id.to_string())
    }

    pub(super) fn remove_key(&self, mid: &str, kid: &str, by: WriteBy<'_>) -> Result<()> {
        let mid = low(mid);
        let _lock = self.authorized_write(by)?;
        self.data.change(|d| {
            let m = object(d, "members").get_mut(&mid).filter(|v| v.is_object()).ok_or_else(|| invalid("没有这个成员"))?;
            m["keys"] = Value::Array(list(&m["keys"]).iter().filter(|k| k["id"] != kid).cloned().collect());
            Ok(())
        })?;
        self.audit(by.id(), "", "key-remove", &format!("{mid} · {kid}"), true, 0);
        Ok(())
    }

    pub(super) fn login(&self, mid: &str, pw: &str, ip: &str) -> Result<Option<String>> {
        let (mid, now) = (low(mid), (self.now)());
        let who = if mid.is_empty() { "?" } else { &mid };
        let keys = [format!("ip:{ip}"), format!("id:{mid}")];
        let mut fails = self.fails.lock().map_err(|_| Error::Unavailable("登录限流不可用".into()))?;
        fails.retain(|_, times| {
            times.retain(|t| now - *t < 300.0);
            !times.is_empty()
        });
        if keys.iter().any(|k| fails.get(k).is_some_and(|l| l.len() >= 5)) {
            self.audit(who, ip, "login-fail", "错太多次，先拒绝", true, 0);
            return Err(Error::TooMany);
        }
        let d = self.data()?;
        let m = &d["members"][&mid];
        let valid = if m.is_object() { password::matches(pw, &m["pw"]) } else { password::dummy(pw); false };
        if !valid || active(&d, &mid).is_none() {
            for key in keys { fails.entry(key).or_default().push(now); }
            self.audit(who, ip, "login-fail", if valid { "账号已停用" } else { "账号或密码不对" }, true, 0);
            return Ok(None);
        }
        drop(fails);
        let _lock = store::lock(&self.root)?;
        let current = self.data()?;
        if active(&current, &mid) != Some(m) { return Ok(None); }
        let tok = format!("s1.{}", kitcall::b64url(&sign::random(32)));
        self.sessions.change(|s| {
            object(s, "sessions").insert(sha(&tok), json!({"member": mid, "created": now, "exp": now + self.session_secs as f64, "ip": ip}));
            Ok(())
        })?;
        self.audit(&mid, ip, "login", "", true, 0);
        Ok(Some(tok))
    }

    pub(super) fn logout(&self, tok: &str, ip: &str) -> Result<()> {
        if tok.is_empty() { return Ok(()); }
        let _lock = store::lock(&self.root)?;
        let gone = self.sessions.change(|d| Ok(object(d, "sessions").shift_remove(&sha(tok))))?;
        if let Some(m) = gone.as_ref().and_then(|v| v["member"].as_str()) {
            self.audit(m, ip, "logout", "", true, 0);
        }
        Ok(())
    }

    pub(super) fn new_token(&self, mid: &str, label: &str, by: WriteBy<'_>) -> Result<(String, String)> {
        self.issue_token(mid, label, None, by)
    }

    pub(crate) fn new_link_token(&self, mid: &str, device: &str, by: WriteBy<'_>) -> Result<(String, String)> {
        if !valid_id(device) { return Err(invalid("舰桥设备 ID 要 2–32 个小写字母、数字、- 或 _")); }
        self.issue_token(mid, device, Some(device), by)
    }

    fn issue_token(&self, mid: &str, label: &str, device: Option<&str>, by: WriteBy<'_>) -> Result<(String, String)> {
        let mid = low(mid);
        let _lock = self.authorized_write(by)?;
        let d = self.data()?;
        let member = active(&d, &mid).ok_or_else(|| invalid("没有这个成员，或已停用"))?;
        if member["role"] == "guest" { return Err(invalid("访客不能拿令牌")); }
        let now = (self.now)();
        let prefix = device.map_or("bm_", |_| NodeScope::VesselLink.prefix());
        let token = format!("{prefix}{}", kitcall::b64url(&sign::random(32)));
        let digest = sha(&token);
        let id = digest[..12].to_string();
        self.sessions.change(|s| {
            let mut row = json!({"id": id, "member": mid, "label": py::cut(label, 40),
                "created": now, "exp": now + self.token_secs as f64});
            if let Some(device) = device { row["device"] = json!(device); }
            object(s, "tokens").insert(digest, row);
            Ok(())
        })?;
        self.audit(by.id(), "", "token", &format!("{mid} · {id}"), true, 0);
        Ok((id, token))
    }

    pub(super) fn revoke_token(&self, id: &str, by: WriteBy<'_>) -> Result<()> {
        let _lock = self.authorized_write(by)?;
        self.sessions.change(|s| {
            let tokens = object(s, "tokens");
            let len = tokens.len();
            tokens.retain(|_, v| v["id"] != id);
            if tokens.len() == len { return Err(invalid("没有这个令牌")); }
            Ok(())
        })?;
        self.audit(by.id(), "", "token-revoke", id, true, 0);
        Ok(())
    }

    pub(super) fn identify<'a>(&self, d: &'a Value, s: &'a Value, token: &str, bearer: bool) -> Option<(&'a str, &'a Value)> {
        if token.is_empty() || (bearer && !token.starts_with("bm_")) { return None; }
        let rec = &s[if bearer { "tokens" } else { "sessions" }][sha(token)];
        if rec.get("device").is_some() { return None; }
        self.active_token(d, rec)
    }

    pub(super) fn identify_link<'a>(&self, d: &'a Value, s: &'a Value, token: &str) -> Option<(&'a str, &'a str)> {
        if !NodeScope::VesselLink.accepts(token) { return None; }
        let rec = &s["tokens"][sha(token)];
        let (mid, _) = self.active_token(d, rec)?;
        let device = rec["device"].as_str().filter(|id| valid_id(id))?;
        Some((mid, device))
    }

    // Only a single live binding may represent a device for remote work.
    // Never expose token material or the registry's lookup keys to the queue.
    pub(super) fn run_devices(&self, data: &Value, sessions: &Value, member: &str) -> BTreeMap<String, String> {
        let mut devices = BTreeMap::new();
        for (key, rec) in map(&sessions["tokens"]) {
            let Some(device) = rec["device"].as_str().filter(|s| valid_id(s)) else { continue; };
            if !crate::pow::sha256(key) || self.active_token(data, rec).is_none_or(|(mid, _)| mid != member) {
                continue;
            }
            devices.entry(device.to_owned()).and_modify(|v: &mut String| v.clear())
                .or_insert_with(|| sha(&format!("crush-run-binding-v1\0{key}")));
        }
        devices.retain(|_, stamp| !stamp.is_empty());
        devices
    }

    fn active_token<'a>(&self, d: &'a Value, rec: &'a Value) -> Option<(&'a str, &'a Value)> {
        if rec["exp"].as_f64()? < (self.now)() { return None; }
        let mid = rec["member"].as_str()?;
        let m = active(d, mid)?;
        (rec["created"].as_f64().unwrap_or(0.0) >= m["revoked_at"].as_f64().unwrap_or(0.0)).then_some((mid, m))
    }

    pub(crate) fn view(&self) -> Result<Value> {
        let (d, s) = self.snapshot()?;
        let now = (self.now)();
        let mut counts = HashMap::<&str, usize>::new();
        for (_, v) in map(&s["sessions"]).filter(|(_, v)| v["exp"].as_f64().unwrap_or_default() >= now) {
            if let Some(who) = v["member"].as_str() { *counts.entry(who).or_default() += 1; }
        }
        let mut members: Vec<_> = map(&d["members"]).map(|(k, m)| {
            let keys: Vec<Value> = list(&m["keys"]).iter().map(|k| Value::Object(map(k).filter(|(x, _)| x.as_str() != "key").map(|(k, v)| (k.clone(), v.clone())).collect())).collect();
            json!({"id": k, "name": m["name"], "role": m["role"], "role_name": role_name(m["role"].as_str().unwrap_or("")),
                "status": m["status"], "created": m["created"], "sessions": counts.get(k.as_str()).copied().unwrap_or_default(),
                "grants": mktable(&d["grants"][k]), "keys": keys})
        }).collect();
        members.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let mut projects: Vec<_> = map(&d["projects"]).map(|(k, _)| json!({"name": k, "repo": repo_of(&d, k)})).collect();
        projects.sort_by_key(|k| lower(&k["name"]));
        let mut tokens: Vec<_> = map(&s["tokens"]).filter(|(_, t)| t["exp"].as_f64().unwrap_or_default() >= now)
            .map(|(_, t)| Value::Object(["id", "member", "label", "created", "exp"].into_iter().map(|k| (k.to_string(), t[k].clone())).collect())).collect();
        tokens.sort_by(|a, b| b["created"].as_f64().unwrap_or_default().total_cmp(&a["created"].as_f64().unwrap_or_default()));
        Ok(json!({"members": members, "projects": projects, "tokens": tokens,
            "roles": ROLES.into_iter().collect::<BTreeMap<_, _>>(), "levels": LEVELS.into_iter().collect::<BTreeMap<_, _>>()}))
    }
}

#[cfg(unix)]
fn needs_first_owner(data: &Value, id: &str) -> Result<bool> {
    if active(data, id).is_some_and(|member| member["role"] == "owner") {
        return Ok(false);
    }
    if data["members"].get(id).is_some()
        || map(&data["members"]).any(|(id, _)| active(data, id).is_some_and(|m| m["role"] == "owner"))
    {
        return Err(invalid("已有成员或管理员记录，请指定现有的有效管理员 ID"));
    }
    Ok(true)
}

fn mktable(v: &Value) -> Value {
    if v.is_object() { v.clone() } else { json!({}) }
}

fn check_length(pw: &str) -> Result<()> {
    if pw.chars().count() < password::MIN_PASSWORD {
        return Err(invalid(format!("密码至少 {} 个字", password::MIN_PASSWORD)));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn fixture() -> Value {
        serde_json::from_str(include_str!("../../tests-data/members_cases.json")).unwrap()
    }

    #[test]
    fn run_grant_survives_noop_edits_but_does_not_revive_after_regrant_or_rebinding() {
        let state = std::env::temp_dir().join(format!("bridge-run-acl-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir_all(state.join("members")).unwrap();
        let mut reg = Registry::new(&state, 12.0, 30.0);
        reg.now = || 1800.0;
        reg.data.change(|d| {
            d["members"]["alice"] = json!({"role":"member","status":"active"});
            Ok(())
        }).unwrap();
        let authorization = || {
            let d = reg.data().unwrap();
            let project = &d["projects"]["demo"];
            (project["run_revision"].clone(), project["run_grants"]["alice"].clone())
        };
        reg.grant("alice", "demo", "handback", WriteBy::Local).unwrap();
        let first = authorization();
        reg.grant("alice", "Demo", "handback", WriteBy::Local).unwrap();
        reg.register("Demo", "demo", WriteBy::Local, false).unwrap();
        assert_eq!(authorization(), first);
        reg.grant("alice", "DEMO", "", WriteBy::Local).unwrap();
        assert!(level(&reg.data().unwrap(), "alice", "demo").is_none());
        reg.grant("alice", "demo", "handback", WriteBy::Local).unwrap();
        let regranted = authorization();
        assert_ne!(first.1, regranted.1);
        reg.grant("alice", "demo", "ro", WriteBy::Local).unwrap();
        reg.grant("alice", "demo", "handback", WriteBy::Local).unwrap();
        assert_ne!(authorization().1, regranted.1);
        reg.register("demo", "other", WriteBy::Local, false).unwrap();
        reg.register("demo", "demo", WriteBy::Local, false).unwrap();
        assert_ne!(authorization().0, first.0);

        let devices = || {
            let (d, s) = reg.snapshot().unwrap();
            reg.run_devices(&d, &s, "alice")
        };
        reg.new_token("alice", "laptop", WriteBy::Local).unwrap();
        assert!(devices().is_empty());
        let (id, _) = reg.new_link_token("alice", "laptop", WriteBy::Local).unwrap();
        let stamp = devices()["laptop"].clone();
        reg.new_link_token("alice", "laptop", WriteBy::Local).unwrap();
        assert!(devices().is_empty());
        reg.revoke_token(&id, WriteBy::Local).unwrap();
        assert_ne!(devices()["laptop"], stamp);
        reg.set_active("alice", false, WriteBy::Local).unwrap();
        reg.set_active("alice", true, WriteBy::Local).unwrap();
        assert!(devices().is_empty());
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn loads_python_permissions_and_credentials() {
        let f = fixture();
        let state = std::env::temp_dir().join(format!("bridge-members-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir_all(state.join("members")).unwrap();
        let mut reg = Registry::new(&state, 12.0, 30.0);
        reg.now = || 1800.0;
        for file in ["members", "sessions"] {
            store::write_private(&state.join("members").join(format!("{file}.json")), &py::py_json(&f[file])).unwrap();
        }
        let mut expected = f["view"].clone();
        expected["levels"]["handback"] = json!("交卷");
        expected["levels"]["merge"] = json!("合并");
        expected["levels"]["owner"] = json!("项目所有者");
        assert_eq!(reg.view().unwrap(), expected);
        let (d, s) = reg.snapshot().unwrap();
        for (mid, expected) in map(&f["grants"]) {
            assert_eq!(json!(grants(&d, mid)), *expected, "{mid}");
        }
        for case in list(&f["tokens"]) {
            let id = reg.identify(&d, &s, case[0].as_str().unwrap(), case[1] == true).map(|(id, _)| id);
            assert_eq!(json!(id), case[2]);
        }
        let pw = f["known_plaintext"].as_str().unwrap();
        assert!(password::matches(pw, &d["members"]["alice"]["pw"]));
        assert!(password::matches(pw, &d["members"]["old"]["pw"]));
        assert!(!password::matches("other fixture password", &d["members"]["alice"]["pw"]));
        for _ in 0..5 { assert!(reg.login("alice", "wrong fixture password", "192.0.2.3").unwrap().is_none()); }
        assert!(matches!(reg.login("alice", pw, "192.0.2.7"), Err(Error::TooMany)));
        let session = f["tokens"][0][0].as_str().unwrap();
        let pending = WriteBy::Member { id: "alice", token: session, bearer: false, owner_required: false };
        assert!(reg.authorized_write(pending).is_ok());
        reg.set_active("alice", false, WriteBy::Local).unwrap();
        reg.set_active("alice", true, WriteBy::Local).unwrap();
        assert!(matches!(reg.authorized_write(pending), Err(Error::AuthenticationChanged)));
        let (d, _) = reg.snapshot().unwrap();
        let fresh = reg.sessions.read().unwrap();
        assert!(reg.identify(&d, &fresh, "s1.fixture_session_a", false).is_none());
        assert!(reg.identify(&d, &fresh, "bm_fixture_token_a", true).is_none());
        std::fs::remove_dir_all(state).unwrap();
    }
}
