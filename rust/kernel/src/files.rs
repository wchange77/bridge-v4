//! 文件索引（kit-index 每晚建的 files.db，只读）：搜索、同名同大小的副本、空间（server.py 的 api_search、api_copies、api_space、api_space_summary）。
//! 阶段 4 最后一批（ADR-038）。受限范围的判断照旧在过滤子进程里（调用方先问好、再交给这里），这里只管查库和拼回应。

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, ToSql};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::config::{Config, expanduser};
use crate::py::{Fail, Res};

/// 过滤子进程问来的：受限范围开着没有（开着时多取 100 行，去掉受限的以后还凑得够一页）
#[derive(Clone, Copy)]
pub struct Restrict {
    pub active: bool,
}

pub struct Files {
    pub db: PathBuf,
    cap: i64,
    slots: (Mutex<usize>, Condvar),
    cache: Mutex<Vec<(String, (Option<f64>, f64, Value))>>,
}

/// sqlite3 的异常类名（按 SQLite 的结果码，和 Python 的 sqlite3 模块一样分）
fn sql_kind(e: &rusqlite::Error) -> &'static str {
    use rusqlite::ErrorCode::*;
    match e {
        rusqlite::Error::SqliteFailure(f, _) => match f.code {
            DatabaseCorrupt | NotADatabase => "DatabaseError",
            ConstraintViolation | TypeMismatch => "IntegrityError",
            TooBig => "DataError",
            ApiMisuse => "InterfaceError",
            _ => "OperationalError",
        },
        _ => "OperationalError",
    }
}

/// sqlite 的出错照原版带类名（「OperationalError: no such table: dirs」，自检断言了这个前缀，ADR-025）
pub(crate) fn sql(e: rusqlite::Error) -> Fail {
    let msg = match &e {
        rusqlite::Error::SqliteFailure(_, Some(m)) => m.clone(),
        rusqlite::Error::SqliteFailure(f, None) => f.to_string(),
        other => other.to_string(),
    };
    Fail::Sql(sql_kind(&e).into(), msg)
}

fn interrupted(f: &Fail) -> bool {
    matches!(f, Fail::Sql(_, m) if m.contains("interrupt"))
}

/// 一行 → dict（列名 → 值；TEXT 不是 UTF-8 时原版也是 OperationalError）
fn row_obj(r: &rusqlite::Row, names: &[String]) -> Res<Map<String, Value>> {
    let mut m = Map::new();
    for (i, n) in names.iter().enumerate() {
        let v = match r.get_ref(i).map_err(sql)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(x) => json!(x),
            ValueRef::Real(x) => json!(x),
            ValueRef::Text(t) => json!(std::str::from_utf8(t).map_err(|_| Fail::Sql("OperationalError".into(), format!("Could not decode to UTF-8 column '{n}'")))?),
            ValueRef::Blob(_) => return Err(Fail::other("TypeError", "Object of type bytes is not JSON serializable")),
        };
        m.insert(n.clone(), v);
    }
    Ok(m)
}

/// 查一句，全部取完（原版 [dict(r) for r in con.execute(...)]：中途打断就一行都没有）
fn all(con: &Connection, q: &str, args: &[&dyn ToSql]) -> Res<Vec<Map<String, Value>>> {
    let mut out = Vec::new();
    each(con, q, args, &mut |m| out.push(m))?;
    Ok(out)
}

/// 查一句，一行一行交出去（原版 for r in con.execute(...): rows.append(...)：中途打断，已经交出去的留着）
fn each(con: &Connection, q: &str, args: &[&dyn ToSql], f: &mut dyn FnMut(Map<String, Value>)) -> Res<()> {
    let mut st = con.prepare(q).map_err(sql)?;
    let names: Vec<String> = st.column_names().into_iter().map(str::to_string).collect();
    let mut rows = st.query(args).map_err(sql)?;
    while let Some(r) = rows.next().map_err(sql)? {
        f(row_obj(r, &names)?);
    }
    Ok(())
}

fn one(con: &Connection, q: &str, args: &[&dyn ToSql]) -> Res<Option<Map<String, Value>>> {
    Ok(all(con, q, args)?.into_iter().next())
}

fn first_int(m: &Option<Map<String, Value>>) -> Option<i64> {
    m.as_ref().and_then(|m| m.values().next()).and_then(Value::as_i64)
}

/// 从现在起这个连接上的查询最多再跑 secs 秒，超时 SQLite 回 interrupted
fn budget(con: &mut Connection, secs: u64) {
    let end = Instant::now() + Duration::from_secs(secs);
    let _ = con.progress_handler(20000, Some(move || Instant::now() > end));
}

