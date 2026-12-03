//! 个人舰桥合并样例与本机配置。舰艇优先使用独立状态目录中的配置。

use serde_json::{Map, Value};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(crate) const VESSEL_STATE: &str = "/var/lib/bridge-vessel/state";
pub(crate) const VESSEL_GIT_ROOT: &str = "/var/lib/bridge-vessel/git";
pub(crate) const VESSEL_SHARED_ROOT: &str = "/var/lib/bridge-vessel/shared";
pub(crate) const VESSEL_CONFIG: &str = "config.json";
pub(crate) const VESSEL_PORT: u16 = 8791;

fn path_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|path| !path.is_empty()).map(PathBuf::from)
}

pub(crate) fn vessel_state(explicit: Option<&Path>) -> PathBuf {
    explicit.map(Path::to_path_buf).or_else(|| path_env("BRIDGE_VESSEL_STATE"))
        .unwrap_or_else(|| PathBuf::from(VESSEL_STATE))
}

pub(crate) fn read_vessel_config(state: &Path) -> io::Result<Option<Map<String, Value>>> {
    const LIMIT: u64 = 1 << 20;
    let path = state.join(VESSEL_CONFIG);
    let file = match crate::platform::open_readonly_nofollow(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(io::Error::other("舰艇 config.json 须是小于 1 MiB 的普通文件"));
    }
    #[cfg(unix)]
    if crate::platform::mode_bits(&meta) & 0o7777 != 0o600 {
        return Err(io::Error::other("舰艇 config.json 权限须为 0600"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::other("舰艇 config.json 过大"));
    }
    serde_json::from_slice(&bytes).map(Some)
        .map_err(|_| io::Error::other("舰艇 config.json 须是 JSON 对象"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile { Bridge, Vessel }

impl Profile {
    pub fn parse(name: &str) -> Result<Self, &'static str> {
        match name {
            "bridge" => Ok(Self::Bridge),
            "vessel" => Ok(Self::Vessel),
            _ => Err("profile 只能是 bridge 或 vessel"),
        }
    }

    pub fn db(self, cfg: &Config, state_override: Option<&Path>) -> PathBuf {
        if let Some(path) = cfg.str("db_path").filter(|path| !path.is_empty()) {
            return cfg.app.join(expanduser(path));
        }
        let (dir, file) = match self {
            Self::Bridge => ("/var/lib/bridge/state", "bridge.db"),
            Self::Vessel => (VESSEL_STATE, "vessel.db"),
        };
        state_override.unwrap_or_else(|| Path::new(dir)).join(file)
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub raw: Map<String, Value>,
    pub app: PathBuf,
}

impl Config {
    pub fn load(app: &Path, profile: Option<Profile>, state: &Path) -> io::Result<Self> {
        let make = |raw| Self { raw, app: app.to_path_buf() };
        if profile == Some(Profile::Vessel) {
            return Ok(make(read_vessel_config(state)?
                .unwrap_or_else(|| read_app_config(&app.join("config.json")))));
        }
        let local = read_app_config(&app.join("config.json"));
        if profile.is_none() && local.get("profile").is_some_and(|v| v == "vessel") {
            let mut raw = read_vessel_config(state)?.unwrap_or(local);
            raw.insert("profile".to_owned(), "vessel".into());
            return Ok(make(raw));
        }
        let mut raw = read_app_config(&app.join("config.example.json"));
        raw.extend(local);
        Ok(make(raw))
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.raw.get(key)
    }

    pub fn vessel_git_root(&self) -> PathBuf {
        path_env("BRIDGE_VESSEL_GIT_ROOT").unwrap_or_else(||
            expanduser(self.str("members_git_root").filter(|s| !s.is_empty()).unwrap_or(VESSEL_GIT_ROOT)))
    }

    pub fn vessel_shared_root(&self) -> PathBuf {
        path_env("BRIDGE_VESSEL_SHARED_ROOT").unwrap_or_else(||
            self.app.join(self.str("vessel_shared_root").filter(|s| !s.is_empty()).unwrap_or(VESSEL_SHARED_ROOT)))
    }

    pub fn profile(&self, cli: Option<Profile>) -> Result<Profile, &'static str> {
        let profile = match (cli, self.get("profile")) {
            (Some(profile), _) => profile,
            (None, Some(v)) => Profile::parse(v.as_str().unwrap_or(""))?,
            (None, None) => Profile::Bridge,
        };
        if profile == Profile::Bridge && self.truthy("members_enabled") {
            return Err("members_enabled=true 已过时，请显式使用 --profile vessel 或设置 profile=vessel");
        }
        Ok(profile)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.raw.get(key).and_then(Value::as_str)
    }

    /// Python 的真假：`bool(CFG.get(key))`。
    pub fn truthy(&self, key: &str) -> bool {
        truthy(self.raw.get(key))
    }

    pub fn strings(&self, key: &str) -> Vec<String> {
        match self.raw.get(key) {
            Some(Value::Array(a)) => a.iter().map(py_str).collect(),
            _ => Vec::new(),
        }
    }

    pub fn hub(&self) -> Map<String, Value> {
        match self.raw.get("hub") {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        }
    }
}

fn read_app_config(path: &Path) -> Map<String, Value> {
    if let Ok(text) = std::fs::read_to_string(path) {
        match serde_json::from_str(&text) {
            Ok(map) => return map,
            Err(_) => eprintln!("{} 不是 JSON 对象，跳过", path.display()),
        }
    }
    Map::new()
}

#[test]
fn profile_and_database_defaults_are_explicit() {
    let mut cfg = Config { raw: Map::new(), app: "/fixture/app".into() };
    assert_eq!(cfg.profile(None), Ok(Profile::Bridge));
    assert_eq!(Profile::Bridge.db(&cfg, None), Path::new("/var/lib/bridge/state/bridge.db"));
    assert_eq!(Profile::Vessel.db(&cfg, None), Path::new("/var/lib/bridge-vessel/state/vessel.db"));
    assert_eq!(Profile::Vessel.db(&cfg, Some(Path::new("/fixture/state"))), Path::new("/fixture/state/vessel.db"));
    cfg.raw.insert("members_enabled".into(), Value::Bool(true));
    assert!(cfg.profile(None).is_err());
    assert_eq!(cfg.profile(Some(Profile::Vessel)), Ok(Profile::Vessel));
    cfg.raw.insert("profile".into(), Value::String("vessel".into()));
    assert_eq!(cfg.profile(None), Ok(Profile::Vessel));
    cfg.raw.insert("db_path".into(), Value::String("test.sqlite".into()));
    assert_eq!(Profile::Vessel.db(&cfg, None), Path::new("/fixture/app/test.sqlite"));
}

/// Python 的 `bool(x)`：None、False、0、空串、空列表、空对象是假。
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python 的 `str(x)`（只管配置里会出现的几种）。
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// `os.path.expanduser`：只认开头的 `~` 和 `~/`（Windows 亦认 `~\`）。
pub fn expanduser(p: &str) -> PathBuf {
    if p == "~" || p.starts_with("~/") || (cfg!(windows) && p.starts_with("~\\")) {
        if let Some(home) = crate::platform::home_dir() {
            return PathBuf::from(home).join(p.trim_start_matches('~').trim_start_matches(['/', '\\']));
        }
    }
    PathBuf::from(p)
}
