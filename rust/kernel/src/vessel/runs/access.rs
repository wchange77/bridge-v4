//! Resolve an exact, directed route from the member registry and an independent
//! operator allowlist. A regular workspace presence or shared-task seat is insufficient.
use super::super::{Vessel, intel_bridge, join};
use crate::members::registry::{Level, level, low, valid_id};
use crate::platform;
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};
use vessel_intel::{Error, Identity, Privacy, Result, digest};

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(deny_unknown_fields)]
pub(super) struct Route {
    pub project: String,
    pub repo: String,
    pub from: String,
    pub to: String,
    pub source: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    member: String,
    route: Route,
    stream: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    schema: String,
    generation: u64,
    routes: Vec<Rule>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Side {
    Sender,
    Worker,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub(super) struct Grant {
    pub side: Side,
    pub stamp: String,
    pub lead: String,
    pub stream: Option<String>,
}

pub(super) type Access = BTreeMap<Route, Grant>;

fn read_policy(path: &Path) -> Result<(Policy, String)> {
    const MAX: u64 = 65536;
    let file = platform::open_readonly_nofollow(path).map_err(|_| Error::Forbidden)?;
    let meta = file.metadata().map_err(|_| Error::Forbidden)?;
    if !meta.is_file() || meta.len() > MAX {
        return Err(Error::Forbidden);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o7777 != 0o600
            || meta.nlink() != 1
            || meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(Error::Forbidden);
        }
    }
    let mut data = Vec::new();
    file.take(MAX + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::Forbidden)?;
    if data.len() as u64 != meta.len() {
        return Err(Error::Forbidden);
    }
    let policy: Policy = serde_json::from_slice(&data).map_err(|_| Error::Forbidden)?;
    // A replacement, even with identical text, is a new permission decision.
    // Keep both the operator generation and the file identity across service restarts.
    let revision = digest(
        &json!([
            "crush-policy-v1",
            policy.generation,
            platform::dev_ino(&meta),
            platform::mtime_parts(&meta),
            meta.len(),
            digest(std::str::from_utf8(&data).map_err(|_| Error::Forbidden)?)
        ])
        .to_string(),
    );
    Ok((policy, revision))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Run,
    Workflow,
    Control,
}

impl Scope {
    fn permits(self, rule: &Rule) -> bool {
        match self {
            Self::Run => {
                matches!(rule.route.source.as_str(), "codex" | "claude")
                    && rule.stream.as_ref().is_none_or(|s| super::id(s))
            }
            Self::Workflow => {
                matches!(rule.route.source.as_str(), "codex" | "claude") && rule.stream.is_none()
            }
            Self::Control => {
                matches!(rule.route.source.as_str(), "terminal" | "screen" | "files")
                    && rule.stream.is_none()
            }
        }
    }

    fn schema(self) -> &'static str {
        match self {
            Self::Run => "crush.run-policy/1",
            Self::Workflow => "crush.workflow-policy/1",
            Self::Control => "crush.control-policy/1",
        }
    }
}

struct Request<'a> {
    scope: Scope,
    member: &'a str,
    device: &'a str,
    devices: &'a BTreeMap<String, String>,
    data: &'a Value,
    privacy: &'a Privacy,
}

fn resolve(policy: Policy, revision: &str, request: Request<'_>) -> Result<Access> {
    let Request {
        scope,
        member,
        device,
        devices,
        data,
        privacy,
    } = request;
    if policy.schema != scope.schema()
        || policy.generation == 0
        || policy.routes.len() > 64
        || !valid_id(member)
        || !devices.contains_key(device)
        || intel_bridge::service_actor(member)
    {
        return Err(Error::Forbidden);
    }
    let mut seen = BTreeSet::new();
    let mut access = Access::new();
    for rule in policy.routes {
        if !scope.permits(&rule) {
            return Err(Error::Forbidden);
        }
        let r = rule.route;
        if !valid_id(&rule.member)
            || !valid_id(&r.from)
            || !valid_id(&r.to)
            || r.from == r.to
            || !seen.insert((rule.member.clone(), r.clone()))
        {
            return Err(Error::Forbidden);
        }
        if rule.member != member {
            continue;
        }
        let side = if device == r.from {
            Side::Sender
        } else if device == r.to {
            Side::Worker
        } else {
            continue;
        };
        let (Some(from), Some(to)) = (devices.get(&r.from), devices.get(&r.to)) else {
            continue;
        };
        if join::public_repo(data, &r.project, privacy) != Some(&r.repo)
            || data["projects"][&r.project]
                .get("public")
                .is_some_and(|flag| flag != true)
            || privacy.check(&r.from, &[]).is_err()
            || privacy.check(&r.to, &[]).is_err()
        {
            continue;
        }
        let Some(role) = level(data, member, &r.project).filter(|lv| *lv != Level::Read) else {
            continue;
        };
        // Registry lookups accept case-insensitive grants. Ambiguous names are unsafe
        // when the local worker has explicitly selected a particular repository.
        let key = low(&r.project);
        if data["projects"]
            .as_object()
            .is_none_or(|projects| projects.keys().filter(|p| low(p) == key).count() != 1)
            || data["grants"][member]
                .as_object()
                .is_some_and(|g| g.keys().filter(|p| low(p) == key).count() > 1)
        {
            continue;
        }
        let project = &data["projects"][&r.project];
        let stamp = digest(
            &json!([
                "crush-run-grant-v1",
                revision,
                member,
                r,
                from,
                to,
                role.name(),
                project["added"],
                project["run_revision"],
                project["run_grants"][member]
            ])
            .to_string(),
        );
        // A reassignment may change the target only within the same lead's
        // project, source device and authorization generation.
        let lead = digest(
            &json!([
                "crush-workflow-lead-v1",
                revision,
                member,
                r.project,
                r.repo,
                r.from,
                from,
                role.name(),
                project["added"],
                project["run_revision"],
                project["run_grants"][member]
            ])
            .to_string(),
        );
        access.insert(
            r,
            Grant {
                side,
                stamp,
                lead,
                stream: rule.stream,
            },
        );
    }
    Ok(access)
}

pub(super) fn authorize(app: &Vessel, headers: &HeaderMap) -> Result<Access> {
    authorized(app, headers, Scope::Run, &app.runs.policy)
}

pub(super) fn authorized(
    app: &Vessel,
    headers: &HeaderMap,
    scope: Scope,
    path: &Path,
) -> Result<Access> {
    let (who, data) = app.members.intel_snapshot(headers)?;
    let Identity::Link(member) = who else {
        return Err(Error::Forbidden);
    };
    let device = app.members.intel_link_device(headers, &member)?;
    let devices = app.members.run_devices(&member)?;
    let (policy, revision) = read_policy(path)?;
    resolve(
        policy,
        &revision,
        Request {
            scope,
            member: &member,
            device: &device,
            devices: &devices,
            data: &data,
            privacy: &app.privacy,
        },
    )
}
