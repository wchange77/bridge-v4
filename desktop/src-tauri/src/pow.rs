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

/// 桌面只能选固定的子目录方案。根目录的命令继续由舰艇按仓库识别。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CardCheck {
    #[serde(skip)]
    Root(Suite),
    RustWorkspace,
    DesktopNpm,
    PythonTests,
}

impl From<Suite> for CardCheck {
    fn from(value: Suite) -> Self {
        Self::Root(value)
    }
}

impl CardCheck {
    pub(crate) fn argv(self) -> &'static [&'static str] {
        match self {
            Self::Root(Suite::Cargo) => &["cargo", "test", "--locked"],
            Self::Root(Suite::Npm) => &["npm", "test"],
            Self::Root(Suite::Python) => &["python3", "-B", "-m", "unittest", "discover"],
            Self::RustWorkspace => &[
                "cargo",
                "test",
                "--locked",
                "--manifest-path",
                "rust/Cargo.toml",
            ],
            Self::DesktopNpm => &["npm", "--prefix", "desktop", "test"],
            Self::PythonTests => &["python3", "-B", "-m", "unittest", "discover", "-s", "tests"],
        }
    }

    pub(crate) fn parse(args: &[String]) -> Option<Self> {
        [
            Self::Root(Suite::Cargo),
            Self::Root(Suite::Npm),
            Self::Root(Suite::Python),
            Self::RustWorkspace,
            Self::DesktopNpm,
            Self::PythonTests,
        ]
        .into_iter()
        .find(|check| args == check.argv())
    }

    fn validate(self, root: &Path) -> Result<Suite, String> {
        let (dir, marker, suite) = match self {
            Self::Root(suite) => return Ok(suite),
            Self::RustWorkspace => ("rust", Some("Cargo.toml"), Suite::Cargo),
            Self::DesktopNpm => ("desktop", Some("package.json"), Suite::Npm),
            Self::PythonTests => ("tests", None, Suite::Python),
        };
        let sub = root.join(dir);
        let actual = sub
            .symlink_metadata()
            .is_ok_and(|meta| crate::discover::actual_directory(&meta));
        if !actual || marker.is_some_and(|name| !crate::discover::has_regular_marker(&sub, name)) {
            return Err(format!(
                "请检查仓库中的 {dir}/{}，验收目录和清单须为实际目录及文件",
                marker.unwrap_or("")
            ));
        }
        Ok(suite)
    }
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
    check: impl Into<CardCheck>,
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
    let check = check.into();
    let suite = check.validate(root)?;
    let mut test = suite_command(check);
    test.current_dir(root).env_remove("SSH_AUTH_SOCK").env("NO_COLOR", "1").env("CARGO_TERM_COLOR", "never");
    let (status, output) = capture_tail(&mut test, Duration::from_secs(300), 64 * 1024).await?;
    require_head(root, &head).await?;
    let output = String::from_utf8_lossy(&output).into_owned();
    if status.success() && !ran_tests(suite, &output) {
        return Err(match suite {
            Suite::Python => "没有发现 Python 用例，请检查验收目录。",
            Suite::Cargo => "未检测到执行通过的 Rust 用例，请核对 cargo test 结果。",
            Suite::Npm => "未检测到通过的测试用例，请让 npm test 输出用例统计。",
        }.into());
    }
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
    Ok((proof, output))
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

// 退出码 0 也可能是空目录、全跳过、空脚本。多套测试允许其中一些没有用例。
fn ran_tests(suite: Suite, output: &str) -> bool {
    let count = |s: &str| s.split_whitespace().next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
    match suite {
        Suite::Python => {
            let ran = output.lines().rev().find_map(|s| s.trim().strip_prefix("Ran ").map(count)).unwrap_or(0);
            let skipped = output.lines().rev().find_map(|s| s.trim().strip_prefix("OK (skipped=")
                .and_then(|s| s.split([',', ')']).next()?.parse::<u32>().ok())).unwrap_or(0);
            ran > skipped
        }
        Suite::Cargo => output.lines().filter_map(|s| s.trim().strip_prefix("test result: ok. "))
            .any(|s| count(s) > 0 && s.contains(" passed; 0 failed")),
        Suite::Npm => {
            // Node TAP/spec、Jest、Vitest、Mocha 与 Jasmine。无法判断时保留为待核对。
            output.lines().any(|line| {
                let line = line.trim();
                if let Some(n) = line.strip_prefix("# pass ").or_else(|| line.strip_prefix("ℹ pass ")) {
                    return count(n) > 0;
                }
                if line.starts_with("Tests: ") || line.starts_with("Tests ") {
                    let mut prior = 0;
                    for word in line.split_whitespace() {
                        if word.trim_end_matches(',') == "passed" && prior > 0 { return true; }
                        prior = count(word);
                    }
                }
                count(line) > 0 && (line.contains(" passing") || line.contains(" spec, 0 failures")
                    || line.contains(" specs, 0 failures"))
            })
        }
    }
}

