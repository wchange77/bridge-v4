use std::{
    collections::BTreeMap,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

use percent_encoding::percent_decode_str;
use regex::RegexSet;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

use crate::{Error, Result};

pub fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub(crate) fn slug(value: &str) -> bool {
    (1..=80).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !value.contains("..")
}

pub(crate) fn repo_name(value: &str) -> bool {
    value.split('/').count() <= 2 && value.split('/').all(slug)
}

pub(crate) fn relative_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 360
        && value.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with(' ')
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -_.()".contains(c))
        })
}

pub(crate) fn valid_origin(value: &str) -> bool {
    Url::parse(value).ok().is_some_and(|url| {
        matches!(url.scheme(), "https" | "http") && url.origin().ascii_serialization() == value
    })
}

pub(crate) fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Read,
    Write,
}

#[derive(Clone, Debug)]
pub enum Identity {
    Member(String),
    Link(String),
    RadarFeeder,
}

impl Identity {
    pub fn member(&self) -> Option<&str> {
        match self {
            Self::Member(id) | Self::Link(id) => Some(id),
            Self::RadarFeeder => None,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub public_engineering: bool,
    #[serde(default)]
    pub allow_deepseek: bool,
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

pub trait AccessPolicy: Send + Sync {
    fn authenticate(&self, token: &str) -> Option<Identity>;
    fn project(&self, project: &str) -> Option<&Project>;
    fn permits(&self, member: &str, project: &str, permission: Permission) -> bool;
    fn projects(&self) -> Vec<String>;
    fn members(&self, project: &str) -> Vec<String>;

    fn authorized(&self, identity: &Identity, project: &str, permission: Permission) -> bool {
        slug(project)
            && self
                .project(project)
                .is_some_and(|project| project.public_engineering)
            && identity
                .member()
                .is_some_and(|member| self.permits(member, project, permission))
    }

    fn other_project_labels(&self, project: Option<&str>) -> Vec<String> {
        self.projects()
            .into_iter()
            .filter(|id| Some(id.as_str()) != project)
            .flat_map(|id| {
                let mut labels = vec![];
                if let Some(config) = self.project(&id) {
                    labels.extend(config.repos.iter().chain(&config.aliases).cloned());
                }
                // Plain numeric IDs occur in prose and do not identify a project there.
                if id.len() >= 3 && id.bytes().any(|c| c.is_ascii_alphabetic()) {
                    labels.push(id);
                }
                labels
            })
            .collect()
    }
}

#[derive(Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum TokenKind {
    Member,
    Link,
    Radar,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Token {
    kind: TokenKind,
    sha256: String,
    member: Option<String>,
    expires_at: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessConfig {
    projects: BTreeMap<String, Project>,
    grants: BTreeMap<String, BTreeMap<String, Permission>>,
    tokens: Vec<Token>,
    #[serde(default)]
    private_fingerprints: Vec<String>,
    #[serde(default)]
    origins: Vec<String>,
}

fn sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl AccessConfig {
    pub(crate) fn settings(&self) -> Result<(Privacy, Vec<String>)> {
        if self.projects.len() > 256
            || self.grants.len() > 512
            || self.tokens.len() > 2048
            || self.private_fingerprints.len() > 4096
            || !self.private_fingerprints.iter().all(|d| sha256_hex(d))
        {
            return Err(Error::Invalid);
        }
        let privacy = Privacy::new(self.private_fingerprints.clone());
        for (id, config) in &self.projects {
            if !slug(id)
                || !config.public_engineering
                || config.repos.len() > 64
                || config.aliases.len() > 16
            {
                return Err(Error::Invalid);
            }
            privacy.check(id, &[])?;
            for repo in &config.repos {
                if !repo_name(repo) {
                    return Err(Error::Invalid);
                }
                privacy.check(repo, &[])?;
            }
            for alias in &config.aliases {
                if alias.trim().len() < 3 || alias.len() > 100 {
                    return Err(Error::Invalid);
                }
                privacy.check(alias, &[])?;
            }
        }
        for (member, grants) in &self.grants {
            if !slug(member)
                || matches!(member.as_str(), "vessel-bot" | "vessel-system")
                || grants.keys().any(|id| !self.projects.contains_key(id))
            {
                return Err(Error::Invalid);
            }
            privacy.check(member, &[])?;
        }
        let mut seen = std::collections::HashSet::new();
        for token in &self.tokens {
            let member_ok = match token.kind {
                TokenKind::Radar => token.member.is_none(),
                _ => token
                    .member
                    .as_ref()
                    .is_some_and(|id| self.grants.contains_key(id)),
            };
            if !member_ok || !sha256_hex(&token.sha256) || !seen.insert(&token.sha256) {
                return Err(Error::Invalid);
            }
        }
        Ok((privacy, self.origins.clone()))
    }
}

pub(crate) fn token_body(value: &str) -> bool {
    (32..=80).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl AccessPolicy for AccessConfig {
    fn authenticate(&self, token: &str) -> Option<Identity> {
        let (prefix, body) = token.split_once('_')?;
        if !token_body(body) {
            return None;
        }
        let kind = match prefix {
            "bvl" => TokenKind::Link,
            "bm" => TokenKind::Member,
            "brf" => TokenKind::Radar,
            _ => return None,
        };
        let hash = digest(token);
        let now = unix_time();
        let grant = self.tokens.iter().find(|entry| {
            entry.kind == kind
                && bool::from(hash.as_bytes().ct_eq(entry.sha256.as_bytes()))
                && entry.expires_at.is_none_or(|then| now < then)
        })?;
        match kind {
            TokenKind::Link => grant.member.clone().map(Identity::Link),
            TokenKind::Member => grant.member.clone().map(Identity::Member),
            TokenKind::Radar => Some(Identity::RadarFeeder),
        }
    }

    fn project(&self, project: &str) -> Option<&Project> {
        self.projects.get(project)
    }

    fn permits(&self, member: &str, project: &str, permission: Permission) -> bool {
        self.grants
            .get(member)
            .and_then(|grants| grants.get(project))
            .is_some_and(|grant| *grant >= permission)
    }

    fn projects(&self) -> Vec<String> {
        self.projects.keys().cloned().collect()
    }

    fn members(&self, project: &str) -> Vec<String> {
        self.grants
            .iter()
            .filter(|(_, grants)| grants.contains_key(project))
            .map(|(id, _)| id.clone())
            .collect()
    }
}

/// Bumped whenever built-in privacy or static outbound secret rules tighten so persisted
/// `kb_git_sources` tree keys and `kb_import_stamps` automatically invalidate legacy imports.
pub(crate) const PRIVACY_RULES_VERSION: u32 = 2;

#[derive(Default)]
pub struct Privacy(std::collections::HashSet<String>);

impl Privacy {
    pub(crate) fn policy_digest(&self) -> String {
        let mut fingerprints: Vec<_> = self.0.iter().map(String::as_str).collect();
        fingerprints.sort_unstable();
        digest(&format!("v{PRIVACY_RULES_VERSION}\n{}", fingerprints.join("\n")))
    }
}

static PRIVATE: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
    r"(?i)(?:^|[\s(\[=:])(?:[a-z]:[\\/]|~[\\/]|[\\/](?:home|users|root|mnt|volumes|private|media|tmp|run/user|var/(?:log|lib))[\\/]|file://|\\\\[a-z0-9])",
    r"(?i)(\.env(?:\b|_)|\.ssh\b|id_(?:rsa|ed25519)\b|\.netrc\b|(?:oauth[_-]?(?:creds|token)|credentials|secrets|auth)\.(?:json|ya?ml)|\b(?:bearer\s+\S|(?:sk|gh[pousr]|github_pat|brf|bvp)[_-][\w-]{12,}|(?:bm|bvl)(?:_[\w-]{16,}|-[\w-]{12,})|akia[a-z0-9]{16}|begin [\w ]*private key|(?:api[_ -]?key|(?:access|refresh)[_ -]?token|client[_ -]?secret|secret[_ -]?(?:access[_ -]?)?key|password|passwd|cookie|authorization)\s*[=:]))",
    r"(?i)(■■|台下|安全课题|\b(?:restricted[-_ ]repo|private[-_ ]repo|git-priv)\b)",
    r"(?i)(个人会话|聊天记录|\.(?:codex|claude)[\\/](?:sessions|projects|history)|(?:personal|private)[-_ ](?:conversation|session|transcript)|(?:rollout|session)[-_][^\s/\\]*\.jsonl)",
    r"(?i)(私密日志|个人日志|private[-_ ]logs?|debug[-_ ]dump|\btrace[^\s/\\]*\.jsonl|[\\/]logs?[\\/])",
]).expect("static privacy patterns")
});

fn path_symbol(ch: char) -> char {
    match ch {
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(ch) - 0xfee0).unwrap_or(ch),
        '\u{2044}' | '\u{2215}' | '\u{29f8}' => '/',
        '\u{2216}' | '\u{29f5}' | '\u{fe68}' => '\\',
        '\u{2024}' | '\u{fe52}' => '.',
        _ => ch,
    }
}

