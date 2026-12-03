//! 和 Python 原版一样的几样小东西（阶段 4 数据面用）：浮点数的写法、json.dump 的格式、int() / str() / float() 的规矩、
//! 异常回什么、csv.DictReader、本地时间、sha1。写进文件的东西和原版一个字节都不差，原版（还在读这些文件的模块）照样能读。

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Python 的 %g 保留六位有效数字。
pub(crate) fn py_general(n: f64) -> String {
    let mut buf = [0; 32];
    // 固定格式与长度由 snprintf 保证。
    unsafe {
        libc::snprintf(buf.as_mut_ptr(), buf.len(), c"%g".as_ptr(), n);
        std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

/// 原版处理里会抛的几类异常（server.py do_POST / GetRoute.errors 按类回不同的码）。
#[derive(Debug, Clone)]
pub enum Fail {
    /// ValueError：读接口回 200 {ok: false}、写接口回 400
    Value(String),
    /// FileNotFoundError：同 ValueError
    NotFound(String),
    /// TooMany：写接口回 429
    TooMany(String),
    /// 别的异常：读写都回 500，正文是「异常名: 说明」
    Other(String, String),
    /// 远端工具出错（原版没接住的 RuntimeError）：回 500，正文是远端的原话（不带类型名，DIFFS 第 3 条）
    Remote(String),
    /// sqlite 的出错：回 500，正文照原版带类名（「OperationalError: …」，自检断言了这个前缀，ADR-025）
    Sql(String, String),
    /// cards.Gone（ValueError 的子类）：等的事已经过去了。接口上同 ValueError；审批卡上卡不退回打开
    Gone(String),
}

impl Fail {
    pub fn value(s: impl Into<String>) -> Fail {
        Fail::Value(s.into())
    }
    pub fn other(kind: &str, s: impl Into<String>) -> Fail {
        Fail::Other(kind.into(), s.into())
    }
    /// str(e)
    pub fn text(&self) -> String {
        match self {
            Fail::Value(s) | Fail::NotFound(s) | Fail::TooMany(s) | Fail::Other(_, s) | Fail::Remote(s) | Fail::Sql(_, s) | Fail::Gone(s) => s.clone(),
        }
    }
    /// f"{type(e).__name__}: {e}"
    pub fn named(&self) -> String {
        let kind = match self {
            Fail::Value(_) => "ValueError",
            Fail::Gone(_) => "Gone",
            Fail::NotFound(_) => "FileNotFoundError",
            Fail::TooMany(_) => "TooMany",
            Fail::Remote(_) => "RuntimeError",
            Fail::Other(k, _) | Fail::Sql(k, _) => k.as_str(),
        };
        format!("{kind}: {}", self.text())
    }
}

pub type Res<T> = Result<T, Fail>;

/// type(x).__name__
pub fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// x.get(...) 要求 x 是 dict：不是就是原版的 AttributeError。
pub fn as_dict<'a>(v: &'a Value, attr: &str) -> Res<&'a Map<String, Value>> {
    v.as_object().ok_or_else(|| Fail::other("AttributeError", format!("'{}' object has no attribute '{attr}'", py_type(v))))
}

/// for x in v：list 逐个、str 逐字、dict 逐键；别的是 TypeError。
pub fn py_iter(v: &Value) -> Res<Vec<Value>> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Value::Object(m) => Ok(m.keys().map(|k| Value::String(k.clone())).collect()),
        other => Err(Fail::other("TypeError", format!("'{}' object is not iterable", py_type(other)))),
    }
}

/// 拿来当 dict 的键（d.get(x)）：list、dict 不能做键。回 None 表示「是数、True 之类，肯定不在以字符串为键的 dict 里」。
pub fn as_key(v: &Value) -> Res<Option<String>> {
    match v {
        Value::Array(_) | Value::Object(_) => Err(Fail::other("TypeError", format!("unhashable type: '{}'", py_type(v)))),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Ok(None),
    }
}

/// repr(float)：最短能还原的位数；小数点位置在 (-4, 16] 以外用科学计数法（1e-05、1e+16）。
pub fn py_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    let e = format!("{f:e}");   // 最短能还原的位数：-1.5e-5、1e16、0e0
    let (neg, e) = e.strip_prefix('-').map_or((false, e.as_str()), |r| (true, r));
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let decpt = exp + 1;   // 值 = 0.digits × 10^decpt
    let n = digits.len() as i32;
    let body = if f == 0.0 {
        "0.0".to_string()
    } else if !(-4 < decpt && decpt <= 16) {
        let rest = &digits[1..];
        let x = decpt - 1;
        format!("{}{}e{}{:02}", &digits[..1], if rest.is_empty() { String::new() } else { format!(".{rest}") }, if x < 0 { '-' } else { '+' }, x.abs())
    } else if decpt <= 0 {
        format!("0.{}{digits}", "0".repeat((-decpt) as usize))
    } else if decpt < n {
        format!("{}.{}", &digits[..decpt as usize], &digits[decpt as usize..])
    } else {
        format!("{digits}{}.0", "0".repeat((decpt - n) as usize))
    };
    if neg { format!("-{body}") } else { body }
}

