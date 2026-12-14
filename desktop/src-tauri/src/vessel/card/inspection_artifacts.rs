//! 已验收提交中的可见交付物。只在 .bridge/artifacts/<工作号>/ 下按清单索引读取普通 Git blob。
//! manifest.json 协定见同模块的测试。没有清单时识别已有 release-evidence.json 和 SHA256SUMS。
//! 只校验字节与来源，无安装、执行、上传或读工作树文件的入口。
use super::{
    CHANGED, CardBoard, Kind, Run, Selection, UNAVAILABLE, git, hash, linked_tree, revision, safe_path, test_result,
    visible_device, wire,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;

const META_LIMIT: usize = 64 * 1024;
const IMAGE_LIMIT: u64 = 2 * 1024 * 1024;
const INSTALLER_LIMIT: u64 = 512 * 1024 * 1024;
const MAX_ARTIFACTS: usize = 16;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    file: Option<Selection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u8,
    project: String,
    work_id: String,
    artifacts: Vec<Item>,
}

#[derive(Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Artifact {
    Installer,
    Report,
    Screenshot,
}

#[derive(Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    Presence,
    Details,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    kind: Artifact,
    name: String,
    device: String,
    visibility: Visibility,
    sha256: String,
    source_commit: Option<String>,
    bytes: Option<u64>,
}

#[derive(Deserialize)]
struct Release {
    schema: u8,
    passed: bool,
    build_commit: String,
    host: String,
    manifest_sha256: String,
    artifacts: Vec<Package>,
}
#[derive(Deserialize)]
struct Package {
    name: String,
    bytes: u64,
    sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Report {
    schema: u8,
    tests: u32,
    failed: u32,
    skipped: u32,
    exit_code: i32,
}

struct Blob {
    oid: String,
    bytes: u64,
}
type Tree = BTreeMap<String, Blob>;

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && git::sha(value) && !value.contains(|c: char| c.is_ascii_uppercase())
}
fn valid_item(item: &Item) -> bool {
    let suffix = match item.kind {
        Artifact::Installer => [".deb", ".dmg", ".exe", ".msi"].iter().any(|ext| item.name.ends_with(ext)),
        Artifact::Report => {
            item.name.ends_with(".json") && !matches!(item.name.as_str(), "manifest.json" | "release-evidence.json")
        }
        Artifact::Screenshot => item.name.ends_with(".png"),
    };
    suffix
        && item.name.len() <= 120
        && safe_path(&item.name)
        && item.name.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && item.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._- ".contains(&b))
        && !item.name.contains("..")
        && git::safe_id(&item.device, 80)
        && !wire::private_marker(&item.device)
        && valid_sha256(&item.sha256)
        && item.source_commit.as_deref().is_none_or(git::sha)
}

async fn directory(repo: &Path, commit: &str, prefix: &str) -> Option<Tree> {
    let data =
        git::git_text(repo, &["ls-tree", "-z", "-l", "--full-tree", commit, "--", prefix], META_LIMIT).await.ok()?;
    let mut tree = Tree::new();
    for line in data.split_terminator('\0') {
        let (info, path) = line.split_once('\t')?;
        let parts = info.split_ascii_whitespace().collect::<Vec<_>>();
        let ["100644", "blob", oid, size] = parts.as_slice() else {
            continue;
        };
        if !git::sha(oid) {
            continue;
        }
        let Some(name) = path.strip_prefix(prefix) else { continue };
        if !name.contains('/') {
            tree.insert(name.to_owned(), Blob { oid: (*oid).into(), bytes: size.parse().ok()? });
        }
    }
    Some(tree)
}

async fn metadata(repo: &Path, tree: &Tree, name: &str) -> Option<String> {
    let blob = tree.get(name)?;
    if blob.bytes > META_LIMIT as u64 {
        return None;
    }
    let text = git::git_text(repo, &["cat-file", "blob", &blob.oid], META_LIMIT).await.ok()?;
    (!text.contains(char::REPLACEMENT_CHARACTER)).then_some(text)
}

