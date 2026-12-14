//! 舰桥的工具在卡这边的规矩：认卡、五个工具各自让不让做、你回答问题和点头出卡。
//! 智能体那头的小程序和本机端点在 `crate::card_tools`。

use super::*;
use crate::card_tools::{self, CardFile};
use serde_json::json;
use subtle::ConstantTimeEq;

/// 进展只留最近几句；一张卡最多问几件事、同时开着几件。
const NOTE_KEEP: usize = 5;
const ASK_LIMIT: usize = 20;
const OPEN_LIMIT: usize = 3;
/// 智能体的调用最多等车道多久（毫秒）。
const LANE_WAIT_MS: u64 = 3000;

impl CardBoard {
    /// 舰桥的工具在本机哪个地址：舰桥起来后填上，再给还没交回的卡都发一次令牌（每次起来都换新的）。
    pub fn serve_tools(&self, address: &str) {
        *self.tools.lock() = Some(address.to_owned());
        let live: Vec<Run> = self
            .runs
            .lock()
            .values()
            .filter(|run| !matches!(run.phase, Phase::Returned | Phase::Merged | Phase::Broken))
            .cloned()
            .collect();
        for run in live {
            self.arm(&run);
        }
    }

    /// 给这张卡发这一次的工具令牌：小纸条写进它工作树的 git 目录，舰桥只留摘要。
    pub(super) fn arm(&self, run: &Run) {
        if !self.allowed(run) || run.execution.paused { return; }
        let Some(address) = self.tools.lock().clone() else {
            return;
        };
        let Some(path) = run.worktree.as_deref() else {
            return;
        };
        let Ok(token) = crate::random_token::<32>() else {
            return;
        };
        let file = CardFile {
            v: 1,
            work_id: run.card.work_id.clone(),
            token,
            address,
        };
        if card_tools::write_card_file(&run.repo, path, &file).is_ok() {
            self.keys
                .lock()
                .insert(run.key().to_owned(), digest(&file.token));
        }
    }

    /// 撤销这张卡的工具令牌：删掉内存摘要，并尽量删掉工作树 git 目录里的小纸条。
    pub(super) fn disarm(&self, work: &str, repo: Option<&Path>, worktree: Option<&Path>) {
        self.keys.lock().remove(work);
        if let (Some(repo), Some(path)) = (repo, worktree) {
            card_tools::remove_card_file(repo, path);
        }
    }