fn path_search_form(text: &str) -> String {
    if text.is_ascii() || !text.chars().any(|ch| path_symbol(ch) != ch) {
        return text.to_lowercase();
    }
    text.chars().map(path_symbol).flat_map(char::to_lowercase).collect()
}

const MIN_STATIC_SECRET_LEN: usize = 12;

/// Single-source-of-truth linear-time (zero-backtracking) static outbound credential matcher at
/// byte offset `i`, shared by `vessel-intel` privacy/write validation and `bridge-kernel`'s
/// outbound 503 `egress_guard` middleware so write-time checks, read-time redaction, and egress
/// circuit breaking never diverge.
pub fn scan_static_credential_at(bytes: &[u8], i: usize) -> bool {
    let n = bytes.len();
    let b = bytes[i];
    // Bounded compact JWT / JWE detection (RFC 7515 / 7516): starts at any base64url token
    // boundary (no rigid `eyJ` prefix assumption — covers leading whitespace, arbitrary JSON key
    // ordering, non-JSON/compressed payloads, `alg:none`, and 5-part JWE tokens).
    if is_dash_token_byte(b) && !prev_ident_or_dash(bytes, i) && matches_compact_jwt_or_jwe(&bytes[i..])
    {
        return true;
    }
    match b {
        b'-' if bytes[i..].starts_with(b"-----BEGIN ") => matches_pem_private_key(&bytes[i..]),
        b's' if !prev_alnum(bytes, i)
            && (bytes[i..].starts_with(b"sk-") || bytes[i..].starts_with(b"sk_")) =>
        {
            count_token_chars(&bytes[i + 3..], is_dash_token_byte) >= 16
        }
        b'B' | b'b' => {
            (!prev_ident(bytes, i)
                && starts_with_ignore_ascii_case(&bytes[i..], b"bearer ")
                && matches_bearer_value(&bytes[i + 7..]))
                || (!prev_ident(bytes, i) && matches_bridge_token(&bytes[i..]))
        }
        b'A' if !prev_alnum(bytes, i) => {
            (bytes[i..].starts_with(b"AIza")
                && !prev_ident_or_dash(bytes, i)
                && count_token_chars(&bytes[i + 4..], is_dash_token_byte) >= 20)
                || ((bytes[i..].starts_with(b"AKIA") || bytes[i..].starts_with(b"ASIA"))
                    && matches_aws_key(&bytes[i..]))
                || (!prev_ident_or_dash(bytes, i)
                    && starts_with_ignore_ascii_case(&bytes[i..], b"authorization:")
                    && matches_auth_header_value(&bytes[i + 14..]))
        }
        b'a' if !prev_ident_or_dash(bytes, i)
            && starts_with_ignore_ascii_case(&bytes[i..], b"authorization:") =>
        {
            matches_auth_header_value(&bytes[i + 14..])
        }
        b'y' if !prev_ident_or_dash(bytes, i) && bytes[i..].starts_with(b"ya29.") => {
            count_token_chars(&bytes[i + 5..], is_dot_token_byte) >= 16
        }
        b'1' if !prev_url_or_alnum(bytes, i) && bytes[i..].starts_with(b"1//") => {
            count_token_chars(&bytes[i + 3..], is_dash_token_byte) >= 20
        }
        b'g' if !prev_ident_or_dash(bytes, i) => {
            (bytes[i..].starts_with(b"github_pat_")
                && count_token_chars(&bytes[i + 11..], is_underscore_token_byte) >= 16)
                || (bytes[i..].starts_with(b"glpat-")
                    && count_token_chars(&bytes[i + 6..], is_dash_token_byte) >= 16)
                || (i + 4 <= n
                    && bytes[i] == b'g'
                    && bytes[i + 1] == b'h'
                    && matches!(bytes[i + 2], b'p' | b'o' | b'u' | b's' | b'r')
                    && bytes[i + 3] == b'_'
                    && count_token_chars(&bytes[i + 4..], is_underscore_token_byte) >= 16)
        }
        b'x' if !prev_ident_or_dash(bytes, i)
            && i + 5 <= n
            && bytes[i..i + 3] == *b"xox"
            && matches!(bytes[i + 3], b'b' | b'a' | b'p' | b'r' | b's')
            && bytes[i + 4] == b'-' =>
        {
            count_token_chars(&bytes[i + 5..], is_slack_token_byte) >= 12
        }
        b'S' | b's'
            if !prev_ident_or_dash(bytes, i)
                && starts_with_ignore_ascii_case(&bytes[i..], b"set-cookie:") =>
        {
            matches_cookie_header_value(&bytes[i + 11..])
        }
        b'C' | b'c'
            if !prev_ident_or_dash(bytes, i)
                && starts_with_ignore_ascii_case(&bytes[i..], b"cookie:") =>
        {
            matches_cookie_header_value(&bytes[i + 7..])
        }
        _ => false,
    }
}

/// Decodes a self-synchronizing 3-byte UTF-8 fullwidth/lookalike symbol mapped by `path_symbol`
/// directly to its 1-byte ASCII equivalent. Every mapping in `path_symbol` shrinks 3 bytes -> 1 byte.
#[inline]
fn fold_fullwidth_3byte_utf8(b0: u8, b1: u8, b2: u8) -> Option<u8> {
    if !(0xE0..=0xEF).contains(&b0) || (b1 & 0xC0) != 0x80 || (b2 & 0xC0) != 0x80 {
        return None;
    }
    let cp = (((b0 & 0x0F) as u32) << 12) | (((b1 & 0x3F) as u32) << 6) | ((b2 & 0x3F) as u32);
    if cp < 0x0800 || (0xD800..=0xDFFF).contains(&cp) {
        return None;
    }
    let ch = char::from_u32(cp)?;
    let mapped = path_symbol(ch);
    if mapped != ch && mapped.is_ascii() {
        Some(mapped as u8)
    } else {
        None
    }
}