fn num(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if n.is_f64() => py_float(f),
        _ => n.to_string(),
    }
}

fn write_num(n: &serde_json::Number, out: &mut Vec<u8>) {
    use std::io::Write;
    match n.as_f64() {
        Some(f) if n.is_f64() => out.extend_from_slice(py_float(f).as_bytes()),
        _ => {
            let _ = write!(out, "{n}");
        }
    }
}

fn write_json_str(x: &str, out: &mut Vec<u8>) {
    serde_json::to_writer(out, x).unwrap();   // 和 json.dumps(ensure_ascii=False) 转义的一样：" \ 和控制字符
}

fn write_py_json(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Object(m) => {
            out.push(b'{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b", ");
                }
                write_json_str(k, out);
                out.extend_from_slice(b": ");
                write_py_json(x, out);
            }
            out.push(b'}');
        }
        Value::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b", ");
                }
                write_py_json(x, out);
            }
            out.push(b']');
        }
        Value::Number(n) => write_num(n, out),
        Value::String(x) => write_json_str(x, out),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Null => out.extend_from_slice(b"null"),
    }
}

/// json.dumps(v, ensure_ascii=False)：分隔符 ", " 和 ": "。
pub fn py_json(v: &Value) -> String {
    let mut out = Vec::new();
    write_py_json(v, &mut out);
    String::from_utf8(out).expect("py_json utf-8")
}

/// json.dumps(v)（ensure_ascii 默认是真：非 ASCII 写成 \uXXXX）
pub fn py_json_ascii(v: &Value) -> String {
    let mut o = String::new();
    for c in py_json(v).chars() {
        if (c as u32) < 0x80 {
            o.push(c);
        } else {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                o.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    o
}

fn write_pad(level: usize, out: &mut Vec<u8>) {
    out.push(b'\n');
    out.resize(out.len() + level, b' ');
}

/// json.dump(v, f, ensure_ascii=False, indent=1[, sort_keys=True])
pub fn py_pretty(v: &Value, sort: bool) -> String {
    let mut out = Vec::new();
    pretty(v, sort, 0, &mut out);
    String::from_utf8(out).expect("py_pretty utf-8")
}

fn pretty(v: &Value, sort: bool, level: usize, out: &mut Vec<u8>) {
    match v {
        Value::Object(m) if !m.is_empty() => {
            let mut keys: Vec<&String> = m.keys().collect();
            if sort {
                keys.sort();   // UTF-8 的字节序 = 码位序，和 Python 的 sort_keys 一样
            }
            out.push(b'{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_pad(level + 1, out);
                write_json_str(k, out);
                out.extend_from_slice(b": ");
                pretty(&m[k.as_str()], sort, level + 1, out);
            }
            write_pad(level, out);
            out.push(b'}');
        }
        Value::Array(a) if !a.is_empty() => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_pad(level + 1, out);
                pretty(x, sort, level + 1, out);
            }
            write_pad(level, out);
            out.push(b']');
        }
        other => write_py_json(other, out),
    }
}

/// repr(str)
pub fn py_repr_str(x: &str) -> String {
    let q = if x.contains('\'') && !x.contains('"') { '"' } else { '\'' };
    let mut o = String::from(q);
    for c in x.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c == q => {
                o.push('\\');
                o.push(c);
            }
            c if (c as u32) < 0x20 || (0x7f..0xa1).contains(&(c as u32)) => o.push_str(&format!("\\x{:02x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push(q);
    o
}

/// repr(x)（JSON 里会出现的几种）
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::String(x) => py_repr_str(x),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, x)| format!("{}: {}", py_repr_str(k), py_repr(x))).collect::<Vec<_>>().join(", ")),
        other => py_str(other),
    }
}

/// str(x)
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        Value::Number(n) => num(n),
        other => py_repr(other),
    }
}

/// str(x)[:n]（按字符数截）
pub fn cut(x: &str, n: usize) -> String {
    x.chars().take(n).collect()
}