    /// 智能体经舰桥的工具来的一次调用：先认卡（令牌对、工作树对），再看这张卡走到哪一步、让不让做。
    /// 返回给它的话，和界面要不要刷新。
    pub async fn tool(
        &self,
        work: &str,
        token: &str,
        worktree: &Path,
        name: &str,
        args: Value,
    ) -> Result<(Value, bool), ToolError> {
        let key = self.recognize(work, token, worktree)?;
        let _lane = self.lane_wait(&key).await.map_err(ToolError::Refused)?;
        // 排队时可能已换轮次、撤权或更新了令牌。
        if self.recognize(work, token, worktree)? != key { return Err(ToolError::Unknown); }
        let mut run = self.get(&key).ok_or(ToolError::Unknown)?;
        let at = now();
        let args = if args.is_null() { json!({}) } else { args };
        let doing = [
            Phase::Working,
            Phase::Waiting,
            Phase::Verifying,
            Phase::Ready,
            Phase::Failed,
        ];
        let reply = match name {
            "card_get" => {
                parse::<NoArgs>(args)?;
                return Ok((brief(&run), false));
            }
            "card_progress" => {
                let args: ProgressArgs = parse(args)?;
                let text = clean(&args.text, 300, false)
                    .ok_or_else(|| refused("进展写一句话，300 字以内"))?;
                live(&run, &doing)?;
                // 做活的卡：进展也进舰艇上卡的讨论（第 4 步）；审查卡的只留在本机。
                let team = if run.kind == Kind::Work { Share::Pending } else { Share::Local };
                if run.progress.last().is_some_and(|note| note.text == text) {
                    return Ok((json!({"text":"这条进展已记录。"}), false));
                }
                let note = Note { text, at, team };
                run.queue_note(&note, false).map_err(refused)?;
                run.progress.push(note);
                if run.progress.len() > NOTE_KEEP {
                    run.progress.remove(0);
                }
                json!({ "text": "记下了，机主在舰桥的卡上能看到。" })
            }
            "ask_owner" => {
                let args: AskArgs = parse(args)?;
                let text = clean(&args.question, 1000, true)
                    .ok_or_else(|| refused("问题写清楚，1000 字以内"))?;
                let options = args
                    .options
                    .iter()
                    .map(|option| clean(option, 60, false))
                    .collect::<Option<Vec<_>>>()
                    .filter(|options| {
                        options.len() <= 4
                            && options.iter().collect::<BTreeSet<_>>().len() == options.len()
                    })
                    .ok_or_else(|| refused("选项最多 4 个，每个 60 字以内，不要重复"))?;
                live(&run, &doing)?;
                room(&run, true)?;
                let id = next_id(&run);
                run.asks.push(Ask {
                    id,
                    what: AskKind::Question { text, options },
                    at,
                    reply: None,
                });
                run.updated_at = at;
                json!({
                    "text": "已转给人。答复会在你停手后送来：不靠答复的部分可以先做，都靠它就现在停下。",
                    "ask": id,
                })
            }
            "review_read_source" => {
                let args: SourceArgs = parse(args)?;
                self.recognize(work, token, worktree)?;
                live(&run, &[Phase::Working, Phase::Waiting, Phase::Ready])?;
                if run.kind != Kind::Review {
                    return Err(refused("只有审查卡能读取锁定的审查源码"));
                }
                let diff = review::read_source(&mut run, &args.head_sha).await.map_err(ToolError::Refused)?;
                self.store(&run).map_err(ToolError::Refused)?;
                return Ok((json!({ "head_sha": args.head_sha, "diff": diff }), false));
            }
            "submit_evidence" => {
                let args: EvidenceArgs = parse(args)?;
                let text = clean(&args.summary, 2000, true)
                    .ok_or_else(|| refused("说明写清楚，2000 字以内"))?;
                // 审查卡交的是审查报告：不跑验收，等机主看过报告定通过还是要改。
                if run.kind == Kind::Review {
                    live(&run, &[Phase::Working, Phase::Waiting, Phase::Ready])?;
                    if open_question(&run) {
                        return Err(refused("你问机主的话还没答复，先停下等答复"));
                    }
                    self.recognize(work, token, worktree)?;
                    let head = args.head_sha.as_deref().ok_or_else(|| refused("审查报告需要 head_sha"))?;
                    let reproduction = args.reproduction.ok_or_else(|| refused("审查报告需要 reproduction"))?;
                    run.review.as_mut().ok_or_else(|| refused("找不到审查记录"))?
                        .record_evidence(&run.base, head, reproduction, &text, at)
                        .map_err(ToolError::Refused)?;
                    run.summary = Some(Note { text, at, team: Share::Local });
                    run.phase = Phase::Ready;
                    run.note = None;
                    run.updated_at = at;
                    self.store(&run).map_err(ToolError::Refused)?;
                    return Ok((
                        json!({ "text": "交了。机主看过你的报告再定通过还是要改。现在停下。" }),
                        true,
                    ));
                }
                if args.head_sha.is_some() || args.reproduction.is_some() {
                    return Err(refused("仅审查卡接受 head_sha 和 reproduction"));
                }
                if run.phase == Phase::Verifying {
                    return Ok((json!({ "text": "舰桥已经在验收了，停下等结果。" }), false));
                }
                live(
                    &run,
                    &[Phase::Working, Phase::Waiting, Phase::Ready, Phase::Failed],
                )?;
                if open_question(&run) {
                    return Err(refused("你问机主的话还没答复，先停下等答复"));
                }
                let note = Note { text, at, team: Share::Pending };
                run.queue_note(&note, true).map_err(refused)?;
                run.summary = Some(note);
                run.phase = Phase::Verifying;
                run.note = None;
                run.updated_at = at;
                json!({
                    "text": format!(
                        "交了。舰桥在跑锁定的验收命令：{}。现在停下；没过会把输出发给你。",
                        run.card.criteria.join(" ")
                    ),
                    "command": run.card.criteria,
                })
            }
            "card_create" => {
                let args: CreateArgs = serde_json::from_value(args)
                    .map_err(|_| refused("出卡只收 goal 和 to 两项：档位、合并权限只有人能定"))?;
                let goal = clean(&args.goal, 200, false)
                    .filter(|goal| goal.len() <= 600)
                    .ok_or_else(|| refused("目标写一句话，200 字以内"))?;
                let to = match args
                    .to
                    .as_deref()
                    .map(str::trim)
                    .filter(|member| !member.is_empty())
                {
                    None => None,
                    Some(member) if member == run.card.to_member => None,
                    Some(member) if git::safe_id(member, 80) => Some(member.to_owned()),
                    Some(_) => return Err(refused("给谁要写成员 ID")),
                };
                live(&run, &doing)?;
                room(&run, false)?;
                let id = next_id(&run);
                run.asks.push(Ask {
                    id,
                    what: AskKind::Card { goal, to },
                    at,
                    reply: None,
                });
                run.updated_at = at;
                json!({ "text": "已转给人：机主点头后才出这张卡。接着做你手上的。", "ask": id })
            }
            _ => return Err(refused("没有这个工具")),
        };
        self.store(&run).map_err(ToolError::Refused)?;
        Ok((reply, true))
    }