/// Folds fullwidth ASCII (`U+FF01..=U+FF5E`) and slash/dot lookalikes via `path_symbol` while
/// preserving ASCII case. Strictly shrinking (3-byte UTF-8 -> 1-byte ASCII); returns `None` with
/// ZERO allocation for pure-ASCII or unchanged inputs.
fn fold_fullwidth_once_bytes(input: &[u8]) -> Option<Vec<u8>> {
    if input.iter().all(|&b| b < 0x80) {
        return None;
    }
    let n = input.len();
    let mut first_hit = None;
    let mut i = 0usize;
    while i + 2 < n {
        if fold_fullwidth_3byte_utf8(input[i], input[i + 1], input[i + 2]).is_some() {
            first_hit = Some(i);
            break;
        }
        i += 1;
    }
    let start = first_hit?;
    let mut out = Vec::with_capacity(n);
    out.extend_from_slice(&input[..start]);
    let mut r = start;
    while r < n {
        if r + 2 < n
            && let Some(ascii) = fold_fullwidth_3byte_utf8(input[r], input[r + 1], input[r + 2])
        {
            out.push(ascii);
            r += 3;
            continue;
        }
        out.push(input[r]);
        r += 1;
    }
    Some(out)
}

/// True in-place fullwidth folding via dual read/write cursors (`w <= r`, strictly shrinking
/// 3-byte UTF-8 -> 1-byte ASCII): ZERO heap allocation, preserving peak scan memory <= 2x body.
fn fold_fullwidth_in_place_bytes(buf: &mut Vec<u8>) -> bool {
    let n = buf.len();
    let mut r = 0usize;
    let mut w = 0usize;
    let mut changed = false;
    while r < n {
        if r + 2 < n
            && let Some(ascii) = fold_fullwidth_3byte_utf8(buf[r], buf[r + 1], buf[r + 2])
        {
            buf[w] = ascii;
            w += 1;
            r += 3;
            changed = true;
            continue;
        }
        if w != r {
            buf[w] = buf[r];
        }
        w += 1;
        r += 1;
    }
    if changed {
        buf.truncate(w);
    }
    changed
}

/// Scans `body` across raw, case-preserving fullwidth-folded, 1x/2x `%XX` percent-decoded, and
/// bounded backslash/JSON-unescaped (including unquoted plain-text `\uXXXX` and UTF-16 surrogate
/// pairs, as well as fullwidth-backslash `＼uXXXX`) + 1x/2x `%XX` views (with in-place folding and
/// unescaping on decoded views too), keeping AT MOST ONE intermediate buffer (`<= body.len()`)
/// alive at any instant. Shared by both `vessel_intel::Privacy` and `bridge-kernel::egress_guard`.
pub fn scan_outbound_views<F>(body: &[u8], mut view_matches: F) -> bool
where
    F: FnMut(&[u8]) -> bool,
{
    if body.is_empty() {
        return false;
    }
    if view_matches(body) {
        return true;
    }
    if let Some(mut folded) = fold_fullwidth_once_bytes(body) {
        if view_matches(&folded) {
            return true;
        }
        if unescape_json_escapes_in_place_bytes(&mut folded) {
            if view_matches(&folded) {
                return true;
            }
            if fold_fullwidth_in_place_bytes(&mut folded) && view_matches(&folded) {
                return true;
            }
        }
        if percent_decode_in_place_bytes(&mut folded) {
            if view_matches(&folded) {
                return true;
            }
            if percent_decode_in_place_bytes(&mut folded) && view_matches(&folded) {
                return true;
            }
            if fold_fullwidth_in_place_bytes(&mut folded) && view_matches(&folded) {
                return true;
            }
            if unescape_json_escapes_in_place_bytes(&mut folded) {
                if view_matches(&folded) {
                    return true;
                }
                if fold_fullwidth_in_place_bytes(&mut folded) && view_matches(&folded) {
                    return true;
                }
            }
        }
        drop(folded);
    }
    if let Some(mut pct) = percent_decode_once_bytes(body) {
        if view_matches(&pct) {
            return true;
        }
        if percent_decode_in_place_bytes(&mut pct) && view_matches(&pct) {
            return true;
        }
        if fold_fullwidth_in_place_bytes(&mut pct) && view_matches(&pct) {
            return true;
        }
        if unescape_json_escapes_in_place_bytes(&mut pct) {
            if view_matches(&pct) {
                return true;
            }
            if fold_fullwidth_in_place_bytes(&mut pct) && view_matches(&pct) {
                return true;
            }
        }
        drop(pct);
    }
    if let Some(mut unescaped) = unescape_json_escapes_bytes(body) {
        if view_matches(&unescaped) {
            return true;
        }
        if fold_fullwidth_in_place_bytes(&mut unescaped) && view_matches(&unescaped) {
            return true;
        }
        if percent_decode_in_place_bytes(&mut unescaped) {
            if view_matches(&unescaped) {
                return true;
            }
            if percent_decode_in_place_bytes(&mut unescaped) && view_matches(&unescaped) {
                return true;
            }
            if fold_fullwidth_in_place_bytes(&mut unescaped) && view_matches(&unescaped) {
                return true;
            }
            if unescape_json_escapes_in_place_bytes(&mut unescaped) {
                if view_matches(&unescaped) {
                    return true;
                }
                if fold_fullwidth_in_place_bytes(&mut unescaped) && view_matches(&unescaped) {
                    return true;
                }
            }
        }
        drop(unescaped);
    }
    false
}

/// Scans `body` across all shared outbound views using `scan_static_credential_at`.
pub fn contains_static_outbound_secret(body: &[u8]) -> bool {
    scan_outbound_views(body, |buf| {
        (0..buf.len()).any(|i| scan_static_credential_at(buf, i))
    })
}

