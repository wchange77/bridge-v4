use super::ToolSummaryCard;
use crate::{desk::TestView, git::DiffSummary, vessel_client::private_marker};
use regex::Regex;
use std::sync::LazyLock;

static CARGO: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^test result: (ok|FAILED)\.[ \t]+[0-9]+ passed;[ \t]+[0-9]+ failed(?-u:\b)").ok()
});
static PYTEST: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^=*[ \t]*([0-9]+ (?:passed|failed|errors?|skipped|deselected|xfailed|xpassed|warnings?)(?:, [0-9]+ (?:passed|failed|errors?|skipped|deselected|xfailed|xpassed|warnings?))*) in [0-9]+(?:\.[0-9]+)?s(?:[ \t]+=+)?$").ok()
});
static JS_TESTS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^Tests:[ \t]+((?:[0-9]+ (?:passed|failed|skipped), )*)[0-9]+ total$").ok()
});
static VITEST: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"^Tests[ \t]+((?:[0-9]+ (?:passed|failed|skipped)(?:[ \t]*\|[ \t]*)?)+)[ \t]+\([0-9]+\)$",
    )
    .ok()
});
static PESTER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^Tests Passed:[ \t]*([0-9]+),[ \t]*Failed:[ \t]*([0-9]+)(?:,.*)?$").ok()
});
static RUNNING: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(?:running [0-9]+ tests?$|Running (?:unittests|tests|test/|tests/|doctests)(?-u:\b)|Doc-tests [^ \t\r\n]+|collected [0-9]+ items?(?-u:\b)|Starting discovery in [0-9]+ files?(?-u:\b))").ok()
});
static STAT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^([0-9]+) files? changed(?:, ([0-9]+) insertions?\(\+\))?(?:, ([0-9]+) deletions?\(-\))?$").ok()
});

fn captures<'line>(pattern: &Option<Regex>, line: &'line str) -> Option<regex::Captures<'line>> {
    pattern.as_ref()?.captures(line)
}

const SUMMARY_BYTES: usize = 64 * 1024;