    /// 认卡：令牌是这张卡这一次的，工作树是这张卡的。哪样对不上都当不认识。
    pub(super) fn recognize(&self, work: &str, token: &str, worktree: &Path) -> Result<String, ToolError> {
        let actual = digest(token);
        let key = self.keys.lock().iter().find_map(|(key, hash)|
            bool::from(hash.as_slice().ct_eq(actual.as_slice())).then(|| key.clone())
        ).ok_or(ToolError::Unknown)?;
        let run = self.get(&key).filter(|r| !r.execution.paused && r.card.work_id == work).ok_or(ToolError::Unknown)?;
        let mine = run
            .worktree
            .as_deref()
            .and_then(|path| path.canonicalize().ok());
        if mine.is_none() || mine != worktree.canonicalize().ok() {
            return Err(ToolError::Unknown);
        }
        Ok(key)
    }

    /// 智能体的调用等一会儿车道：舰桥看 Orca 时会短暂占着。在验收或交回就不等了。
    pub(super) async fn lane_wait(&self, work: &str) -> Result<Lane<'_>, String> {
        let mut waited = 0;
        loop {
            if let Ok(lane) = self.lane(work) {
                return Ok(lane);
            }
            if waited >= LANE_WAIT_MS {
                return Err("舰桥在处理这张卡（验收或交回），过一会儿再试".into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            waited += 50;
        }
    }

    /// 你回答它问的话：先记下；它停着就马上送过去，在忙就等它停手。
    pub async fn answer(
        &self,
        desk: &Desk,
        work: &str,
        ask: u32,
        text: &str,
    ) -> Result<CardView, String> {
        let _lane = self.lane(work)?;
        let run = self.reply(work, ask, text)?;
        let run = if idle(run.phase) {
            self.deliver(desk, run).await
        } else {
            run
        };
        Ok(view(&run))
    }

    /// 记下你的回答，还不送。调用方占着这张卡的车道。
    pub(super) fn reply(&self, work: &str, ask: u32, text: &str) -> Result<Run, String> {
        let text = clean(text, 2000, true).ok_or("回答写一句，2000 字以内")?;
        let mut run = self.get(work).ok_or(MISSING)?;
        let item = run
            .asks
            .iter_mut()
            .find(|item| item.id == ask && item.question().is_some())
            .ok_or("没有这个问题")?;
        if item.reply.is_some() {
            return Err("这个问题已经答过了".into());
        }
        item.reply = Some(Reply {
            delivery: None,
            text,
            at: now(),
            sent: false,
            work_id: None,
        });
        run.updated_at = now();
        self.store(&run)?;
        Ok(run)
    }

    /// 只发送未尝试的答复，运行许可由原会话单独处理。调用方已占住这张卡。
    pub(super) async fn deliver(&self, desk: &Desk, run: Run) -> Run {
        let text = replies_text(&run);
        if text.is_empty() {
            return run;
        }
        let fallback = run.clone();
        let mut run = run;
        let mut selected = BTreeSet::new();
        for ask in &mut run.asks {
            if let (AskKind::Question { .. }, Some(reply)) = (&ask.what, &mut ask.reply)
                && !reply.sent && reply.delivery.is_none()
            {
                selected.insert(ask.id);
                reply.delivery = Some(Delivery::Unknown);
            }
        }
        // say 先把未知结果和本批问题号写到本机，进程中断后不重发。
        match self.say(desk, run, text).await {
            Ok(mut run) => {
                let delivery = run.said.as_ref().map_or(Delivery::Unknown, |s| s.delivery.clone());
                for ask in &mut run.asks {
                    if selected.contains(&ask.id) && let Some(reply) = ask.reply.as_mut() {
                        reply.sent = matches!(delivery, Delivery::Sent { .. });
                        reply.delivery = Some(delivery.clone());
                    }
                }
                let _ = self.store(&run);
                run
            }
            // 找不到它、它在忙：下一轮再送。
            Err(_) => fallback,
        }
    }

    /// 它想出的卡，你点「出卡」或「不出」。出给你自己的，出了就在 Orca 里开工；出给别人的，进对方的「待接」。
    pub async fn decide(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        work: &str,
        ask: u32,
        approve: bool,
    ) -> Result<CardView, String> {
        let (project, goal, to, agent, parent, scope) = {
            let _lane = self.lane(work)?;
            let mut run = self.get(work).ok_or(MISSING)?;
            let (goal, to) = proposal(&run, ask)?;
            if !approve {
                if let Some(item) = run.asks.iter_mut().find(|item| item.id == ask) {
                    item.reply = Some(Reply {
                        delivery: None,
                        text: "不出".into(),
                        at: now(),
                        sent: false,
                        work_id: None,
                    });
                }
                run.updated_at = now();
                self.store(&run)?;
                return Ok(view(&run));
            }
            (run.card.project_id.clone(), goal, to, run.agent.clone(), run.card.work_id.clone(), run.scope.clone())
        };
        // 同一件事同一个请求号：断线重点、点了两次，舰艇也只出一张。
        let request = format!("ask-{parent}-{ask}");
        let created = match to.as_deref() {
            Some(member) => {
                let session = vessel.authorized_session(&project)?;
                if session.launch_binding != scope {
                    return Err("登录身份已变化，请重新核对出卡目标".into());
                }
                session
                    .client
                    .create_card(&project, &goal, Some(member), None, &request)
                    .await?
                    .help
                    .work_id
            }
            None => {
                self.create(vessel, desk, &project, &goal, &agent, None, &request, &scope)
                    .await?
                    .work_id
            }
        };
        let _lane = self.lane(work)?;
        let mut run = self.get(work).ok_or(MISSING)?;
        if let Some(item) = run.asks.iter_mut().find(|item| item.id == ask)
            && item.reply.is_none()
        {
            item.reply = Some(Reply {
                delivery: None,
                text: "出了".into(),
                at: now(),
                sent: false,
                work_id: Some(created),
            });
        }
        run.updated_at = now();
        self.store(&run)?;
        Ok(view(&run))
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProgressArgs {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskArgs {
    question: String,
    #[serde(default)]
    options: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EvidenceArgs {
    summary: String,
    head_sha: Option<String>,
    reproduction: Option<review::Reproduction>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceArgs {
    head_sha: String,
}

/// 出卡只有目标和给谁：档位、合并权限不是这里的字段，多给一项就整个拒绝。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    goal: String,
    #[serde(default)]
    to: Option<String>,
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|_| refused("参数不对，看工具说明"))
}

pub(super) fn refused(text: &str) -> ToolError {
    ToolError::Refused(text.to_owned())
}

/// 这一步在这张卡现在这个阶段能不能做。
fn live(run: &Run, allowed: &[Phase]) -> Result<(), ToolError> {
    if allowed.contains(&run.phase) {
        return Ok(());
    }
    Err(refused(match run.phase {
        Phase::Starting => "舰桥还在把卡交给 Orca，过一会儿再试",
        Phase::Verifying => "舰桥在验收，停下等结果",
        Phase::Returning | Phase::Returned | Phase::Merged => "这张卡已经交回了，工具停用",
        Phase::Broken => "这张卡出错了，等机主处理",
        _ => "这张卡现在不能做这一步",
    }))
}

/// 一张卡最多 20 件事；同时开着的问题、等点头的卡，各最多 3 件。
fn room(run: &Run, question: bool) -> Result<(), ToolError> {
    if run.asks.len() >= ASK_LIMIT {
        return Err(refused("这张卡问得太多了，先停下等机主看"));
    }
    let open = run
        .asks
        .iter()
        .filter(|ask| ask.open() && ask.question().is_some() == question)
        .count();
    if open >= OPEN_LIMIT {
        return Err(refused(if question {
            "还有 3 个问题没答，先停下等答复"
        } else {
            "还有 3 张卡等机主点头，先接着做手上的"
        }));
    }
    Ok(())
}

/// 它想出、还没定的那张卡：目标和给谁。
pub(super) fn proposal(run: &Run, ask: u32) -> Result<(String, Option<String>), String> {
    let item = run
        .asks
        .iter()
        .find(|item| item.id == ask)
        .ok_or("没有这件事")?;
    let AskKind::Card { goal, to } = &item.what else {
        return Err("这件事不是出卡".into());
    };
    if item.reply.is_some() {
        return Err("这张卡已经定过了".into());
    }
    Ok((goal.clone(), to.clone()))
}

fn next_id(run: &Run) -> u32 {
    run.asks.iter().map(|ask| ask.id).max().unwrap_or(0) + 1
}

/// 写来的话：去掉首尾空白，不收控制字符（多行时换行、制表除外），按字数限长。
pub(super) fn clean(text: &str, chars: usize, multiline: bool) -> Option<String> {
    let text = text.trim();
    let ok = !text.is_empty()
        && text.chars().count() <= chars
        && text
            .chars()
            .all(|ch| !ch.is_control() || (multiline && matches!(ch, '\n' | '\t')));
    ok.then(|| text.to_owned())
}

fn digest(token: &str) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, token.as_bytes()).as_ref());
    out
}

/// 智能体停着：在 Orca 里等你、验收过了或没过。
pub(super) fn idle(phase: Phase) -> bool {
    matches!(phase, Phase::Waiting | Phase::Ready | Phase::Failed)
}

/// 有它问你、你还没答的话。
pub(super) fn open_question(run: &Run) -> bool {
    run.asks
        .iter()
        .any(|ask| ask.open() && ask.question().is_some())
}

/// 有你答了、还没送到它那里的话。
pub(super) fn undelivered(run: &Run) -> bool {
    run.asks
        .iter()
        .any(|ask| ask.question().is_some() && ask.reply.as_ref().is_some_and(|reply| !reply.sent))
}

/// 它停下是在等你：问了没答，或答了还没送到。
pub(super) fn awaiting(run: &Run) -> bool {
    open_question(run) || undelivered(run)
}

pub(super) fn awaiting_note(run: &Run) -> String {
    match run
        .asks
        .iter()
        .find(|ask| ask.open() && ask.question().is_some())
        .and_then(Ask::question)
    {
        Some(question) => format!(
            "它在等你回答：{}",
            question.chars().take(60).collect::<String>()
        ),
        None => "你的答复还没送到，它停手就送".into(),
    }
}

/// 答好还没送的话拼成一段。
pub(super) fn replies_text(run: &Run) -> String {
    run.asks
        .iter()
        .filter_map(|ask| match (&ask.what, &ask.reply) {
            (AskKind::Question { text, .. }, Some(reply)) if !reply.sent && reply.delivery.is_none() => {
                Some(format!("你问：{text}\n机主答：{}", reply.text))
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// 取卡：给智能体看的这张卡。
fn brief(run: &Run) -> Value {
    let card = &run.card;
    if run.kind == Kind::Review {
        let review = run.review.as_ref();
        let (base, head) = review.map_or(("", run.base.as_str()), |review| (review.base_sha.as_str(), review.head_sha.as_str()));
        let text = format!(
            "审查：{} 交回的卡。\n卡的目标：{}\n验收命令：{}\n交回的提交：{head}\n锁定的基线：{base}\n现在：{}\n规矩：只读，不要改文件、不要提交、不要推送；用 review_read_source 读取 head_sha={head}；用 submit_evidence 交同一 head_sha、reproduction 和报告，最后一行只写「结论：通过」或「结论：要改」，交完就停下。",
            card.to_member,
            card.goal,
            card.criteria.join(" "),
            phase_word(run.phase)
        );
        return json!({
            "text": text,
            "project": card.project_id,
            "work_id": card.work_id,
            "goal": card.goal,
            "criteria": card.criteria,
            "kind": "review",
            "head": head,
            "base": base,
            "phase": run.phase,
            "asks": run.asks,
        });
    }
    let mut text = format!("目标：{}\n", card.goal);
    if card.prompt.trim() != card.goal.trim() {
        text.push_str(&format!("说明：{}\n", card.prompt));
    }
    text.push_str(&format!(
        "验收命令：{}\n现在：{}\n",
        card.criteria.join(" "),
        phase_word(run.phase)
    ));
    if let Some(checked) = &run.checked {
        if checked.passed {
            text.push_str("上次验收：过了\n");
        } else {
            let code = checked
                .exit_code
                .map_or_else(|| "未知".to_owned(), |code| code.to_string());
            text.push_str(&format!(
                "上次验收：没过，退出码 {code}，输出最后几行：\n{}\n",
                tail_of(&checked.tail, 1500)
            ));
        }
    }
    for ask in &run.asks {
        if let (AskKind::Question { text: question, .. }, Some(reply)) = (&ask.what, &ask.reply) {
            text.push_str(&format!("你问过：{question}\n机主答：{}\n", reply.text));
        }
    }
    text.push_str("规矩：只在这个工作树里改，改完 git commit 提交；不要推送，交回由舰桥来做；做完用 submit_evidence 交说明，或直接停下。");
    json!({
        "text": text,
        "project": card.project_id,
        "work_id": card.work_id,
        "goal": card.goal,
        "criteria": card.criteria,
        "base": run.base,
        "phase": run.phase,
        "last_check": run.checked.as_ref().map(|checked| json!({
            "passed": checked.passed,
            "exit_code": checked.exit_code,
            "files": checked.files.len(),
        })),
        "asks": run.asks,
    })
}

fn phase_word(phase: Phase) -> &'static str {
    match phase {
        Phase::Starting => "正在交给 Orca",
        Phase::Working => "在做",
        Phase::Waiting => "停着，等机主",
        Phase::Verifying => "舰桥在验收",
        Phase::Ready => "验收过了，等机主交回",
        Phase::Failed => "验收没过",
        Phase::Returning => "在交回",
        Phase::Returned => "已交回",
        Phase::Merged => "已合并",
        Phase::Broken => "出错，等机主处理",
    }
}
