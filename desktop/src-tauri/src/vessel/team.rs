//! 第 4 步「给别人的卡」：看板和任务板上和你有关的卡。
//!
//! 舰桥每 5 分钟、收到舰艇的事件时取一次。从这里算出：你出给别人的卡走到哪了（`given`），
//! 哪些等你审查、等你合并（`asks`）。用户 12-04 定的：
//! - 出给别人的卡是标准档，出卡人审一次；审查由审查人的智能体起草，人点「通过」或「要改」。
//! - 接卡人有合并权限，审查过了它的舰桥自己合；没有的话，出卡人有权限就给出卡人一张「合并」卡，
//!   不然给项目里有合并权限的人，谁先点算谁。

use crate::vessel_client::{BoardProgress, BoardReview, BoardTask, Help};
use serde::Serialize;

/// 一个项目里和你有关的卡。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Team {
    pub project: String,
    /// 你在这个项目的权限：read、handback、merge、owner。
    pub access: String,
    /// 看板上你出的、给你的、等验收的卡。
    pub board: Vec<TeamCard>,
    /// 任务板上这些卡的档位、审查、谁能合并。
    pub tasks: Vec<BoardTask>,
    /// 看不全时的原因。
    pub note: Option<String>,
}

/// 看板上的一张卡。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TeamCard {
    #[serde(flatten)]
    pub help: Help,
    pub from_member: String,
    /// open、doing、verify、merged。
    pub stage: String,
    pub progress: Option<BoardProgress>,
    pub review: Option<BoardReview>,
}

/// 等你做的一件事。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    /// 交回了，请你审查。
    Review,
    /// 测试和审查都过了，请你合并。
    Merge,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TeamAsk {
    pub kind: AskKind,
    pub project: String,
    pub work_id: String,
    pub goal: String,
    pub worker: String,
    /// 合并时：审过的人。
    pub reviewer: Option<String>,
    pub tier: String,
    pub head_sha: String,
    pub base_sha: String,
    pub acceptance_sha256: String,
}

impl TeamAsk {
    /// 同一件事的记号：交回了新的提交就是新的一件。
    pub fn key(&self) -> String {
        format!("{:?}:{}:{}:{}", self.kind, self.project, self.work_id, self.head_sha)
    }
}

/// 你出给别人的一张卡走到哪了。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GivenState {
    /// 等对方接。
    Open,
    /// 对方在做。
    Doing,
    /// 交回了，验收证据还没齐。
    Checking,
    /// 交回了，等你审查。
    Review,
    /// 交回了，等别人审查（严格档）。
    Reviewing,
    /// 审查要改，等对方改。
    Rework,
    /// 测试和审查都过了，等合并。
    Merge,
    Merged,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GivenCard {
    pub project: String,
    pub work_id: String,
    pub goal: String,
    pub to_member: String,
    pub state: GivenState,
    pub progress: Option<BoardProgress>,
    pub review: Option<BoardReview>,
}

fn merger(access: &str) -> bool {
    matches!(access, "merge" | "owner")
}

/// 交回了：有提交，从基线长出来，测试证据也到了。
fn handed(task: &BoardTask) -> bool {
    !task.head_sha.is_empty() && task.commit && task.test
}

fn reviewed_by(task: &BoardTask, member: &str) -> bool {
    task.reviews.get(member).is_some_and(|review| review.head_sha == task.head_sha)
}

/// 这张卡该不该由你合：接卡人能合就它自己合；审查人里有能合的就给他们；都不能就给项目里能合的人。
fn merge_is_mine(team: &Team, task: &BoardTask, me: &str) -> bool {
    if task.can_merge.contains(&task.worker) {
        return task.worker == me && merger(&team.access);
    }
    let reviewers: Vec<&String> = task.reviewers.iter().filter(|member| task.can_merge.contains(member)).collect();
    if reviewers.is_empty() {
        merger(&team.access)
    } else {
        reviewers.iter().any(|member| *member == me)
    }
}

/// 等你审查、等你合并的卡。
pub fn asks(teams: &[Team], me: &str) -> Vec<TeamAsk> {
    let mut list = Vec::new();
    for team in teams {
        for task in &team.tasks {
            let Some(card) = team.board.iter().find(|card| card.help.work_id == task.work_id) else {
                continue;
            };
            if task.merged || card.stage == "merged" || !handed(task) || card.help.task == Some(false) {
                continue;
            }
            let kind = if task.worker != me && task.reviewers.iter().any(|member| member == me) && !reviewed_by(task, me) {
                AskKind::Review
            // 合并要等帮忙卡交回（看板上到了「待验收」）：接卡人的舰桥审查过了才交回。
            } else if task.ready && !task.merge_blocked && card.stage == "verify" && merge_is_mine(team, task, me) {
                AskKind::Merge
            } else {
                continue;
            };
            list.push(TeamAsk {
                kind,
                project: team.project.clone(),
                work_id: task.work_id.clone(),
                goal: card.help.goal.clone(),
                worker: task.worker.clone(),
                reviewer: (kind == AskKind::Merge).then(|| task.reviewers.first().cloned()).flatten(),
                tier: task.tier.clone(),
                head_sha: task.head_sha.clone(),
                base_sha: task.base_sha.clone(),
                acceptance_sha256: task.acceptance_sha256.clone(),
            });
        }
    }
    list
}

