//! 舰桥的第六个工具「取知识」：只在这张卡的项目里搜、列、读，都带上工作号让舰艇按卡记账；读过的文档和 Skill 记在卡上。
//! 只开三个入口：search 搜、list 列、read 读。Skill 和收起来的长段落也走 read。

use super::{
    CardBoard, Phase, ToolError, Used, UsedKind, now,
    tools::{clean, refused},
};
use crate::{vessel::Vessel, vessel_client::VesselClient};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

/// 一次回给智能体的正文最多多少字节；长的用 offset 接着读。
const TEXT_LIMIT: usize = 24 * 1024;
/// 卡上最多记多少样读过的知识。
const USED_KEEP: usize = 30;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    op: Op,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    offset: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Op {
    Search,
    List,
    Read,
}

/// read 能读的三样。
#[derive(Debug, PartialEq, Eq)]
enum Target {
    Doc(String),
    Skill { id: String, version: Option<String> },
    Recall(String),
}

impl CardBoard {
    /// 取知识：认出卡以后，只在这张卡的项目里读；读到的文档、Skill 记在卡上。
    pub async fn knowledge(
        &self,
        vessel: &Vessel,
        work: &str,
        token: &str,
        worktree: &Path,
        args: Value,
    ) -> Result<(Value, bool), ToolError> {
        let key = self.recognize(work, token, worktree)?;
        let args: Args = serde_json::from_value(if args.is_null() { json!({}) } else { args })
            .map_err(|_| refused("参数不对：op 填 search、list 或 read"))?;
        let run = self.get(&key).ok_or(ToolError::Unknown)?;
        if !matches!(
            run.phase,
            Phase::Working | Phase::Waiting | Phase::Verifying | Phase::Ready | Phase::Failed
        ) {
            return Err(refused(match run.phase {
                Phase::Starting => "舰桥还在把卡交给 Orca，过一会儿再试",
                Phase::Returning | Phase::Returned | Phase::Merged => "这张卡已经交回了，工具停用",
                Phase::Broken => "这张卡出错了，等机主处理",
                _ => "这张卡现在不能取知识",
            }));
        }
        let project = run.card.project_id;
        let session = vessel.authorized_session(&project).map_err(|error| {
            if error.contains("尚未配置") {
                refused("舰桥没连上舰艇，取不了知识")
            } else {
                ToolError::Refused(error)
            }
        })?;
        let (reply, used) = fetch(&session.client, &project, work, args)
            .await
            .map_err(ToolError::Refused)?;
        if self.recognize(work, token, worktree)? != key || !vessel.still(&session) {
            return Err(ToolError::Unknown);
        }
        let Some(used) = used else {
            return Ok((reply, false));
        };
        // 读到了就给它；记账赶上车道正忙就不记，不挡这次读。
        if let Ok(_lane) = self.lane_wait(&key).await
            && let Some(mut run) = self.get(&key)
        {
            record(&mut run.used, used);
            return Ok((reply, self.store(&run).is_ok()));
        }
        Ok((reply, false))
    }
}

/// 同一样只记一次，新的在后，最多 30 样。
fn record(used: &mut Vec<Used>, item: Used) {
    used.retain(|old| !(old.kind == item.kind && old.path == item.path));
    used.push(item);
    if used.len() > USED_KEEP {
        used.remove(0);
    }
}