pub fn extract_tool_summary(
    terminal_id: Option<u32>,
    tail: &str,
    diff_summary: &DiffSummary,
    test_view: Option<&TestView>,
) -> ToolSummaryCard {
    let start = tail.ceil_char_boundary(tail.len().saturating_sub(SUMMARY_BYTES));
    let clean = strip_ansi(&tail[start..]);
    let lines: Vec<_> = clean
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let prompt = lines
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, line)| command(line).map(|cmd| (i, cmd)));
    let (start, last_command) = prompt.map_or((0, None), |(i, cmd)| (i + 1, Some(cmd)));
    let last_command = last_command.filter(|cmd| !private_marker(cmd));
    let kind = last_command.map(command_kind);
    let current = &lines[start..];
    let (inferred, result_line) = if kind == Some(CommandKind::Other)
        || kind == Some(CommandKind::Stat)
        || prompt.is_some() && last_command.is_none()
    {
        ("idle", None)
    } else {
        test_result(current, kind == Some(CommandKind::Test))
    };
    let test_status = test_view.map_or(inferred, |view| match view.proof.exit_code {
        Some(0) => "passed",
        Some(_) => "failed",
        None => "running",
    });

    let (mut files, mut insertions, mut deletions) = (
        diff_summary.files,
        diff_summary.insertions,
        diff_summary.deletions,
    );
    if files == 0 && kind == Some(CommandKind::Stat) {
        if let Some(total) = current.iter().rev().find_map(|line| captures(&STAT, line)) {
            files = count(&total[1]);
            insertions = total.get(2).map_or(0, |m| count(m.as_str()));
            deletions = total.get(3).map_or(0, |m| count(m.as_str()));
        }
    }

    let mut highlights = Vec::new();
    if files > 0 {
        highlights.push(format!(
            "改动 {files} 个文件（+{insertions} / -{deletions} 行）"
        ));
    }
    highlights.extend(
        diff_summary
            .risks
            .iter()
            .filter(|risk| !private_marker(risk))
            .take(2)
            .cloned(),
    );
    if let Some(line) = result_line {
        highlights.push(line.chars().take(120).collect());
    }

    ToolSummaryCard {
        terminal_id,
        files_changed: files,
        insertions,
        deletions,
        last_command: last_command.map(|cmd| cmd.chars().take(120).collect()),
        test_status: test_status.into(),
        highlights,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandKind {
    Test,
    Stat,
    Other,
}

fn command(line: &str) -> Option<&str> {
    let explicit = line
        .strip_prefix("$ ")
        .or_else(|| line.strip_prefix("❯ "))
        .or_else(|| {
            let (path, cmd) = line.strip_prefix("PS ")?.split_once("> ")?;
            (path.contains('\\') || path.contains(':') || path == "~").then_some(cmd)
        });
    explicit
        .map(str::trim)
        .filter(|cmd| !cmd.is_empty())
        .or_else(|| {
            let bare = line.strip_prefix("> ").unwrap_or(line);
            // npm prints script banners beginning with ">"; only accept known tool commands here.
            (command_kind(bare) != CommandKind::Other).then_some(bare)
        })
}

fn command_kind(cmd: &str) -> CommandKind {
    let lower = cmd.to_ascii_lowercase();
    let words: Vec<_> = lower.split_ascii_whitespace().collect();
    match words.as_slice() {
        ["cargo" | "cargo.exe", "test", ..]
        | ["npm" | "npm.cmd", "test" | "t", ..]
        | ["npm" | "npm.cmd", "run", "test", ..]
        | ["pytest" | "pytest.exe" | "invoke-pester", ..]
        | [
            "python" | "python3" | "python.exe" | "py",
            "-m",
            "pytest",
            ..,
        ]
        | ["npx" | "npx.cmd", "jest" | "vitest" | "playwright", ..] => CommandKind::Test,
        ["git" | "git.exe", "diff", args @ ..]
            if args
                .iter()
                .any(|arg| *arg == "--stat" || arg.starts_with("--stat=")) =>
        {
            CommandKind::Stat
        }
        _ => CommandKind::Other,
    }
}

fn count(value: &str) -> usize {
    value.parse().unwrap_or(usize::MAX)
}

fn test_result<'a>(lines: &[&'a str], test_command: bool) -> (&'static str, Option<&'a str>) {
    let tap = lines.iter().any(|line| {
        line.strip_prefix("# tests ")
            .is_some_and(|n| n.parse::<u64>().is_ok())
    });
    let mut success = None;
    let mut failure = None;
    let mut error = None;
    let mut running = false;
    for &line in lines {
        if private_marker(line) {
            continue;
        }
        let finished = if let Some(summary) = captures(&CARGO, line) {
            Some(&summary[1] == "FAILED")
        } else if let Some(summary) = captures(&PYTEST, line)
            .or_else(|| captures(&JS_TESTS, line))
            .or_else(|| captures(&VITEST, line))
        {
            let counts = &summary[1];
            let mut words = counts
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty());
            let mut failed = false;
            while let (Some(amount), Some(outcome)) = (words.next(), words.next()) {
                failed |= matches!(outcome, "failed" | "error" | "errors") && count(amount) > 0;
            }
            Some(failed)
        } else if let Some(summary) = captures(&PESTER, line) {
            Some(count(&summary[2]) > 0)
        } else if tap {
            line.strip_prefix("# fail ")
                .and_then(|n| n.parse::<u64>().ok())
                .map(|n| n > 0)
        } else {
            None
        };
        match finished {
            Some(true) => failure = Some(line),
            Some(false) => success = Some(line),
            None if test_command => {
                let lower = line.to_ascii_lowercase();
                if lower.starts_with("assertionerror:")
                    || lower.starts_with("error[e")
                    || lower.starts_with("npm err! code ")
                    || lower.starts_with("npm error code ")
                    || lower.starts_with("fullyqualifiederrorid : commandnotfoundexception")
                {
                    error = Some(line);
                }
            }
            None => {}
        }
        running |= RUNNING
            .as_ref()
            .is_some_and(|pattern| pattern.is_match(line));
    }
    if let Some(line) = failure.or(error) {
        ("failed", Some(line))
    } else if let Some(line) = success {
        ("passed", Some(line))
    } else if running {
        ("running", None)
    } else {
        ("idle", None)
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                    chars.next_if(|c| ('@'..='~').contains(c));
                }
                Some(']' | 'P' | '^' | '_' | 'X') => {
                    chars.next();
                    while let Some(c) = chars.next_if(|c| *c != '\x1b') {
                        if matches!(c, '\x07' | '\x18' | '\x1a') {
                            break;
                        }
                    }
                    if chars.peek() == Some(&'\x1b') {
                        let mut end = chars.clone();
                        end.next();
                        if end.next_if_eq(&'\\').is_some() {
                            chars = end;
                        }
                    }
                }
                Some('\r' | '\n' | '\x1b') | None => {}
                _ => {
                    chars.next();
                }
            }
        } else if ch == '\r' {
            if chars.peek() != Some(&'\n') {
                out.push('\n');
            }
        } else if ch != '\0' {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_tools_use_anchored_counts_and_ignore_unrelated_failures() {
        let examples = [
            (
                "$ cargo test --workspace\nrunning 4 tests\nwarning: 1 failed login attempt\n\
              test result: ok. 4 passed; 0 failed; 0 ignored\nDoc-tests new_workspace\n\
              test result: ok. 0 passed; 0 failed",
                "cargo test --workspace",
                "passed",
            ),
            (
                "PS E:\\src> npm test\r\n> fixture@1.0 test\r\n> node --test\r\n\
              ok 1 - the literal word failed is harmless\r\n# tests 7\r\n# pass 7\r\n# fail 0\r\n",
                "npm test",
                "passed",
            ),
            (
                "$ npm test\nTests: 2 failed, 5 passed, 7 total\n",
                "npm test",
                "failed",
            ),
            (
                "PS E:\\src> npm.cmd test\nTests  1 failed | 4 passed (5)\n",
                "npm.cmd test",
                "failed",
            ),
            (
                "PS E:\\src> python -m pytest\n======= 12 failed, 6 passed, 2 skipped in 0.94s =======\n",
                "python -m pytest",
                "failed",
            ),
            (
                "❯ pytest -q\n\x1b[32m========= 9 passed, 2 warnings in 0.17s =========\x1b[0m\n\
              failure analysis is available",
                "pytest -q",
                "passed",
            ),
            (
                "PS E:\\src> Invoke-Pester\r\nTests Passed: 4, Failed: 1, Skipped: 0, NotRun: 0\r\n",
                "Invoke-Pester",
                "failed",
            ),
            ("$ npm test\nnpm error code ENOENT\n", "npm test", "failed"),
            (
                "$ cargo test\ntest result: FAILED. 1 passed; 1 failed\n\
              test result: ok. 2 passed; 0 failed",
                "cargo test",
                "failed",
            ),
            (
                "$ npm test\n1 failed to fetch optional registry metadata\n",
                "npm test",
                "idle",
            ),
        ];
        for (tail, cmd, status) in examples {
            let card = extract_tool_summary(Some(1), tail, &DiffSummary::default(), None);
            assert_eq!(card.last_command.as_deref(), Some(cmd), "{tail:?}");
            assert_eq!(card.test_status, status, "{tail:?}");
            assert!(
                card.highlights
                    .iter()
                    .all(|text| !text.contains("login attempt"))
            );
        }
    }

    #[test]
    fn windows_git_stat_and_private_or_stale_lines() {
        let tail = "$ cargo test\ntest result: FAILED. 0 passed; 2 failed\n\
                    PS E:\\repo> git diff --stat=80\r\nvendor.rs | 7 +++++--\r\n\
                    1 file changed, 5 insertions(+), 2 deletions(-)\r\n";
        let card = extract_tool_summary(None, tail, &DiffSummary::default(), None);
        assert_eq!(card.last_command.as_deref(), Some("git diff --stat=80"));
        assert_eq!(
            (card.files_changed, card.insertions, card.deletions),
            (1, 5, 2)
        );
        assert_eq!(card.test_status, "idle");

        let card = extract_tool_summary(
            None,
            "$ npm test\nTests: 1 failed, 2 total\nPS E:\\repo> Get-Content .env\n\
             Tests Passed: 9, Failed: 0\n",
            &DiffSummary::default(),
            None,
        );
        assert_eq!(card.last_command, None);
        assert_eq!(card.test_status, "idle");
        assert!(card.highlights.is_empty());

        let card = extract_tool_summary(
            None,
            "Unrelated maintenance\n2 files changed, 5 deletions(-)\n",
            &DiffSummary::default(),
            None,
        );
        assert_eq!(card.files_changed, 0);
    }
}