#[inline]
fn hex_val_byte(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_once_bytes(input: &[u8]) -> Option<Vec<u8>> {
    let mut has_pct = false;
    let mut i = 0;
    while i + 2 < input.len() {
        if input[i] == b'%'
            && hex_val_byte(input[i + 1]).is_some()
            && hex_val_byte(input[i + 2]).is_some()
        {
            has_pct = true;
            break;
        }
        i += 1;
    }
    if !has_pct {
        return None;
    }
    let mut out = Vec::with_capacity(input.len());
    let mut idx = 0;
    while idx < input.len() {
        if idx + 2 < input.len()
            && input[idx] == b'%'
            && let (Some(hi), Some(lo)) =
                (hex_val_byte(input[idx + 1]), hex_val_byte(input[idx + 2]))
        {
            out.push((hi << 4) | lo);
            idx += 3;
            continue;
        }
        out.push(input[idx]);
        idx += 1;
    }
    Some(out)
}

fn percent_decode_in_place_bytes(buf: &mut Vec<u8>) -> bool {
    let n = buf.len();
    let mut r = 0usize;
    let mut w = 0usize;
    let mut changed = false;
    while r < n {
        if r + 2 < n
            && buf[r] == b'%'
            && let (Some(hi), Some(lo)) = (hex_val_byte(buf[r + 1]), hex_val_byte(buf[r + 2]))
        {
            buf[w] = (hi << 4) | lo;
            w += 1;
            r += 3;
            changed = true;
            continue;
        }
        if w != r {
            buf[w] = buf[r];
        }
        w += 1;
        r += 1;
    }
    if changed {
        buf.truncate(w);
    }
    changed
}

fn parse_hex4_bytes(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 4 {
        return None;
    }
    let a = hex_val_byte(bytes[0])? as u16;
    let b = hex_val_byte(bytes[1])? as u16;
    let c = hex_val_byte(bytes[2])? as u16;
    let d = hex_val_byte(bytes[3])? as u16;
    Some((a << 12) | (b << 8) | (c << 4) | d)
}

/// Unescapes backslash-escaped JSON sequences (`\"`, `\\`, `\/`, `\n`, `\r`, `\t`, `\uXXXX`,
/// and UTF-16 surrogate pairs) inside raw text so both JSON-quoted and plain-text payloads match
/// `egress_guard`'s JSON-unescaped scan view.
fn unescape_json_escapes_bytes(input: &[u8]) -> Option<Vec<u8>> {
    if !input.contains(&b'\\') {
        return None;
    }
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0usize;
    let n = input.len();
    let mut changed = false;
    while i < n {
        let b = input[i];
        if b == b'\\' && i + 1 < n {
            match input[i + 1] {
                b'"' => {
                    out.push(b'"');
                    i += 2;
                    changed = true;
                    continue;
                }
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                    changed = true;
                    continue;
                }
                b'/' => {
                    out.push(b'/');
                    i += 2;
                    changed = true;
                    continue;
                }
                b'b' => {
                    out.push(0x08);
                    i += 2;
                    changed = true;
                    continue;
                }
                b'f' => {
                    out.push(0x0C);
                    i += 2;
                    changed = true;
                    continue;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                    changed = true;
                    continue;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                    changed = true;
                    continue;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                    changed = true;
                    continue;
                }
                b'u' if i + 6 <= n => {
                    if let Some(u1) = parse_hex4_bytes(&input[i + 2..i + 6]) {
                        let mut utf8 = [0u8; 4];
                        if (0xD800..=0xDBFF).contains(&u1)
                            && i + 12 <= n
                            && input[i + 6] == b'\\'
                            && input[i + 7] == b'u'
                            && let Some(u2) = parse_hex4_bytes(&input[i + 8..i + 12])
                            && (0xDC00..=0xDFFF).contains(&u2)
                        {
                            let cp = 0x10000
                                + (((u1 as u32) - 0xD800) << 10)
                                + ((u2 as u32) - 0xDC00);
                            if let Some(ch) = char::from_u32(cp) {
                                out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
                                i += 12;
                                changed = true;
                                continue;
                            }
                        } else if let Some(ch) = char::from_u32(u1 as u32) {
                            out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
                            i += 6;
                            changed = true;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(b);
        i += 1;
    }
    changed.then_some(out)
}

/// True in-place backslash/JSON unescape via dual read/write cursors (`w <= r`, strictly shrinking:
/// 2->1, 6->1..3, 12->4 bytes): ZERO heap allocation, preserving peak scan memory <= 2x body.
fn unescape_json_escapes_in_place_bytes(buf: &mut Vec<u8>) -> bool {
    if !buf.contains(&b'\\') {
        return false;
    }
    let n = buf.len();
    let mut r = 0usize;
    let mut w = 0usize;
    let mut changed = false;
    while r < n {
        let b = buf[r];
        if b == b'\\' && r + 1 < n {
            match buf[r + 1] {
                b'"' => {
                    buf[w] = b'"';
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b'\\' => {
                    buf[w] = b'\\';
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b'/' => {
                    buf[w] = b'/';
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b'b' => {
                    buf[w] = 0x08;
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b'f' => {
                    buf[w] = 0x0C;
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b'n' => {
                    buf[w] = b'\n';
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b'r' => {
                    buf[w] = b'\r';
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b't' => {
                    buf[w] = b'\t';
                    w += 1;
                    r += 2;
                    changed = true;
                    continue;
                }
                b'u' if r + 6 <= n => {
                    if let Some(u1) = parse_hex4_bytes(&buf[r + 2..r + 6]) {
                        let mut utf8 = [0u8; 4];
                        if (0xD800..=0xDBFF).contains(&u1)
                            && r + 12 <= n
                            && buf[r + 6] == b'\\'
                            && buf[r + 7] == b'u'
                            && let Some(u2) = parse_hex4_bytes(&buf[r + 8..r + 12])
                            && (0xDC00..=0xDFFF).contains(&u2)
                        {
                            let cp = 0x10000
                                + (((u1 as u32) - 0xD800) << 10)
                                + ((u2 as u32) - 0xDC00);
                            if let Some(ch) = char::from_u32(cp) {
                                let enc = ch.encode_utf8(&mut utf8).as_bytes();
                                buf[w..w + enc.len()].copy_from_slice(enc);
                                w += enc.len();
                                r += 12;
                                changed = true;
                                continue;
                            }
                        } else if let Some(ch) = char::from_u32(u1 as u32) {
                            let enc = ch.encode_utf8(&mut utf8).as_bytes();
                            buf[w..w + enc.len()].copy_from_slice(enc);
                            w += enc.len();
                            r += 6;
                            changed = true;
                            continue;
                        }
                    }
                }
                _ => {}
            }
        }
        if w != r {
            buf[w] = b;
        }
        w += 1;
        r += 1;
    }
    if changed {
        buf.truncate(w);
    }
    changed
}

#[inline]
fn starts_with_ignore_ascii_case(haystack: &[u8], prefix: &[u8]) -> bool {
    haystack.len() >= prefix.len() && haystack[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[inline]
fn prev_alnum(bytes: &[u8], i: usize) -> bool {
    i > 0 && bytes[i - 1].is_ascii_alphanumeric()
}

#[inline]
fn prev_ident(bytes: &[u8], i: usize) -> bool {
    i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')
}

#[inline]
fn prev_ident_or_dash(bytes: &[u8], i: usize) -> bool {
    i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'-'))
}

#[inline]
fn prev_url_or_alnum(bytes: &[u8], i: usize) -> bool {
    i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b':' | b'/'))
}

#[inline]
fn is_dash_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

#[inline]
fn is_underscore_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn is_dot_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

#[inline]
fn is_slack_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

#[inline]
fn is_header_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn count_token_chars(slice: &[u8], pred: fn(u8) -> bool) -> usize {
    slice.iter().take_while(|&&b| pred(b)).count()
}

fn matches_pem_private_key(slice: &[u8]) -> bool {
    let rest = &slice[11..];
    let limit = rest.len().min(56);
    let head = &rest[..limit];
    for idx in 0..head.len() {
        if head[idx..].starts_with(b"PRIVATE KEY-----") {
            return head[..idx]
                .iter()
                .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b' ' | b'-'));
        }
        if head[idx] == b'\n' || head[idx] == b'\r' {
            return false;
        }
    }
    false
}

#[inline]
fn b64url_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

/// Decodes a bounded base64url segment (with optional trailing `=` padding) into `out`.
/// Returns `None` if invalid alphabet/length or exceeds `out` capacity.
fn decode_b64url_bounded(seg: &[u8], out: &mut [u8]) -> Option<usize> {
    let trimmed = if seg.ends_with(b"==") {
        &seg[..seg.len() - 2]
    } else if seg.ends_with(b"=") {
        &seg[..seg.len() - 1]
    } else {
        seg
    };
    if trimmed.is_empty() || trimmed.len() % 4 == 1 {
        return None;
    }
    let decoded_len = (trimmed.len() / 4) * 3
        + match trimmed.len() % 4 {
            0 => 0,
            2 => 1,
            3 => 2,
            _ => return None,
        };
    if decoded_len > out.len() {
        return None;
    }
    let mut w = 0usize;
    let mut i = 0usize;
    while i + 4 <= trimmed.len() {
        let a = b64url_val(trimmed[i])? as u32;
        let b = b64url_val(trimmed[i + 1])? as u32;
        let c = b64url_val(trimmed[i + 2])? as u32;
        let d = b64url_val(trimmed[i + 3])? as u32;
        let v = (a << 18) | (b << 12) | (c << 6) | d;
        out[w] = ((v >> 16) & 0xFF) as u8;
        out[w + 1] = ((v >> 8) & 0xFF) as u8;
        out[w + 2] = (v & 0xFF) as u8;
        w += 3;
        i += 4;
    }
    let rem = trimmed.len() - i;
    if rem == 2 {
        let a = b64url_val(trimmed[i])? as u32;
        let b = b64url_val(trimmed[i + 1])? as u32;
        out[w] = (((a << 18) | (b << 12)) >> 16) as u8;
        w += 1;
    } else if rem == 3 {
        let a = b64url_val(trimmed[i])? as u32;
        let b = b64url_val(trimmed[i + 1])? as u32;
        let c = b64url_val(trimmed[i + 2])? as u32;
        let v = (a << 18) | (b << 12) | (c << 6);
        out[w] = ((v >> 16) & 0xFF) as u8;
        out[w + 1] = ((v >> 8) & 0xFF) as u8;
        w += 2;
    }
    Some(w)
}

#[cfg(test)]
std::thread_local! {
    static B64_SCAN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Scans a single base64url segment up to `cap` bytes while enforcing strict trailing-only `=`
/// padding placement. Rejects embedded/excess padding (`a=a`, `a===`, leading `=`) immediately at
/// the first `=` so adjacent invalid candidates separated by `=` never overlap and total work
/// across any input stays strictly linear O(N).
#[inline]
fn scan_b64url_seg(slice: &[u8], cap: usize) -> Option<(usize, bool)> {
    let lim = slice.len().min(cap);
    let mut n = 0usize;
    while n < lim && is_dash_token_byte(slice[n]) {
        n += 1;
    }
    #[cfg(test)]
    B64_SCAN_STEPS.with(|c| c.set(c.get().saturating_add(n.max(1))));

    if n == cap
        && slice
            .get(cap)
            .is_some_and(|&b| is_dash_token_byte(b) || b == b'=')
    {
        return Some((cap, true));
    }

    let mut pad = 0usize;
    while pad < 2 && n + pad < lim && slice[n + pad] == b'=' {
        pad += 1;
    }
    if pad > 0 {
        #[cfg(test)]
        B64_SCAN_STEPS.with(|c| c.set(c.get().saturating_add(pad)));
        if n == 0 {
            return None;
        }
        if slice
            .get(n + pad)
            .is_some_and(|&b| is_dash_token_byte(b) || b == b'=')
        {
            return None;
        }
    }
    Some((n + pad, false))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonHeaderState {
    BeforeBrace,
    AfterBrace,
    InKey { utf8_rem: u8 },
    InKeyEscape,
    InKeyUnicode(u8),
    AfterKey,
    AfterColon,
    Done,
    Invalid,
}

/// Streaming O(1)-space prefix validator for long (>2048 B) base64url JOSE protected headers.
/// Feeds decoded bytes chunk-by-chunk across the bounded scan window so legal JSON whitespace
/// spanning past the initial 2048 B boundary (before `{`, after `{`, after `"key"`, or after `:`)
/// is distinguished from definite syntax errors rather than misclassified as non-JWT.
struct JsonHeaderPrefixParser {
    state: JsonHeaderState,
}

impl JsonHeaderPrefixParser {
    fn new() -> Self {
        Self {
            state: JsonHeaderState::BeforeBrace,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            match self.state {
                JsonHeaderState::Done | JsonHeaderState::Invalid => return,
                JsonHeaderState::BeforeBrace => {
                    if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                        continue;
                    }
                    self.state = if b == b'{' {
                        JsonHeaderState::AfterBrace
                    } else {
                        JsonHeaderState::Invalid
                    };
                }
                JsonHeaderState::AfterBrace => {
                    if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                        continue;
                    }
                    self.state = if b == b'"' {
                        JsonHeaderState::InKey { utf8_rem: 0 }
                    } else {
                        JsonHeaderState::Invalid
                    };
                }
                JsonHeaderState::InKey { utf8_rem } => {
                    if utf8_rem > 0 {
                        if (b & 0xC0) == 0x80 {
                            self.state = JsonHeaderState::InKey {
                                utf8_rem: utf8_rem - 1,
                            };
                        } else {
                            self.state = JsonHeaderState::Invalid;
                        }
                    } else if b < 0x20 {
                        self.state = JsonHeaderState::Invalid;
                    } else if b == b'\\' {
                        self.state = JsonHeaderState::InKeyEscape;
                    } else if b == b'"' {
                        // RFC 8259 allows empty JSON property names (`""`), e.g. `{"":1,"alg":"HS256"}`.
                        self.state = JsonHeaderState::AfterKey;
                    } else if b < 0x80 {
                        self.state = JsonHeaderState::InKey { utf8_rem: 0 };
                    } else if (0xC2..=0xDF).contains(&b) {
                        self.state = JsonHeaderState::InKey { utf8_rem: 1 };
                    } else if (0xE0..=0xEF).contains(&b) {
                        self.state = JsonHeaderState::InKey { utf8_rem: 2 };
                    } else if (0xF0..=0xF4).contains(&b) {
                        self.state = JsonHeaderState::InKey { utf8_rem: 3 };
                    } else {
                        self.state = JsonHeaderState::Invalid;
                    }
                }
                JsonHeaderState::InKeyEscape => {
                    self.state = match b {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                            JsonHeaderState::InKey { utf8_rem: 0 }
                        }
                        b'u' => JsonHeaderState::InKeyUnicode(4),
                        _ => JsonHeaderState::Invalid,
                    };
                }
                JsonHeaderState::InKeyUnicode(rem) => {
                    if hex_val_byte(b).is_none() {
                        self.state = JsonHeaderState::Invalid;
                    } else if rem <= 1 {
                        self.state = JsonHeaderState::InKey { utf8_rem: 0 };
                    } else {
                        self.state = JsonHeaderState::InKeyUnicode(rem - 1);
                    }
                }
                JsonHeaderState::AfterKey => {
                    if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                        continue;
                    }
                    self.state = if b == b':' {
                        JsonHeaderState::AfterColon
                    } else {
                        JsonHeaderState::Invalid
                    };
                }
                JsonHeaderState::AfterColon => {
                    if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                        continue;
                    }
                    self.state = if matches!(
                        b,
                        b'"' | b'{' | b'[' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n'
                    ) {
                        JsonHeaderState::Done
                    } else {
                        JsonHeaderState::Invalid
                    };
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum JoseHeaderParse {
    Fields { alg: String, has_enc: bool },
    BudgetExhausted,
    NotJose,
}

/// Maximum container nesting depth parsed before conservatively treating a valid JSON JOSE header
/// prefix as budget-exhausted (fail-closed) without recursion.
const MAX_JOSE_JSON_DEPTH: usize = 64;

fn decode_hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 4 {
        return None;
    }
    let mut val = 0u16;
    for &b in &bytes[..4] {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as u16,
            b'a'..=b'f' => (b - b'a' + 10) as u16,
            b'A'..=b'F' => (b - b'A' + 10) as u16,
            _ => return None,
        };
        val = (val << 4) | d;
    }
    Some(val)
}

/// Parses a JSON string literal starting at `bytes[*pos] == b'"'`, advancing `*pos` past the
/// closing quote. Captures UTF-8 text into `capture` only when `capture` is `Some(...)`.
fn parse_json_string(bytes: &[u8], pos: &mut usize, mut capture: Option<&mut String>) -> bool {
    if bytes.get(*pos) != Some(&b'"') {
        return false;
    }
    *pos += 1;
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if b == b'"' {
            *pos += 1;
            return true;
        }
        if b < 0x20 {
            return false;
        }
        if b == b'\\' {
            *pos += 1;
            let Some(&esc) = bytes.get(*pos) else {
                return false;
            };
            *pos += 1;
            let ch = match esc {
                b'"' => '"',
                b'\\' => '\\',
                b'/' => '/',
                b'b' => '\u{0008}',
                b'f' => '\u{000C}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'u' => {
                    let Some(code) = decode_hex4(bytes.get(*pos..).unwrap_or(&[])) else {
                        return false;
                    };
                    *pos += 4;
                    if (0xD800..=0xDBFF).contains(&code) {
                        if bytes.get(*pos..*pos + 2) != Some(b"\\u") {
                            return false;
                        }
                        *pos += 2;
                        let Some(low) = decode_hex4(bytes.get(*pos..).unwrap_or(&[])) else {
                            return false;
                        };
                        if !(0xDC00..=0xDFFF).contains(&low) {
                            return false;
                        }
                        *pos += 4;
                        let cp = 0x10000
                            + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                        let Some(c) = char::from_u32(cp) else {
                            return false;
                        };
                        c
                    } else if (0xDC00..=0xDFFF).contains(&code) {
                        return false;
                    } else {
                        let Some(c) = char::from_u32(code as u32) else {
                            return false;
                        };
                        c
                    }
                }
                _ => return false,
            };
            if let Some(buf) = capture.as_deref_mut() {
                buf.push(ch);
            }
            continue;
        }
        if b < 0x80 {
            if let Some(buf) = capture.as_deref_mut() {
                buf.push(b as char);
            }
            *pos += 1;
        } else {
            let tail = &bytes[*pos..];
            let s = match std::str::from_utf8(tail) {
                Ok(valid) => valid,
                Err(e) if e.valid_up_to() > 0 => {
                    // Safe: `e.valid_up_to()` is guaranteed UTF-8 boundary.
                    std::str::from_utf8(&tail[..e.valid_up_to()]).unwrap_or("")
                }
                Err(_) => return false,
            };
            let Some(ch) = s.chars().next() else {
                return false;
            };
            if let Some(buf) = capture.as_deref_mut() {
                buf.push(ch);
            }
            *pos += ch.len_utf8();
        }
    }
    false
}

fn skip_json_ws(bytes: &[u8], pos: &mut usize) {
    while let Some(&b) = bytes.get(*pos) {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            *pos += 1;
        } else {
            break;
        }
    }
}

fn skip_json_number(bytes: &[u8], pos: &mut usize) -> bool {
    if bytes.get(*pos) == Some(&b'-') {
        *pos += 1;
    }
    match bytes.get(*pos) {
        Some(b'0') => *pos += 1,
        Some(b'1'..=b'9') => {
            *pos += 1;
            while bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
                *pos += 1;
            }
        }
        _ => return false,
    }
    if bytes.get(*pos) == Some(&b'.') {
        *pos += 1;
        if !bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            return false;
        }
        while bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            *pos += 1;
        }
    }
    if matches!(bytes.get(*pos), Some(b'e' | b'E')) {
        *pos += 1;
        if matches!(bytes.get(*pos), Some(b'+' | b'-')) {
            *pos += 1;
        }
        if !bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            return false;
        }
        while bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
            *pos += 1;
        }
    }
    true
}