/// 各台扫描的根目录（roots 表）：{机器: [根目录…]}；没有这张表就是空的（原版连 sqlite 的出错都吞掉）
fn file_roots(con: &Connection) -> Map<String, Value> {
    let mut out = Map::new();
    let _ = each(con, "SELECT host, path FROM roots", &[], &mut |m| {
        let h = m.get("host").map(crate::py::py_str).unwrap_or_default();
        if let Value::Array(a) = out.entry(h).or_insert(json!([])) {
            a.push(m.get("path").cloned().unwrap_or(Value::Null));
        }
    });
    out
}

/// 这台的文件在 files 表里的编号范围（kit-index 一台一台地装，编号连在一起）；对不上 scans 里的文件数就回 None
fn host_ids(con: &Connection, host: &str) -> Res<Option<(i64, i64)>> {
    let r = first_int(&one(con, "SELECT id FROM files WHERE host = ? LIMIT 1", &[&host])?);
    let n = one(con, "SELECT files FROM scans WHERE host = ?", &[&host])?;
    let (Some(r), Some(n)) = (r, n) else { return Ok(None) };
    let n = n.values().next().and_then(Value::as_i64).unwrap_or(0);
    let mine = |i: i64| -> Res<bool> { Ok(one(con, "SELECT host FROM files WHERE id = ?", &[&i])?.and_then(|m| m.get("host").cloned()) == Some(json!(host))) };
    let (mut lo, mut hi) = (0, r);
    while hi - lo > 1 {
        let mid = (lo + hi).div_euclid(2);
        if mine(mid)? { hi = mid } else { lo = mid }
    }
    let first = hi;
    let max = first_int(&one(con, "SELECT MAX(id) FROM files", &[])?).unwrap_or(0);
    let (mut lo, mut hi) = (r, max + 1);
    while hi - lo > 1 {
        let mid = (lo + hi).div_euclid(2);
        if mine(mid)? { lo = mid } else { hi = mid }
    }
    Ok((lo - first + 1 == n).then_some((first, lo)))
}

/// 搜索结果不给绝对路径（用户 11-12）：家目录换成 ~，别的根目录换成 [根目录名]（盘符根就是 [D]），对不上根目录的只留最后两级
pub fn rel_path(p: &Value, roots: Option<&Value>) -> String {
    let s = if crate::config::truthy(Some(p)) { crate::py::py_str(p) } else { String::new() };
    let win = s.contains('\\') && !s.contains('/');
    let norm = |x: &str| x.replace('\\', "/").to_lowercase().trim_end_matches('/').to_string();
    let low = norm(&s);
    let home = norm(&expanduser("~").to_string_lossy());
    let mut best: Option<String> = None;
    for r in roots.and_then(Value::as_array).into_iter().flatten() {
        let rl = norm(&crate::py::py_str(r));
        if !rl.is_empty() && (low == rl || low.starts_with(&format!("{rl}/"))) && best.as_ref().is_none_or(|b| rl.chars().count() > b.chars().count()) {
            best = Some(rl);
        }
    }
    let out = match best {
        None => {
            let fwd = s.replace('\\', "/");
            let parts: Vec<&str> = fwd.split('/').filter(|x| !x.is_empty()).collect();
            if parts.len() > 2 { format!("…/{}", parts[parts.len() - 2..].join("/")) } else { parts.join("/") }
        }
        Some(best) => {
            let home_root = |b: &str| {
                let user = |rest: &str| !rest.is_empty() && !rest.contains('/');
                b.strip_prefix("/users/").is_some_and(user)
                    || (b.len() > 2 && b.as_bytes()[0].is_ascii_lowercase() && &b[1..2] == ":" && b[2..].strip_prefix("/users/").is_some_and(user))
            };
            let drive = best.len() == 2 && best.as_bytes()[0].is_ascii_lowercase() && best.ends_with(':');
            let lab = if best == home || home_root(&best) {
                "~".to_string()
            } else {
                format!("[{}]", if drive { best.trim_end_matches(':').to_uppercase() } else { best.rsplit('/').next().unwrap_or("").to_string() })
            };
            let fwd = s.replace('\\', "/");
            let rest: String = fwd.chars().skip(best.chars().count()).collect();
            let rest = rest.trim_matches('/');
            if rest.is_empty() { lab } else { format!("{lab}/{rest}") }
        }
    };
    if win { out.replace('/', "\\") } else { out }
}

/// 搜索的参数（server.py api_search 的那几个，已经 strip 过）
pub struct Query {
    pub q: String,
    pub host: String,
    pub limit: i64,
    pub ext: String,
    pub min_mb: f64,
    pub days: f64,
    pub sort: String,
}

