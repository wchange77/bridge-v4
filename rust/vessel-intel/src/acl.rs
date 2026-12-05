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

#[derive(Default)]
pub struct Privacy(std::collections::HashSet<String>);

impl Privacy {
    pub(crate) fn policy_digest(&self) -> String {
        let mut fingerprints: Vec<_> = self.0.iter().map(String::as_str).collect();
        fingerprints.sort_unstable();
        digest(&fingerprints.join("\n"))
    }
}

static PRIVATE: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
    r"(?i)(?:^|[\s(\[=:])(?:[a-z]:[\\/]|~[\\/]|[\\/](?:home|users|root|mnt|volumes|private|media|tmp|run/user|var/(?:log|lib))[\\/]|file://|\\\\[a-z0-9])",
    r"(?i)(\.env(?:\b|_)|\.ssh\b|id_(?:rsa|ed25519)\b|\.netrc\b|(?:oauth[_-]?(?:creds|token)|credentials|secrets|auth)\.(?:json|ya?ml)|\b(?:bearer\s+\S|(?:sk|gh[pousr]|github_pat|bm|bvl|brf|bvp)[_-][\w-]{12,}|akia[a-z0-9]{16}|begin [\w ]*private key|(?:api[_ -]?key|(?:access|refresh)[_ -]?token|client[_ -]?secret|secret[_ -]?(?:access[_ -]?)?key|password|passwd|cookie|authorization)\s*[=:]))",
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

impl Privacy {
    pub fn new(fingerprints: Vec<String>) -> Self {
        Self(fingerprints.into_iter().collect())
    }

    pub fn check(&self, text: &str, foreign: &[String]) -> Result<()> {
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