/// Iteratively skips one JSON value with ZERO recursion. Returns `Ok(())` on valid value,
/// `Err(true)` if nesting depth exceeds `MAX_JOSE_JSON_DEPTH` on a structurally valid prefix
/// (budget exhausted -> conservative match), or `Err(false)` on invalid JSON syntax.
fn skip_json_value_iterative(bytes: &[u8], pos: &mut usize) -> std::result::Result<(), bool> {
    #[derive(Clone, Copy)]
    enum Frame {
        ObjStartOrEnd,
        ObjAfterVal,
        ArrStartOrEnd,
        ArrAfterVal,
    }
    let mut stack: Vec<Frame> = Vec::new();
    let mut expect_value = true;

    loop {
        skip_json_ws(bytes, pos);
        if expect_value {
            let Some(&b) = bytes.get(*pos) else {
                return Err(false);
            };
            match b {
                b'"' => {
                    if !parse_json_string(bytes, pos, None) {
                        return Err(false);
                    }
                    expect_value = false;
                }
                b'{' => {
                    if stack.len() >= MAX_JOSE_JSON_DEPTH {
                        return Err(true);
                    }
                    *pos += 1;
                    stack.push(Frame::ObjStartOrEnd);
                    expect_value = false;
                }
                b'[' => {
                    if stack.len() >= MAX_JOSE_JSON_DEPTH {
                        return Err(true);
                    }
                    *pos += 1;
                    stack.push(Frame::ArrStartOrEnd);
                    expect_value = false;
                }
                b't' if bytes.get(*pos..*pos + 4) == Some(b"true") => {
                    *pos += 4;
                    expect_value = false;
                }
                b'f' if bytes.get(*pos..*pos + 5) == Some(b"false") => {
                    *pos += 5;
                    expect_value = false;
                }
                b'n' if bytes.get(*pos..*pos + 4) == Some(b"null") => {
                    *pos += 4;
                    expect_value = false;
                }
                b'-' | b'0'..=b'9' => {
                    if !skip_json_number(bytes, pos) {
                        return Err(false);
                    }
                    expect_value = false;
                }
                _ => return Err(false),
            }
            continue;
        }

        let Some(frame) = stack.last_mut() else {
            return Ok(());
        };
        let Some(&b) = bytes.get(*pos) else {
            return Err(false);
        };
        match *frame {
            Frame::ObjStartOrEnd => {
                if b == b'}' {
                    *pos += 1;
                    stack.pop();
                } else if b == b'"' {
                    if !parse_json_string(bytes, pos, None) {
                        return Err(false);
                    }
                    skip_json_ws(bytes, pos);
                    if bytes.get(*pos) != Some(&b':') {
                        return Err(false);
                    }
                    *pos += 1;
                    *frame = Frame::ObjAfterVal;
                    expect_value = true;
                } else {
                    return Err(false);
                }
            }
            Frame::ObjAfterVal => {
                if b == b'}' {
                    *pos += 1;
                    stack.pop();
                } else if b == b',' {
                    *pos += 1;
                    skip_json_ws(bytes, pos);
                    if !parse_json_string(bytes, pos, None) {
                        return Err(false);
                    }
                    skip_json_ws(bytes, pos);
                    if bytes.get(*pos) != Some(&b':') {
                        return Err(false);
                    }
                    *pos += 1;
                    expect_value = true;
                } else {
                    return Err(false);
                }
            }
            Frame::ArrStartOrEnd => {
                if b == b']' {
                    *pos += 1;
                    stack.pop();
                } else {
                    *frame = Frame::ArrAfterVal;
                    expect_value = true;
                }
            }
            Frame::ArrAfterVal => {
                if b == b']' {
                    *pos += 1;
                    stack.pop();
                } else if b == b',' {
                    *pos += 1;
                    expect_value = true;
                } else {
                    return Err(false);
                }
            }
        }
    }
}

