//! 第 4 步「给别人的卡」在舰桥这头（用户 12-04 定）：
//! - 审查：出给别人的卡是标准档，出卡人审一次。舰桥在交回的提交上起一棵只读的工作树，
//!   让你的智能体审一遍、写报告；你看过点「通过」或「要改」，报告进卡的讨论。
//! - 接卡人这头：审查要改，卡退回来，「让它接着改」把意见送给它；审查过了、你又能合并，接着合；
//!   别人合了，卡记「已合并」。
//! - 智能体报的进展、交的说明进卡的讨论。舰艇不收的留在本机。

use super::{
    CardBoard, CardView, Kind, MISSING, Phase, Review, Run, Share, Step, Verdict, now, view,
};
use crate::{
    desk::Desk,
    git, orca,
    vessel::{Team, Vessel, fetch_base},
    vessel_client::{self as wire, Posted},
};

impl CardBoard {
    /// 审别人交回的卡：在交回的提交上起一棵工作树，让你的智能体只读地审一遍，写好报告等你定。
    pub async fn start_review(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        project: &str,
        work: &str,
        agent: &str,
    ) -> Result<CardView, String> {
        if !orca::CARD_AGENTS.contains(&agent) {
            return Err("Orca 里不能起这个智能体".into());
        }
        let session = vessel.authorized_session(project)?;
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
        if task.head_sha.is_empty() || !task.commit || !task.test {
            return Err("它还没交回，交回了再审".into());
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
        let _lane = self.lane(work)?;
        if let Some(run) = self.get(work) {
            let same = run.review.as_ref().is_some_and(|review| review.head_sha == task.head_sha);
            match run.kind {
                Kind::Work => return Err("这张卡在本机是你在做的，不能自己审".into()),
                Kind::Review if same && run.phase != Phase::Broken => return Ok(view(&run)),
                Kind::Review => {}
            }
        }
        self.refuse_when_spent(agent)?;
        let repo = git::project_root(&path).await?;
        let head = fetch_base(&repo, &card.branch).await?;
        if head != task.head_sha {
            return Err("舰艇上的交回分支和任务板对不上，稍后再试".into());
        }
        let at = now();
        let run = Run {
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
            }),
            awaiting: None,
        };
        // 上一轮的审查卡被这一轮替掉：先撤销旧令牌，再把它的工作树另记下来等清理。
        if let Some(old) = self.get(work).filter(|old| old.kind == Kind::Review) {
            self.disarm(&old.card.work_id, Some(&old.repo), old.worktree.as_deref());
            self.retire(&[old], true);
        }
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
        let _lane = self.lane(work)?;
        let mut run = self.get(work).ok_or(MISSING)?;
        let session = vessel.authorized_session(&run.card.project_id)?;
        let mut review = run
            .review
            .clone()
            .filter(|_| run.kind == Kind::Review)
            .ok_or("这不是审查卡")?;
        if review.sent || !matches!(run.phase, Phase::Ready | Phase::Waiting) {
            return Err("这张审查现在不能交".into());
        }
        if review.text.is_empty() && !brief {
            return Err("它还没交审查报告：等它写完，或者只交结论".into());
        }
        let report = report_text(&review, verdict, brief, note);
        match session
            .client
            .review_card(&run.card.project_id, work, &review.head_sha, verdict.wire(), &report)
            .await
        {
            Ok(()) => {
                review.verdict = Some(verdict);
                review.sent = true;
                review.refused = false;
                run.review = Some(review);
                run.phase = Phase::Returned;
                run.note = Some(format!("审查交了：{}", verdict.word()));
                run.updated_at = now();
                run.seen_at = run.updated_at;
                self.store(&run)?;
                vessel.refresh_team_soon();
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
            .filter(|run| run.kind == Kind::Work && run.phase == Phase::Returned)
            .map(|run| (run.card.project_id.clone(), run.card.work_id.clone()))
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

    /// 智能体报的进展、交的说明进卡的讨论。断线下次再发；舰艇不收的留在本机。返回界面要不要刷新。
    pub async fn post_notes(&self, vessel: &Vessel) -> bool {
        let Ok(session) = vessel.session() else { return false };
        let pending: Vec<(String, String, &'static str, String, i64)> = self
            .runs
            .lock()
            .values()
            .filter(|run| run.kind == Kind::Work && session.kernel_card(&run.card))
            .flat_map(|run| {
                let progress = run.progress.iter().map(|note| ("progress", note));
                let summary = run.summary.iter().map(|note| ("summary", note));
                progress
                    .chain(summary)
                    .filter(|(_, note)| note.team == Share::Pending)
                    .map(|(kind, note)| {
                        (run.card.project_id.clone(), run.card.work_id.clone(), kind, note.text.clone(), note.at)
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut changed = false;
        let mut attempted = 0usize;
        for (project, work, kind, text, at) in pending {
            if attempted >= 8 {
                break;
            }
            let Ok(session) = vessel.authorized_session(&project) else { continue };
            attempted += 1;
            let request = format!("{}-{work}-{at}-{}", &kind[..1], short_hash(&text));
            let share = match session.client.card_note(&project, &work, kind, &text, &request).await {
                Ok(()) => Share::Posted,
                Err(Posted::Refused(_)) => Share::Kept,
                Err(Posted::Failed(_)) => continue,
            };
            // 车道被占着就下一轮再记：同一个请求号舰艇只记一次。
            let Ok(_lane) = self.lane(&work) else { continue };
            let Some(mut run) = self.get(&work) else { continue };
            let mut hit = false;
            for note in run.progress.iter_mut().chain(run.summary.iter_mut()) {
                if note.at == at && note.text == text && note.team == Share::Pending {
                    note.team = share;
                    hit = true;
                }
            }
            changed |= hit && self.store(&run).is_ok();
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
        "做法：\n- 只读：看 `git diff {base}..{head}` 和相关代码，需要就跑验收命令；不要改文件，不要提交，不要推送。\n\
         - 看它做到目标没有，有没有改坏别的，有没有为了过测试去改测试。\n\
         - 审完用舰桥的工具 submit_evidence 交审查报告：先写看了什么、发现的问题（文件和行），最后一行只写「结论：通过」或「结论：要改」。交完就停下。\n"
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
    "审完请用 submit_evidence 交审查报告，最后一行只写「结论：通过」或「结论：要改」，然后停下。不要改文件，不要提交。";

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
    if brief {
        return format!("{said}结论：{}（审查报告留在 {} 本机）", verdict.word(), review.reviewer);
    }
    let mut text = said + &review.text;
    if let Some(suggested) = review.verdict.filter(|suggested| *suggested != verdict) {
        text.push_str(&format!("\n\n（智能体建议{}，审查人定的是{}）", suggested.word(), verdict.word()));
    }
    clip(&text, wire::REPORT_LIMIT)
}

/// 请求号里用的短摘要：同一秒报的两句话也分得开。
fn short_hash(text: &str) -> String {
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
