//! 只读查看一张本机卡。客户端只能选择范围和刚才那份清单中的序号，不能指定仓库、路径或提交。
use super::{CardBoard, CardCheck, Kind, Run, git, wire};
use crate::bundle_handover::secrets;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

const CHANGED: &str = "卡片、项目授权或版本已变化，请重新核对";
const UNAVAILABLE: &str = "无法核实本卡的工作树或提交，仅保留已有验收摘要";
const LIST_LIMIT: usize = 1024 * 1024;
const MAX_FILES: usize = 512;
const MAX_BYTES: usize = 128 * 1024;
const MAX_LINES: usize = 1500;

#[derive(Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Range {
    Round,
    Workspace,
    Handback,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    version: String,
    index: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    range: Range,
    file: Option<Selection>,
}

#[derive(Serialize)]
struct Entry {
    path: String,
    status: String,
    #[serde(skip)]
    regular: bool,
    #[serde(skip)]
    blobs: Vec<String>,
}

fn hash(value: &[u8]) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, value))
}

fn safe_path(path: &str) -> bool {
    git::scope(path)
        && !wire::private_marker(path)
        && !path.contains(char::REPLACEMENT_CHARACTER)
        && !path.chars().any(char::is_control)
        && !secrets::contains_credential(path.as_bytes())
        && !path.split('/').any(|part| {
            let name = part.to_ascii_lowercase();
            name.starts_with('~')
                || name.ends_with([' ', '.'])
                || name.ends_with(".log")
                || name.contains("password")
                || name.contains("secret")
                || name.contains("token")
        })
}

fn visible_device(run: &Run) -> Option<&str> {
    let device = run.execution.device.as_str();
    (git::safe_id(device, 80) && !wire::private_marker(device)).then_some(device)
}

impl CardBoard {
    fn inspection_run(&self, scope: &str, project: &str, work: &str, id: &str) -> Result<Run, String> {
        if let Some(vessel) = &self.vessel {
            vessel.live_project(project, scope)?;
        }
        self.get(id)
            .filter(|run| {
                !id.is_empty()
                    && !scope.is_empty()
                    && run.scope == scope
                    && run.run_id == id
                    && run.card.project_id == project
                    && run.card.work_id == work
                    && run.card.task != Some(false)
            })
            .ok_or_else(|| CHANGED.into())
    }

    pub async fn card_inspect(
        &self,
        scope: &str,
        project: &str,
        work: &str,
        id: &str,
        query: Value,
    ) -> Result<Value, String> {
        let run = self.inspection_run(scope, project, work, id)?;
        let request = serde_json::from_value::<Request>(query).map_err(|_| "请从本卡的差异清单选择文件")?;
        let index = Index::load(&run, request.range).await?;
        let mut detail = None;
        if let Some(file) = request.file {
            if file.version != index.version {
                return Err(CHANGED.into());
            }
            let entry = index.files.get(file.index).ok_or(CHANGED)?;
            detail = Some(match index.lines(entry).await {
                Ok(lines) => json!({"index":file.index,"lines":lines}),
                Err(reason) => json!({"index":file.index,"reason":reason}),
            });
        }
        if let (Some(tree), Some(head)) = (&index.tree, &index.checkout)
            && git::resolve(tree, "HEAD").await.as_ref().ok() != Some(head)
        {
            return Err(CHANGED.into());
        }
        let latest = self.inspection_run(scope, project, work, id)?;
        if revision(&latest) != revision(&run) {
            return Err(CHANGED.into());
        }
        Ok(json!({
            "scope":scope, "project":project, "work_id":work, "run_id":id,
            "round":run.execution.round, "device":visible_device(&run), "range":request.range,
            "version":index.version, "base":index.base, "head":index.head,
            "files":index.files, "partial":index.partial, "detail":detail,
            "check":test_result(&run, index.head.as_deref(), index.checkout.as_deref()),
        }))
    }
}

