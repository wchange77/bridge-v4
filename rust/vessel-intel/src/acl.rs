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

    #[test]
    fn bridge_member_and_link_token_scan_uses_desktop_boundary() {
        let privacy = Privacy::default();
        for name in ["bm_session_id", "bvl_lease_token"] {
            assert!(privacy.check(name, &[]).is_ok(), "{name}");
        }
        for prefix in ["bm_", "bvl_"] {
            for len in 8..=17 {
                let text = format!("weekly note {prefix}{} end", "a".repeat(len));
                assert_eq!(privacy.check(&text, &[]).is_err(), len >= 16, "{prefix} {len}");
            }
        }
    }

    #[test]
    fn privacy_matches_egress_guard_third_party_credential_patterns() {
        let samples = [
            ["xoxb", "-123456789012-abcdefghijkl"].concat(),
            ["AIza", "SyA1234567890abcdef1234567890"].concat(),
            ["glpat", "-abcdef0123456789ABCD"].concat(),
            ["ya29", ".a0AfH6SMBx1234567890abcdef"].concat(),
            ["1//", "0g1234567890abcdefghijKLMN"].concat(),
            ["ASIA", "1234567890ABCDEF"].concat(),
            ["eyJ", "hbGciOiJIUzI1NiJ9.eyJ", "zdWIiOiIxMjM0NTY3ODkwIn0.sig1234567890"].concat(),
            // Non-`eyJ` valid JWT serializations:
            // 1. Leading whitespace in JSON header (` {"alg":"HS256"}` -> `IHsiYWxnIjoiSFMyNTYifQ`)
            //    + non-object / whitespace payload (` [1,2,3]` -> `IFsxLDIsM10`)!
            ["IHsiYWxnIjoiSFMyNTYifQ", ".IFsxLDIsM10.", "signatureBytes12345"].concat(),
            // 2. Alternate key order with newline whitespace (`\n{"typ":"JWT","alg":"RS256"}` -> `CnsidHlwIjoiSldUIiwiYWxnIjoiUlMyNTYifQ`)
            ["CnsidHlwIjoiSldUIiwiYWxnIjoiUlMyNTYifQ", ".YmluYXJ5cGF5bG9hZA.", "RS256SignatureValue99"].concat(),
            // 3. Unsecured JWT (` {"alg":"none"}` -> `IHsiYWxnIjoibm9uZSJ9`) with empty signature!
            ["IHsiYWxnIjoibm9uZSJ9", ".IHsic3ViIjoiMSJ9."].concat(),
            // 4. Compact 5-part JWE (` {"alg":"dir","enc":"A256GCM"}` -> `IHsiYWxnIjoiZGlyIiwiZW5jIjoiQTI1NkdDTSJ9`)
            ["IHsiYWxnIjoiZGlyIiwiZW5jIjoiQTI1NkdDTSJ9", "..iv12345678.cipher1234.authTag123456"].concat(),
            // 5. Long valid JWS whose payload `seg2` exceeds `MAX_SEG_SCAN` (8192 bytes) — conservative match!
            ["IHsiYWxnIjoiUlMyNTYifQ.", &"A".repeat(10_000), ".sigLong12345678"].concat(),
            // 6. Long valid JWE whose ciphertext `seg4` exceeds `MAX_SEG_SCAN` (8192 bytes) — conservative match!
            [
                "IHsiYWxnIjoiZGlyIiwiZW5jIjoiQTI1NkdDTSJ9..iv12345678.",
                &"B".repeat(10_000),
                ".authTag123456",
            ]
            .concat(),
            ["bm_", "0123456789abcdef"].concat(),
            // JSON-escaped and percent-encoded variants must also be caught identically to egress_guard.
            ["xoxb\\u002d", "123456789012-abcdefghijkl"].concat(),
            ["glpat%2D", "abcdef0123456789ABCD"].concat(),
        ];
        for tok in &samples {
            assert_eq!(
                Privacy::default().check(&format!("weekly note {tok} end"), &[]),
                Err(Error::Forbidden),
                "Privacy::check must reject egress_guard credential pattern: {tok}"
            );
        }
        // Normal dotted identifiers / filenames, structurally invalid short seg2 without second dot,
        // and non-JSON/non-alg prefixes followed by >10 KiB base64url MUST NOT false-positive!
        assert!(
            Privacy::default()
                .check("本周完成 module_alpha_long_name.sub_component.release_v20261208 回归验证", &[])
                .is_ok()
        );
        assert!(
            Privacy::default()
                .check("broken header IHsiYWxnIjoiUlMyNTYifQ.shortNoSecondDot trailing text", &[])
                .is_ok()
        );
        let non_json_long = format!("not_a_json_header_12345.{}", "C".repeat(10_000));
        assert!(Privacy::default().check(&non_json_long, &[]).is_ok());

        // Regression (r10 #1): valid JWS/JWE carrying a >2500 B protected header (e.g. `x5c`
        // certificate chain placed BEFORE `"alg"`) MUST be caught, while standalone >2500 B
        // base64url JSON blobs (no `.seg2.seg3`) and non-JSON >2500 B blobs MUST NOT false-positive.
        fn b64url_no_pad(input: &[u8]) -> String {
            const TAB: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
            let mut i = 0;
            while i + 3 <= input.len() {
                let v = ((input[i] as u32) << 16)
                    | ((input[i + 1] as u32) << 8)
                    | (input[i + 2] as u32);
                out.push(TAB[((v >> 18) & 63) as usize] as char);
                out.push(TAB[((v >> 12) & 63) as usize] as char);
                out.push(TAB[((v >> 6) & 63) as usize] as char);
                out.push(TAB[(v & 63) as usize] as char);
                i += 3;
            }
            let rem = input.len() - i;
            if rem == 1 {
                let v = (input[i] as u32) << 16;
                out.push(TAB[((v >> 18) & 63) as usize] as char);
                out.push(TAB[((v >> 12) & 63) as usize] as char);
            } else if rem == 2 {
                let v = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
                out.push(TAB[((v >> 18) & 63) as usize] as char);
                out.push(TAB[((v >> 12) & 63) as usize] as char);
                out.push(TAB[((v >> 6) & 63) as usize] as char);
            }
            out
        }

        let x5c_hdr_json = format!(
            "{{\"x5c\":[\"{}\"],\"alg\":\"RS256\"}}",
            "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A".repeat(70)
        );
        let x5c_hdr_b64 = b64url_no_pad(x5c_hdr_json.as_bytes());
        assert!(x5c_hdr_b64.len() > 2500);
        let long_hdr_jws = format!("{x5c_hdr_b64}.eyJzdWIiOiIxMjM0In0.sigBytes12345678");
        assert_eq!(
            Privacy::default().check(&format!("leak {long_hdr_jws} end"), &[]),
            Err(Error::Forbidden),
            "valid JWS with >2500 B x5c protected header must be rejected"
        );

        let x5c_jwe_json = format!(
            "{{\"x5c\":[\"{}\"],\"alg\":\"RSA-OAEP\",\"enc\":\"A256GCM\"}}",
            "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A".repeat(70)
        );
        let x5c_jwe_b64 = b64url_no_pad(x5c_jwe_json.as_bytes());
        assert!(x5c_jwe_b64.len() > 2500);
        let long_hdr_jwe = format!("{x5c_jwe_b64}..iv12345678.cipher1234.authTag123456");
        assert_eq!(
            Privacy::default().check(&format!("jwe {long_hdr_jwe} end"), &[]),
            Err(Error::Forbidden),
            "valid JWE with >2500 B x5c protected header must be rejected"
        );

        let huge_hdr_json = format!("{{\"x5c\":[\"{}\"],\"alg\":\"RS256\"}}", "M".repeat(16_000));
        let huge_hdr_b64 = b64url_no_pad(huge_hdr_json.as_bytes());
        assert!(huge_hdr_b64.len() > 20_000);
        assert_eq!(
            Privacy::default().check(&format!("huge {huge_hdr_b64}.payload.sig"), &[]),
            Err(Error::Forbidden),
            "protected header exceeding total scan budget must conservatively reject"
        );

        // Standalone >2500 B base64url JSON without `.seg2.seg3` and non-JSON >2500 B dotted blob
        // MUST NOT trigger false positives!
        assert!(
            Privacy::default()
                .check(&format!("standalone blob {x5c_hdr_b64} done"), &[])
                .is_ok()
        );
        let non_json_hdr_b64 = b64url_no_pad(&vec![b'Z'; 2400]);
        assert!(
            Privacy::default()
                .check(&format!("nonjson {non_json_hdr_b64}.payload.sig12345678"), &[])
                .is_ok()
        );

        // Regression (r11 #1 & #2): long >2500 B JWT headers whose initial 2048 B window ends
        // inside legal JSON whitespace (before `{`, after `{`, after `"alg"`, or after `:`)
        // AND fullwidth credentials MUST be caught identically via `contains_static_outbound_secret`!
        let ws_pad = " ".repeat(2000);
        for (label, raw_hdr) in [
            ("leading whitespace before {", format!("{ws_pad}{{\"alg\":\"RS256\"}}")),
            ("whitespace after {", format!("{{{ws_pad}\"alg\":\"RS256\"}}")),
            ("whitespace after key", format!("{{\"alg\"{ws_pad}:\"RS256\"}}")),
            ("whitespace after colon", format!("{{\"alg\":{ws_pad}\"RS256\"}}")),
        ] {
            let hdr_b64 = b64url_no_pad(raw_hdr.as_bytes());
            assert!(hdr_b64.len() > 2500, "{label} header should exceed 2048 B");
            let tok = format!("{hdr_b64}.eyJzdWIiOiIxIn0.sigWs12345678");
            assert!(
                contains_static_outbound_secret(format!("leak {tok} end").as_bytes()),
                "contains_static_outbound_secret must catch {label}"
            );
            assert_eq!(
                Privacy::default().check(&format!("leak {tok} end"), &[]),
                Err(Error::Forbidden),
                "Privacy::check must catch {label}"
            );
        }
        // Whitespace-only base64url segment (no JSON object at all) MUST NOT false-positive!
        let ws_only_b64 = b64url_no_pad(ws_pad.as_bytes());
        assert!(
            !contains_static_outbound_secret(
                format!("safe {ws_only_b64}.eyJzdWIiOiIxIn0.sig12345678").as_bytes()
            )
        );
        // Fullwidth credential (`ｘｏｘｂ－...`) caught directly by shared `contains_static_outbound_secret`.
        let fw_tok = ["\u{ff58}\u{ff4f}\u{ff58}\u{ff42}\u{ff0d}", "123456789012-abcdefghijkl"].concat();
        assert!(contains_static_outbound_secret(fw_tok.as_bytes()));

        // Regression (r12 #1): fullwidth backslash Unicode escape (`＼u002d`) caught identically
        // by BOTH `Privacy::check` AND `contains_static_outbound_secret`!
        let fw_bs_tok = ["note xoxb\u{ff3c}u002d", "123456789012-abcdefghijkl ok"].concat();
        assert!(
            contains_static_outbound_secret(fw_bs_tok.as_bytes()),
            "contains_static_outbound_secret must catch fullwidth backslash \\uXXXX"
        );
        assert_eq!(
            Privacy::default().check(&fw_bs_tok, &[]),
            Err(Error::Forbidden),
            "Privacy::check must catch fullwidth backslash \\uXXXX"
        );

        // Regression (r12 #2): legal RFC 8259 empty JSON property name `""` in BOTH short and
        // long (>2500 B) JOSE headers caught identically by `Privacy::check` AND `contains_static_outbound_secret`!
        let empty_key_short_hdr = b64url_no_pad(br#"{"":1,"alg":"HS256"}"#);
        assert!(empty_key_short_hdr.len() < 100);
        let empty_key_long_hdr = b64url_no_pad(
            format!("{{\"\":\"{}\",\"alg\":\"HS256\"}}", "x".repeat(2100)).as_bytes(),
        );
        assert!(empty_key_long_hdr.len() > 2500);
        for (label, hdr) in [
            ("short empty-key JOSE", empty_key_short_hdr),
            ("long empty-key JOSE", empty_key_long_hdr),
        ] {
            let tok = format!("tok {hdr}.eyJzdWIiOiIxIn0.sigEmptyKey1234 end");
            assert!(
                contains_static_outbound_secret(tok.as_bytes()),
                "contains_static_outbound_secret must catch {label}"
            );
            assert_eq!(
                Privacy::default().check(&tok, &[]),
                Err(Error::Forbidden),
                "Privacy::check must catch {label}"
            );
        }

        // Regression (r12 #3): `fold_fullwidth_in_place_bytes` & `unescape_json_escapes_in_place_bytes`
        // compact strictly IN-PLACE inside the existing `Vec<u8>` buffer (zero heap reallocation!).
        let expected_tail = ["xo", "xb-", "123456789012"].concat();
        let mut fw_buf = format!(
            "{}{}{}\u{ff3c}u002d{}",
            "\u{ff41}".repeat(64),
            "xo",
            "xb",
            "123456789012"
        )
        .into_bytes();
        let ptr_before = fw_buf.as_ptr();
        let cap_before = fw_buf.capacity();
        assert!(fold_fullwidth_in_place_bytes(&mut fw_buf));
        assert_eq!(fw_buf.as_ptr(), ptr_before, "fold_fullwidth_in_place_bytes must not reallocate");
        assert_eq!(fw_buf.capacity(), cap_before);
        assert!(unescape_json_escapes_in_place_bytes(&mut fw_buf));
        assert_eq!(
            fw_buf.as_ptr(),
            ptr_before,
            "unescape_json_escapes_in_place_bytes must not reallocate"
        );
        assert_eq!(fw_buf.capacity(), cap_before);
        assert!(fw_buf.ends_with(expected_tail.as_bytes()));

        // Regression (r13 #1): mixed fullwidth + percent-encoded `\uFF0d` (unescaping produces a
        // new fullwidth hyphen) MUST be caught identically by `contains_static_outbound_secret`
        // AND `Privacy::check` (both 1x and 2x percent encoding)!
        for (label, sample) in [
            (
                "fullwidth + %5cuFF0d",
                [
                    "note \u{ff58}\u{ff4f}\u{ff58}\u{ff42}%5cuFF0d",
                    "123456789012-abcdefghijkl ok",
                ]
                .concat(),
            ),
            (
                "fullwidth + %255cuFF0d",
                [
                    "note \u{ff58}\u{ff4f}\u{ff58}\u{ff42}%255cuFF0d",
                    "123456789012-abcdefghijkl ok",
                ]
                .concat(),
            ),
        ] {
            assert!(
                contains_static_outbound_secret(sample.as_bytes()),
                "contains_static_outbound_secret must catch {label}"
            );
            assert_eq!(
                Privacy::default().check(&sample, &[]),
                Err(Error::Forbidden),
                "Privacy::check must catch {label}"
            );
        }

        // Regression (r13 #2): 3-part JWS immediately followed by a sentence period `.` (short
        // header, >2500 B long header, and `alg:none`) MUST NOT be misclassified as malformed JWE!
        let short_jws_hdr = b64url_no_pad(br#"{"alg":"HS256"}"#);
        let none_jws_hdr = b64url_no_pad(br#"{"alg":"none"}"#);
        let long_jws_hdr = b64url_no_pad(
            format!("{{\"pad\":\"{}\",\"alg\":\"RS256\"}}", "p".repeat(2100)).as_bytes(),
        );
        assert!(long_jws_hdr.len() > 2500);
        for (label, prose) in [
            (
                "short JWS at sentence end",
                format!("Please rotate {short_jws_hdr}.eyJzdWIiOiIxIn0.sigDotEnd1234."),
            ),
            (
                "short JWS before next sentence",
                format!("Token is {short_jws_hdr}.eyJzdWIiOiIxIn0.sigDotEnd5678. Next sentence."),
            ),
            (
                "long >2500B JWS at sentence end",
                format!("Please rotate {long_jws_hdr}.eyJzdWIiOiIxIn0.sigLongDotEnd."),
            ),
            (
                "alg:none JWS at sentence end",
                format!("Unsecured {none_jws_hdr}.eyJzdWIiOiIxIn0.."),
            ),
            (
                "detached-payload short JWS",
                format!("Detached {short_jws_hdr}..sigDetachedShort12"),
            ),
            (
                "detached-payload short JWS at sentence end",
                format!("Detached {short_jws_hdr}..sigDetachedShort12."),
            ),
            (
                "detached-payload >2500B long JWS",
                format!("Detached {long_jws_hdr}..sigDetachedLong34"),
            ),
            (
                "detached-payload >2500B long JWS at sentence end",
                format!("Detached {long_jws_hdr}..sigDetachedLong34."),
            ),
        ] {
            assert!(
                contains_static_outbound_secret(prose.as_bytes()),
                "contains_static_outbound_secret must catch {label}"
            );
            assert_eq!(
                Privacy::default().check(&prose, &[]),
                Err(Error::Forbidden),
                "Privacy::check must catch {label}"
            );
        }

        // Regression (r15 #1): adjacent invalid base64url candidates separated by `=` MUST scan
        // strictly linearly (O(N)) with zero quadratic 18 KiB rescanning, while real tokens
        // right after `=` (e.g. `token=<jwt>`) still match!
        let measure_steps = |input: &[u8]| -> usize {
            B64_SCAN_STEPS.with(|c| c.set(0));
            assert!(!contains_static_outbound_secret(input));
            B64_SCAN_STEPS.with(|c| c.get())
        };
        let small_pad_noise = "a=".repeat(2_000);
        let large_pad_noise = "a=".repeat(8_000);
        let steps_small = measure_steps(small_pad_noise.as_bytes());
        let steps_large = measure_steps(large_pad_noise.as_bytes());
        assert!(
            steps_large <= steps_small.saturating_mul(5),
            "scan steps must scale linearly on adjacent `=` noise: small={steps_small}, large={steps_large}"
        );
        assert!(
            steps_large <= large_pad_noise.len().saturating_mul(4),
            "scan steps must stay O(N): len={}, steps={steps_large}",
            large_pad_noise.len()
        );
        let long_eq_noise = format!("{}=", "A".repeat(32)).repeat(200);
        let steps_eq = measure_steps(long_eq_noise.as_bytes());
        assert!(
            steps_eq <= long_eq_noise.len().saturating_mul(4),
            "repeated 32B `=`-separated runs must stay O(N): len={}, steps={steps_eq}",
            long_eq_noise.len()
        );
        let query_param_jwt = format!("token={short_jws_hdr}.eyJzdWIiOiIxIn0.sigAfterEq1234");
        assert!(contains_static_outbound_secret(query_param_jwt.as_bytes()));

        // Regression (r15 #5): short and long (>2500 B) headers share identical JOSE field
        // extraction (`alg`/`enc`) and detached-JWS vs truncated-JWE judgment, including when
        // detached JWS is immediately followed by adjacent `.text`!
        let short_jwe_hdr = b64url_no_pad(br#"{"alg":"dir","enc":"A256GCM"}"#);
        let long_jwe_hdr = b64url_no_pad(
            format!(
                "{{\"pad\":\"{}\",\"alg\":\"RSA-OAEP\",\"enc\":\"A256GCM\"}}",
                "q".repeat(2100)
            )
            .as_bytes(),
        );
        assert!(long_jwe_hdr.len() > 2500);
        for (label, sample) in [
            (
                "detached short JWS before adjacent .text",
                format!("val {short_jws_hdr}..sigDetShort12.nextword"),
            ),
            (
                "detached long >2500B JWS before adjacent .text",
                format!("val {long_jws_hdr}..sigDetLong34.nextword"),
            ),
            (
                "complete 5-part short JWE",
                format!("val {short_jwe_hdr}..ivShort1234.ctShort1234.tagShort12345"),
            ),
            (
                "complete 5-part long >2500B JWE",
                format!("val {long_jwe_hdr}..ivLong12345.ctLong12345.tagLong123456"),
            ),
        ] {
            assert!(
                contains_static_outbound_secret(sample.as_bytes()),
                "contains_static_outbound_secret must catch {label}"
            );
            assert_eq!(
                Privacy::default().check(&sample, &[]),
                Err(Error::Forbidden),
                "Privacy::check must catch {label}"
            );
        }
        // Truncated 4-part JWE (`enc` present, missing 5th tag segment) MUST NOT be misclassified
        // as detached JWS on either short or long (>2500 B) headers!
        for (label, benign) in [
            (
                "truncated 4-part short JWE",
                format!("val {short_jwe_hdr}..ivShort1234.ctOnlyNoTag"),
            ),
            (
                "truncated 4-part long >2500B JWE",
                format!("val {long_jwe_hdr}..ivLong12345.ctOnlyNoTag"),
            ),
        ] {
            assert!(
                !contains_static_outbound_secret(benign.as_bytes()),
                "must not misclassify {label} as detached JWS"
            );
            assert!(
                Privacy::default().check(&benign, &[]).is_ok(),
                "Privacy::check must not false-positive on {label}"
            );
        }

        // Regression (r16 #1): deeply nested JOSE header extension field (e.g. 200+ nested arrays
        // or objects within the 18 KiB budget) MUST NOT fail open via JSON recursion limit!
        let deep_arr_hdr = b64url_no_pad(
            format!(
                "{{\"ext\":{}\"x\"{},\"alg\":\"HS256\"}}",
                "[".repeat(200),
                "]".repeat(200)
            )
            .as_bytes(),
        );
        let deep_obj_hdr = b64url_no_pad(
            format!(
                "{{\"alg\":\"RS256\",\"ext\":{}1{}}}",
                "{\"a\":".repeat(160),
                "}".repeat(160)
            )
            .as_bytes(),
        );
        // Unicode-escaped top-level `"alg"` (`\u0061lg`) must also be decoded accurately!
        let escaped_alg_hdr = b64url_no_pad(br#"{"\u0061lg":"\u0048S256","typ":"JWT"}"#);
        assert!(deep_arr_hdr.len() < 18_432 && deep_obj_hdr.len() < 18_432);
        for (label, sample) in [
            (
                "200-level nested array JOSE header JWS",
                format!("tok {deep_arr_hdr}.eyJzdWIiOiIxIn0.sigDeepArr1234"),
            ),
            (
                "160-level nested object JOSE header JWS",
                format!("tok {deep_obj_hdr}.eyJzdWIiOiIxIn0.sigDeepObj5678"),
            ),
            (
                "200-level nested array detached JWS",
                format!("tok {deep_arr_hdr}..sigDetDeep9012"),
            ),
            (
                "unicode-escaped alg JOSE header",
                format!("tok {escaped_alg_hdr}.eyJzdWIiOiIxIn0.sigEscAlg3456"),
            ),
        ] {
            assert!(
                contains_static_outbound_secret(sample.as_bytes()),
                "contains_static_outbound_secret must catch {label}"
            );
            assert_eq!(
                Privacy::default().check(&sample, &[]),
                Err(Error::Forbidden),
                "Privacy::check must catch {label}"
            );
        }
        // Regression (r18 #1): when nested extension fields exhaust the JSON depth budget
        // (`BudgetExhausted`), BOTH short and long (>2500 B) header branches MUST accept the union
        // of valid JWS (including detached-payload JWS followed by `.nextword`) AND 5-part JWE!
        let deep_arr_long_hdr = b64url_no_pad(
            format!(
                "{{\"pad\":\"{}\",\"ext\":{}\"x\"{},\"alg\":\"HS256\"}}",
                "p".repeat(2100),
                "[".repeat(120),
                "]".repeat(120)
            )
            .as_bytes(),
        );
        assert!(deep_arr_long_hdr.len() > 2500 && deep_arr_long_hdr.len() < 18_432);
        for (label, sample) in [
            (
                "depth-exhausted short detached JWS before adjacent .text",
                format!("tok {deep_arr_hdr}..sigDetDeepShort12.nextword"),
            ),
            (
                "depth-exhausted long >2500B detached JWS before adjacent .text",
                format!("tok {deep_arr_long_hdr}..sigDetDeepLong34.nextword"),
            ),
            (
                "depth-exhausted short 5-part JWE",
                format!("tok {deep_arr_hdr}..ivDeep1234.ctDeep1234.tagDeep123456"),
            ),
            (
                "depth-exhausted long >2500B 5-part JWE",
                format!("tok {deep_arr_long_hdr}..ivDeepLong12.ctDeepLong12.tagDeepLong1234"),
            ),
        ] {
            assert!(
                contains_static_outbound_secret(sample.as_bytes()),
                "contains_static_outbound_secret must catch {label}"
            );
            assert_eq!(
                Privacy::default().check(&sample, &[]),
                Err(Error::Forbidden),
                "Privacy::check must catch {label}"
            );
        }
        let deep_empty_sig = format!("tok {deep_arr_hdr}..");
        assert!(!contains_static_outbound_secret(deep_empty_sig.as_bytes()));

        // Invalid syntax before depth limit MUST still return NotJose (no false positive).
        let bogus_hdr = b64url_no_pad(b"{\"ext\":[[[[not-json}");
        let bogus_sample = format!("val {bogus_hdr}.eyJzdWIiOiIxIn0.sigBogus1234");
        assert!(!contains_static_outbound_secret(bogus_sample.as_bytes()));
    }
}
