#[cfg(test)]
mod tests;

use crate::{
    agy::{self, AgyProbe},
    git,
    pow::Suite,
    prisoner,
    vessel_client,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::OpenOptions,
    io::Read,
    path::{Component, Path, PathBuf},
};

pub const ORCA_INSTALL_URL: &str = "https://github.com/stablyai/orca/releases";
pub const MAX_DISCOVERED_REPOS: usize = 40;
const MAX_SCAN_DEPTH: usize = 2;
const MAX_EXTRA_ROOTS: usize = 16;
const MAX_HEAD_BYTES: u64 = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrcaDiscovery {
    pub installed: bool,
    pub path: Option<String>,
    pub install_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CageDiscovery {
    pub installed: bool,
    pub lock_present: bool,
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredRepo {
    pub name: String,
    pub path: String,
    pub branch: String,
    pub suite: Suite,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDiscovery {
    pub orca: OrcaDiscovery,
    pub cage: CageDiscovery,
    pub agy: AgyProbe,
    pub repos: Vec<DiscoveredRepo>,
}

pub(crate) fn user_home() -> Option<PathBuf> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub(crate) fn has_private_segment(path: &Path) -> bool {
    if git::private_path(path) {
        return true;
    }
    let allow_macos_private_prefix = cfg!(target_os = "macos")
        && (path.starts_with("/private/tmp")
            || path.starts_with("/private/var/tmp")
            || path.starts_with("/private/var/folders"));
    let mut normal_index = 0usize;
    for component in path.components() {
        if let Component::Normal(segment) = component {
            let idx = normal_index;
            normal_index += 1;
            let Some(text) = segment.to_str() else {
                return true;
            };
            if allow_macos_private_prefix && idx == 0 && text.eq_ignore_ascii_case("private") {
                continue;
            }
            if vessel_client::private_marker(text) {
                return true;
            }
        }
    }
    false
}

fn safe_existing_file(path: &Path) -> bool {
    if !path.is_file() || has_private_segment(path) {
        return false;
    }
    path.canonicalize()
        .is_ok_and(|canonical| canonical.is_file() && !has_private_segment(&canonical))
}

fn safe_existing_dir(path: &Path) -> Option<PathBuf> {
    if !path.is_dir() || has_private_segment(path) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    (canonical.is_dir() && !has_private_segment(&canonical)).then_some(canonical)
}

fn safe_gitdir_dir(path: &Path) -> Option<PathBuf> {
    if !path.is_dir() {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    if !canonical.is_dir() {
        return None;
    }
    let components: Vec<Component<'_>> = canonical.components().collect();
    if let Some(dot_idx) = components
        .iter()
        .position(|c| matches!(c, Component::Normal(name) if *name == ".git"))
    {
        if dot_idx == 0 {
            return None;
        }
        let mut host_repo = PathBuf::new();
        for comp in &components[..dot_idx] {
            host_repo.push(comp.as_os_str());
        }
        if has_private_segment(&host_repo) {
            return None;
        }
        let tail = &components[dot_idx + 1..];
        if tail.is_empty() {
            return None;
        }
        let first_tail = match tail[0] {
            Component::Normal(seg) => seg.to_str()?,
            _ => return None,
        };
        if !matches!(first_tail, "worktrees" | "modules") {
            return None;
        }
        for comp in tail {
            let Component::Normal(seg) = comp else {
                return None;
            };
            let text = seg.to_str()?;
            if text.is_empty() || text.starts_with('.') || vessel_client::private_marker(text) {
                return None;
            }
        }
        return Some(canonical);
    }
    (!has_private_segment(&canonical)).then_some(canonical)
}

fn read_small_regular_file(path: &Path) -> Option<String> {
    let link_meta = path.symlink_metadata().ok()?;
    if link_meta.file_type().is_symlink() || !link_meta.file_type().is_file() {
        return None;
    }
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?
    };
    #[cfg(not(unix))]
    let file = OpenOptions::new().read(true).open(path).ok()?;

    let fd_meta = file.metadata().ok()?;
    if !fd_meta.file_type().is_file() {
        return None;
    }
    let mut content = String::new();
    file.take(MAX_HEAD_BYTES)
        .read_to_string(&mut content)
        .ok()?;
    Some(content)
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() || git::private_path(&dir) {
            continue;
        }
        for name in names {
            let candidate = dir.join(name);
            if safe_existing_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn detect_orca() -> OrcaDiscovery {
    let explicit = std::env::var_os("BRIDGE_ORCA_CLI")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && safe_existing_file(path));

    let in_path = if cfg!(windows) {
        find_in_path(&["orca.exe", "orca.cmd", "orca"])
    } else {
        find_in_path(&["orca"])
    };

    let mut well_known = Vec::new();
    if let Some(home) = user_home() {
        if cfg!(windows) {
            well_known.push(home.join(".local").join("bin").join("orca.exe"));
        } else {
            well_known.push(home.join(".local").join("bin").join("orca"));
        }
    }
    #[cfg(unix)]
    well_known.push(PathBuf::from("/usr/local/bin/orca"));
    #[cfg(target_os = "macos")]
    {
        well_known.push(PathBuf::from("/Applications/Orca.app/Contents/MacOS/Orca"));
        well_known.push(PathBuf::from("/Applications/Orca.app/Contents/Resources/orca"));
        well_known.push(PathBuf::from("/Applications/Orca.app"));
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            well_known.push(local.join("Programs").join("Orca").join("orca.exe"));
            well_known.push(local.join("Orca").join("orca.exe"));
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
            well_known.push(program_files.join("Orca").join("orca.exe"));
        }
    }

    let found = explicit.or(in_path).or_else(|| {
        well_known.into_iter().find(|path| {
            if path.extension().and_then(|ext| ext.to_str()) == Some("app") {
                safe_existing_dir(path).is_some()
            } else {
                safe_existing_file(path)
            }
        })
    });

    OrcaDiscovery {
        installed: found.is_some(),
        path: found.map(|path| path.to_string_lossy().into_owned()),
        install_url: ORCA_INSTALL_URL.to_owned(),
    }
}

pub fn detect_cage() -> CageDiscovery {
    let explicit = std::env::var_os("BRIDGE_CAGE_CLI")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && safe_existing_file(path));

    let in_path = if cfg!(windows) {
        find_in_path(&["claude-cage.exe", "claude-cage"])
    } else {
        find_in_path(&["claude-cage"])
    };

    let mut well_known = Vec::new();
    #[cfg(target_os = "linux")]
    {
        well_known.push(PathBuf::from("/usr/bin/claude-cage"));
        well_known.push(PathBuf::from("/usr/local/bin/claude-cage"));
        if let Some(home) = user_home() {
            well_known.push(home.join(".local").join("bin").join("claude-cage"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        well_known.push(PathBuf::from("/Applications/Cage.app/Contents/Resources/cage"));
        well_known.push(PathBuf::from("/usr/local/bin/claude-cage"));
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            well_known.push(local.join("Programs").join("Cage").join("resources").join("cage.exe"));
            well_known.push(local.join("Programs").join("Cage").join("Cage.exe"));
        }
    }

    let found = explicit
        .or(in_path)
        .or_else(|| well_known.into_iter().find(|path| safe_existing_file(path)));

    CageDiscovery {
        installed: found.is_some(),
        lock_present: prisoner::personal_lock_present(),
        path: found.map(|path| path.to_string_lossy().into_owned()),
    }
}

fn default_workspace_roots() -> Vec<PathBuf> {
    let Some(home) = user_home() else {
        return Vec::new();
    };
    ["work", "projects", "code", "src", "dev"]
        .into_iter()
        .map(|name| home.join(name))
        .filter(|path| path.is_dir())
        .collect()
}

pub fn read_git_head_branch(repo_dir: &Path) -> Option<String> {
    let dot_git = repo_dir.join(".git");
    let meta = dot_git.symlink_metadata().ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let head_path = if meta.is_dir() {
        dot_git.join("HEAD")
    } else if meta.is_file() {
        let content = read_small_regular_file(&dot_git)?;
        let raw_dir = content.trim().strip_prefix("gitdir:")?.trim();
        if raw_dir.is_empty() || raw_dir.contains('\0') {
            return None;
        }
        let resolved = if Path::new(raw_dir).is_absolute() {
            PathBuf::from(raw_dir)
        } else {
            repo_dir.join(raw_dir)
        };
        let canonical = safe_gitdir_dir(&resolved)?;
        canonical.join("HEAD")
    } else {
        return None;
    };

    let head = read_small_regular_file(&head_path)?;
    let line = head.lines().next()?.trim();
    if let Some(branch) = line.strip_prefix("ref: refs/heads/") {
        let branch = branch.trim();
        if vessel_client::branch(branch) {
            return Some(branch.to_owned());
        }
        return Some("main".to_owned());
    }
    if git::sha(line) {
        return Some("HEAD".to_owned());
    }
    Some("main".to_owned())
}

pub(crate) fn actual_directory(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    meta.is_dir()
}

pub(crate) fn has_regular_marker(repo_dir: &Path, name: &str) -> bool {
    repo_dir
        .join(name)
        .symlink_metadata()
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.file_type().is_file())
}

pub fn detect_suite(repo_dir: &Path) -> Suite {
    if has_regular_marker(repo_dir, "Cargo.toml") {
        Suite::Cargo
    } else if has_regular_marker(repo_dir, "package.json") {
        Suite::Npm
    } else if has_regular_marker(repo_dir, "pyproject.toml")
        || has_regular_marker(repo_dir, "pytest.ini")
        || has_regular_marker(repo_dir, "setup.py")
    {
        Suite::Python
    } else {
        Suite::Cargo
    }
}

fn is_skipped_dir_name(name: &str) -> bool {
    name.is_empty()
        || name.starts_with('.')
        || matches!(name, "node_modules" | "target")
        || vessel_client::private_marker(name)
}

fn scan_dir(
    dir: &Path,
    depth: usize,
    seen_repos: &mut BTreeSet<PathBuf>,
    out: &mut Vec<DiscoveredRepo>,
) {
    if out.len() >= MAX_DISCOVERED_REPOS {
        return;
    }
    let Some(canonical) = safe_existing_dir(dir) else {
        return;
    };
    if let Some(branch) = read_git_head_branch(&canonical) {
        if let Some(name) = canonical.file_name().and_then(|value| value.to_str())
            && !name.starts_with('.')
            && !vessel_client::private_marker(name)
            && seen_repos.insert(canonical.clone())
        {
            out.push(DiscoveredRepo {
                name: name.to_owned(),
                path: canonical.to_string_lossy().into_owned(),
                branch,
                suite: detect_suite(&canonical),
            });
        }
        return;
    }
    if depth >= MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&canonical) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let Ok(kind) = entry.file_type() else {
                return false;
            };
            if kind.is_symlink() || !kind.is_dir() {
                return false;
            }
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| !is_skipped_dir_name(name))
        })
        .map(|entry| entry.path())
        .collect();
    children.sort();
    for child in children {
        if out.len() >= MAX_DISCOVERED_REPOS {
            break;
        }
        scan_dir(&child, depth + 1, seen_repos, out);
    }
}