// 只把运行状态用于比较，绝不把本机目录、工具会话、原始测试日志透给差异面板。
fn revision(run: &Run) -> String {
    let key = json!([
        run.scope,
        run.run_id,
        run.card.project_id,
        run.card.work_id,
        run.kind,
        run.repo.to_string_lossy(),
        run.worktree.as_ref().map(|path| path.to_string_lossy()),
        run.base,
        run.execution.round,
        run.execution.round_base,
        run.execution.device,
        run.card.criteria,
        run.phase,
        run.checked.as_ref().map(|c| (&c.commit, c.at, c.passed, c.exit_code, &c.output_sha256)),
        run.approval,
        run.receipt
    ]);
    hash(key.to_string().as_bytes())
}

fn test_result(run: &Run, selected: Option<&str>, checkout: Option<&str>) -> Option<Value> {
    let check = run.checked.as_ref()?;
    let command = CardCheck::parse(&run.card.criteria)?;
    if run.kind != Kind::Work
        || !git::sha(&check.commit)
        || !git::sha(&check.output_sha256)
        || check.output_sha256.len() != 64
    {
        return None;
    }
    let pin = run.pin();
    Some(json!({
        "commit":check.commit,"at":check.at,"command":command.argv(),"exit_code":check.exit_code,
        "output_sha256":check.output_sha256, "passed":pin.is_some(),
        "selected":selected == Some(&check.commit), "current":checkout == Some(&check.commit),
        "receipt":run.receipt && pin.is_some() && pin == run.approval,
    }))
}

