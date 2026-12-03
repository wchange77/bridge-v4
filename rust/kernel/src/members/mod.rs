//! Member authentication and project isolation share the same files with SSH and rollback.
mod gitmeta;
mod password;
pub(crate) mod registry;
mod static_files;
pub(crate) mod store;
mod view;
mod web;

use std::{path::{Path, PathBuf}, sync::Arc};

use crate::{config::{Config, expanduser}, py};
use crate::vessel::clean_auth::ManifestSigner;
use gitmeta::GitMeta;
use registry::Registry;
use view::MatcherCache;
pub(crate) use view::Access;

pub(crate) struct Members {
    registry: Arc<Registry>,
    git: Arc<GitMeta>,
    decisions: PathBuf,
    statics: PathBuf,
    shared_root: PathBuf,
    file_slots: Arc<tokio::sync::Semaphore>,
    version: String,
    gzip_min: usize,
    secure: bool,
    matcher: MatcherCache,
    auth_work: Arc<tokio::sync::Semaphore>,
    clean_signer: Option<ManifestSigner>,
}

impl Members {
    pub(crate) fn new(cfg: &Config, state: &Path, decisions: PathBuf, clean_signer: Option<ManifestSigner>) -> Self {
        let hours = cfg.get("members_session_hours").map_or(12.0, |v| py::num_or0(Some(v)));
        let days = cfg.get("members_token_days").map_or(30.0, |v| py::num_or0(Some(v)));
        Self {
            registry: Arc::new(Registry::new(state, hours, days)),
            git: Arc::new(GitMeta::new(expanduser(cfg.str("members_git_root").filter(|s| !s.is_empty())
                .unwrap_or("/var/lib/bridge-vessel/git")), cfg.str("git").unwrap_or("git"))),
            decisions,
            statics: cfg.app.join("static"),
            shared_root: cfg.app.join(cfg.str("vessel_shared_root").unwrap_or("/var/lib/bridge-vessel/shared")),
            file_slots: Arc::new(tokio::sync::Semaphore::new(8)),
            version: crate::git_version(cfg),
            gzip_min: usize::try_from(cfg.get("gzip_min_bytes").and_then(serde_json::Value::as_u64).unwrap_or(8192))
                .unwrap_or(usize::MAX),
            secure: cfg.truthy("members_cookie_secure"),
            matcher: MatcherCache::default(),
            auth_work: Arc::new(tokio::sync::Semaphore::new(4)),
            clean_signer,
        }
    }
}
