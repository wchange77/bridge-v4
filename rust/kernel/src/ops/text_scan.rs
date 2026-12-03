use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;

use super::{Result, app_arg};
use crate::py;

static RETIRED_LIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"export const RETIRED = (\[[^\]]*\])").unwrap());
static URL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"["'\x60][^"'\x60]*//"#).unwrap());
static LITERAL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(["'\x60])((?:\\.|(?!\1).)*?)\1"#).unwrap());
static FRAGMENTS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>|\$\{[^}]*\}").unwrap());
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r">([^<>]*[一-鿿][^<>]*)<").unwrap());
static ATTR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:title|aria-label|placeholder|content)="([^"]*[一-鿿][^"]*)""#).unwrap());

fn source_files(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() && entry.file_name() != "node_modules" {
            source_files(&path, files)?;
        } else if path.extension().is_some_and(|x| x == "js") && !kind.is_dir() {
            files.push(path);
        }
    }
    Ok(())
}

fn has_chinese(s: &str) -> bool {
    s.chars().any(|ch| ('一'..='鿿').contains(&ch))
}

struct Row {
    file: String,
    line: usize,
    text: String,
    count: usize,
}

pub(super) fn run(args: &[String]) -> Result<()> {
    let (root, args) = app_arg(args)?;
    if args.iter().any(|a| !matches!(*a, "--md" | "--retired")) {
        return Err("用 bridge ops text-scan [--app DIR] [--md|--retired]".into());
    }
    let retired_check = args.contains(&"--retired");
    let static_dir = root.join("static");
    let text_defs = static_dir.join("core/text.js");
    let read = |path: &Path| std::fs::read_to_string(path).map_err(|e| format!("{}：{e}", path.display()));
    let mut files = Vec::new();
    source_files(&static_dir, &mut files).map_err(|e| e.to_string())?;
    files.sort_unstable();
    files.push(static_dir.join("index.html"));
    let retired = if retired_check {
        let src = read(&text_defs)?;
        match RETIRED_LIST.captures(src.as_str()).map_err(|e| e.to_string())? {
            Some(c) => serde_json::from_str::<Vec<String>>(&c[1]).map_err(|e| e.to_string())?,
            None => vec![],
        }
    } else {
        vec![]
    };
    let mut hits = false;
    let mut rows: Vec<Row> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for path in files {
        if retired_check && path == text_defs {
            continue;
        }
        let file = path.strip_prefix(&root).unwrap().to_string_lossy();
        let html = path.extension().is_some_and(|x| x == "html");
        for (i, line) in py::splitlines(&read(&path)?).into_iter().enumerate() {
            let number = i + 1;
            let code = if !html && !URL_RE.is_match(line).map_err(|e| e.to_string())? {
                line.split_once("//").map_or(line, |(before, _)| before)
            } else {
                line
            };
            if retired_check {
                for word in retired.iter().filter(|w| code.contains(w.as_str())) {
                    println!("{file}:{number}\t{word}");
                    hits = true;
                }
                continue;
            }
            let mut add = |text: &str| {
                if let Some(index) = seen.get(text) {
                    rows[*index].count += 1;
                } else {
                    seen.insert(text.into(), rows.len());
                    rows.push(Row { file: file.to_string(), line: number, text: text.into(), count: 1 });
                }
            };
            if html {
                for cap in TAG_RE.captures_iter(code).chain(ATTR_RE.captures_iter(code)) {
                    let cap = cap.map_err(|e| e.to_string())?;
                    let text = if cap.get(0).unwrap().as_str().starts_with('>') { py::strip(&cap[1]) } else { &cap[1] };
                    add(text);
                }
            } else {
                for cap in LITERAL_RE.captures_iter(code) {
                    let cap = cap.map_err(|e| e.to_string())?;
                    for part in FRAGMENTS_RE.split(&cap[2]) {
                        let part = part.map_err(|e| e.to_string())?.trim_matches(|ch| " ：:·，,（）()\\n".contains(ch));
                        if has_chinese(part) { add(part); }
                    }
                }
            }
        }
    }
    if hits {
        std::process::exit(1);
    }
    if retired_check {
        return Ok(());
    }
    if args.contains(&"--md") {
        let groups: Vec<_> = rows.chunk_by(|a, b| a.file == b.file).collect();
        let count: usize = rows.iter().map(|r| r.count).sum();
        println!("共 {} 条不重复的中文字串（{} 处），{} 个文件。\n", rows.len(), count, groups.len());
        for group in groups {
            println!("### {}（{} 条）\n\n| 行 | 原文 | 字数 | 出现 |\n|---|---|---|---|", group[0].file, group.len());
            for row in group {
                let text = row.text.replace('|', "\\|");
                let more = if text.chars().count() > 160 { "…" } else { "" };
                println!("| {} | {}{} | {} | {} |", row.line, py::cut(&text, 160), more, row.text.chars().count(), row.count);
            }
            println!();
        }
    } else {
        for row in rows {
            let count = if row.count > 1 { format!("\t×{}", row.count) } else { String::new() };
            println!("{}:{}\t{}\t{}{count}", row.file, row.line, row.text.chars().count(), row.text);
        }
    }
    Ok(())
}