pub fn discover_repos_from_roots(roots: &[PathBuf]) -> Vec<DiscoveredRepo> {
    let mut seen_roots = BTreeSet::new();
    let mut seen_repos = BTreeSet::new();
    let mut out = Vec::new();
    for root in roots {
        if out.len() >= MAX_DISCOVERED_REPOS {
            break;
        }
        let Some(canonical) = safe_existing_dir(root) else {
            continue;
        };
        if !seen_roots.insert(canonical.clone()) {
            continue;
        }
        scan_dir(&canonical, 0, &mut seen_repos, &mut out);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    out
}

pub fn discover_repos(extra_roots: Option<&[PathBuf]>) -> Vec<DiscoveredRepo> {
    discover_with_defaults(extra_roots, default_workspace_roots())
}

fn discover_with_defaults(
    extra_roots: Option<&[PathBuf]>,
    defaults: Vec<PathBuf>,
) -> Vec<DiscoveredRepo> {
    // 已登记和明确指定的仓库优先，避免默认目录先耗尽本机列表的名额。
    let mut roots = Vec::new();
    if let Some(extras) = extra_roots {
        for raw in extras.iter().take(MAX_EXTRA_ROOTS) {
            if !raw.is_absolute() || has_private_segment(raw) {
                continue;
            }
            if raw.is_dir() {
                roots.push(raw.clone());
            }
        }
    }
    roots.extend(defaults);
    discover_repos_from_roots(&roots)
}

pub async fn discover_host(extra_roots: Option<Vec<PathBuf>>) -> HostDiscovery {
    let scan_handle = tokio::task::spawn_blocking(move || {
        let orca = detect_orca();
        let cage = detect_cage();
        let repos = discover_repos(extra_roots.as_deref());
        (orca, cage, repos)
    });
    let (scan_res, agy) = tokio::join!(scan_handle, agy::probe());
    let (orca, cage, repos) = scan_res.unwrap_or_else(|_| {
        (
            OrcaDiscovery {
                installed: false,
                path: None,
                install_url: ORCA_INSTALL_URL.to_owned(),
            },
            CageDiscovery {
                installed: false,
                lock_present: false,
                path: None,
            },
            Vec::new(),
        )
    });
    HostDiscovery {
        orca,
        cage,
        agy,
        repos,
    }
}