// 先核实它还是本仓登记的那一棵。已清理工作树的卡仍可从项目仓看已交回提交。
async fn linked_tree(repo: &Path, run: &Run) -> Option<PathBuf> {
    let path = run.worktree.as_ref()?;
    if !path.is_absolute()
        || git::private_path(path)
        || !crate::discover::actual_directory(&std::fs::symlink_metadata(path).ok()?)
    {
        return None;
    }
    let path = path.canonicalize().ok()?;
    let registered = git::git_text(repo, &["worktree", "list", "--porcelain", "-z"], LIST_LIMIT).await.ok()?;
    if !registered
        .split('\0')
        .filter_map(|line| line.strip_prefix("worktree "))
        .any(|tree| Path::new(tree).canonicalize().as_ref().ok() == Some(&path))
    {
        return None;
    }
    let tree = git::project_root(&path).await.ok()?;
    let common = |dir: PathBuf| async move {
        let value =
            git::git_text(&dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"], 8192).await.ok()?;
        Path::new(value.trim_end()).canonicalize().ok()
    };
    if common(repo.to_owned()).await? != common(tree.clone()).await? {
        return None;
    }
    Some(tree)
}

struct Index {
    root: PathBuf,
    tree: Option<PathBuf>,
    checkout: Option<String>,
    base: String,
    head: Option<String>,
    version: String,
    files: Vec<Entry>,
    partial: bool,
}

impl Index {
    async fn load(run: &Run, range: Range) -> Result<Self, String> {
        if !std::fs::symlink_metadata(&run.repo).is_ok_and(|meta| crate::discover::actual_directory(&meta)) {
            return Err(UNAVAILABLE.into());
        }
        let repo = git::project_root(&run.repo).await.map_err(|_| UNAVAILABLE)?;
        let tree = linked_tree(&repo, run).await;
        let checkout = match &tree {
            Some(tree) => git::resolve(tree, "HEAD").await.ok(),
            None => None,
        };
        let (base, head) = match range {
            Range::Round => {
                let start = run
                    .execution
                    .round_base
                    .clone()
                    .filter(|_| run.execution.round != 0)
                    .ok_or("本轮没有已核实的起点，请查看工作区或验收提交")?;
                (start, Some(checkout.clone().ok_or(UNAVAILABLE)?))
            }
            Range::Workspace => {
                let head = checkout.clone().ok_or(UNAVAILABLE)?;
                if !git::ancestor(&repo, &run.base, &head).await {
                    return Err(UNAVAILABLE.into());
                }
                (head, None)
            }
            Range::Handback if run.kind == Kind::Review => {
                let review = run.review.as_ref().filter(|review| review.head_sha == run.base).ok_or(UNAVAILABLE)?;
                (review.base_sha.clone(), Some(review.head_sha.clone()))
            }
            Range::Handback => (
                run.base.clone(),
                Some(run.checked.as_ref().ok_or("还没有本机验收提交，请查看本轮或工作区")?.commit.clone()),
            ),
        };
        let root = if head.is_none() { tree.clone().ok_or(UNAVAILABLE)? } else { repo };
        let raw = if let Some(end) = &head {
            if !git::ancestor(&root, &base, end).await {
                return Err(UNAVAILABLE.into());
            }
            git::git_text(
                &root,
                &[
                    "diff",
                    "--raw",
                    "-z",
                    "--no-abbrev",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    &base,
                    end,
                    "--",
                ],
                LIST_LIMIT,
            )
            .await
        } else {
            git::git_text(
                &root,
                &[
                    "-c",
                    "core.fsmonitor=false",
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--no-renames",
                    "--untracked-files=all",
                    "--ignore-submodules=all",
                ],
                LIST_LIMIT,
            )
            .await
        }
        .map_err(|_| "范围太大或无法读取，暂时只保留验收摘要")?;
        let (files, partial) = entries(&raw, head.is_none())?;
        let version =
            hash(json!([revision(run), range, base, head, checkout, hash(raw.as_bytes())]).to_string().as_bytes());
        Ok(Self { root, tree, checkout, base, head, version, files, partial })
    }

    async fn lines(&self, entry: &Entry) -> Result<Vec<Line>, &'static str> {
        const LARGE: &str = "文件或差异超限，或正文不可读，仅显示文件摘要";
        if !entry.regular {
            return Err("未跟踪文件、链接或特殊文件仅显示摘要");
        }
        if self.head.is_none() {
            // 工作区只展开已有普通文件。未跟踪文件绝不接收由客户端传来的路径去读。
            let mut parts = entry.path.split('/').peekable();
            let mut local = self.root.clone();
            while let Some(part) = parts.next() {
                local.push(part);
                let meta = std::fs::symlink_metadata(&local).map_err(|_| LARGE)?;
                if parts.peek().is_none() {
                    if !meta.is_file() || meta.len() > 1024 * 1024 {
                        return Err(LARGE);
                    }
                } else if !crate::discover::actual_directory(&meta) {
                    return Err(LARGE);
                }
            }
        }
        for blob in &entry.blobs {
            let size = git::git_text(&self.root, &["cat-file", "-s", blob], 64).await.map_err(|_| LARGE)?;
            if size.trim().parse::<usize>().map_err(|_| LARGE)? > 1024 * 1024 {
                return Err(LARGE);
            }
        }
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--unified=3",
            "--output-indicator-new=+",
            "--output-indicator-old=-",
            "--output-indicator-context= ",
            &self.base,
        ];
        if let Some(end) = &self.head {
            args.push(end);
        }
        args.extend(["--", &entry.path]);
        let diff = git::git_text(&self.root, &args, MAX_BYTES).await.map_err(|_| LARGE)?;
        let lines = parse_hunks(&diff).ok_or("二进制、权限变化、超限或无法确认行号，仅显示文件摘要")?;
        // Only source lines reach the viewer. Git uses /dev/null in its own new/deleted file headers.
        let source = lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n");
        if !safe_text(&source) {
            return Err("正文可能包含敏感信息，仅显示文件摘要");
        }
        Ok(lines)
    }
}

