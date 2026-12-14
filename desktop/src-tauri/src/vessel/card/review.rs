//! 第 4 步「给别人的卡」在舰桥这头（用户 12-04 定）：
//! - 审查：出给别人的卡是标准档，出卡人审一次。舰桥在交回的提交上起一棵只读的工作树，
//!   让你的智能体审一遍、写报告；你看过点「通过」或「要改」，报告进卡的讨论。
//! - 接卡人这头：审查要改，卡退回来，「让它接着改」把意见送给它；审查过了、你又能合并，接着合；
//!   别人合了，卡记「已合并」。
//! - 智能体报的进展、交的说明进卡的讨论。舰艇不收的留在本机。

use super::{
    CardBoard, CardView, Kind, MISSING, Phase, Review, Run, Step, Verdict, now, view,
};
use crate::{
    bundle_handover::secrets::contains_credential,
    desk::Desk,
    git, orca,
    vessel::{Team, Vessel, fetch_base},
    vessel_client::{self as wire, Posted},
};

use serde::{Deserialize, Serialize};

const SOURCE_LIMIT: usize = 48 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct SourcePin {
    base_sha: String,
    head_sha: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reproduction {
    Reproduced,
    NotReproduced,
    Blocked,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct ReviewEvidence {
    pin: SourcePin,
    reproduction: Reproduction,
}

enum ReportSource<'a> {
    Agent { brief: bool, note: Option<&'a str> },
    Manual { head: &'a str, statement: &'a str },
}

impl Review {
    fn pin(&self) -> SourcePin {
        SourcePin { base_sha: self.base_sha.clone(), head_sha: self.head_sha.clone() }
    }

    fn check_head(&self, locked: &str, claimed: &str) -> Result<(), String> {
        if !git::sha(&self.base_sha) || !git::sha(&self.head_sha)
            || self.base_sha == self.head_sha || self.head_sha != locked || self.head_sha != claimed
        {
            return Err("审查提交或基线已变化，请重新取卡审查".into());
        }
        Ok(())
    }

    pub(super) fn record_evidence(
        &mut self, locked: &str, head: &str, reproduction: Reproduction, text: &str, at: i64,
    ) -> Result<(), String> {
        self.check_head(locked, head)?;
        let pin = self.pin();
        if reproduction != Reproduction::Blocked && self.source_read.as_ref() != Some(&pin) {
            return Err("请先用 review_read_source 读取锁定提交的改动".into());
        }
        let verdict = verdict_of(text);
        if verdict == Verdict::Pass && reproduction != Reproduction::NotReproduced {
            return Err("已复现或受阻的审查不能交通过".into());
        }
        self.evidence = Some(ReviewEvidence { pin, reproduction });
        self.text = text.to_owned();
        self.verdict = Some(verdict);
        self.at = at;
        self.refused = false;
        Ok(())
    }

    fn check_report(&self, locked: &str, verdict: Verdict) -> Result<(), String> {
        let evidence = self.evidence.as_ref().ok_or("尚未提交绑定 SHA 的审查报告")?;
        self.check_head(locked, &evidence.pin.head_sha)?;
        if evidence.pin != self.pin() || self.text.is_empty() {
            return Err("审查报告对应的源码已变化，请重审".into());
        }
        if verdict == Verdict::Pass
            && (self.source_read.as_ref() != Some(&evidence.pin)
                || evidence.reproduction != Reproduction::NotReproduced
                || self.verdict != Some(Verdict::Pass))
        {
            return Err("通过须读取同一提交的源码，并提交未复现且建议通过的报告".into());
        }
        Ok(())
    }
}

pub(super) async fn read_source(run: &mut Run, head: &str) -> Result<String, String> {
    let review = run.review.as_mut().ok_or("这不是审查卡")?;
    review.check_head(&run.base, head)?;
    let repo = git::project_root(&run.repo).await?;
    if repo != run.repo || !git::ancestor(&repo, &review.base_sha, head).await {
        return Err("找不到锁定提交与基线的完整祖先链".into());
    }
    let common = ["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--no-relative"];
    let mut args = common.to_vec();
    args.extend(["--raw", "-z", review.base_sha.as_str(), head, "--"]);
    let raw = git::git_text(&repo, &args, SOURCE_LIMIT).await?;
    let mut records = raw.split_terminator('\0');
    let mut count = 0;
    while let Some(header) = records.next() {
        let path = records.next().ok_or("改动路径记录不完整")?;
        let mut modes = header.strip_prefix(':').unwrap_or("").split_whitespace();
        if !(0..2).all(|_| matches!(modes.next(), Some("000000" | "100644" | "100755")))
            || !git::scope(path) || wire::private_marker(path) || path.contains(char::REPLACEMENT_CHARACTER)
        {
            return Err("审查改动包含私有路径或非普通文件".into());
        }
        count += 1;
    }
    let mut args = common.to_vec();
    // Git's default binary patch summary includes paths; --full-index retains both blob IDs.
    args.extend(["--patch", "--full-index", "--no-color", "--src-prefix=a/", "--dst-prefix=b/",
        review.base_sha.as_str(), head, "--"]);
    let diff = git::git_text(&repo, &args, SOURCE_LIMIT).await?;
    if count == 0 || diff.is_empty() || diff.contains(['\0', char::REPLACEMENT_CHARACTER])
        || contains_credential(diff.as_bytes())
        || git::private_project_marker(&diff)
    {
        return Err("源码为空、含非文本改动或疑似含敏感内容，无法提供审查".into());
    }
    review.source_read = Some(review.pin());
    Ok(diff)
}

impl CardBoard {
    /// 审别人交回的卡：在交回的提交上起一棵工作树，让你的智能体只读地审一遍，写好报告等你定。
    pub async fn start_review(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        project: &str,
        work: &str,
        agent: &str,
        scope: &str,
    ) -> Result<CardView, String> {
        if !orca::CARD_AGENTS.contains(&agent) {
            return Err("Orca 里不能起这个智能体".into());
        }
        let session = vessel.live_project(project, scope)?;
        let team = vessel.team(project).ok_or("还没取到这个项目的卡，稍后再试")?;
        let card = team
            .board
            .iter()
            .find(|card| card.help.work_id == work)
            .ok_or("看板上没有这张卡")?
            .help
            .clone();
        let task = team
            .tasks
            .iter()
            .find(|task| task.work_id == work)
            .ok_or("任务板上没有这张卡")?
            .clone();
        if !task.reviewers.contains(&session.member) {
            return Err("你不是这张卡的审查人".into());
        }
        if !task.commit || !task.test {
            return Err("它还没交回，交回了再审".into());
        }
        if !git::sha(&task.base_sha) || !git::sha(&task.head_sha) || task.base_sha == task.head_sha {
            return Err("这张卡缺少可审查的锁定基线或交回 SHA".into());
        }
        if task
            .reviews
            .get(&session.member)
            .is_some_and(|review| review.head_sha == task.head_sha)
        {
            return Err("这次交回你已经审过了".into());
        }
        let path = session
            .projects
            .get(project)
            .filter(|(repo, _)| *repo == card.repo)
            .and_then(|(_, path)| path.clone())
            .ok_or("请先在「舰艇已连接」设置中为该项目填写本机 Git 仓库目录")?;
        let _starting = self.lane(&format!("start:{project}:{work}"))?;
        let previous = self.owned(project, work);
        let _old = previous.as_ref().map(|run| self.lane(run.key())).transpose()?;
        if let Some(run) = previous {
            let same = run.review.as_ref().is_some_and(|review| review.head_sha == task.head_sha);
            match run.kind {
                Kind::Work => return Err("这张卡在本机是你在做的，不能自己审".into()),
                Kind::Review if same && run.phase != Phase::Broken => return Ok(view(&run)),
                Kind::Review => {}
            }
        }
        self.refuse_when_spent(agent)?;
        desk.orca.card_ready(desk.state_dir(), agent).await?;
        let repo = git::project_root(&path).await?;
        let head = fetch_base(&repo, &card.branch).await?;
        if head != task.head_sha {
            return Err("舰艇上的交回分支和任务板对不上，稍后再试".into());
        }
        let at = now();
        let id = self.new_run_id(&card)?;
        let _lane = self.lane(&id)?;
        let run = Run {
            execution: super::Execution::default(),
            scope: session.launch_binding.clone(),
            run_id: id,
            card,
            repo,
            base: task.head_sha.clone(),
            agent: agent.to_owned(),
            launch_key: None,
            // 审查不是接卡：不用向舰艇报启动。
            launched: true,
            worktree: None,
            worktree_id: None,
            session: None,
            terminal: None,
            phase: Phase::Starting,
            checked: None,
            step: None,
            said: None,
            progress: Vec::new(),
            outbox: Vec::new(),
            summary: None,
            asks: Vec::new(),
            used: Vec::new(),
            note: None,
            misses: 0,
            tries: 0,
            retry_at: 0,
            updated_at: at,
            seen_at: at,
            resume: false,
            approval: None,
            include_merge: false,
            merge_approval: None,
            receipt: false,
            quota: None,
            kind: Kind::Review,
            review: Some(Review {
                reviewer: session.member.clone(),
                head_sha: task.head_sha.clone(),
                base_sha: task.base_sha.clone(),
                verdict: None,
                text: String::new(),
                at,
                sent: false,
                refused: false,
                source_read: None,
                evidence: None,
            }),
            awaiting: None,
        };
        // 同一项目进入下一轮审查，store 在新记录落盘后撤销旧工具。
        self.store(&run)?;
        let run = self.launch(vessel, desk, &session, run).await?;
        Ok(view(&run))
    }

    /// 交审查：你定通过还是要改。报告原样进卡的讨论；舰艇不收这份报告时，可以只交结论。
    /// `note` 是你点「要改」时补的一句，放在报告最前面。
    pub async fn submit_review(
        &self,
        vessel: &Vessel,
        work: &str,
        verdict: Verdict,
        brief: bool,
        note: Option<&str>,
    ) -> Result<CardView, String> {
        self.send_review(vessel, work, verdict, ReportSource::Agent { brief, note }).await
    }

    pub async fn submit_manual_review_pass(
        &self, vessel: &Vessel, work: &str, head: &str, statement: &str,
    ) -> Result<CardView, String> {
        self.send_review(vessel, work, Verdict::Pass, ReportSource::Manual { head, statement }).await
    }

    async fn send_review(
        &self, vessel: &Vessel, work: &str, verdict: Verdict, source: ReportSource<'_>,
    ) -> Result<CardView, String> {
        let _lane = self.lane(work)?;
        let mut run = self.get(work).ok_or(MISSING)?;
        let mut review = run
            .review
            .clone()
            .filter(|_| run.kind == Kind::Review)
            .ok_or("这不是审查卡")?;
        if review.sent || !matches!(run.phase, Phase::Ready | Phase::Waiting) {
            return Err("这张审查现在不能交".into());
        }
        let manual = matches!(source, ReportSource::Manual { .. });
        let report = match source {
            ReportSource::Agent { brief, note } => {
                review.check_report(&run.base, verdict)?;
                report_text(&review, verdict, brief, note)
            }
            ReportSource::Manual { head, statement } => {
                review.check_head(&run.base, head)?;
                let statement = statement.trim();
                if statement.is_empty() || statement.chars().count() > NOTE_LIMIT
                    || statement.chars().any(char::is_control)
                    || contains_credential(statement.as_bytes())
                {
                    return Err("请填写 200 字以内且可共享的人工核验依据".into());
                }
                format!("人工核验：{statement}\n审查提交：{head}\n结论：通过")
            }
        };
        let session = vessel.authorized_session(&run.card.project_id)?;
        if session.member != review.reviewer {
            return Err("当前舰艇成员与锁定审查人不一致".into());
        }
        match session
            .client
            .review_card(&run.card.project_id, &run.card.work_id, &review.head_sha, verdict.wire(), &report)
            .await
        {
            Ok(()) => {
                if manual {
                    review.text = report;
                    review.source_read = None;
                    review.evidence = None;
                    review.at = now();
                }
                review.verdict = Some(verdict);
                review.sent = true;
                review.refused = false;
                run.review = Some(review);
                run.phase = Phase::Returned;
                run.note = Some(format!("审查交了：{}", verdict.word()));
                run.updated_at = now();
                run.seen_at = run.updated_at;
                self.store(&run)?;
                vessel.refresh_team_soon(&run.card.project_id);
                Ok(view(&run))
            }
            Err(Posted::Refused(error)) => {
                review.refused = true;
                run.review = Some(review);
                run.note = Some(format!("舰艇没收这份报告：{error}"));
                run.updated_at = now();
                self.store(&run)?;
                Err(error)
            }
            Err(Posted::Failed(error)) => Err(error),
        }
    }

    /// 交回以后看舰艇的任务板：别人合了的记「已合并」；审查要改的退回来，等你让它接着改；
    /// 审查过了、你又能合并的，接着合。返回界面要不要刷新。
    pub fn sync_team(&self, vessel: &Vessel) -> bool {
        let Some(me) = vessel.member() else { return false };
        let returned: Vec<(String, String)> = self
            .runs
            .lock()
            .values()
            .filter(|run| run.kind == Kind::Work && run.phase == Phase::Returned && !run.execution.paused)
            .map(|run| (run.card.project_id.clone(), run.key().to_owned()))
            .collect();
        let mut changed = false;
        for (project, work) in returned {
            let Some(team) = vessel.team(&project) else { continue };
            let Ok(_lane) = self.lane(&work) else { continue };
            let Some(mut run) = self.get(&work) else { continue };
            if settle(&mut run, &team, &me) {
                if self.store(&run).is_ok() {
                    if run.phase == Phase::Failed {
                        self.arm(&run);
                    }
                    changed = true;
                }
            }
        }
        changed
    }
}

/// 交回了的卡对着任务板走一步：合了记「已合并」；审查要改退回来；审查过了、你能合就接着合。
/// 任务板上还不是这次交回的提交就不动，等下一次取到。返回动没动。
pub(super) fn settle(run: &mut Run, team: &Team, me: &str) -> bool {
    if run.kind != Kind::Work || run.phase != Phase::Returned {
        return false;
    }
    let work = run.card.work_id.clone();
    let Some(task) = team.tasks.iter().find(|task| task.work_id == work) else { return false };
    let head = run.checked.as_ref().map(|checked| checked.commit.clone()).unwrap_or_default();
    if head.is_empty() || task.head_sha != head {
        return false;
    }
    let failed = task
        .reviews
        .iter()
        .find(|(_, review)| review.head_sha == head && review.verdict == "fail");
    if task.merged {
        if let Some(pin) = &run.approval && (pin.base_sha != task.base_sha || pin.command_sha256 != task.command_sha256
            || pin.output_sha256 != task.output_sha256 || !task.commit || !task.test) { return false; }
        run.phase = Phase::Merged;
        run.step = None;
        run.awaiting = None;
        run.note = None;
    } else if let Some((reviewer, _)) = failed {
        let text = team
            .board
            .iter()
            .find(|card| card.help.work_id == work)
            .and_then(|card| card.review.clone())
            .filter(|review| review.head_sha == head && review.verdict == "fail" && review.reviewer == *reviewer)
            .map_or_else(|| "（没取到审查报告，去舰艇上卡的讨论里看）".to_owned(), |review| review.text);
        run.review = Some(Review {
            reviewer: reviewer.clone(),
            head_sha: head,
            base_sha: task.base_sha.clone(),
            verdict: Some(Verdict::Fail),
            text,
            at: now(),
            sent: false,
            refused: false,
            source_read: None,
            evidence: None,
        });
        run.phase = Phase::Failed;
        run.step = None;
        run.awaiting = None;
        run.note = Some(format!("{reviewer} 审查要改"));
    } else if task.ready
        && match run.step {
            // 审查过了：接着交回帮忙卡（谁都要交）；接着合并（你能合才合）。
            Some(Step::Return) => true,
            Some(Step::Merge) => task.can_merge.iter().any(|member| member == me),
            _ => false,
        }
    {
        run.phase = Phase::Returning;
        run.retry_at = 0;
        run.tries = 0;
        run.awaiting = None;
        run.note = None;
    } else {
        return false;
    }
    run.updated_at = now();
    true
}

/// 这一档要审查、还没审过（或审了要改）：交回停在这里等。
pub(super) fn waits(task: &wire::BoardTask) -> bool {
    !matches!(task.tier.as_str(), "" | "light") && !task.ready && !task.merged
}

/// 审查卡交给智能体的话：只读地审一遍别人交回的改动，交一份报告。
pub(super) fn review_prompt(run: &Run) -> String {
    let card = &run.card;
    let (base, head) = run
        .review
        .as_ref()
        .map_or(("", run.base.as_str()), |review| (review.base_sha.as_str(), review.head_sha.as_str()));
    let mut text = format!(
        "审查任务：{} 交回了一张卡，请你审一遍。\n卡的目标：{}\n",
        card.to_member, card.goal
    );
    if card.prompt.trim() != card.goal.trim() {
        text.push_str(&format!("卡的说明：{}\n", card.prompt));
    }
    text.push_str(&format!(
        "验收命令：{}\n交回的提交：{head}\n锁定的基线：{base}\n",
        card.criteria.join(" ")
    ));
    text.push_str(&format!(
        "做法：\n- 只读：用 review_read_source（head_sha={head}）读锁定源码，再沿调用方看上下文；不要改文件、提交或推送。\n\
         - 尝试推翻你自己的初步结论。选一个最可能失败的边界，写清预期、验证步骤与实测结果。\n\
         - 用 submit_evidence 交 summary、head_sha={head} 和 reproduction（reproduced 已复现、not_reproduced 未复现、blocked 受阻）。\n\
         - 报告写清路径和行号、反例及观测。受阻说明原因；最后一行写「结论：通过」或「结论：要改」，交完停下。\n"
    ));
    text.push_str(
        "舰桥的工具（MCP 服务 bridge）：card_get 看卡；knowledge 查这个项目的文档和 Skill；ask_owner 问机主；submit_evidence 交审查报告。\n",
    );
    text
}

/// 审查报告最后一行的结论：写了「通过」（不是「不通过」）算通过；「要改」「需修改」或读不清都算要改。
pub(super) fn verdict_of(report: &str) -> Verdict {
    let last = report.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default();
    let lower = last.to_lowercase();
    let refused = ["不通过", "没通过", "未通过", "要改", "需修改", "需要修改", "fail"].iter().any(|word| lower.contains(word));
    let passed = last.contains("通过") || lower.ends_with("pass") || lower.contains("verdict: pass");
    if passed && !refused { Verdict::Pass } else { Verdict::Fail }
}

/// 审查要改时，替你发给它的话。
pub(super) fn rework_message(run: &Run, review: &Review) -> String {
    format!(
        "{} 审查要改。审查意见：\n{}\n请按意见改，改完提交（git commit）后停下。验收命令：`{}`。",
        review.reviewer,
        clip(&review.text, 6000),
        run.card.criteria.join(" ")
    )
}

/// 审查卡上它停了没交报告时，替你发给它的话。
pub(super) const REVIEW_NUDGE: &str =
    "先用 review_read_source 读取锁定 SHA，再用 submit_evidence 交同一 head_sha、reproduction 和审查报告。不要改文件或提交。";

/// 从头截到 `limit` 字节以内，断在字符边界上。
fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    if limit < 3 {
        let mut end = limit;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_owned();
    }
    let mut end = limit.saturating_sub(3);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// 你补的一句最多几个字。
const NOTE_LIMIT: usize = 200;

/// 交给舰艇的审查报告。你补的一句放在最前面（第 4 步真机：审查智能体写了「未发现问题」而你点「要改」，
/// 接卡人的智能体只好再问一轮改哪里）：它先看到这一句，你的「出给别人」那行也写这一句。
/// 智能体的建议和你定的不一样，末尾注一句。舰艇不收报告时只交结论，你补的那句照样带上。
fn report_text(review: &Review, verdict: Verdict, brief: bool, note: Option<&str>) -> String {
    let said = note
        .map(|note| note.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|line| line.chars().filter(|ch| !ch.is_control()).take(NOTE_LIMIT).collect::<String>())
        .filter(|line| !line.is_empty())
        .map(|line| format!("审查人说：{line}\n\n"))
        .unwrap_or_default();
    let reproduction = review.evidence.as_ref().map(|evidence| match evidence.reproduction {
        Reproduction::Reproduced => "复现：已复现\n",
        Reproduction::NotReproduced => "复现：未复现\n",
        Reproduction::Blocked => "复现：受阻\n",
    }).unwrap_or("");
    if brief {
        return format!("{said}{reproduction}结论：{}（审查报告留在 {} 本机）", verdict.word(), review.reviewer);
    }
    let mut text = said + reproduction + &review.text;
    if let Some(suggested) = review.verdict.filter(|suggested| *suggested != verdict) {
        text.push_str(&format!("\n\n（智能体建议{}，审查人定的是{}）", suggested.word(), verdict.word()));
    }
    clip(&text, wire::REPORT_LIMIT)
}

/// 请求号里用的短摘要：同一秒报的两句话也分得开。
pub(super) fn short_hash(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_line_decides_and_unclear_means_rework() {
        assert_eq!(verdict_of("看了 diff。\n没问题。\n结论：通过\n"), Verdict::Pass);
        assert_eq!(verdict_of("结论：要改"), Verdict::Fail);
        assert_eq!(verdict_of("结论：不通过"), Verdict::Fail);
        assert_eq!(verdict_of("Verdict: pass"), Verdict::Pass);
        assert_eq!(verdict_of("Looks fine overall"), Verdict::Fail);
        assert_eq!(verdict_of(""), Verdict::Fail);
        // 只认最后一行：前面说过「通过」不算。
        assert_eq!(verdict_of("测试通过了\n但是改坏了导出\n结论：需修改"), Verdict::Fail);
    }

    #[test]
    fn your_note_leads_the_report_and_overrides_are_noted_at_the_end() {
        let review = Review {
            reviewer: "owner".into(),
            head_sha: "1".repeat(40),
            base_sha: "0".repeat(40),
            verdict: Some(Verdict::Pass),
            text: "看了 diff，未发现问题。\n结论：通过".into(),
            at: 1,
            sent: false,
            refused: false,
            source_read: None,
            evidence: None,
        };
        // 照它的建议交：报告原样。
        assert_eq!(report_text(&review, Verdict::Pass, false, None), review.text);
        // 它说通过、你点要改，还补了一句：这句在最前面，压成一行；末尾注明建议和你定的不一样。
        let said = report_text(&review, Verdict::Fail, false, Some("  空字符串的情况\n单独写一条测试 "));
        assert_eq!(
            said,
            "审查人说：空字符串的情况 单独写一条测试\n\n看了 diff，未发现问题。\n结论：通过\n\n（智能体建议通过，审查人定的是要改）"
        );
        // 空的一句当没写；太长的截到 200 个字。
        assert_eq!(report_text(&review, Verdict::Fail, false, Some(" \t")), report_text(&review, Verdict::Fail, false, None));
        let long = report_text(&review, Verdict::Fail, false, Some(&"改".repeat(300)));
        assert!(long.starts_with(&format!("审查人说：{}\n\n", "改".repeat(200))));
        // 舰艇不收报告时只交结论，你补的那句照样带上。
        assert_eq!(
            report_text(&review, Verdict::Fail, true, Some("空字符串单独测")),
            "审查人说：空字符串单独测\n\n结论：要改（审查报告留在 owner 本机）"
        );
    }

    #[test]
    fn clips_on_char_boundaries_and_hashes_tell_notes_apart() {
        assert_eq!(clip("短", 10), "短");
        let long = "审".repeat(100);
        let cut = clip(&long, 50);
        assert!(cut.len() <= 50 && cut.ends_with('…'));
        // 中英文混排在每个字节上限都不应 panic：比如 "a审bc" (6 字节) limit=5 时，旧版 end=5 后减 3 落在「审」中间。
        let mixed = "a审bc中文d!e";
        assert_eq!(clip("a审bc", 5), "a…");
        assert_eq!(clip(mixed, 0), "");
        assert_eq!(clip(mixed, 1), "a");
        assert_eq!(clip(mixed, 2), "a");
        assert_eq!(clip(mixed, 3), "…");
        for limit in 0..=mixed.len() + 2 {
            let out = clip(mixed, limit);
            assert!(out.len() <= limit, "limit={limit}, out={out:?}");
            if limit >= 3 && mixed.len() > limit {
                assert!(out.ends_with('…'), "limit={limit}, out={out:?}");
            }
        }
        assert_ne!(short_hash("加了 Esc"), short_hash("加了 Tab"));
        assert_eq!(short_hash("x").len(), 8);
    }
}