/// Zero-recursion top-level JSON object scanner for compact JOSE headers (<=18 KiB budget).
/// Extracts ONLY top-level `"alg"` and `"enc"` string values; any nested extension field that
/// exhausts the bounded depth budget on a structurally valid prefix returns `BudgetExhausted`
/// so callers fail closed instead of dropping deeply nested credentials.
fn parse_jose_header_fields(hdr_bytes: &[u8]) -> JoseHeaderParse {
    let bytes = trim_ascii_ws_both(hdr_bytes);
    if !bytes.starts_with(b"{") || !bytes.ends_with(b"}") {
        return JoseHeaderParse::NotJose;
    }
    let mut pos = 1usize;
    skip_json_ws(bytes, &mut pos);
    if bytes.get(pos) == Some(&b'}') {
        return JoseHeaderParse::NotJose;
    }
    let mut alg: Option<String> = None;
    let mut has_enc = false;
    let mut key_buf = String::new();
    let mut val_buf = String::new();

    loop {
        skip_json_ws(bytes, &mut pos);
        key_buf.clear();
        if !parse_json_string(bytes, &mut pos, Some(&mut key_buf)) {
            return JoseHeaderParse::NotJose;
        }
        skip_json_ws(bytes, &mut pos);
        if bytes.get(pos) != Some(&b':') {
            return JoseHeaderParse::NotJose;
        }
        pos += 1;
        skip_json_ws(bytes, &mut pos);

        let want_alg = key_buf == "alg";
        let want_enc = key_buf == "enc";
        if (want_alg || want_enc) && bytes.get(pos) == Some(&b'"') {
            val_buf.clear();
            if !parse_json_string(bytes, &mut pos, Some(&mut val_buf)) {
                return JoseHeaderParse::NotJose;
            }
            if want_alg && !val_buf.is_empty() && alg.is_none() {
                alg = Some(val_buf.clone());
            } else if want_enc && !val_buf.is_empty() {
                has_enc = true;
            }
        } else {
            match skip_json_value_iterative(bytes, &mut pos) {
                Ok(()) => {}
                Err(true) => return JoseHeaderParse::BudgetExhausted,
                Err(false) => return JoseHeaderParse::NotJose,
            }
        }

        skip_json_ws(bytes, &mut pos);
        match bytes.get(pos) {
            Some(&b',') => {
                pos += 1;
            }
            Some(&b'}') => {
                pos += 1;
                skip_json_ws(bytes, &mut pos);
                if pos != bytes.len() {
                    return JoseHeaderParse::NotJose;
                }
                break;
            }
            _ => return JoseHeaderParse::NotJose,
        }
    }

    match alg {
        Some(alg) => JoseHeaderParse::Fields { alg, has_enc },
        None => JoseHeaderParse::NotJose,
    }
}