/// 你出给别人的卡。
pub fn given(teams: &[Team], me: &str) -> Vec<GivenCard> {
    let mut list = Vec::new();
    for team in teams {
        for card in &team.board {
            if card.from_member != me || card.help.to_member == me {
                continue;
            }
            let task = team.tasks.iter().find(|task| task.work_id == card.help.work_id);
            // 标准档交了提交和测试证据还没审时，帮忙卡还没交回，看板上仍是「在做」：按任务板看。
            let state = match (card.stage.as_str(), task) {
                ("open", _) => GivenState::Open,
                ("merged", _) => GivenState::Merged,
                (_, Some(task)) if task.merged => GivenState::Merged,
                (stage, Some(task)) if handed(task) => {
                    if task.reviews.values().any(|review| review.head_sha == task.head_sha && review.verdict == "fail") {
                        GivenState::Rework
                    } else if task.ready {
                        if stage == "verify" && !task.merge_blocked { GivenState::Merge } else { GivenState::Checking }
                    } else if task.reviewers.iter().any(|member| member == me) && !reviewed_by(task, me) {
                        GivenState::Review
                    } else if task.reviewers.is_empty() {
                        GivenState::Checking
                    } else {
                        GivenState::Reviewing
                    }
                }
                ("doing", _) => GivenState::Doing,
                _ => GivenState::Checking,
            };
            list.push(GivenCard {
                project: team.project.clone(),
                work_id: card.help.work_id.clone(),
                goal: card.help.goal.clone(),
                to_member: card.help.to_member.clone(),
                state,
                progress: card.progress.clone(),
                review: card.review.clone(),
            });
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vessel_client::TaskReview;

    const HEAD: &str = "1111111111111111111111111111111111111111";
    const OLD: &str = "2222222222222222222222222222222222222222";

    fn card(work: &str, from: &str, to: &str, stage: &str) -> TeamCard {
        TeamCard {
            help: Help {
                task: None,
                project_id: "alpha".into(),
                work_id: work.into(),
                repo: "alpha".into(),
                branch: format!("handback/{to}/{work}"),
                goal: format!("目标 {work}"),
                prompt: format!("目标 {work}"),
                criteria: vec!["npm".into(), "test".into()],
                to_member: to.into(),
            },
            from_member: from.into(),
            stage: stage.into(),
            progress: None,
            review: None,
        }
    }

    fn task(work: &str, worker: &str, reviewers: &[&str]) -> BoardTask {
        BoardTask {
            work_id: work.into(),
            tier: if reviewers.is_empty() { "light" } else { "standard" }.into(),
            head_sha: HEAD.into(),
            commit: true,
            test: true,
            worker: worker.into(),
            reviewers: reviewers.iter().map(|id| (*id).into()).collect(),
            ..BoardTask::default()
        }
    }

    fn review(verdict: &str, head: &str) -> TaskReview {
        TaskReview { verdict: verdict.into(), head_sha: head.into() }
    }

    const A: &str = "wk-20261204-1200-aaaa";
    const B: &str = "wk-20261204-1200-bbbb";
    const C: &str = "wk-20261204-1200-cccc";

    #[test]
    fn the_issuer_reviews_once_then_merges_when_the_worker_cannot() {
        // 标准档交了提交和测试证据：帮忙卡要审查过了才交回，看板上还是「在做」。
        let mut team = Team {
            project: "alpha".into(),
            access: "merge".into(),
            board: vec![card(A, "alice", "bob", "doing")],
            tasks: vec![task(A, "bob", &["alice"])],
            note: None,
        };
        team.tasks[0].can_merge = vec!["alice".into()];
        // 交回了：请出卡人审查；接卡人自己不出卡。
        let list = asks(std::slice::from_ref(&team), "alice");
        assert_eq!((list.len(), list[0].kind, list[0].worker.as_str()), (1, AskKind::Review, "bob"));
        assert!(asks(std::slice::from_ref(&team), "bob").is_empty());
        assert_eq!(given(std::slice::from_ref(&team), "alice")[0].state, GivenState::Review);
        // 测试证据还没到：还算在做，不请人审。
        team.tasks[0].test = false;
        assert!(asks(std::slice::from_ref(&team), "alice").is_empty());
        assert_eq!(given(std::slice::from_ref(&team), "alice")[0].state, GivenState::Doing);
        team.tasks[0].test = true;
        // 审了「要改」：等对方改，不再请你审这个提交。
        team.tasks[0].reviews.insert("alice".into(), review("fail", HEAD));
        assert!(asks(std::slice::from_ref(&team), "alice").is_empty());
        assert_eq!(given(std::slice::from_ref(&team), "alice")[0].state, GivenState::Rework);
        // 改了交回新的提交：旧提交上的审查不算，再请你审。
        team.tasks[0].reviews.insert("alice".into(), review("fail", OLD));
        assert_eq!(asks(std::slice::from_ref(&team), "alice")[0].kind, AskKind::Review);
        // 审过了：接卡人的舰桥接着交回帮忙卡；还没交回时不出合并卡，「出给别人」写在交回。
        team.tasks[0].reviews.insert("alice".into(), review("pass", HEAD));
        team.tasks[0].ready = true;
        assert!(asks(std::slice::from_ref(&team), "alice").is_empty());
        assert_eq!(given(std::slice::from_ref(&team), "alice")[0].state, GivenState::Checking);
        // 交回了：接卡人不能合，出卡人能合，出一张「合并」卡给出卡人。
        team.board[0].stage = "verify".into();
        let list = asks(std::slice::from_ref(&team), "alice");
        assert_eq!((list[0].kind, list[0].reviewer.as_deref()), (AskKind::Merge, Some("alice")));
        assert_eq!(given(std::slice::from_ref(&team), "alice")[0].state, GivenState::Merge);
        team.tasks[0].merge_blocked = true;
        assert!(asks(std::slice::from_ref(&team), "alice").is_empty());
        assert_eq!(given(std::slice::from_ref(&team), "alice")[0].state, GivenState::Checking);
        team.tasks[0].merge_blocked = false;
        // 项目里别的能合并的人不出卡：出卡人能合。
        let mut other = team.clone();
        other.access = "owner".into();
        assert!(asks(std::slice::from_ref(&other), "carol").is_empty());
        // 合了：什么都不出。
        team.tasks[0].merged = true;
        assert!(asks(std::slice::from_ref(&team), "alice").is_empty());
        assert_eq!(given(std::slice::from_ref(&team), "alice")[0].state, GivenState::Merged);
    }

    #[test]
    fn merges_go_to_whoever_can_when_neither_worker_nor_reviewer_can() {
        let mut team = Team {
            project: "alpha".into(),
            access: "owner".into(),
            board: vec![card(A, "alice", "bob", "verify"), card(B, "bob", "bob", "verify"), card(C, "dan", "dan", "verify")],
            tasks: vec![task(A, "bob", &["alice"]), task(B, "bob", &[]), task(C, "dan", &[])],
            note: None,
        };
        for task in &mut team.tasks {
            task.ready = true;
            task.reviews.insert("alice".into(), review("pass", HEAD));
        }
        // 接卡人 dan 自己有合并权，只向本人显示合并入口。
        team.tasks[2].can_merge = vec!["dan".into()];
        let list = asks(std::slice::from_ref(&team), "carol");
        assert_eq!(list.iter().map(|ask| (ask.kind, ask.work_id.as_str())).collect::<Vec<_>>(),
            vec![(AskKind::Merge, A), (AskKind::Merge, B)]);
        // 没有合并权限的成员不出卡。
        team.access = "handback".into();
        assert!(asks(std::slice::from_ref(&team), "carol").is_empty());
        // 别人出给 bob 的卡：不进 carol 的「出给别人」。
        assert!(given(std::slice::from_ref(&team), "carol").is_empty());
        assert_eq!(given(std::slice::from_ref(&team), "alice").len(), 1);
    }

    #[test]
    fn given_cards_follow_the_board_before_hand_back() {
        let team = Team {
            project: "alpha".into(),
            access: "handback".into(),
            board: vec![card(A, "alice", "bob", "open"), card(B, "alice", "bob", "doing"), card(C, "alice", "alice", "doing")],
            tasks: vec![],
            note: None,
        };
        let list = given(std::slice::from_ref(&team), "alice");
        assert_eq!(list.iter().map(|card| (card.work_id.as_str(), card.state)).collect::<Vec<_>>(),
            vec![(A, GivenState::Open), (B, GivenState::Doing)]);
        let key = TeamAsk {
            kind: AskKind::Review,
            project: "alpha".into(),
            work_id: A.into(),
            goal: String::new(),
            worker: "bob".into(),
            reviewer: None,
            tier: "standard".into(),
            head_sha: HEAD.into(),
            base_sha: "b".repeat(40),
            acceptance_sha256: "c".repeat(64),
        }
        .key();
        assert!(key.starts_with("Review:alpha:wk-") && key.ends_with(HEAD));
    }
}
