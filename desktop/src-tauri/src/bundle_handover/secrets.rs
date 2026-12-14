use crate::{git, process::capture_input};
use regex::{
    Regex,
    bytes::{Regex as BytesRegex, RegexSet},
};
use std::{
    net::IpAddr,
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

const SCAN_LIMIT: usize = 64 * 1024 * 1024;
const INVALID: &str = "无法完整审查 Git 对象，拒绝制作 bundle";
static CREDENTIALS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?-u)-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----",
        r"(?i-u)\bbearer[ \t]+[a-z0-9._~+/=-]{16,}",
        r"(?i-u)\bbasic[ \t]+[a-z0-9+/=]{16,}",
        r#"(?i-u)\bauthorization[ \t]*:[ \t]*["']?(?:bearer|basic|token|apikey|api-key|oauth|negotiate)[ \t]+[a-z0-9._~+/=-]{12,}"#,
        r#"(?i-u)\bauthorization[ \t]*:[ \t]*["']?(?:digest|aws4-hmac-sha256)[ \t]+[^\r\n]*\b(?:response|nonce|cnonce|credential|signature|opaque)[ \t]*=[ \t]*["']?[a-z0-9._~+/=-]{12,}"#,
        r"(?-u)(?:^|[^a-zA-Z0-9_])(?:sk[-_]|gh[pousr]_|github_pat_|glpat-|bvl_|bm_|brf_|xox[baprs]-|AIza|ya29\.|npm_|pypi-|hf_|rk_live_|sq0atp-)[a-zA-Z0-9._-]{16,}",
        r"(?-u)\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\b",
        r"(?-u)\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b",
        r"(?-u)\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
        r"(?-u)://[^\s/@:\[\]{}]{2,}:[^\s/@\[\]{}]{4,}@",
    ])
    .expect("static bundle credential patterns")
});

static COOKIE_HEADER: LazyLock<BytesRegex> = LazyLock::new(|| {
    BytesRegex::new(r"(?i-u)\b(?:set-cookie|cookie)[ \t]*:").expect("static cookie header regex")
});

static QUOTED_SECRET_PREFIX: LazyLock<BytesRegex> = LazyLock::new(|| {
    BytesRegex::new(
        r#"(?i-u)(?:^|[^a-z0-9_-])[a-z0-9_-]*(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|secret[_-]?key|private[_-]?key|aws_secret_access_key|token|password|passwd)["']?[ \t]*[:=][ \t]*(["'])"#,
    )
    .expect("static quoted credential prefix regex")
});

static TEMPLATE_PLACEHOLDER: LazyLock<BytesRegex> = LazyLock::new(|| {
    BytesRegex::new(r"(?-u)^(?:\$\{[a-zA-Z0-9_.:-]+\}|\{[a-zA-Z0-9_.:-]+\}|\{\{[a-zA-Z0-9_.:-]+\}\})$")
        .expect("static template placeholder regex")
});

static UNQUOTED_SECRET_KV: LazyLock<BytesRegex> = LazyLock::new(|| {
    BytesRegex::new(
        r"(?i-u)[a-z0-9_-]*(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|secret[_-]?key|private[_-]?key|aws_secret_access_key|token|password|passwd)[ \t]*[:=][ \t]*([a-z0-9._~+/=-]{12,})",
    )
    .expect("static unquoted credential kv regex")
});

static CODE_IDENTIFIER: LazyLock<BytesRegex> = LazyLock::new(|| {
    BytesRegex::new(r"(?-u)^[a-zA-Z_]+(?:_[a-zA-Z]+|\.[a-zA-Z_]+)+$")
        .expect("static code identifier regex")
});

static REDACT_CREDENTIALS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?-u)-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----[A-Za-z0-9+/=\r\n \t-]*?-----END (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----",
        r"(?i-u)\b(?:bearer|basic)[ \t]+[a-z0-9._~+/=-]{16,}",
        r"(?i-u)\b(?:authorization|set-cookie|cookie)[ \t]*:[ \t]*[a-z0-9._~+/= ;:-]{12,}",
        r"(?-u)(?:sk[-_]|gh[pousr]_|github_pat_|glpat-|bvl_|bm_|brf_|xox[baprs]-|AIza|ya29\.|npm_|pypi-|hf_|rk_live_|sq0atp-)[a-zA-Z0-9._-]{16,}",
        r"(?-u)\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\b",
        r"(?-u)\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b",
        r"(?-u)\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
        r"(?-u)://[A-Za-z0-9._~!$&'()*+,;=-]{2,}:[A-Za-z0-9._~!$&'()*+,;=-]{4,}@",
        r#"(?i-u)\b[a-z0-9_-]*(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|secret[_-]?key|private[_-]?key|aws_secret_access_key|token|password|passwd)["']?[ \t]*[:=][ \t]*["']?[a-z0-9._~+/=-]{12,}"#,
    ]
    .into_iter()
    .map(|pattern| Regex::new(pattern).expect("static redact credential regex"))
    .collect()
});

