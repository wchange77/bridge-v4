use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use crate::py;
use crate::sign;

#[derive(Debug)]
pub(crate) enum Error {
    Invalid(String),
    Unavailable(String),
    TooMany,
    AuthenticationChanged,
    OwnerRequired,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) | Self::Unavailable(s) => f.write_str(s),
            Self::TooMany => f.write_str("错了太多次，5 分钟后再试"),
            Self::AuthenticationChanged => f.write_str("需要登录（成员账号）"),
            Self::OwnerRequired => f.write_str("只有管理员能管成员"),
        }
    }
}

pub(crate) type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid(msg: impl Into<String>) -> Error {
    Error::Invalid(msg.into())
}

type Stamp = (u64, i64, i64, u64);

pub(super) struct Table {
    file: PathBuf,
    default: Value,
    required: &'static [&'static str],
    cache: Mutex<Option<(Stamp, Arc<Value>)>>,
}

impl Table {
    pub(super) fn new(root: &Path, file: &str, default: Value, required: &'static [&'static str]) -> Self {
        Self { file: root.join(file), default, required, cache: Mutex::new(None) }
    }

    fn unavailable(&self, why: &str) -> Error {
        let name = self.file.file_name().and_then(|name| name.to_str()).unwrap_or("成员表");
        Error::Unavailable(format!("{name} {why}"))
    }

    pub(super) fn read(&self) -> Result<Arc<Value>> {
        let mut cache = self.cache.lock().map_err(|_| self.unavailable("不能读取缓存"))?;
        let file = match crate::platform::open_readonly_nofollow(&self.file) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                *cache = None;
                return Ok(Arc::new(self.default.clone()));
            }
            Err(_) => return Err(self.unavailable("读不了：OSError")),
        };
        let meta = file.metadata().map_err(|_| self.unavailable("读不了：OSError"))?;
        if !meta.is_file() {
            return Err(self.unavailable("的格式不对"));
        }
        let (mt, mns) = crate::platform::mtime_parts(&meta);
        let stamp = (crate::platform::dev_ino(&meta).1, mt, mns, meta.len());
        if let Some((_, data)) = cache.as_ref().filter(|(old, _)| *old == stamp) {
            return Ok(data.clone());
        }
        let data: Value = serde_json::from_reader(io::BufReader::new(file))
            .map_err(|e| self.unavailable(if e.is_io() { "读不了：OSError" } else { "读不了：JSONDecodeError" }))?;
        if !self.required.iter().all(|key| data[*key].is_object()) {
            return Err(self.unavailable("的格式不对"));
        }
        let data = Arc::new(data);
        *cache = Some((stamp, data.clone()));
        Ok(data)
    }

    pub(super) fn change<T>(&self, f: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
        let mut row = self.read()?.as_ref().clone();
        let result = f(&mut row)?;
        write_private(&self.file, &(py::py_pretty(&row, true) + "\n"))
            .map_err(|_| self.unavailable("写不了：OSError"))?;
        Ok(result)
    }
}

fn make_root(root: &Path) -> io::Result<()> {
    crate::platform::create_dir_0700(root, true)
}

/// Both the service and the administrator CLI use the same lock for updates.
pub(super) fn lock(root: &Path) -> Result<File> {
    let e = |_| Error::Unavailable("成员表不能加锁".into());
    make_root(root).map_err(e)?;
    crate::platform::open_lock_file(&root.join(".lock")).map_err(e)
}

pub(crate) fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".bridge-{}.tmp", sign::hex(&sign::random(12))));
    let mut file = crate::platform::open_private_create_new(&tmp)?;
    let saved = file.write_all(text.as_bytes()).and_then(|()| file.sync_all()).and_then(|()| fs::rename(&tmp, path));
    if saved.is_err() { let _ = fs::remove_file(&tmp); }
    saved
}

type AuditKey = (String, String, String, String);

#[derive(Default)]
pub(super) struct Audit(Mutex<HashMap<AuditKey, f64>>);

impl Audit {
    pub(super) fn write(&self, root: &Path, now: f64, who: &str, ip: &str, action: &str, what: &str, ok: bool, dedupe: u64) {
        let who = py::cut(who, 40);
        let ip = py::cut(ip, 64);
        let what = py::cut(what, 200);
        if dedupe > 0 {
            let mut seen = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = (who.clone(), ip.clone(), action.to_owned(), what.clone());
            if seen.get(&key).is_some_and(|t| now - t < dedupe as f64) { return; }
            if seen.len() >= 5_000 {
                seen.retain(|_, t| now - *t < 600.0);
            }
            if seen.len() < 5_000 { seen.insert(key, now); }
        }
        if make_root(root).is_err() { return; }
        let path = root.join("audit.jsonl");
        if let Ok(mut file) = crate::platform::open_private_append_nofollow(&path) {
            let row = json!({"t": (now * 10.0).round_ties_even() / 10.0, "who": who, "ip": ip, "act": action, "what": what, "ok": ok});
            let _ = file.write_all((py::py_json(&row) + "\n").as_bytes());
        }
    }

    pub(super) fn tail(root: &Path, n: usize, mid: &str) -> Vec<Value> {
        const LIMIT: u64 = 2_000_000;
        let Ok(mut file) = crate::platform::open_readonly_nofollow(&root.join("audit.jsonl")) else { return vec![] };
        let Ok(len) = file.seek(SeekFrom::End(0)) else { return vec![] };
        if file.seek(SeekFrom::Start(len.saturating_sub(LIMIT))).is_err() { return vec![]; }
        let mut raw = Vec::new();
        if file.take(LIMIT).read_to_end(&mut raw).is_err() { return vec![]; }
        String::from_utf8_lossy(&raw).lines().rev()
            .filter_map(|line| serde_json::from_str::<Map<String, Value>>(line).ok())
            .filter(|r| mid.is_empty() || r.get("who").is_some_and(|v| v == mid)
                || r.get("what").and_then(Value::as_str).is_some_and(|s| s.split(" · ").next().unwrap_or("").split('（').next() == Some(mid)))
            .take(n)
            .map(Value::Object)
            .collect()
    }
}