/// json.loads(s)：照 CPython 3.13 的 C 扫描器（`Modules/_json.c`）认值、报错——出错回原版那句「说明: line L column C (char N)」，
/// 位置按字符数。Python 认、JSON 值装不下的几样（NaN、±Infinity、超出 f64 的数、单个代理码点）分别记成 null、null、null、U+FFFD；
/// 套得太深（原版是 RecursionError）回出错，不让栈溢出
pub fn json_loads(s: &str) -> Result<Value, String> {
    enum E {
        Stop(usize),
        Msg(&'static str, usize),
    }
    struct P {
        c: Vec<char>,
    }
    impl P {
        fn ws(&self, mut i: usize) -> usize {
            while i < self.c.len() && matches!(self.c[i], ' ' | '\t' | '\n' | '\r') {
                i += 1;
            }
            i
        }
        fn at(&self, i: usize, w: &str) -> bool {
            w.chars().enumerate().all(|(k, x)| self.c.get(i + k) == Some(&x))
        }
        fn scan(&self, idx: usize, depth: usize) -> Result<(Value, usize), E> {
            let n = self.c.len();
            if idx >= n {
                return Err(E::Stop(idx));
            }
            if depth > 900 {
                return Err(E::Msg("maximum recursion depth exceeded while decoding a JSON document", idx));
            }
            match self.c[idx] {
                '"' => return self.string(idx + 1).map(|(s, e)| (Value::String(s), e)),
                '{' => return self.object(idx + 1, depth + 1),
                '[' => return self.array(idx + 1, depth + 1),
                'n' if idx + 3 < n && self.at(idx + 1, "ull") => return Ok((Value::Null, idx + 4)),
                't' if idx + 3 < n && self.at(idx + 1, "rue") => return Ok((Value::Bool(true), idx + 4)),
                'f' if idx + 4 < n && self.at(idx + 1, "alse") => return Ok((Value::Bool(false), idx + 5)),
                'N' if idx + 2 < n && self.at(idx + 1, "aN") => return Ok((Value::Null, idx + 3)),
                'I' if idx + 7 < n && self.at(idx + 1, "nfinity") => return Ok((Value::Null, idx + 8)),
                '-' if idx + 8 < n && self.at(idx + 1, "Infinity") => return Ok((Value::Null, idx + 9)),
                _ => {}
            }
            self.number(idx)
        }
        fn number(&self, start: usize) -> Result<(Value, usize), E> {
            let (c, n) = (&self.c, self.c.len());
            let dig = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
            let mut i = start;
            if c[i] == '-' {
                i += 1;
                if i >= n {
                    return Err(E::Stop(start));
                }
            }
            if ('1'..='9').contains(&c[i]) {
                i += 1;
                while dig(i) {
                    i += 1;
                }
            } else if c[i] == '0' {
                i += 1;
            } else {
                return Err(E::Stop(start));
            }
            let mut float = false;
            if i + 1 < n && c[i] == '.' && dig(i + 1) {
                float = true;
                i += 2;
                while dig(i) {
                    i += 1;
                }
            }
            if i + 1 < n && (c[i] == 'e' || c[i] == 'E') {
                let e = i;
                i += 1;
                if i + 1 < n && (c[i] == '-' || c[i] == '+') {
                    i += 1;
                }
                while dig(i) {
                    i += 1;
                }
                if dig(i - 1) { float = true } else { i = e }
            }
            let t: String = c[start..i].iter().collect();
            let v = if float {
                t.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or(Value::Null, Value::Number)
            } else if let Ok(x) = t.parse::<i64>() {
                Value::from(x)
            } else if let Ok(x) = t.parse::<u64>() {
                Value::from(x)
            } else {
                t.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or(Value::Null, Value::Number)
            };
            Ok((v, i))
        }
        fn string(&self, mut end: usize) -> Result<(String, usize), E> {
            let (c, n) = (&self.c, self.c.len());
            let begin = end - 1;
            let mut out = String::new();
            let hex = |i: usize| c[i].to_digit(16);
            loop {
                let mut next = end;
                let mut hit = None;
                while next < n {
                    let x = c[next];
                    if x == '"' || x == '\\' {
                        hit = Some(x);
                        break;
                    }
                    if (x as u32) <= 0x1f {
                        return Err(E::Msg("Invalid control character at", next));
                    }
                    next += 1;
                }
                let Some(x) = hit else { return Err(E::Msg("Unterminated string starting at", begin)) };
                out.extend(&c[end..next]);
                next += 1;
                if x == '"' {
                    return Ok((out, next));
                }
                if next == n {
                    return Err(E::Msg("Unterminated string starting at", begin));
                }
                let e = c[next];
                if e != 'u' {
                    end = next + 1;
                    out.push(match e {
                        '"' => '"',
                        '\\' => '\\',
                        '/' => '/',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        _ => return Err(E::Msg("Invalid \\escape", end - 2)),
                    });
                    continue;
                }
                next += 1;
                end = next + 4;
                if end >= n {
                    return Err(E::Msg("Invalid \\uXXXX escape", next - 1));
                }
                let mut code = 0u32;
                for k in next..end {
                    code = code * 16 + hex(k).ok_or(E::Msg("Invalid \\uXXXX escape", end - 5))?;
                }
                next = end;
                if (0xd800..0xdc00).contains(&code) && end + 6 < n && c[next] == '\\' && c[next + 1] == 'u' {
                    end += 6;
                    let mut c2 = 0u32;
                    for k in next + 2..end {
                        c2 = c2 * 16 + hex(k).ok_or(E::Msg("Invalid \\uXXXX escape", end - 5))?;
                    }
                    if (0xdc00..0xe000).contains(&c2) {
                        code = 0x10000 + ((code - 0xd800) << 10) + (c2 - 0xdc00);
                    } else {
                        end -= 6;
                    }
                }
                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
            }
        }
        fn object(&self, idx: usize, depth: usize) -> Result<(Value, usize), E> {
            let (c, n) = (&self.c, self.c.len());
            let mut m = Map::new();
            let mut idx = self.ws(idx);
            if idx >= n || c[idx] != '}' {
                loop {
                    if idx >= n || c[idx] != '"' {
                        return Err(E::Msg("Expecting property name enclosed in double quotes", idx));
                    }
                    let (k, next) = self.string(idx + 1)?;
                    idx = self.ws(next);
                    if idx >= n || c[idx] != ':' {
                        return Err(E::Msg("Expecting ':' delimiter", idx));
                    }
                    let (v, next) = self.scan(self.ws(idx + 1), depth)?;
                    m.insert(k, v);
                    idx = self.ws(next);
                    if idx < n && c[idx] == '}' {
                        break;
                    }
                    if idx >= n || c[idx] != ',' {
                        return Err(E::Msg("Expecting ',' delimiter", idx));
                    }
                    let comma = idx;
                    idx = self.ws(idx + 1);
                    if idx < n && c[idx] == '}' {
                        return Err(E::Msg("Illegal trailing comma before end of object", comma));
                    }
                }
            }
            Ok((Value::Object(m), idx + 1))
        }
        fn array(&self, idx: usize, depth: usize) -> Result<(Value, usize), E> {
            let (c, n) = (&self.c, self.c.len());
            let mut a = vec![];
            let mut idx = self.ws(idx);
            if idx >= n || c[idx] != ']' {
                loop {
                    let (v, next) = self.scan(idx, depth)?;
                    a.push(v);
                    idx = self.ws(next);
                    if idx < n && c[idx] == ']' {
                        break;
                    }
                    if idx >= n || c[idx] != ',' {
                        return Err(E::Msg("Expecting ',' delimiter", idx));
                    }
                    let comma = idx;
                    idx = self.ws(idx + 1);
                    if idx < n && c[idx] == ']' {
                        return Err(E::Msg("Illegal trailing comma before end of array", comma));
                    }
                }
            }
            Ok((Value::Array(a), idx + 1))
        }
    }
    let p = P { c: s.chars().collect() };
    let err = |msg: &str, pos: usize| {
        let before = &p.c[..pos.min(p.c.len())];
        let line = before.iter().filter(|&&x| x == '\n').count() + 1;
        let col = before.iter().rposition(|&x| x == '\n').map_or(pos + 1, |i| pos - i);
        format!("{msg}: line {line} column {col} (char {pos})")
    };
    if p.c.first() == Some(&'\u{feff}') {
        return Err(err("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    match p.scan(p.ws(0), 0) {
        Err(E::Stop(at)) => Err(err("Expecting value", at)),
        Err(E::Msg(m, at)) => Err(err(m, at)),
        Ok((v, end)) => {
            let end = p.ws(end);
            if end != p.c.len() { Err(err("Extra data", end)) } else { Ok(v) }
        }
    }
}


/// Python 的空白（str.split() / strip() 认的）
pub fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub fn strip(x: &str) -> &str {
    x.trim_matches(py_space)
}

/// " ".join(x.split())
pub fn squash(x: &str) -> String {
    x.split(py_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// x.splitlines()
pub fn splitlines(x: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b: Vec<(usize, char)> = x.char_indices().collect();
    let mut i = 0;
    while i < b.len() {
        let (at, c) = b[i];
        if matches!(c, '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            out.push(&x[start..at]);
            let mut next = at + c.len_utf8();
            if c == '\r' && b.get(i + 1).is_some_and(|(_, d)| *d == '\n') {
                next += 1;
                i += 1;
            }
            start = next;
        }
        i += 1;
    }
    if start < x.len() {
        out.push(&x[start..]);
    }
    out
}

fn int_text(t: &str) -> Option<i64> {
    let t = strip(t);
    let (neg, d) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if d.is_empty() || d.starts_with('_') || d.ends_with('_') || d.contains("__") || !d.chars().all(|c| c.is_ascii_digit() || c == '_') {
        return None;
    }
    let v: i64 = d.replace('_', "").parse().ok()?;
    Some(if neg { -v } else { v })
}

/// int(x)
pub fn py_int(v: &Value) -> Res<i64> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64)),
        Value::String(t) => int_text(t).ok_or_else(|| Fail::value(format!("invalid literal for int() with base 10: {}", py_repr_str(t)))),
        other => Err(Fail::other("TypeError", format!("int() argument must be a string, a bytes-like object or a real number, not '{}'", py_type(other)))),
    }
}

/// float(x)（查询串里来的字符串）
pub fn py_float_parse(t: &str) -> Res<f64> {
    let x = strip(t);
    let ok = !x.is_empty() && !x.starts_with('_') && !x.ends_with('_') && !x.contains("__");
    ok.then(|| x.replace('_', "").parse::<f64>().ok()).flatten()
        .ok_or_else(|| Fail::value(format!("could not convert string to float: {}", py_repr_str(t))))
}

/// 数值（int / float / bool 都算，Python 里 bool 是 int）
pub fn as_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// x or 0（数）
pub fn num_or0(v: Option<&Value>) -> f64 {
    as_num(v).unwrap_or(0.0)
}

/// FileNotFoundError 的 str(e)
pub fn no_file(p: &Path) -> Fail {
    Fail::NotFound(format!("[Errno 2] No such file or directory: {}", py_repr_str(&p.to_string_lossy())))
}

/// OSError 的 str(e)（读文件时）
pub fn os_fail(e: &std::io::Error, p: &Path) -> Fail {
    if e.kind() == std::io::ErrorKind::NotFound {
        return no_file(p);
    }
    let code = e.raw_os_error().unwrap_or(5);
    let msg = e.to_string();
    let msg = msg.split(" (os error").next().unwrap_or(&msg).to_string();
    let kind = match e.kind() {
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        std::io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    };
    Fail::other(kind, format!("[Errno {code}] {msg}: {}", py_repr_str(&p.to_string_lossy())))
}

/// open(path, encoding="utf-8") 读全文：错的字节换成 U+FFFD（errors="replace"）、换行统一成 \n（文本模式）
pub fn read_text(p: &Path, limit: Option<usize>) -> Res<String> {
    let raw = std::fs::read(p).map_err(|e| os_fail(&e, p))?;
    let t = String::from_utf8_lossy(&raw).replace("\r\n", "\n").replace('\r', "\n");
    Ok(match limit {
        Some(n) => cut(&t, n),
        None => t,
    })
}

/// 严格的 utf-8 读（open(..., encoding="utf-8") 不带 errors）：坏字节是 UnicodeDecodeError（ValueError 的一种）
pub fn read_utf8(p: &Path) -> Res<String> {
    let raw = std::fs::read(p).map_err(|e| os_fail(&e, p))?;
    let t = String::from_utf8(raw).map_err(|e| Fail::value(format!("'utf-8' codec can't decode byte at position {}: invalid start byte", e.utf8_error().valid_up_to())))?;
    Ok(t.replace("\r\n", "\n").replace('\r', "\n"))
}

/// json.load(open(path))：文件不在、不是 JSON 都回 None（原版 except (OSError, ValueError)）
pub fn load_json(p: &Path) -> Option<Value> {
    let raw = std::fs::read(p).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// os.path.getmtime（st_mtime = 秒 + 纳秒 × 1e-9，和 CPython 一样算）
pub fn mtime(p: &Path) -> Option<f64> {
    std::fs::metadata(p).ok().map(|m| crate::platform::mtime_f64(&m))
}

/// 写文件：先写临时文件再替换（不会写出半个）
pub fn write_atomic(path: &Path, tmp: &Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(tmp, text)?;
    std::fs::rename(tmp, path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub dev: u64,
    pub ino: u64,
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
    pub len: u64,
}

pub fn file_stamp(meta: &std::fs::Metadata) -> FileStamp {
    let (dev, ino) = crate::platform::dev_ino(meta);
    FileStamp {
        dev,
        ino,
        mtime: crate::platform::mtime_parts(meta),
        ctime: crate::platform::ctime_parts(meta),
        len: meta.len(),
    }
}

pub fn path_stamp(p: &Path) -> Option<FileStamp> {
    std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| file_stamp(&m))
}

struct JsonCache {
    stamp: Option<FileStamp>,
    version: u64,
    value: Option<Arc<Value>>,
}

/// server.py 的 JsonFile：读坏了当默认值；改的时候加锁、json.dump(indent=1, sort_keys=True) + 换行、先写临时文件再替换。
pub struct JsonFile {
    pub path: PathBuf,
    default: Arc<Value>,
    lock: Mutex<()>,
    cache: Mutex<JsonCache>,
}

impl JsonFile {
    pub fn new(path: PathBuf, default: Value) -> JsonFile {
        JsonFile {
            path,
            default: Arc::new(default),
            lock: Mutex::new(()),
            cache: Mutex::new(JsonCache { stamp: None, version: 0, value: None }),
        }
    }

    /// 返回当前数据版本号（每次磁盘变更或写入立即递增），供上层预序列化缓存精确失效。
    pub fn version(&self) -> u64 {
        let mut g = self.cache.lock().unwrap();
        let stamp = path_stamp(&self.path);
        if g.stamp != stamp {
            g.stamp = stamp;
            g.value = None;
            g.version = g.version.wrapping_add(1);
        }
        g.version
    }

    pub fn read_arc(&self) -> (u64, Arc<Value>) {
        self.read_arc_with(|| load_json(&self.path))
    }

    fn read_arc_with(&self, mut load: impl FnMut() -> Option<Value>) -> (u64, Arc<Value>) {
        for attempt in 0..2 {
            let (stamp, start_ver) = {
                let mut g = self.cache.lock().unwrap();
                let stamp = path_stamp(&self.path);
                if g.stamp == stamp {
                    if let Some(v) = &g.value {
                        return (g.version, v.clone());
                    }
                    if stamp.is_none() {
                        return (g.version, self.default.clone());
                    }
                    (stamp, g.version)
                } else {
                    g.stamp = stamp;
                    g.value = None;
                    g.version = g.version.wrapping_add(1);
                    if stamp.is_none() {
                        return (g.version, self.default.clone());
                    }
                    (stamp, g.version)
                }
            };
            let parsed = load();
            let mut g = self.cache.lock().unwrap();
            let after = path_stamp(&self.path);
            if after == stamp && g.stamp == stamp && g.version == start_ver {
                let arc = match parsed {
                    Some(v) => {
                        let arc = Arc::new(v);
                        g.value = Some(arc.clone());
                        arc
                    }
                    None => {
                        g.value = None;
                        self.default.clone()
                    }
                };
                return (start_ver, arc);
            }
            // 读取期间文件或缓存版本发生变化：先推进版本号并清空缓存，绝不将旧内容绑定到新版本。
            if g.stamp != after || g.version == start_ver {
                g.stamp = after;
                g.value = None;
                g.version = g.version.wrapping_add(1);
            }
            if attempt == 1 {
                return (start_ver, parsed.map_or_else(|| self.default.clone(), Arc::new));
            }
        }
        unreachable!()
    }

    pub fn read(&self) -> Value {
        (*self.read_arc().1).clone()
    }

    pub fn read_checked(&self) -> Res<Value> {
        match std::fs::read(&self.path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|_| Fail::value("状态文件不是合法的 JSON")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((*self.default).clone()),
            Err(e) => Err(os_fail(&e, &self.path)),
        }
    }

    pub fn update_checked<R>(&self, f: impl FnOnce(&mut Value) -> Res<R>) -> Res<(Value, R)> {
        self.update_from(|| self.read_checked(), f)
    }

    /// fn 回 Err：不写（原版 fn 里抛异常时也没写成）。回改过的内存里的那份（键的顺序是读进来的顺序加新键，和原版一样）。
    pub fn update<R>(&self, f: impl FnOnce(&mut Value) -> Res<R>) -> Res<(Value, R)> {
        self.update_from(|| Ok(self.read()), f)
    }

    fn update_from<R>(&self, read: impl FnOnce() -> Res<Value>, f: impl FnOnce(&mut Value) -> Res<R>) -> Res<(Value, R)> {
        let _g = self.lock.lock().unwrap();
        let mut d = read()?;
        let r = f(&mut d)?;
        let tmp = PathBuf::from(format!("{}.{}.tmp", self.path.display(), std::process::id()));
        write_atomic(&self.path, &tmp, &(py_pretty(&d, true) + "\n")).map_err(|e| os_fail(&e, &self.path))?;
        let mut c = self.cache.lock().unwrap();
        c.stamp = None;
        c.value = None;
        c.version = c.version.wrapping_add(1);
        Ok((d, r))
    }
}

/// d.setdefault(k, {}) / d.setdefault(k, [])，d 要是 dict
pub fn setdefault<'a>(d: &'a mut Value, k: &str, dflt: Value) -> Res<&'a mut Value> {
    let m = d.as_object_mut().ok_or_else(|| Fail::other("AttributeError", "object has no attribute 'setdefault'"))?;
    if !m.contains_key(k) {
        m.insert(k.to_string(), dflt);
    }
    Ok(m.get_mut(k).unwrap())
}