fn entries(raw: &str, workspace: bool) -> Result<(Vec<Entry>, bool), String> {
    let mut parts = raw.split_terminator('\0');
    let mut files = Vec::new();
    let mut partial = false;
    while let Some(row) = parts.next() {
        let (path, status, regular, blobs) = if workspace {
            let status = row.get(..2).ok_or(UNAVAILABLE)?;
            let path = row.get(3..).ok_or(UNAVAILABLE)?;
            let regular = status.chars().all(|ch| matches!(ch, ' ' | 'M' | 'A'));
            (path, status.trim(), regular, Vec::new())
        } else {
            let path = parts.next().ok_or(UNAVAILABLE)?;
            let header = row.strip_prefix(':').ok_or(UNAVAILABLE)?.split_ascii_whitespace().collect::<Vec<_>>();
            let [before, after, old, new, status] = header.as_slice() else {
                return Err(UNAVAILABLE.into());
            };
            if !git::sha(old) || !git::sha(new) {
                return Err(UNAVAILABLE.into());
            }
            let regular = [*before, *after].into_iter().all(|mode| matches!(mode, "100644" | "100755" | "000000"));
            let blobs =
                [*old, *new].into_iter().filter(|id| !id.bytes().all(|b| b == b'0')).map(str::to_owned).collect();
            (path, *status, regular, blobs)
        };
        if files.len() >= MAX_FILES || !safe_path(path) || path.starts_with(".bridge/artifacts/") {
            partial = true;
            continue;
        }
        files.push(Entry { path: path.into(), status: status.into(), regular, blobs });
    }
    Ok((files, partial))
}

fn safe_text(text: &str) -> bool {
    static LOCAL: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(concat!(
            r"(?im-u)file:/{2}|(?:^|[^a-z0-9_])(?:[a-z]:[\\/]|\\{2,}[^\\/\s]+[\\/]|~/|",
            r"/(?:home|users|root|private|volumes|etc|dev|var|tmp|opt|mnt|media|srv|usr|run|",
            r"applications|library|bin|sbin|lib[0-9]*|boot|proc|sys|data(?:_[0-9]+)?)(?:/|\b))",
        ))
        .unwrap()
    });
    !secrets::contains_credential(text.as_bytes())
        && !wire::private_marker(text)
        && !text.contains(char::REPLACEMENT_CHARACTER)
        && !text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        && !LOCAL.is_match(text.as_bytes())
        && secrets::redact_text(text) == text
}

#[derive(Serialize, Debug)]
struct Line {
    before: Option<u32>,
    after: Option<u32>,
    text: String,
}

// 只根据统一差异的行计数定位；不把文件头、函数签名、换行提示算作源码行。
fn parse_hunks(diff: &str) -> Option<Vec<Line>> {
    fn span(token: &str, prefix: char) -> Option<(u32, u32)> {
        let range = token.strip_prefix(prefix)?;
        let (start, count) = range.split_once(',').unwrap_or((range, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    }
    fn advance((line, left): &mut (u32, u32)) -> Option<u32> {
        if *line == 0 || *left == 0 {
            return None;
        }
        *left -= 1;
        let previous = *line;
        *line = line.checked_add(1)?;
        Some(previous)
    }
    let mut result = Vec::new();
    let (mut before, mut after) = ((0, 0), (0, 0));
    let mut hunk = false;
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("@@ ") {
            if before.1 != 0 || after.1 != 0 {
                return None;
            }
            let mut words = header.split_ascii_whitespace();
            before = span(words.next()?, '-')?;
            after = span(words.next()?, '+')?;
            if words.next()? != "@@" {
                return None;
            }
            hunk = true;
            continue;
        }
        if !hunk || line.starts_with("\\ ") {
            continue;
        }
        if result.len() >= MAX_LINES || line.len() > 4096 {
            return None;
        }
        let (old, new) = match line.as_bytes().first()? {
            b'+' => (None, Some(advance(&mut after)?)),
            b'-' => (Some(advance(&mut before)?), None),
            b' ' => (Some(advance(&mut before)?), Some(advance(&mut after)?)),
            _ => return None,
        };
        result.push(Line { before: old, after: new, text: line[1..].to_owned() });
    }
    (!result.is_empty() && before.1 == 0 && after.1 == 0).then_some(result)
}

#[cfg(test)]
#[path = "inspection_tests.rs"]
mod inspection_tests;

#[path = "inspection_artifacts.rs"]
mod artifacts;
