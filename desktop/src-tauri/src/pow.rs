use crate::{git, process::capture_tail};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};
use tokio::process::Command;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Suite {
    Cargo,
    Npm,
    Python,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct DiffStat {
    pub files: u32,
    pub insertions: u64,
    pub deletions: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub work_id: String,
    pub base: String,
    pub commit: String,
    pub suite: Suite,
    pub exit_code: Option<i32>,
    pub ancestry: bool,
    pub scope: bool,
    pub diff_stat: DiffStat,
    pub review: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
    pub work_id: String,
    pub commit: String,
    pub vendor: Vendor,
    pub pass: bool,
    pub blind: bool,
}

#[derive(Clone, Copy, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vendor {
    Anthropic,
    Openai,
    Google,
}

impl Proof {
    pub fn apply_verdicts(&mut self, list: &[Verdict]) {
        let mut matched = list
            .iter()
            .filter(|entry| entry.work_id == self.work_id && entry.commit == self.commit);
        self.review = match (matched.next(), matched.next(), matched.next()) {
            (Some(first), Some(second), None) => {
                first.vendor != second.vendor
                    && first.pass
                    && second.pass
                    && first.blind
                    && second.blind
            }
            _ => false,
        };
    }

    pub fn ready(&self) -> bool {
        self.ancestry && self.scope && self.exit_code == Some(0) && self.review
    }
}

pub async fn require_head(root: &Path, expected: &str) -> Result<(), String> {
    if git::resolve(root, "HEAD").await? != expected
        || !git::git_text(
            root,
            &["status", "--porcelain", "-z", "--untracked-files=normal"],
            64 * 1024,
        )
        .await?
        .is_empty()
    {
        return Err("工作树变化或有未提交内容，请重新验收".into());
    }
    Ok(())
}

pub async fn verify(
    root: &Path,
    work_id: &str,
    base: &str,
    scope: &[String],
    suite: Suite,
) -> Result<(Proof, String), String> {
    if !git::is_work_id(work_id) || !git::sha(base) || scope.iter().any(|path| !git::scope(path)) {
        return Err("验收范围无效".into());
    }
    let head = git::resolve(root, "HEAD").await?;
    require_head(root, &head).await?;
    let ancestry = git::ancestor(root, base, &head).await;
    if !ancestry {
        return Err("当前 HEAD 不在基准提交的后续链中".into());
    }

    let names = git::git_text(
        root,
        &[
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            base,
            &head,
            "--",
        ],
        96 * 1024,
    )
    .await?;
    let scope_ok = names.split_terminator('\0').all(|name| {
        git::scope(name)
            && (scope.is_empty() || scope.iter().any(|dir| Path::new(name).starts_with(dir)))
    });
    if !scope_ok {
        return Err("改动离开锁定范围或涉及受保护路径".into());
    }
    let diff = diff_files(root, base, &head).await?;
    let mut stat = DiffStat::default();
    for file in diff {
        stat.files += 1;
        stat.insertions += u64::from(file.insertions);
        stat.deletions += u64::from(file.deletions);
    }
    let mut test = suite_command(suite);
    test.current_dir(root).env_remove("SSH_AUTH_SOCK");
    let (status, output) = capture_tail(&mut test, Duration::from_secs(300), 64 * 1024).await?;
    require_head(root, &head).await?;
    let proof = Proof {
        work_id: work_id.into(),
        base: base.into(),
        commit: head,
        suite,
        exit_code: status.code(),
        ancestry,
        scope: scope_ok,
        diff_stat: stat,
        review: false,
    };
    Ok((proof, String::from_utf8_lossy(&output).into_owned()))
}

pub(crate) async fn diff_files(
    root: &Path,
    base: &str,
    head: &str,
) -> Result<Vec<crate::vessel_client::ProofDiff>, String> {
    let numbers = git::git_text(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--numstat",
            "-z",
            base,
            head,
            "--",
        ],
        96 * 1024,
    )
    .await?;
    numbers
        .split_terminator('\0')
        .map(|record| {
            let mut data = record.splitn(3, '\t');
            Ok(crate::vessel_client::ProofDiff {
                insertions: count(data.next())?,
                deletions: count(data.next())?,
                path: data.next().ok_or("Git 差异路径缺失")?.to_owned(),
            })
        })
        .collect()
}

fn count(number: Option<&str>) -> Result<u32, String> {
    match number {
        Some("-") => Ok(0),
        Some(bytes) => bytes.parse::<u32>().map_err(|_| "Git 差异统计无效".into()),
        None => Err("Git 差异统计缺失".into()),
    }
}

fn suite_command(suite: Suite) -> Command {
    match suite {
        Suite::Cargo => {
            let mut cmd = Command::new("cargo");
            cmd.args(["test", "--locked"]);
            cmd
        }
        Suite::Npm => {
            #[cfg(windows)]
            let (program, args) = ("cmd.exe", &["/d", "/s", "/c", "npm test"][..]);
            #[cfg(not(windows))]
            let (program, args) = ("npm", &["test"][..]);
            let mut cmd = Command::new(program);
            cmd.args(args);
            cmd
        }
        Suite::Python => {
            let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
            cmd.args(["-B", "-m", "unittest", "discover"]);
            cmd
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_two_distinct_blind_passes_for_the_verified_head_unlock_submission() {
        let mut proof = Proof {
            work_id: "wk-20261201-2100-0001".into(),
            base: "a".repeat(40),
            commit: "b".repeat(40),
            suite: Suite::Cargo,
            exit_code: Some(0),
            ancestry: true,
            scope: true,
            diff_stat: DiffStat::default(),
            review: false,
        };
        let first = Verdict {
            work_id: proof.work_id.clone(),
            commit: proof.commit.clone(),
            vendor: Vendor::Openai,
            pass: true,
            blind: true,
        };
        let second = Verdict {
            vendor: Vendor::Anthropic,
            ..first.clone()
        };
        proof.apply_verdicts(&[first.clone(), first.clone()]);
        assert!(!proof.ready());
        proof.apply_verdicts(&[
            first.clone(),
            Verdict {
                commit: "c".repeat(40),
                ..second.clone()
            },
        ]);
        assert!(!proof.ready());
        proof.apply_verdicts(&[first, second]);
        assert!(proof.ready());
        proof.exit_code = Some(2);
        assert!(!proof.ready());
    }
}