static REDACT_INTERNAL_HOSTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i-u)\b(?:localhost(?::\d{1,5})?|[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*\.(?:local|internal|lan|home\.arpa|ts\.net|corp|intranet)(?::\d{1,5})?)\b",
    )
    .expect("static internal hostname regex")
});

static REDACT_IPV4: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u)\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b").expect("static ipv4 regex")
});

static REDACT_IPV6: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i-u)(?:\[(?:(?:::ffff:)?(?:\d{1,3}\.){3}\d{1,3}|::1|(?:fc|fd)[0-9a-f]{2}:[0-9a-f:]+|fe[89ab][0-9a-f]:[0-9a-f:]+)\](?::\d{1,5})?|\b(?:(?:fc|fd)[0-9a-f]{2}:[0-9a-f:]+|fe[89ab][0-9a-f]:[0-9a-f:]+)\b|::ffff:(?:\d{1,3}\.){3}\d{1,3}|(?:^|[\s(\[=:,])(::1)(?:\b|[:\]\s),]))",
    )
    .expect("static ipv6 regex")
});

fn is_internal_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (18..20).contains(&b))
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_internal_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

fn trim_ascii_ws(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if matches!(b, b' ' | b'\t') {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&b, rest)) = s.split_last() {
        if matches!(b, b' ' | b'\t') {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn has_cookie_secret(bytes: &[u8]) -> bool {
    for m in COOKIE_HEADER.find_iter(bytes) {
        let rest = &bytes[m.end()..];
        let line_end = rest
            .iter()
            .position(|&b| b == b'\r' || b == b'\n')
            .unwrap_or(rest.len());
        for part in rest[..line_end].split(|&b| b == b';') {
            let Some(eq) = part.iter().position(|&b| b == b'=') else {
                continue;
            };
            let mut name = trim_ascii_ws(&part[..eq]);
            while let Some((&b, tail)) = name.split_first() {
                if b == b'"' || b == b'\'' {
                    name = tail;
                } else {
                    break;
                }
            }
            if name.is_empty()
                || !name
                    .iter()
                    .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
            {
                continue;
            }
            if [
                &b"path"[..],
                &b"domain"[..],
                &b"expires"[..],
                &b"max-age"[..],
                &b"samesite"[..],
                &b"priority"[..],
            ]
            .iter()
            .any(|attr| name.eq_ignore_ascii_case(attr))
            {
                continue;
            }
            let mut val = trim_ascii_ws(&part[eq + 1..]);
            if val.len() >= 2
                && ((val[0] == b'"' && val[val.len() - 1] == b'"')
                    || (val[0] == b'\'' && val[val.len() - 1] == b'\''))
            {
                val = &val[1..val.len() - 1];
            } else if matches!(val.last(), Some(b'"' | b'\'')) {
                val = &val[..val.len() - 1];
            }
            if val.len() >= 12
                && val.iter().all(|&b| (0x21..=0x7e).contains(&b))
                && !TEMPLATE_PLACEHOLDER.is_match(val)
            {
                return true;
            }
        }
    }
    false
}

fn has_quoted_secret_kv(bytes: &[u8]) -> bool {
    for caps in QUOTED_SECRET_PREFIX.captures_iter(bytes) {
        let Some(quote_match) = caps.get(1) else {
            continue;
        };
        let quote = quote_match.as_bytes()[0];
        let mut i = quote_match.end();
        let mut val = Vec::new();
        let mut closed = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\r' || b == b'\n' {
                break;
            }
            if b == b'\\' && i + 1 < bytes.len() && !matches!(bytes[i + 1], b'\r' | b'\n') {
                val.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == quote {
                closed = true;
                break;
            }
            val.push(b);
            i += 1;
        }
        if closed
            && val.iter().all(|&b| (0x20..=0x7e).contains(&b))
            && trim_ascii_ws(&val).len() >= 12
            && !TEMPLATE_PLACEHOLDER.is_match(trim_ascii_ws(&val))
        {
            return true;
        }
    }
    false
}

fn has_unquoted_secret_kv(bytes: &[u8]) -> bool {
    let mut pos = 0;
    while let Some(caps) = UNQUOTED_SECRET_KV.captures_at(bytes, pos) {
        let full = caps.get(0).unwrap();
        let val = caps.get(1).unwrap();
        let left_ok = full.start() == 0
            || !matches!(
                bytes[full.start() - 1],
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'
            );
        let mut tail = val.end();
        while tail < bytes.len() && matches!(bytes[tail], b' ' | b'\t') {
            tail += 1;
        }
        let right_ok = tail == bytes.len()
            || matches!(bytes[tail], b'\n' | b'\r' | b',' | b';' | b'#');
        if left_ok && right_ok && !CODE_IDENTIFIER.is_match(val.as_bytes()) {
            return true;
        }
        pos = val.end().max(pos + 1);
    }
    false
}

fn matches_credential_bytes(bytes: &[u8]) -> bool {
    CREDENTIALS.is_match(bytes)
        || has_cookie_secret(bytes)
        || has_quoted_secret_kv(bytes)
        || has_unquoted_secret_kv(bytes)
}

fn is_ascii_text_byte(byte: u8) -> bool {
    matches!(byte, 0x09 | 0x0a | 0x0d | 0x20..=0x7e)
}

fn has_utf16_ascii_run(bytes: &[u8], little_endian: bool) -> bool {
    let mut run = 0usize;
    for pair in bytes.chunks_exact(2) {
        let (ascii, zero) = if little_endian {
            (pair[0], pair[1])
        } else {
            (pair[1], pair[0])
        };
        if zero == 0 && is_ascii_text_byte(ascii) {
            run += 1;
            if run >= 8 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units = bytes.chunks_exact(2).map(|pair| {
        if little_endian {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        }
    });
    char::decode_utf16(units)
        .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

pub(crate) fn contains_credential(bytes: &[u8]) -> bool {
    if matches_credential_bytes(bytes) {
        return true;
    }
    if !bytes.contains(&0) {
        return false;
    }
    if bytes.len() >= 4
        && bytes[0] == 0xff
        && bytes[1] == 0xfe
        && !(bytes[2] == 0 && bytes[3] == 0)
    {
        return matches_credential_bytes(decode_utf16(&bytes[2..], true).as_bytes());
    }
    if bytes.len() >= 4 && bytes[0] == 0xfe && bytes[1] == 0xff {
        return matches_credential_bytes(decode_utf16(&bytes[2..], false).as_bytes());
    }
    if bytes.len() >= 16 {
        if has_utf16_ascii_run(bytes, true)
            && matches_credential_bytes(decode_utf16(bytes, true).as_bytes())
        {
            return true;
        }
        if has_utf16_ascii_run(bytes, false)
            && matches_credential_bytes(decode_utf16(bytes, false).as_bytes())
        {
            return true;
        }
    }
    false
}

pub(super) fn contains_internal_address(text: &str) -> bool {
    if REDACT_INTERNAL_HOSTS.is_match(text) {
        return true;
    }
    for m in REDACT_IPV4.find_iter(text) {
        let raw = m.as_str();
        let host = raw.split(':').next().unwrap_or(raw);
        if let Ok(ip) = host.parse::<IpAddr>()
            && is_internal_ip(ip)
        {
            return true;
        }
    }
    for m in REDACT_IPV6.find_iter(text) {
        let raw = m.as_str().trim_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '(' | ')' | '[' | ']' | '=' | ',' | ';')
        });
        let candidate = if let Some(rest) = raw.strip_prefix('[') {
            rest.split(']').next().unwrap_or(rest)
        } else {
            raw
        };
        if candidate == "::1" {
            return true;
        }
        if let Ok(ip) = candidate.parse::<IpAddr>()
            && is_internal_ip(ip)
        {
            return true;
        }
        if let Some(v4_part) = candidate.to_ascii_lowercase().strip_prefix("::ffff:")
            && let Ok(ip) = v4_part.parse::<IpAddr>()
            && is_internal_ip(ip)
        {
            return true;
        }
    }
    false
}

pub(crate) fn redact_text(text: &str) -> String {
    let mut out = text.to_owned();
    for regex in REDACT_CREDENTIALS.iter() {
        out = regex.replace_all(&out, "[REDACTED_TOKEN]").into_owned();
    }
    out = REDACT_INTERNAL_HOSTS
        .replace_all(&out, "[REDACTED_ADDR]")
        .into_owned();
    out = REDACT_IPV6
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let full = caps.get(0).map_or("", |m| m.as_str());
            if let Some(loopback) = caps.get(1) {
                let prefix = &full[..loopback.start() - caps.get(0).unwrap().start()];
                let suffix = &full[loopback.end() - caps.get(0).unwrap().start()..];
                return format!("{prefix}[REDACTED_ADDR]{suffix}");
            }
            let trimmed = full.trim();
            let host = if let Some(rest) = trimmed.strip_prefix('[') {
                rest.split(']').next().unwrap_or(rest)
            } else {
                trimmed
            };
            let is_mapped_internal = host
                .to_ascii_lowercase()
                .strip_prefix("::ffff:")
                .and_then(|v4| v4.parse::<IpAddr>().ok())
                .is_some_and(is_internal_ip);
            if is_mapped_internal || host.parse::<IpAddr>().is_ok_and(is_internal_ip) {
                "[REDACTED_ADDR]".to_owned()
            } else {
                full.to_owned()
            }
        })
        .into_owned();
    out = REDACT_IPV4
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            let full = caps.get(0).map_or("", |m| m.as_str());
            let host = full.split(':').next().unwrap_or(full);
            if host.parse::<IpAddr>().is_ok_and(is_internal_ip) {
                "[REDACTED_ADDR]".to_owned()
            } else {
                full.to_owned()
            }
        })
        .into_owned();
    out
}