/// 查库得到的、受限的还没去掉的搜索结果
pub struct Found {
    pub rows: Vec<Value>,
    pub total: Option<i64>,
    pub exact: bool,
    pub more: bool,
    pub partial: bool,
    pub specials: Vec<Value>,
    pub scans: Map<String, Value>,
    pub roots: Map<String, Value>,
}

impl Files {
    pub fn new(cfg: &Config) -> Files {
        Files {
            db: expanduser(cfg.str("files_db").unwrap_or("~/.cache/kit-status/files.db")),
            cap: cfg.get("search_cap").and_then(Value::as_i64).unwrap_or(1_000_000),
            slots: (Mutex::new(0), Condvar::new()),
            cache: Mutex::new(Vec::new()),
        }
    }

    pub fn cap(&self) -> i64 {
        self.cap
    }

    fn open(&self) -> Res<Connection> {
        if !self.db.exists() {
            return Err(Fail::NotFound("还没有文件索引：等各机器的 kit-scan 跑完后由 kit-index 生成".into()));
        }
        let con = Connection::open_with_flags(&self.db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(sql)?;
        con.busy_timeout(Duration::from_secs(5)).map_err(sql)?;
        Ok(con)
    }

    /// 同样的搜索 10 分钟内直接给上次的结果（files.db 换了不算）
    pub fn cached(&self, key: &str) -> Option<Value> {
        let stamp = crate::py::mtime(&self.db);
        let g = self.cache.lock().unwrap();
        g.iter().find(|(k, _)| k == key).and_then(|(_, (s, at, v))| (*s == stamp && crate::sign::now_f64() - at < 600.0).then(|| v.clone()))
    }

    pub fn remember(&self, key: String, v: &Value) {
        let stamp = crate::py::mtime(&self.db);
        let mut g = self.cache.lock().unwrap();
        let item = (stamp, crate::sign::now_f64(), v.clone());
        match g.iter_mut().find(|(k, _)| *k == key) {
            Some(x) => x.1 = item,   // 原版 dict 赋值：位置不变
            None => g.push((key, item)),
        }
        while g.len() > 64 {
            g.remove(0);
        }
    }

    /// 同时最多跑 2 个搜索，再来的最多等 20 秒；等不到回 false
    pub fn slot<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let (m, cv) = &self.slots;
        let g = m.lock().unwrap();
        let (mut g, t) = cv.wait_timeout_while(g, Duration::from_secs(20), |n| *n >= 2).unwrap();
        if t.timed_out() && *g >= 2 {
            return None;
        }
        *g += 1;
        drop(g);
        let r = f();
        *m.lock().unwrap() -= 1;
        cv.notify_one();
        Some(r)
    }