async fn manifest(repo: &Path, tree: &Tree, run: &Run) -> Option<(&'static str, Vec<Item>)> {
    let (source, items) = if tree.contains_key("manifest.json") {
        let content = metadata(repo, tree, "manifest.json").await?;
        let manifest: Manifest = serde_json::from_str(&content).ok()?;
        if manifest.schema != 1 || manifest.project != run.card.project_id || manifest.work_id != run.card.work_id {
            return None;
        }
        ("manifest", manifest.artifacts)
    } else if tree.contains_key("release-evidence.json") {
        let content = metadata(repo, tree, "release-evidence.json").await?;
        let release: Release = serde_json::from_str(&content).ok()?;
        let sums = metadata(repo, tree, "SHA256SUMS").await?;
        if release.schema != 1
            || !release.passed
            || hash(sums.as_bytes()) != release.manifest_sha256
            || sums.lines().count() != release.artifacts.len()
        {
            return None;
        }
        let mut items = Vec::new();
        for package in release.artifacts {
            let expected = format!("{}  {}", package.sha256, package.name);
            if !sums.lines().any(|line| line == expected) {
                return None;
            }
            items.push(Item {
                kind: Artifact::Installer,
                name: package.name,
                bytes: Some(package.bytes),
                sha256: package.sha256,
                device: release.host.clone(),
                visibility: Visibility::Details,
                source_commit: Some(release.build_commit.clone()),
            });
        }
        ("release", items)
    } else {
        return Some(("none", Vec::new()));
    };
    let mut names = BTreeSet::new();
    if items.len() > MAX_ARTIFACTS
        || !items.iter().all(|item| valid_item(item) && names.insert(item.name.to_ascii_lowercase()))
    {
        return None;
    }
    Some((source, items))
}

// 大包只流式计算摘要。超出边界就报告不可核实，不把可执行文件送进页面。
async fn verify_blob(repo: &Path, blob: &Blob, keep: bool) -> Option<(String, Vec<u8>)> {
    let mut child = git::command(repo)
        .args(["cat-file", "blob", &blob.oid])
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut pipe = child.stdout.take()?;
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        let mut chunk = vec![0u8; 64 * 1024];
        let mut bytes = 0u64;
        let mut output = Vec::new();
        loop {
            let n = pipe.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            if bytes > blob.bytes {
                return None;
            }
            digest.update(&chunk[..n]);
            if keep {
                output.extend_from_slice(&chunk[..n]);
            }
        }
        if bytes != blob.bytes || !child.wait().await.ok()?.success() {
            return None;
        }
        Some((hex::encode(digest.finish()), output))
    })
    .await
    .ok()
    .flatten()
}

fn png_preview(bytes: &[u8]) -> Option<String> {
    let signature = b"\x89PNG\r\n\x1a\n";
    let mut parts = bytes.strip_prefix(signature)?;
    let mut out = signature.to_vec();
    let mut data = false;
    let mut first = true;
    while !parts.is_empty() {
        let len = u32::from_be_bytes(parts.get(..4)?.try_into().ok()?) as usize;
        let chunk = parts.get(..len.checked_add(12)?)?;
        let kind = &chunk[4..8];
        if first {
            if kind != b"IHDR" || len != 13 {
                return None;
            }
            for dim in [8..12, 12..16] {
                if !(1..=4096).contains(&u32::from_be_bytes(chunk[dim].try_into().ok()?)) {
                    return None;
                }
            }
            first = false;
        } else if kind == b"IHDR" {
            return None;
        }
        // 预览不带文本、EXIF 或其他附加元数据。
        match kind {
            b"IHDR" | b"PLTE" | b"tRNS" => out.extend_from_slice(chunk),
            b"IDAT" => {
                data = true;
                out.extend_from_slice(chunk);
            }
            b"IEND" if len == 0 && data && parts.len() == chunk.len() => {
                out.extend_from_slice(chunk);
                return Some(hex::encode(out));
            }
            _ => {}
        }
        parts = &parts[chunk.len()..];
    }
    None
}

fn summary(item: &Item, blob: Option<&Blob>, commit: &str) -> Value {
    if item.visibility == Visibility::Presence {
        return json!({"kind":item.kind,"visibility":item.visibility,"status":if blob.is_some(){"present"}else{"missing"}});
    }
    let state = match blob {
        None => "missing",
        Some(blob) if item.bytes.is_some_and(|bytes| bytes != blob.bytes) || blob.bytes == 0 => "mismatch",
        Some(_) if item.source_commit.as_deref().is_some_and(|source| source != commit) => "older",
        Some(_) => "pending",
    };
    json!({"kind":item.kind,"name":item.name,"visibility":item.visibility,"status":state,
        "device":item.device,"source_commit":item.source_commit,"bytes":blob.map(|b|b.bytes),"sha256":item.sha256})
}