fn suite_command(check: CardCheck) -> Command {
    let argv = check.argv();
    #[cfg(windows)]
    if argv[0] == "npm" {
        // npm.cmd 只能收到上面静态白名单的参数，不拼接用户或远端传来的字符串。
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/s", "/c", &argv.join(" ")]);
        return cmd;
    }
    let program = if cfg!(windows) && argv[0] == "python3" {
        "python"
    } else {
        argv[0]
    };
    let mut cmd = Command::new(program);
    cmd.args(&argv[1..]);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_exit_alone_cannot_confirm_an_empty_suite() {
        for suite in [Suite::Python, Suite::Npm, Suite::Cargo] { assert!(!ran_tests(suite, "")); }
        assert!(!ran_tests(Suite::Python, "Ran 0 tests in 0.002s\nOK"));
        assert!(!ran_tests(Suite::Python, "Ran 1 test in 0.002s\nOK (skipped=1)"));
        assert!(ran_tests(Suite::Python, "Ran 2 tests in 0.002s\nOK (skipped=1)"));
        let zero = "test result: ok. 0 passed; 0 failed; 12 ignored";
        assert!(!ran_tests(Suite::Cargo, zero));
        assert!(ran_tests(Suite::Cargo, &format!("test result: ok. 1 passed; 0 failed; 0 ignored\n{zero}")));
        for line in ["# tests 0\n# pass 0", "Tests: 0 passed, 12 skipped", "> echo ok\nok", "0 passing"] {
            assert!(!ran_tests(Suite::Npm, line));
        }
        for line in ["# pass 11","ℹ pass 5", "Tests: 6 passed, 6 total","Tests  1 skipped | 2 passed (3)", "4 passing (1s)"] {
            assert!(ran_tests(Suite::Npm, line), "{line}");
        }
    }

    #[test]
    fn only_named_card_checks_round_trip_to_fixed_arguments() {
        for (id, preset, args) in [
            (
                "rust_workspace",
                CardCheck::RustWorkspace,
                &[
                    "cargo",
                    "test",
                    "--locked",
                    "--manifest-path",
                    "rust/Cargo.toml",
                ][..],
            ),
            (
                "desktop_npm",
                CardCheck::DesktopNpm,
                &["npm", "--prefix", "desktop", "test"][..],
            ),
            (
                "python_tests",
                CardCheck::PythonTests,
                &["python3", "-B", "-m", "unittest", "discover", "-s", "tests"][..],
            ),
        ] {
            assert_eq!(
                serde_json::from_value::<CardCheck>(serde_json::json!(id)).unwrap(),
                preset
            );
            assert_eq!(preset.argv(), args);
            let mut actual: Vec<_> = args.iter().map(|s| s.to_string()).collect();
            assert_eq!(CardCheck::parse(&actual), Some(preset));
            actual.push("--other".into());
            assert_eq!(CardCheck::parse(&actual), None);
        }
        for raw in [
            serde_json::json!(["npm", "test"]),
            serde_json::json!("root"),
            serde_json::json!({"root":"python"}),
        ] {
            assert!(serde_json::from_value::<CardCheck>(raw).is_err());
        }
    }

    #[test]
    fn require_the_directory_and_manifest_for_a_nested_suite() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(CardCheck::PythonTests.validate(root).is_err());
        std::fs::create_dir(root.join("desktop")).unwrap();
        assert!(CardCheck::DesktopNpm.validate(root).is_err());
        std::fs::write(root.join("desktop/package.json"), "{}").unwrap();
        assert_eq!(CardCheck::DesktopNpm.validate(root), Ok(Suite::Npm));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("desktop", root.join("tests")).unwrap();
            assert!(CardCheck::PythonTests.validate(root).is_err());
            std::fs::create_dir(root.join("rust")).unwrap();
            std::os::unix::fs::symlink("../desktop/package.json", root.join("rust/Cargo.toml"))
                .unwrap();
            assert!(CardCheck::RustWorkspace.validate(root).is_err());
        }
    }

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