    /// search_files 查库的那段
    pub fn search(&self, q: &Query, rs: Restrict) -> Res<Found> {
        let mut cond: Vec<&str> = Vec::new();
        let mut cargs: Vec<Box<dyn ToSql>> = Vec::new();
        if !q.host.is_empty() {
            cond.push("f.host = ?");
            cargs.push(Box::new(q.host.clone()));
        }
        if !q.ext.is_empty() {
            cond.push("f.name LIKE ?");
            cargs.push(Box::new(format!("%{}", if q.ext.starts_with('.') { q.ext.clone() } else { format!(".{}", q.ext) })));
        }
        if q.min_mb != 0.0 {
            cond.push("f.size >= ?");
            cargs.push(Box::new((q.min_mb * 1048576.0).trunc() as i64));
        }
        if q.days != 0.0 {
            cond.push("f.mtime >= ?");
            cargs.push(Box::new(crate::sign::now_f64() - q.days * 86400.0));
        }
        let extra: String = cond.iter().map(|c| format!(" AND {c}")).collect();
        let order = match q.sort.as_str() { "size" => "f.size DESC", "name" => "f.name", _ => "f.mtime DESC" };
        let cols = "SELECT f.host, f.dir, f.name, f.size, f.mtime";
        let limit = q.limit + if rs.active { 100 } else { 0 };
        let (mut rows, mut total, mut exact, mut more, mut partial) = (Vec::new(), None, false, false, false);
        let mut con = self.open()?;
        fn refs(v: &[Box<dyn ToSql>]) -> Vec<&dyn ToSql> {
            v.iter().map(|b| b.as_ref() as &dyn ToSql).collect()
        }
        let qn = q.q.chars().count();
        let res: Res<()> = (|| {
            if qn >= 3 {   // 全文索引（三字母分词）：先取命中的编号（最多 search_cap 个），再按编号回文件表取；选了机器只在这台的编号范围里找
                budget(&mut con, 10);
                let ids = if q.host.is_empty() { None } else { host_ids(&con, &q.host)? };
                let fts = format!("SELECT rowid AS id FROM files_fts WHERE files_fts MATCH ?{}", if ids.is_some() { " AND rowid BETWEEN ? AND ?" } else { "" });
                let mut fargs: Vec<Box<dyn ToSql>> = vec![Box::new(format!("\"{}\"", q.q.replace('"', "\"\"")))];
                if let Some((a, b)) = ids {
                    fargs.push(Box::new(a));
                    fargs.push(Box::new(b));
                }
                let mut a = refs(&fargs);
                let capp = self.cap + 1;
                a.push(&capp);
                more = first_int(&one(&con, &format!("SELECT COUNT(*) FROM ({fts} LIMIT ?)"), &a)?).unwrap_or(0) > self.cap;
                let base = format!("FROM ({fts} LIMIT {}) hits CROSS JOIN files f ON f.id = hits.id WHERE 1=1{extra}", self.cap);
                let mut a = refs(&fargs);
                a.extend(refs(&cargs));
                let mut a2 = a.clone();
                a2.push(&limit);
                rows = all(&con, &format!("{cols} {base} ORDER BY {order} LIMIT ?"), &a2)?.into_iter().map(Value::Object).collect();
                total = first_int(&one(&con, &format!("SELECT COUNT(*) {base}"), &a)?);
                exact = !more;
            } else if qn > 0 {   // 1–2 个字用不上全文索引：不排序、不计数，找到 limit 个就停；最多扫 4 秒
                budget(&mut con, 4);
                let like = format!("%{}%", q.q);
                let mut a: Vec<&dyn ToSql> = vec![&like, &like];
                a.extend(refs(&cargs));
                a.push(&limit);
                each(&con, &format!("{cols} FROM files f WHERE (f.name LIKE ? OR f.dir LIKE ?){extra} LIMIT ?"), &a, &mut |m| rows.push(Value::Object(m)))?;
            } else if q.min_mb >= 10.0 {   // 只按扩展名、配合「大于 N MB」：走 size 索引，可以排序计数
                budget(&mut con, 10);
                let mut a = refs(&cargs);
                a.push(&limit);
                rows = all(&con, &format!("{cols} FROM files f WHERE 1=1{extra} ORDER BY {order} LIMIT ?"), &a)?.into_iter().map(Value::Object).collect();
                total = first_int(&one(&con, &format!("SELECT COUNT(*) FROM files f WHERE 1=1{extra}"), &refs(&cargs))?);
                exact = true;
            } else {   // 只按扩展名：不排序，只取前 limit 个
                budget(&mut con, 4);
                let mut a = refs(&cargs);
                a.push(&limit);
                each(&con, &format!("{cols} FROM files f WHERE 1=1{extra} LIMIT ?"), &a, &mut |m| rows.push(Value::Object(m)))?;
            }
            Ok(())
        })();
        match res {
            Err(f) if interrupted(&f) => partial = true,   // 超时：给已经找到的
            Err(f) => return Err(f),
            Ok(()) => {}
        }
        budget(&mut con, 5);
        let like = format!("%{}%", if q.q.is_empty() { &q.ext } else { &q.q });
        let specials = all(&con, "SELECT host, cat, path, size, files FROM special WHERE path LIKE ? AND cat IN ('dataset','old','dup') LIMIT 20", &[&like])?.into_iter().map(Value::Object).collect();
        let mut scans = Map::new();
        each(&con, "SELECT host, scanned_at FROM scans", &[], &mut |m| { scans.insert(m.get("host").map(crate::py::py_str).unwrap_or_default(), m.get("scanned_at").cloned().unwrap_or(Value::Null)); })?;
        let roots = file_roots(&con);
        let _ = con.progress_handler(0, None::<fn() -> bool>);
        Ok(Found { rows, total, exact, more, partial, specials, scans, roots })
    }

    /// api_copies 查库的那段：回 (同名同大小, 大小一样改了名的, 根目录)
    pub fn copies(&self, name: &str, size: i64) -> Res<(Vec<Value>, Vec<Value>, Map<String, Value>)> {
        let con = self.open()?;
        let roots = file_roots(&con);
        let same = if name.chars().count() >= 3 {
            let m = format!("name : \"{}\"", name.replace('"', "\"\""));
            all(&con, "SELECT f.host, f.dir, f.name, f.size, f.mtime FROM files_fts JOIN files f ON f.id = files_fts.rowid WHERE files_fts MATCH ? AND f.name = ? AND f.size = ? LIMIT 200", &[&m, &name, &size])?
        } else {
            all(&con, "SELECT host, dir, name, size, mtime FROM files WHERE size = ? AND name = ? LIMIT 200", &[&size, &name])?
        };
        let renamed = if size >= 1 << 20 { all(&con, "SELECT host, dir, name, size, mtime FROM files WHERE size = ? AND name != ? LIMIT 100", &[&size, &name])? } else { vec![] };
        Ok((same.into_iter().map(Value::Object).collect(), renamed.into_iter().map(Value::Object).collect(), roots))
    }