pub(crate) struct Scan {
    pub objects: usize,
    pub elapsed: Duration,
}

impl Scan {
    pub(crate) fn record(&self, operation: &str) {
        eprintln!(
            "bundle scan {operation}: objects={} elapsed_us={}",
            self.objects,
            self.elapsed.as_micros()
        );
    }
}

pub(crate) async fn scan(repo: &Path, head: &str, old: Option<&str>) -> Result<Scan, String> {
    let start = Instant::now();
    let exclusion = old.map(|head| format!("^{head}"));
    let mut args = vec!["rev-list", "--objects", "--no-object-names", head];
    args.extend(exclusion.as_deref());
    let objects = git::git_text(repo, &args, 4 * 1024 * 1024).await?;
    if objects.is_empty() || !objects.lines().all(git::sha) {
        return Err(INVALID.into());
    }
    let (status, data) = capture_input(
        git::command(repo).args(["cat-file", "--batch"]),
        Duration::from_secs(60),
        SCAN_LIMIT,
        Some(objects.as_bytes()),
    )
    .await?;
    if !status.success() {
        return Err(INVALID.into());
    }
    let objects = tokio::task::spawn_blocking(move || check_objects(&objects, &data))
        .await
        .map_err(|_| INVALID.to_owned())??;
    Ok(Scan {
        objects,
        elapsed: start.elapsed(),
    })
}

fn check_objects(objects: &str, mut data: &[u8]) -> Result<usize, String> {
    let mut scanned = 0;
    for object in objects.lines() {
        let newline = data.iter().position(|&byte| byte == b'\n').ok_or(INVALID)?;
        let (header, body) = (&data[..newline], &data[newline + 1..]);
        let mut fields = std::str::from_utf8(header).map_err(|_| INVALID)?.split(' ');
        let id = fields.next().filter(|&id| id == object).ok_or(INVALID)?;
        let kind = fields.next().ok_or(INVALID)?;
        let size: usize = fields.next().ok_or(INVALID)?.parse().map_err(|_| INVALID)?;
        if fields.next().is_some() || body.get(size) != Some(&b'\n') || !git::sha(id) {
            return Err(INVALID.into());
        }
        match kind {
            "tree" => {}
            "blob" | "commit" | "tag" if contains_credential(&body[..size]) => {
                return Err("历史正文含疑似凭证，拒绝制作 bundle".into());
            }
            "blob" | "commit" | "tag" => {}
            _ => return Err(INVALID.into()),
        }
        data = &body[size + 1..];
        scanned += 1;
    }
    if !data.is_empty() {
        return Err(INVALID.into());
    }
    Ok(scanned)
}