/// 不经卡的那一半：去舰艇取，拼成给智能体看的话。读到的文档或 Skill 一并返回，记到卡上。
async fn fetch(
    client: &VesselClient,
    project: &str,
    work: &str,
    args: Args,
) -> Result<(Value, Option<Used>), String> {
    match args.op {
        Op::Search => {
            let query = args
                .query
                .as_deref()
                .and_then(|query| clean(query, 200, false))
                .ok_or("search 要填 query，一句话，200 字以内")?;
            let found = client.knowledge_search(project, &query, work).await?;
            Ok((search_text(&query, &found), None))
        }
        Op::List => {
            let (_, docs) = client
                .knowledge_resource(&format!("vessel://kb-docs/{project}"), work)
                .await?;
            let skills = client
                .knowledge_resource(&format!("vessel://skills/{project}/skills.lock"), work)
                .await
                .map(|(_, text)| text)
                .unwrap_or_default();
            Ok((list_text(&parse(&docs), &parse(&skills)), None))
        }
        Op::Read => {
            let path = args
                .path
                .as_deref()
                .ok_or("read 要填 path：文档路径、skills/<名字> 或 recall:<编号>")?;
            match target(path).ok_or("path 不对：写 list 或 search 里给出的路径")? {
                Target::Doc(path) => {
                    let (_, text) = client
                        .knowledge_resource(&format!("vessel://kb/{project}/{path}"), work)
                        .await?;
                    let page = parse(&text);
                    let title = page["sections"][0]["trail"][0]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let reply = slice(&page_text(&path, &page), args.offset);
                    Ok((reply, Some(Used { kind: UsedKind::Doc, path, title, at: now() })))
                }
                Target::Skill { id, version } => {
                    let (_, lock) = client
                        .knowledge_resource(&format!("vessel://skills/{project}/skills.lock"), work)
                        .await?;
                    let lock = parse(&lock);
                    let entry = pick_skill(&lock, &id, version.as_deref())
                        .ok_or("没有这个 Skill：用 list 看有哪些")?;
                    let version = entry["version"].as_str().unwrap_or_default().to_owned();
                    let (_, markdown) = client
                        .knowledge_resource(&format!("vessel://skills/{project}/{id}/{version}"), work)
                        .await?;
                    if entry["sha256"].as_str() != Some(sha256(&markdown).as_str()) {
                        return Err("Skill 的正文和登记的摘要对不上，不给".into());
                    }
                    let path = format!("skills/{id}@{version}");
                    let reply = slice(&markdown, args.offset);
                    Ok((reply, Some(Used { kind: UsedKind::Skill, path, title: id, at: now() })))
                }
                Target::Recall(id) => {
                    let part = client.knowledge_recall(project, &id, args.offset, work).await?;
                    Ok((recall_text(&id, &part), None))
                }
            }
        }
    }
}

/// path 的三种写法：文档路径、`skills/<名字>[@<版本>]`、`recall:<编号>`。别的一律不认。
fn target(path: &str) -> Option<Target> {
    let path = path.trim();
    if path.is_empty()
        || path.len() > 300
        || path.starts_with('/')
        || path.chars().any(|ch| ch == '\\' || ch.is_control())
    {
        return None;
    }
    if let Some(id) = path.strip_prefix("recall:") {
        return slug(id).then(|| Target::Recall(id.to_owned()));
    }
    if let Some(rest) = path.strip_prefix("skills/") {
        let (id, version) = match rest.split_once('@') {
            Some((id, version)) => (id, Some(version)),
            None => (rest, None),
        };
        return (slug(id) && version.is_none_or(slug)).then(|| Target::Skill {
            id: id.to_owned(),
            version: version.map(str::to_owned),
        });
    }
    path.split('/')
        .all(|part| !part.is_empty() && !part.starts_with('.'))
        .then(|| Target::Doc(path.to_owned()))
}

fn slug(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 80
        && !text.starts_with('.')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn sha256(text: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, text.as_bytes()))
}

/// 没指定版本就用清单里最后一个（清单按版本排好）。
fn pick_skill<'a>(lock: &'a Value, id: &str, version: Option<&str>) -> Option<&'a Value> {
    lock["skills"].as_array()?.iter().rfind(|entry| {
        entry["id"] == id && version.is_none_or(|version| entry["version"] == version)
    })
}

fn short(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    text.chars().take(limit).collect::<String>() + "…"
}

fn trail(section: &Value) -> String {
    section["trail"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" › ")
        })
        .unwrap_or_default()
}