/// time.strftime(fmt) 的本地时间（只用到 %Y %m %d %H %M %S）
pub fn local_time(fmt: &str, t: i64) -> String {
    let tm = crate::platform::local_tm(t);
    fmt.replace("%Y", &format!("{:04}", tm.year)).replace("%m", &format!("{:02}", tm.mon)).replace("%d", &format!("{:02}", tm.mday))
        .replace("%H", &format!("{:02}", tm.hour)).replace("%M", &format!("{:02}", tm.min)).replace("%S", &format!("{:02}", tm.sec))
}

/// hashlib.sha1(b).hexdigest()
pub fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
    }
    crate::sign::hex(&out)
}

/// csv.reader（excel 方言：引号 "、两个引号是一个、不 strict）。text 是 newline="" 打开读到的原文。
pub fn csv_rows(text: &str, delim: char) -> Vec<Vec<String>> {
    #[derive(PartialEq)]
    enum S { Record, Field, In, Quoted, QuoteInQuoted }
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut st = S::Record;
    let mut it = text.chars().peekable();
    let mut end_line = |row: &mut Vec<String>, field: &mut String, st: &mut S, save: bool| {
        if save {
            row.push(std::mem::take(field));
        }
        rows.push(std::mem::take(row));
        *st = S::Record;
    };
    while let Some(c) = it.next() {
        let nl = c == '\n' || c == '\r';
        if nl && st != S::Quoted {
            if c == '\r' && it.peek() == Some(&'\n') {
                it.next();
            }
            let save = st != S::Record;
            end_line(&mut row, &mut field, &mut st, save);
            continue;
        }
        match st {
            S::Record | S::Field => {
                if c == '"' {
                    st = S::Quoted;
                } else if c == delim {
                    row.push(std::mem::take(&mut field));
                    st = S::Field;
                } else {
                    field.push(c);
                    st = S::In;
                }
            }
            S::In => {
                if c == delim {
                    row.push(std::mem::take(&mut field));
                    st = S::Field;
                } else {
                    field.push(c);
                }
            }
            S::Quoted => {
                if c == '"' {
                    st = S::QuoteInQuoted;
                } else {
                    field.push(c);
                }
            }
            S::QuoteInQuoted => {
                if c == '"' {
                    field.push('"');
                    st = S::Quoted;
                } else if c == delim {
                    row.push(std::mem::take(&mut field));
                    st = S::Field;
                } else {
                    field.push(c);
                    st = S::In;
                }
            }
        }
    }
    if st != S::Record {
        end_line(&mut row, &mut field, &mut st, true);
    }
    rows
}