async fn detail(repo: &Path, commit: &str, prefix: &str, item: &Item, blob: &Blob, current: bool) -> Value {
    let path = format!("{prefix}{}", item.name);
    let last = git::git_text(
        repo,
        &["--literal-pathspecs", "log", "-1", "--no-renames", "--format=%H", commit, "--", &path],
        128,
    )
    .await
    .ok()
    .map(|s| s.trim().to_owned())
    .filter(|sha| git::sha(sha));
    let Some(recorded) = last else {
        return json!({"status":"unavailable"});
    };
    let source = item.source_commit.as_ref().unwrap_or(&recorded);
    let mut result = json!({"status":"unavailable","recorded":recorded,"source_commit":source});
    let limit = match item.kind {
        Artifact::Installer => INSTALLER_LIMIT,
        Artifact::Report => META_LIMIT as u64,
        Artifact::Screenshot => IMAGE_LIMIT,
    };
    if blob.bytes > limit {
        result["status"] = json!("large");
        return result;
    }
    if blob.bytes == 0 || item.bytes.is_some_and(|n| n != blob.bytes) {
        result["status"] = json!("mismatch");
        return result;
    }
    let Some((actual, bytes)) = verify_blob(repo, blob, item.kind != Artifact::Installer).await else {
        return result;
    };
    result["actual"] = json!(actual);
    if actual != item.sha256 {
        result["status"] = json!("mismatch");
        return result;
    }
    // 文件的最后改动提交必须匹配，即使新清单复用了上一版截图的正确摘要，也不让它冒充本次产物。
    if !current || recorded != commit || source != commit {
        result["status"] = json!("older");
        return result;
    }
    match item.kind {
        Artifact::Installer => {}
        Artifact::Report => {
            let Ok(report) = serde_json::from_slice::<Report>(&bytes) else {
                return result;
            };
            if report.schema != 1 || report.failed.saturating_add(report.skipped) > report.tests {
                return result;
            }
            result["report"] = json!(report);
            if report.exit_code != 0 || report.failed != 0 || report.tests == report.skipped {
                result["status"] = json!("failed");
                return result;
            }
        }
        Artifact::Screenshot => {
            let Some(png) = png_preview(&bytes) else {
                return result;
            };
            result["png_hex"] = json!(png);
        }
    }
    result["status"] = json!("matched");
    result
}

impl CardBoard {
    pub async fn card_artifacts(
        &self,
        scope: &str,
        project: &str,
        work: &str,
        id: &str,
        query: Value,
    ) -> Result<Value, String> {
        let run = self.inspection_run(scope, project, work, id)?;
        let Query { file } = serde_json::from_value::<Query>(query).map_err(|_| "请从本卡交付物清单选择")?;
        if !git::is_work_id(work) || run.kind != Kind::Work {
            return Err(CHANGED.into());
        }
        let head = &run.checked.as_ref().ok_or(UNAVAILABLE)?.commit;
        if !std::fs::symlink_metadata(&run.repo).is_ok_and(|meta| crate::discover::actual_directory(&meta)) {
            return Err(UNAVAILABLE.into());
        }
        let repo = git::project_root(&run.repo).await.map_err(|_| UNAVAILABLE)?;
        if !git::ancestor(&repo, &run.base, head).await || &run.base == head {
            return Err(UNAVAILABLE.into());
        }
        let tree = linked_tree(&repo, &run).await;
        let checkout = match &tree {
            Some(dir) => git::resolve(dir, "HEAD").await.ok(),
            None => None,
        };
        let current = checkout.as_ref() == Some(head);
        let prefix = format!(".bridge/artifacts/{work}/");
        let blobs = directory(&repo, head, &prefix).await;
        let (source, items) = if let Some(blobs) = &blobs {
            manifest(&repo, blobs, &run).await.unwrap_or(("invalid", Vec::new()))
        } else {
            ("unavailable", Vec::new())
        };
        let blobs = blobs.unwrap_or_default();
        let key = revision(&run);
        let version = hash(json!([key, head, checkout, source]).to_string().as_bytes());
        let rows = items.iter().map(|item| summary(item, blobs.get(&item.name), head)).collect::<Vec<_>>();
        let mut opened = None;
        if let Some(file) = file {
            if file.version != version {
                return Err(CHANGED.into());
            }
            let item = items.get(file.index).filter(|row| row.visibility == Visibility::Details).ok_or(CHANGED)?;
            let blob = blobs.get(&item.name).ok_or(CHANGED)?;
            let fresh = self.inspection_run(scope, project, work, id)?;
            if revision(&fresh) != key {
                return Err(CHANGED.into());
            }
            let mut view = detail(&repo, head, &prefix, item, blob, current).await;
            view["index"] = json!(file.index);
            opened = Some(view);
        }
        if let Some(dir) = tree
            && git::resolve(&dir, "HEAD").await.ok() != checkout
        {
            return Err(CHANGED.into());
        }
        if revision(&self.inspection_run(scope, project, work, id)?) != key {
            return Err(CHANGED.into());
        }
        Ok(json!({"scope":scope,"project":project,"work_id":work,"run_id":id,
            "device":visible_device(&run),"round":run.execution.round,"head":head,"current":current,
            "check":test_result(&run,Some(head),checkout.as_deref()),"version":version,"source":source,"items":rows,"detail":opened}))
    }
}

#[cfg(test)]
#[path = "inspection_artifact_tests.rs"]
mod tests;