fn search_text(query: &str, found: &Value) -> Value {
    let hits = found["hits"].as_array().cloned().unwrap_or_default();
    if hits.is_empty() {
        return json!({
            "text": format!("知识库里没找到「{query}」。换个说法，或用 list 看有哪些文档。"),
            "hits": [],
        });
    }
    let mut text = format!("在知识库里找到 {} 段，越靠前越相关：\n", hits.len());
    for (index, hit) in hits.iter().enumerate() {
        let path = hit["path"].as_str().unwrap_or_default();
        let heading = trail(hit);
        let place = if heading.is_empty() { path.to_owned() } else { format!("{path} › {heading}") };
        text.push_str(&format!(
            "{}. {place}\n   {}\n",
            index + 1,
            short(hit["excerpt"].as_str().unwrap_or_default(), 400).replace('\n', "\n   ")
        ));
        if let Some(id) = hit["recall_id"].as_str() {
            text.push_str(&format!("   （这一段较长，read recall:{id} 读全文）\n"));
        }
    }
    text.push_str("读整篇用 read，path 填上面的路径。");
    json!({ "text": text, "hits": hits })
}

fn list_text(docs: &Value, lock: &Value) -> Value {
    let documents = docs["documents"].as_array().cloned().unwrap_or_default();
    let skills = lock["skills"].as_array().cloned().unwrap_or_default();
    if documents.is_empty() && skills.is_empty() {
        return json!({
            "text": "这个项目的知识库还是空的：仓库默认分支的 docs/knowledge 里放 Markdown，合并后这里就有。",
            "documents": [],
            "skills": [],
        });
    }
    let mut text = format!("知识库文档（{} 篇）：\n", documents.len());
    for doc in &documents {
        let title = doc["title"].as_str().unwrap_or_default();
        let path = doc["path"].as_str().unwrap_or_default();
        let sections = doc["sections"].as_u64().unwrap_or(0);
        if title.is_empty() {
            text.push_str(&format!("- {path}（{sections} 段）\n"));
        } else {
            text.push_str(&format!("- {path} · {title}（{sections} 段）\n"));
        }
    }
    if docs["truncated"] == true {
        text.push_str("（只列了前 500 篇，别的用 search 找）\n");
    }
    text.push_str(&format!("Skill（{} 个）：\n", skills.len()));
    for skill in &skills {
        text.push_str(&format!(
            "- skills/{}@{}\n",
            skill["id"].as_str().unwrap_or_default(),
            skill["version"].as_str().unwrap_or_default()
        ));
    }
    text.push_str("读用 read，path 填上面的路径。");
    json!({ "text": text, "documents": documents, "skills": skills })
}

fn page_text(path: &str, page: &Value) -> String {
    let mut text = format!("{path}\n");
    for section in page["sections"].as_array().into_iter().flatten() {
        let heading = trail(section);
        if !heading.is_empty() {
            text.push_str(&format!("\n## {heading}\n"));
        }
        text.push_str(section["excerpt"].as_str().unwrap_or_default());
        text.push('\n');
        if let Some(id) = section["recall_id"].as_str() {
            text.push_str(&format!("（这一段较长，上面是摘要：read recall:{id} 读全文）\n"));
        }
    }
    let withheld = page["withheld"].as_u64().unwrap_or(0);
    if withheld > 0 {
        text.push_str(&format!("\n（有 {withheld} 段带私密内容，舰艇没给。）\n"));
    }
    text
}

fn recall_text(id: &str, part: &Value) -> Value {
    let mut text = part["content"].as_str().unwrap_or_default().to_owned();
    if let Some(next) = part["next_offset"].as_u64() {
        text.push_str(&format!("\n\n（没读完：read recall:{id}，offset={next} 接着读）"));
    }
    json!({ "text": text })
}

/// 从 offset 起最多给 24 KB，断在字符边界上；后面还有就说怎么接着读。
fn slice(text: &str, offset: usize) -> Value {
    if offset >= text.len() {
        return json!({ "text": "（已经读完了）", "total": text.len() });
    }
    let mut start = offset;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (start + TEXT_LIMIT).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut part = text[start..end].to_owned();
    if end < text.len() {
        part.push_str(&format!("\n\n（没写完：同样的 path，offset={end} 接着读）"));
    }
    json!({ "text": part, "offset": start, "total": text.len() })
}

#[cfg(test)]
mod tests;