    /// api_space 查库的那段：没给 path 回 Ok(Err(整份回应))（不过受限过滤，和原版一样）；给了回 (self, children, specials, big)
    pub fn space(&self, host: &str, path: &str) -> Res<Result<(Value, Vec<Value>, Vec<Value>, Vec<Value>), Value>> {
        let con = self.open()?;
        let objs = |v: Vec<Map<String, Value>>| v.into_iter().map(Value::Object).collect::<Vec<_>>();
        if path.is_empty() {
            let roots = objs(all(&con, "SELECT * FROM roots WHERE host=?", &[&host])?);
            let children = objs(all(&con, "SELECT path, size, files FROM dirs WHERE host=? AND depth=0 ORDER BY size DESC", &[&host])?);
            return Ok(Err(json!({"ok": true, "host": host, "path": "", "roots": roots, "children": children, "specials": [], "big": []})));
        }
        let row = one(&con, "SELECT depth, size, files FROM dirs WHERE host=? AND path=?", &[&host, &path])?;
        let depth = row.as_ref().and_then(|r| r.get("depth")).and_then(Value::as_i64).unwrap_or(99);
        let sep = if path.contains('\\') { "\\" } else { "/" };
        let base = path.trim_end_matches(['/', '\\']);
        let (lo, hi) = (format!("{base}{sep}"), format!("{base}{sep}\u{ffff}"));
        let d1 = depth + 1;
        let children = objs(all(&con, "SELECT path, size, files FROM dirs WHERE host=? AND depth=? AND path>=? AND path<? ORDER BY size DESC LIMIT 200", &[&host, &d1, &lo, &hi])?);
        let specials = objs(all(&con, "SELECT cat, path, size, files FROM special WHERE host=? AND path>=? AND path<? ORDER BY size DESC LIMIT 100", &[&host, &lo, &hi])?);
        let big = objs(all(&con, "SELECT dir, name, size, mtime FROM files WHERE host=? AND dir>=? AND dir<? AND size > 104857600 ORDER BY size DESC LIMIT 30", &[&host, &base, &hi])?);
        Ok(Ok((row.map_or(Value::Null, Value::Object), children, specials, big)))
    }

    /// api_space_summary 查库的那段：回 (cats, top（按种类）, roots, scans, big)
    #[allow(clippy::type_complexity)]
    pub fn summary(&self) -> Res<(Vec<Value>, Vec<(String, Vec<Value>)>, Vec<Value>, Vec<Value>, Vec<Value>)> {
        let con = self.open()?;
        let objs = |v: Vec<Map<String, Value>>| v.into_iter().map(Value::Object).collect::<Vec<_>>();
        let cats = objs(all(&con, "SELECT host, cat, SUM(size) AS size, COUNT(*) AS n FROM special GROUP BY host, cat", &[])?);
        let mut top = Vec::new();
        for cat in ["cache", "dataset", "dup", "old", "system"] {
            top.push((cat.to_string(), objs(all(&con, "SELECT host, path, size, files FROM special WHERE cat=? ORDER BY size DESC LIMIT 15", &[&cat])?)));
        }
        let roots = objs(all(&con, "SELECT * FROM roots", &[])?);
        let scans = objs(all(&con, "SELECT * FROM scans", &[])?);
        let big = objs(all(&con, "SELECT host, dir, name, size, mtime FROM files ORDER BY size DESC LIMIT 25", &[])?);
        Ok((cats, top, roots, scans, big))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_paths() {
        let roots = json!(["/data", "D:\\", "/Users/amy"]);
        assert_eq!(rel_path(&json!("/data/x/y"), Some(&roots)), "[data]/x/y");
        assert_eq!(rel_path(&json!("D:\\a\\b"), Some(&roots)), "[D]\\a\\b");
        assert_eq!(rel_path(&json!("/Users/amy/p"), Some(&roots)), "~/p");
        assert_eq!(rel_path(&json!("/other/a/b/c"), Some(&roots)), "…/b/c");
        assert_eq!(rel_path(&json!("/data"), Some(&roots)), "[data]");
    }
}
