use super::{CardBoard, Kind, MISSING, Run};
use crate::{bundle_handover::secrets, git};
use serde::Serialize;

#[derive(Serialize)]
pub struct HotHandover {
    work_id: String,
    prompt: String,
    omitted_middle: usize,
    canonical_project_key: String,
}

impl CardBoard {
    pub fn hot_handover(&self, work: &str, budget: Option<usize>) -> Result<HotHandover, String> {
        let work = work.trim();
        if !git::is_work_id(work) && (work.len() != 32 || !work.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err("任务卡标识不合法".into());
        }
        handover(self.get(work).ok_or(MISSING)?, budget)
    }
}

fn handover(run: Run, budget: Option<usize>) -> Result<HotHandover, String> {
    let base = run
        .review
        .as_ref()
        .filter(|_| run.kind == Kind::Review)
        .map(|review| review.base_sha.as_str())
        .unwrap_or(&run.base);
    let head = run
        .checked
        .as_ref()
        .map(|c| c.commit.as_str())
        .or_else(|| run.review.as_ref().map(|r| r.head_sha.as_str()))
        .filter(|sha| git::sha(sha))
        .unwrap_or(&run.base);
    if !git::sha(base) || !git::sha(head) || !run.repo.is_absolute() || git::private_path(&run.repo)
    {
        return Err("这张卡缺少可信的项目或提交记录".into());
    }
    let canonical_project_key = run.repo.to_str().ok_or("无法表示本机项目目录")?.to_owned();
    let criteria = run.card.criteria.join(" ");
    let header = [
        run.card.goal.as_str(),
        run.card.prompt.as_str(),
        criteria.as_str(),
    ];
    let records = run
        .progress
        .iter()
        .chain(run.summary.iter())
        .map(|entry| entry.text.as_str());
    for text in header
        .into_iter()
        .chain(records.clone())
        .chain([canonical_project_key.as_str()])
    {
        if secrets::contains_credential(text.as_bytes())
            || git::private_project_marker(text)
            || text.split_whitespace().any(|word| {
                let word = word
                    .trim_matches(|ch| "\"'`=()[]{};,".contains(ch))
                    .replace('\\', "/");
                git::private_path(std::path::Path::new(&word))
            })
            || text
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err("交接记录含敏感内容，已拒绝复制".into());
        }
    }

    let limit = budget.unwrap_or(4000).clamp(512, 8000);
    let mut prompt = format!(
        "继续本机卡 {}。以下是卡内记录，请先核对后继续。\n基线 {}\n已记录提交 {}\n",
        run.card.work_id, base, head,
    );
    for (label, value) in ["目标", "说明", "验收"].into_iter().zip(header) {
        let line = secrets::redact_text(value);
        let room = limit - prompt.chars().count();
        if room > 10 && !line.is_empty() {
            let line: String = line.chars().take(room.min(limit / 6) - 5).collect();
            prompt.push_str(&format!("{label} {line}\n"));
        }
    }
    let mut omitted_middle = records.clone().count();
    let mut tail = Vec::new();
    let mut remaining = limit - prompt.chars().count();
    for text in records.rev() {
        if remaining < 5 {
            break;
        }
        let line: String = secrets::redact_text(text)
            .chars()
            .take((remaining - 4).min(320))
            .collect();
        remaining -= line.chars().count() + 4;
        tail.push(line);
        omitted_middle -= 1;
    }
    for line in tail.iter().rev() {
        prompt.push_str(&format!("记录 {line}\n"));
    }
    #[cfg(windows)]
    let canonical_project_key = {
        let path = canonical_project_key
            .replace('\\', "/")
            .to_ascii_lowercase();
        if let Some(unc) = path.strip_prefix("//?/unc/") {
            format!("//{unc}")
        } else {
            path.strip_prefix("//?/").unwrap_or(&path).to_owned()
        }
    };
    Ok(HotHandover {
        work_id: run.card.work_id,
        prompt,
        omitted_middle,
        canonical_project_key,
    })
}