/// csv.DictReader：第一行是表头；空行跳过；少的列是 None、多的列放在 None 键（json 里是 "null"）下。
pub fn dict_rows(text: &str, delim: char) -> Vec<Map<String, Value>> {
    let mut rows = csv_rows(text, delim).into_iter();
    let Some(head) = rows.next() else { return vec![] };
    rows.filter(|r| !r.is_empty()).map(|r| {
        let mut m = Map::new();
        for (i, k) in head.iter().enumerate() {
            m.insert(k.clone(), r.get(i).map_or(Value::Null, |v| Value::String(v.clone())));
        }
        if r.len() > head.len() {
            m.insert("null".into(), Value::Array(r[head.len()..].iter().map(|v| Value::String(v.clone())).collect()));
        }
        m
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_like_python() {
        for (f, want) in [(1e16, "1e+16"), (1e15, "1000000000000000.0"), (0.0001, "0.0001"), (0.00001, "1e-05"), (1.5e-5, "1.5e-05"), (2.5, "2.5"),
                          (1764345678.123456, "1764345678.123456"), (-0.0, "-0.0"), (0.0, "0.0"), (100.0, "100.0"), (0.1, "0.1"), (1.2345678901234568e22, "1.2345678901234568e+22")] {
            assert_eq!(py_float(f), want, "{f}");
        }
    }

    #[test]
    fn pretty_like_python() {
        let v = json!({"b": [1, {"y": [], "x": {}}], "a": "中\n", "c": 1.0});
        assert_eq!(py_pretty(&v, true), "{\n \"a\": \"中\\n\",\n \"b\": [\n  1,\n  {\n   \"x\": {},\n   \"y\": []\n  }\n ],\n \"c\": 1.0\n}");
        assert_eq!(py_json(&json!({"a": [1, 2.0, true, false, null, "q\"\\"], "b": {}})), "{\"a\": [1, 2.0, true, false, null, \"q\\\"\\\\\"], \"b\": {}}");
    }

    #[test]
    fn json_file_cache_hits_and_invalidates_immediately() {
        let dir = crate::platform::preferred_tmp_dir().join(format!("bridge-jsonfile-{}", crate::sign::hex(&crate::sign::random(8))));
        std::fs::create_dir_all(&dir).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _clean = Clean(dir.clone());

        let jf = JsonFile::new(dir.join("doc.json"), json!({"projects": {}}));
        let (v0, a0) = jf.read_arc();
        assert_eq!(*a0, json!({"projects": {}}));
        assert_eq!(jf.version(), v0);

        jf.update(|d| {
            d["projects"]["alpha"] = json!({"status": "active"});
            Ok(())
        }).unwrap();
        let (v1, a1) = jf.read_arc();
        assert_ne!(v1, v0);
        assert_eq!(a1["projects"]["alpha"]["status"], "active");

        // Unchanged file hits the cached Arc with identical version and pointer.
        let (v1_hit, a1_hit) = jf.read_arc();
        assert_eq!(v1_hit, v1);
        assert!(Arc::ptr_eq(&a1, &a1_hit));

        // Update immediately invalidates and returns new value on next read.
        jf.update(|d| {
            d["projects"]["alpha"]["status"] = json!("archive");
            Ok(())
        }).unwrap();
        assert_ne!(jf.version(), v1);
        let (v2, a2) = jf.read_arc();
        assert_ne!(v2, v1);
        assert!(!Arc::ptr_eq(&a1, &a2));
        assert_eq!(a2["projects"]["alpha"]["status"], "archive");

        // Deleting file invalidates cache back to default.
        std::fs::remove_file(&jf.path).unwrap();
        let (v3, a3) = jf.read_arc();
        assert_ne!(v3, v2);
        assert_eq!(*a3, json!({"projects": {}}));
    }

    #[test]
    fn json_file_concurrent_write_during_read_never_binds_stale_value_to_latest_version() {
        let dir = crate::platform::preferred_tmp_dir().join(format!("bridge-jsonfile-race-{}", crate::sign::hex(&crate::sign::random(8))));
        std::fs::create_dir_all(&dir).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _clean = Clean(dir.clone());

        let jf = JsonFile::new(dir.join("doc.json"), json!({"v": 0}));
        jf.update(|d| { d["v"] = json!(1); Ok(()) }).unwrap();

        // Case 1: Single concurrent update during first read -> retries and returns fresh V2 with current version.
        let mut calls = 0;
        let (ver, val) = jf.read_arc_with(|| {
            calls += 1;
            let got = load_json(&jf.path);
            if calls == 1 {
                jf.update(|d| { d["v"] = json!(2); Ok(()) }).unwrap();
            }
            got
        });
        assert_eq!(calls, 2);
        assert_eq!(val["v"], 2);
        assert_eq!(ver, jf.version());

        // Case 2: Continuous concurrent updates across both attempts -> returns stale value with version STRICTLY < jf.version(),
        // so upper-layer versioned caches (e.g. Gen::decisions_at) can never be poisoned with stale data.
        jf.update(|d| { d["v"] = json!(3); Ok(()) }).unwrap();
        let mut step = 3;
        let (stale_ver, stale_val) = jf.read_arc_with(|| {
            let got = load_json(&jf.path);
            step += 1;
            jf.update(|d| { d["v"] = json!(step); Ok(()) }).unwrap();
            got
        });
        assert_eq!(stale_val["v"], 4);
        assert_eq!(step, 5);
        assert!(stale_ver < jf.version(), "stale read ({stale_ver}) must be strictly older than current version ({})", jf.version());
        let (latest_ver, latest_val) = jf.read_arc();
        assert_eq!(latest_val["v"], 5);
        assert_eq!(latest_ver, jf.version());
        assert!(latest_ver > stale_ver);

        // Case 3: External atomic replace during both attempts (bypassing JsonFile::update) also keeps stale_ver < version().
        let mut ext = 5;
        let tmp = dir.join("ext.tmp");
        write_atomic(&jf.path, &tmp, r#"{"v": 5}"#).unwrap();
        let (ext_stale_ver, ext_stale_val) = jf.read_arc_with(|| {
            let got = load_json(&jf.path);
            ext += 1;
            write_atomic(&jf.path, &tmp, &format!("{{\"v\": {ext}}}")).unwrap();
            got
        });
        assert_eq!(ext_stale_val["v"], 6);
        assert!(ext_stale_ver < jf.version());
        let (ext_latest_ver, ext_latest_val) = jf.read_arc();
        assert_eq!(ext_latest_val["v"], 7);
        assert_eq!(ext_latest_ver, jf.version());
        assert!(ext_latest_ver > ext_stale_ver);
    }

    #[test]
    fn int_and_repr() {
        assert_eq!(py_int(&json!(" 7 ")).unwrap(), 7);
        assert_eq!(py_int(&json!("1_0")).unwrap(), 10);
        assert_eq!(py_int(&json!(2.9)).unwrap(), 2);
        assert_eq!(py_int(&json!("x")).unwrap_err().text(), "invalid literal for int() with base 10: 'x'");
        assert_eq!(py_repr_str("it's"), "\"it's\"");
        assert_eq!(py_str(&json!(["a", 1, null])), "['a', 1, None]");
    }

    #[test]
    fn sha1_known() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[test]
    fn csv_like_python() {
        let r = csv_rows("a,b\r\n\"x,1\",\"say \"\"hi\"\"\"\n\nlast,\n\"multi\nline\",z", ',');
        assert_eq!(r, vec![vec!["a", "b"], vec!["x,1", "say \"hi\""], vec![], vec!["last", ""], vec!["multi\nline", "z"]]);
        let d = dict_rows("h1\th2\n1\n1\t2\t3\n", '\t');
        assert_eq!(Value::Object(d[0].clone()), json!({"h1": "1", "h2": null}));
        assert_eq!(Value::Object(d[1].clone()), json!({"h1": "1", "h2": "2", "null": ["3"]}));
    }

    #[test]
    fn lines() {
        assert_eq!(splitlines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
        assert_eq!(squash("  a \t b\n"), "a b");
    }
}

#[cfg(test)]
mod json_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn http_roundtrips_duty_timestamp() {
        let body = r#"{"at":1795964000.0000021}"#;
        assert_eq!(serde_json::from_str::<Value>(body).unwrap(), json_loads(body).unwrap());
    }

    /// tests-data/py_json_cases.json 是 py_json_cases.py 在原版的 json.loads 上跑的
    #[test]
    fn json_loads_same_as_python() {
        let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests-data/py_json_cases.json")).unwrap()).unwrap();
        for c in &cases {
            let s = c[0].as_str().unwrap();
            let got = match json_loads(s) {
                Ok(v) => json!(["ok", v]),
                Err(e) => json!(["err", e]),
            };
            assert_eq!(got, json!([c[1], c[2]]), "输入：{s:?}");
        }
    }
}