/// Shared post-header compact JWS / JWE / RFC 7515 detached-payload JWS classifier used identically
/// by both short (<=2048 B) and long (2049..=18432 B) JOSE headers after extracting `(alg, has_enc)`.
fn matches_jose_post_header(
    after1: &[u8],
    seg2: usize,
    seg2_hit_cap: bool,
    alg: &str,
    has_enc: bool,
    max_seg_scan: usize,
) -> bool {
    if seg2_hit_cap {
        return true;
    }
    let after2 = &after1[seg2 + 1..];
    let Some((seg3, seg3_hit_cap)) = scan_b64url_seg(after2, max_seg_scan) else {
        return false;
    };
    if seg3_hit_cap {
        return true;
    }
    if after2.get(seg3) == Some(&b'.') && has_enc {
        // 5-part compact JWE: header declares `"enc"`, seg4 non-empty (or hit cap), seg5 >= 10.
        // If 5-part validation fails (e.g. a 3-part JWS followed by a sentence period `.`),
        // fall through to 3-part JWS validation below.
        let after3 = &after2[seg3 + 1..];
        if let Some((seg4, seg4_hit_cap)) = scan_b64url_seg(after3, max_seg_scan) {
            if seg4_hit_cap {
                return true;
            }
            if seg4 > 0 && after3.get(seg4) == Some(&b'.') {
                let after4 = &after3[seg4 + 1..];
                if let Some((seg5, seg5_hit_cap)) = scan_b64url_seg(after4, max_seg_scan)
                    && (seg5 >= 10 || seg5_hit_cap)
                {
                    return true;
                }
            }
        }
    }
    if (seg2 >= 2 && seg3 >= 1)
        || (seg2 == 0
            && seg3 >= 1
            && (!has_enc
                || after2.get(seg3) != Some(&b'.')
                || after2
                    .get(seg3 + 1)
                    .is_none_or(|&b| !is_dash_token_byte(b))))
    {
        return true;
    }
    seg2 >= 2
        && seg3 == 0
        && after2.first().is_none_or(|&b| !is_dash_token_byte(b))
        && alg.eq_ignore_ascii_case("none")
}

fn matches_jose_header_parse(
    parse: JoseHeaderParse,
    after1: &[u8],
    seg2: usize,
    seg2_hit_cap: bool,
    max_seg_scan: usize,
) -> bool {
    match parse {
        JoseHeaderParse::Fields { alg, has_enc } => {
            matches_jose_post_header(after1, seg2, seg2_hit_cap, &alg, has_enc, max_seg_scan)
        }
        JoseHeaderParse::BudgetExhausted => {
            // When nested extension fields exhaust the JSON depth budget before `alg`/`enc` can be
            // determined, fail closed across the union of valid JWS (including detached payload
            // JWS) and 5-part compact JWE structures.
            matches_jose_post_header(after1, seg2, seg2_hit_cap, "none", false, max_seg_scan)
                || matches_jose_post_header(after1, seg2, seg2_hit_cap, "none", true, max_seg_scan)
        }
        JoseHeaderParse::NotJose => false,
    }
}

/// Detects compact JWS (3-part), RFC 7515 detached-payload JWS (`hdr..sig`), and JWE (5-part)
/// tokens by validating bounded base64url segment structure AND extracting identical JOSE header
/// fields (`"alg"` and `"enc"`) across both short (<=2048 B) and long (<=18432 B) headers. Only
/// headers exceeding the full 18 KiB budget fall back to O(1)-space streaming JSON prefix validation.
fn matches_compact_jwt_or_jwe(slice: &[u8]) -> bool {
    const MAX_HDR_B64: usize = 2048;
    const MAX_HDR_TAIL_SCAN: usize = 16384;
    const MAX_SEG_SCAN: usize = 8192;
    // Shortest valid JWS header JSON `{"alg":"A"}` is 11 bytes -> 15 base64url chars (12+ floor).
    let Some((seg1, seg1_hit_cap)) = scan_b64url_seg(slice, MAX_HDR_B64) else {
        return false;
    };
    if seg1_hit_cap {
        let total_hdr_cap = MAX_HDR_B64 + MAX_HDR_TAIL_SCAN;
        let Some((full_seg1, full_hit_cap)) = scan_b64url_seg(slice, total_hdr_cap) else {
            return false;
        };
        if full_hit_cap {
            // Stream-decode 2048-char (4-aligned) blocks in O(1) space until the JSON header
            // prefix is proven `Done`, proven `Invalid`, or the full 18 KiB budget ends.
            let mut hdr_buf = [0u8; 1536];
            let mut parser = JsonHeaderPrefixParser::new();
            let decode_slice = &slice[..total_hdr_cap];
            let mut offset = 0usize;
            while offset < decode_slice.len()
                && !matches!(parser.state, JsonHeaderState::Done | JsonHeaderState::Invalid)
            {
                let end = (offset + MAX_HDR_B64).min(decode_slice.len());
                let Some(n) = decode_b64url_bounded(&decode_slice[offset..end], &mut hdr_buf) else {
                    return false;
                };
                parser.feed(&hdr_buf[..n]);
                offset = end;
            }
            return parser.state != JsonHeaderState::Invalid;
        }
        if slice.get(full_seg1) != Some(&b'.') {
            return false;
        }
        let after1 = &slice[full_seg1 + 1..];
        let Some((seg2, seg2_hit_cap)) = scan_b64url_seg(after1, MAX_SEG_SCAN) else {
            return false;
        };
        if !seg2_hit_cap && after1.get(seg2) != Some(&b'.') {
            return false;
        }
        let mut hdr_buf = vec![0u8; (full_seg1 / 4) * 3 + 3];
        let Some(hdr_len) = decode_b64url_bounded(&slice[..full_seg1], &mut hdr_buf) else {
            return false;
        };
        return matches_jose_header_parse(
            parse_jose_header_fields(&hdr_buf[..hdr_len]),
            after1,
            seg2,
            seg2_hit_cap,
            MAX_SEG_SCAN,
        );
    }
    if seg1 < 12 || slice.get(seg1) != Some(&b'.') {
        return false;
    }
    let after1 = &slice[seg1 + 1..];
    let Some((seg2, seg2_hit_cap)) = scan_b64url_seg(after1, MAX_SEG_SCAN) else {
        return false;
    };
    // Reject structurally invalid seg2 immediately before JSON decoding; allow scan-cap reach.
    if !seg2_hit_cap && after1.get(seg2) != Some(&b'.') {
        return false;
    }

    let mut hdr_buf = [0u8; 1536];
    let Some(hdr_len) = decode_b64url_bounded(&slice[..seg1], &mut hdr_buf) else {
        return false;
    };
    matches_jose_header_parse(
        parse_jose_header_fields(&hdr_buf[..hdr_len]),
        after1,
        seg2,
        seg2_hit_cap,
        MAX_SEG_SCAN,
    )
}

#[inline]
fn trim_ascii_ws_both(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn matches_bearer_value(slice: &[u8]) -> bool {
    let trimmed = trim_ascii_spaces(slice);
    count_token_chars(trimmed, is_header_token_byte) >= MIN_STATIC_SECRET_LEN
}

fn matches_bridge_token(slice: &[u8]) -> bool {
    let (prefix_len, min_len) = if slice.starts_with(b"bvp_") || slice.starts_with(b"brf_") {
        (4, 8)
    } else if slice.starts_with(b"bvl_") {
        (4, 16)
    } else if slice.starts_with(b"bm_") {
        (3, 16)
    } else {
        return false;
    };
    count_token_chars(&slice[prefix_len..], is_dash_token_byte) >= min_len
}

fn matches_aws_key(slice: &[u8]) -> bool {
    if slice.len() < 20 {
        return false;
    }
    if !slice[4..20]
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return false;
    }
    slice.get(20).is_none_or(|&b| !b.is_ascii_alphanumeric())
}

fn matches_auth_header_value(slice: &[u8]) -> bool {
    let rest = trim_ascii_spaces(slice);
    let mut cand = rest;
    let first_word = cand
        .iter()
        .take_while(|&&b| b.is_ascii_alphabetic())
        .count();
    if first_word > 0 && cand.get(first_word) == Some(&b' ') {
        cand = trim_ascii_spaces(&cand[first_word + 1..]);
    }
    count_token_chars(cand, is_header_token_byte) >= MIN_STATIC_SECRET_LEN
}

fn matches_cookie_header_value(slice: &[u8]) -> bool {
    let rest = trim_ascii_spaces(slice);
    let line_len = rest
        .iter()
        .take(256)
        .take_while(|&&b| !matches!(b, b'\r' | b'\n' | b'"' | b'}'))
        .count();
    let line = &rest[..line_len];
    for part in line.split(|&b| b == b';') {
        if let Some(eq) = part.iter().position(|&b| b == b'=') {
            let name = trim_ascii_spaces(&part[..eq]);
            if name.is_empty()
                || name.eq_ignore_ascii_case(b"path")
                || name.eq_ignore_ascii_case(b"domain")
                || name.eq_ignore_ascii_case(b"expires")
                || name.eq_ignore_ascii_case(b"max-age")
                || name.eq_ignore_ascii_case(b"samesite")
            {
                continue;
            }
            let val = trim_ascii_spaces(&part[eq + 1..]);
            if count_token_chars(val, is_header_token_byte) >= MIN_STATIC_SECRET_LEN {
                return true;
            }
        }
    }
    false
}

fn trim_ascii_spaces(mut s: &[u8]) -> &[u8] {
    while let Some(&first) = s.first() {
        if first == b' ' || first == b'\t' {
            s = &s[1..];
        } else {
            break;
        }
    }
    s
}

impl Privacy {
    pub fn new(fingerprints: Vec<String>) -> Self {
        Self(fingerprints.into_iter().collect())
    }

    pub fn check(&self, text: &str, foreign: &[String]) -> Result<()> {
        if contains_static_outbound_secret(text.as_bytes()) {
            return Err(Error::Forbidden);
        }
        let mut normalized = path_search_form(text);
        for depth in 0..=4 {
            if !normalized.contains('%') {
                break;
            }
            let decoded = percent_decode_str(&normalized).decode_utf8().map_err(|_| Error::Forbidden)?;
            if decoded == normalized { break; }
            if depth == 4 { return Err(Error::Forbidden); }
            normalized = path_search_form(&decoded);
        }
        if normalized.chars().any(|ch| (ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
            || matches!(ch, '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
            || PRIVATE.is_match(&normalized)
            || (!self.0.is_empty() && normalized.split(|ch: char| !(ch.is_alphanumeric() || "_-./".contains(ch)))
                .flat_map(|part| std::iter::once(part).chain(part.split('/')))
                .any(|part| {
                    let word = part.trim_matches('.');
                    !word.is_empty() && (self.0.contains(&digest(word))
                        || word.strip_suffix(".git").is_some_and(|name| self.0.contains(&digest(name))))
                }))
            || foreign.iter().any(|label| {
                let label = label.to_lowercase();
                normalized.match_indices(&label).any(|(idx, _)| {
                    let embedded = |ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-';
                    !normalized[..idx].ends_with(embedded) && !normalized[idx + label.len()..].starts_with(embedded)
                })
            }) { return Err(Error::Forbidden); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticate_accepts_base64url_tokens_starting_with_dash_or_underscore() {
        let member_tok = "bm_-abcdefghijklmnopqrstuvwxyz0123456789AB";
        let link_tok = "bvl__abcdefghijklmnopqrstuvwxyz0123456789AB";
        let radar_tok = "brf_-0123456789abcdefghijklmnopqrstuvwxyzAB";
        let cfg: AccessConfig = serde_json::from_value(serde_json::json!({
            "projects": { "alpha": { "public_engineering": true } },
            "grants": { "alice": { "alpha": "read" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": digest(member_tok) },
                { "kind": "link", "member": "alice", "sha256": digest(link_tok) },
                { "kind": "radar", "sha256": digest(radar_tok) }
            ]
        }))
        .unwrap();
        assert!(matches!(cfg.authenticate(member_tok), Some(Identity::Member(ref m)) if m == "alice"));
        assert!(matches!(cfg.authenticate(link_tok), Some(Identity::Link(ref m)) if m == "alice"));
        assert!(matches!(cfg.authenticate(radar_tok), Some(Identity::RadarFeeder)));
        assert!(cfg.authenticate("bm_-short").is_none());
        assert!(cfg.authenticate("bm_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.bad").is_none());
    }

    #[test]
    fn privacy_blocks_plugin_bearer_tokens() {
        let plugin_tok = ["bvp", "_0123456789abcdef0123456789abcdef"].concat();
        assert_eq!(Privacy::default().check(&plugin_tok, &[]), Err(Error::Forbidden));
        assert_eq!(
            Privacy::default().check(&format!("leaked token {plugin_tok} in body"), &[]),
            Err(Error::Forbidden)
        );
    }
}
