// 今天页、本机页、卡片抽屉和设置抽屉要显示的东西都在这里算好：只算，不碰页面。
import { healthReport, splitRoots, type HealthView } from './panel-logic.ts';
import { formatCleanConfirm } from './workbench.ts';
import type { Source } from './home-queue.ts';

export type Phase = 'starting' | 'working' | 'waiting' | 'verifying' | 'ready' | 'failed' | 'returning' | 'returned' | 'merged' | 'broken';
export type Attention = 'quiet' | 'you' | 'unseen' | 'error';
export type Advice = 'hand_back' | 'nudge' | 'open_orca' | 'retry' | 'pass' | 'rework';
export type Risk = 'safe' | 'risky';
export type Step = 'push' | 'handback' | 'test' | 'return' | 'merge';
export type Tone = 'blue' | 'green' | 'orange' | 'red' | 'muted';

export interface FileChange { path: string; insertions: number; deletions: number }
export interface Checked {
  commit: string; exit_code: number | null; passed: boolean; files: FileChange[];
  output_sha256: string; tail: string; test_config: string[]; at: number;
}
export type Delivery = { outcome: 'sent'; request: string } | { outcome: 'refused' } | { outcome: 'unknown' };
export interface Said { text: string; at: number; delivery: Delivery }
/** 原卡进展和说明的发送状态。回执没有核实时只查原消息。 */
export type Share = 'local' | 'pending' | 'checking' | 'unconfirmed' | 'posted' | 'kept';
function noteTime(note: Note, now: number) {
  const state = { local: '', pending: ' · 等待发送', posted: ' · 已到原卡', kept: ' · 舰艇没收，只在本机',
    checking: ' · 正在核对回执，不会重发', unconfirmed: ' · 未找到匹配回执，请核对原卡讨论' };
  return ago(note.at, now) + (note.team ? state[note.team] ?? '' : '');
}
/** 智能体经舰桥的工具写来的一句话。 */
export interface Note { text: string; at: number; team?: Share }
export type Verdict = 'pass' | 'fail';
/** 一次审查（第 4 步）：审查卡上是自己的智能体起草的；做活的卡上是审查人退回的意见。 */
export interface Review {
  reviewer: string; head_sha: string; base_sha: string; verdict: Verdict | null; text: string; at: number;
  sent: boolean; refused: boolean;
}
export type AskWhat = { kind: 'question'; text: string; options: string[] } | { kind: 'card'; goal: string; to: string | null };
export interface Reply { delivery?: Delivery | null; text: string; at: number; sent: boolean; work_id: string | null }
/** 智能体经舰桥的工具交给你的一件事：问你一句，或想出一张卡。 */
export interface Ask { id: number; what: AskWhat; at: number; reply: Reply | null }
/** 它经「取知识」读过的一篇文档或一个 Skill。 */
export interface Used { kind: 'doc' | 'skill'; path: string; title: string; at: number }
/** 卡停在额度上（智能体自己说的）：几点恢复、几点舰桥让它接着做、自动接着做了几次。时间都是秒。 */
export interface Hold { slot_reset?: boolean; until: number | null; resume_at: number | null; tries: number; resumed_at: number; line: string }
export interface ReturnPin {
  base_sha: string; head_sha: string; command_sha256: string; output_sha256: string; checked_at: number;
}
export interface CardView {
  pin?: ReturnPin | null; receipt?: boolean; include_merge?: boolean;
  paused?: boolean; round?: number; device?: string; base_sha?: string; observed_at?: number | null;
  accepted?: boolean; launched?: boolean; permission?: boolean; missing?: boolean;
  scope: string; run_id: string;
  project: string; work_id: string; goal: string; prompt: string | null; criteria: string[]; agent: string;
  phase: Phase; step: Step | null; attention: Attention; advice: Advice | null; risk: Risk | null;
  reason: string | null; note: string | null; worktree: string | null; checked: Checked | null;
  said: Said | null; updated_at: number;
  progress?: Note[]; summary?: Note | null; asks?: Ask[]; used?: Used[]; quota?: Hold | null;
  /** 做活，还是审别人交回的活。 */
  kind?: 'work' | 'review';
  /** 接卡的人：审查卡上是交回的那位。 */
  worker?: string;
  review?: Review | null;
  /** 交回了，在等谁审查。 */
  awaiting?: string | null;
}
/** 同一工作号可能在另一项目出现，复核和重启也分别属于不同的执行。 */
export function runKey(card: CardView) {
  return [card.scope, card.project, card.work_id, card.kind ?? 'work', card.run_id].join('/');
}

export function runArgs({ project, work_id, scope, run_id }: CardView) {
  return { project, work_id, scope, run_id };
}

export function askKey(card: CardView, id: number) {
  return 'ask:' + runKey(card) + ':' + id;
}

/** 舰艇出给你、还没开工的卡。 */
export interface Offer {
  accepted?: boolean;
  task?: boolean;
  project_id: string; work_id: string; repo: string; branch: string; goal: string;
  prompt: string; criteria: string[]; to_member: string;
}
/** 舰艇请你清理的一批文件。 */
export interface CleanOffer { id: string; targets: Array<{ path: string }> }
/** 舰艇出给你的设备告警（第 3 步「设备看护」）：还没人点「知道了」的。 */
export interface DeviceAlert {
  id: string; device: string; hub: boolean; kind: string; level: string; item: string; since: number; used_pct: number | null;
}
/** 等你审查、等你合并的卡（第 4 步，舰桥按舰艇的看板和任务板算好）。 */
export interface TeamAsk {
  kind: 'review' | 'merge'; project: string; work_id: string; goal: string; worker: string;
  base_sha?: string | null; acceptance_sha256?: string | null;
  reviewer: string | null; tier: string; head_sha: string;
}
export type GivenState = 'open' | 'doing' | 'checking' | 'review' | 'reviewing' | 'rework' | 'merge' | 'merged';
/** 你出给别人的一张卡走到哪了。 */
export interface GivenCard {
  project: string; work_id: string; goal: string; to_member: string; state: GivenState;
  progress: { text: string; at: number } | null;
  review: { reviewer: string; head_sha: string; verdict: string; text: string; at: number } | null;
}
/** 风向的一条（第 5 步）：采集机送到舰艇的公开资讯。 */
export interface RadarItem { source: string; id: string; title: string; summary: string; url: string; published_at: string }
export interface VesselView {
  scope?: string | null; sources?: Source[]; accepted?: [string, string][]; local_execution?: boolean;
  connected: boolean; configured: boolean; endpoint?: string | null; projects: string[];
  help: Offer[]; cleanup?: CleanOffer[]; notice?: string | null; auth_expired?: boolean; revoked_projects?: string[];
  alerts?: DeviceAlert[]; alerts_note?: string | null;
  member?: string | null; asks?: TeamAsk[]; given?: GivenCard[]; team_note?: string | null;
  radar?: RadarItem[];
}
/** 一棵用完的 Orca 工作树（第 5 步）：卡合并了、审查交了。`kept` 是不清的原因。 */
export interface Spent { scope:string; project:string; key:string; head:string; work_id: string; goal: string; kind: 'work' | 'review'; worktree: string; kept: string | null }
export interface TidyView { ready: Spent[]; kept: Spent[]; checked_at: number }
/** 清完的结果。 */
export interface Tidied { removed: number; kept: string[] }
export interface SetupItem { key: string; ok: boolean; text: string; fix?: boolean }

export type Act = Advice | 'accept' | 'start' | 'workbench' | 'clean' | 'answer' | 'propose' | 'ack' | 'review' | 'merge' | 'tidy';
export interface Gate {
  local?: CardView;
  team?: TeamAsk;
  key: string;
  kind: 'card' | 'offer' | 'clean' | 'ask' | 'propose' | 'alert' | 'review' | 'merge' | 'tidy';
  project: string;
  workId: string;
  /** 它问你的话、它想出的卡在这张卡里的序号；别的金卡是 0。 */
  ask: number;
  /** 它问你时给的选项。 */
  options: string[];
  /** 有没有推荐：它问你、它想出卡时，舰桥不替你推荐。 */
  rec: boolean;
  title: string;
  line: string;
  source: string;
  since: string;
  act: Act;
  label: string;
  why: string;
  other: string;
  risk: Risk | null;
  /** 「全部按推荐」会不会带上它。 */
  bulk: boolean;
  error: boolean;
}

const PHASES: Record<Phase, { label: string; tone: Tone }> = {
  starting: { label: '正在交给 Orca', tone: 'blue' },
  working: { label: '在做', tone: 'green' },
  waiting: { label: '等你', tone: 'orange' },
  verifying: { label: '在验收', tone: 'blue' },
  ready: { label: '可以交回', tone: 'orange' },
  failed: { label: '验收没过', tone: 'red' },
  returning: { label: '在交回', tone: 'blue' },
  returned: { label: '已交回', tone: 'muted' },
  merged: { label: '已合并', tone: 'muted' },
  broken: { label: '出错', tone: 'red' },
};

export const ACT_LABEL: Record<Act, string> = {
  hand_back: '交回',
  nudge: '让它接着改',
  open_orca: '去 Orca 看',
  retry: '再试一次',
  accept: '接单',
  start: '在本机开工',
  workbench: '在工作台接单',
  clean: '看清单',
  answer: '写回答…',
  propose: '出卡',
  ack: '知道了',
  pass: '通过',
  rework: '要改',
  review: '让智能体审一遍',
  merge: '合并',
  tidy: '清理',
};

const WHY: Record<Act, string> = {
  hand_back: '只交回本次验收的版本。合并另行确认。',
  nudge: '把没过的输出发给它，在原来的工作树里接着改。',
  open_orca: '它停在 Orca 里，要你回一句或看一眼。',
  retry: '上一步没做成，再试一次；还不行就点开看原因。',
  accept: '接下这张卡，稍后选择执行位置。',
  start: '已接单。核对本机项目和执行器后在 Orca 启动 Codex。',
  workbench: '这张卡走的是旧流程，新的执行器还接不了。',
  clean: '清理每次都要你点头，先看清单和校验值再定。',
  answer: '答复先记在舰桥，它停手就送过去，不打断它。',
  propose: '出了就通知对方；给你自己的，出了就在 Orca 里开工。',
  ack: '点了就不再提醒你；盘空出来、设备恢复以后，这条自己消失。',
  pass: '它审完建议通过。看过报告再点：结论和报告进卡的讨论，5 秒内可撤销。',
  rework: '把报告退给接卡人，它的智能体照着改，改完再交回给你审。',
  review: '在 Orca 里起你的 Codex，只读地审一遍改动，用的是你的订阅；写好报告你再定通过还是要改。',
  merge: '请核对提交和项目要求的外部审查。确认后 5 秒内可撤销。',
  tidy: '先看完整清单。有本机改动、被忽略的产物、活跃会话或锁的工作树都保留。确认后 5 秒内可撤销。',
};

const DONE: Phase[] = ['returned', 'merged'];
const STEPS: Array<[Step, string]> = [['push', '推送'], ['handback', '交回证据'], ['test', '测试证据'], ['return', '交卡'], ['merge', '合并']];

export function phaseLabel(phase: Phase): string { return PHASES[phase].label; }
export function phaseTone(phase: Phase): Tone { return PHASES[phase].tone; }
export function isDone(card: CardView): boolean { return DONE.includes(card.phase); }

/** 审查卡各阶段怎么说。 */
const REVIEWING: Partial<Record<Phase, { label: string; tone: Tone }>> = {
  working: { label: '在审', tone: 'green' },
  ready: { label: '审查写好了', tone: 'orange' },
};

/** 卡现在怎样。停在额度上、到点舰桥让它接着做的写「等额度恢复」：不算等你。 */
export function cardState(card: CardView): { label: string; tone: Tone } {
  if (card.paused) return { label: '本机停写', tone: 'muted' };
  if (card.missing) return { label: '原会话失联', tone: 'orange' };
  if (card.permission) return { label: '原会话等许可', tone: 'orange' };
  if (card.phase === 'working' && card.launched && card.observed_at === null) return { label: '待核对会话', tone: 'blue' };
  if (card.phase === 'waiting' && card.quota?.resume_at) return { label: '等额度恢复', tone: 'blue' };
  if (card.kind === 'review') {
    if (card.phase === 'returned') return { label: `审查交了 · ${card.review?.verdict === 'pass' ? '通过' : '要改'}`, tone: 'muted' };
    return REVIEWING[card.phase] ?? PHASES[card.phase];
  }
  if (card.phase === 'failed' && card.review?.verdict === 'fail') return { label: '审查要改', tone: 'orange' };
  if (card.phase === 'returned' && card.awaiting) return { label: '等审查', tone: 'blue' };
  if (card.phase === 'returned' && card.receipt === false) return { label: '待核对回执', tone: 'orange' };
  return PHASES[card.phase];
}

/** 卡的标题：审查卡写成「审查「目标」」。 */
export function cardTitle(card: CardView): string {
  return card.kind === 'review' ? `审查「${card.goal}」` : card.goal;
}

/** 出卡框开头写「@成员 目标」就是出给别人（第 4 步「帮忙」）。 */
export function giveTo(text: string): { member: string; goal: string } | null {
  const match = /^@([A-Za-z0-9][A-Za-z0-9_.-]{0,79})\s+(\S[\s\S]*)$/.exec(text.trim());
  return match ? { member: match[1], goal: match[2].trim() } : null;
}

/** 出卡时交给的智能体：和舰桥后端 card_create 不写 agent 时一样。 */
export const CARD_AGENT = 'codex';

/** 本机时区的钟点：今天写「14:20」，明天写「明天 14:20」，再往后写「12月6日 14:20」。和舰桥后端一个写法。 */
export function clock(at: number, now: number): string {
  const when = new Date(at * 1000);
  const pad = (value: number) => String(value).padStart(2, '0');
  const time = `${pad(when.getHours())}:${pad(when.getMinutes())}`;
  const day = (date: Date) => Math.round(new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime() / 86_400_000);
  const days = day(when) - day(new Date(now * 1000));
  if (days === 0) return time;
  if (days === 1) return '明天 ' + time;
  return `${when.getMonth() + 1}月${when.getDate()}日 ${time}`;
}

/** 这个智能体的额度用完了、几点恢复：有卡停在额度上、说了恢复时间、还没到。和舰桥后端拦新卡是一个算法。 */
export function exhausted(cards: readonly CardView[], agent: string, now: number): number | null {
  const until = cards
    .filter((card) => card.agent === agent && card.phase === 'waiting' && !card.paused && !card.missing && !card.quota?.slot_reset)
    .map((card) => card.quota?.until ?? 0)
    .filter((at) => at > now);
  return until.length ? Math.max(...until) : null;
}

/** 本机页「额度」那一行：只说智能体自己说过的，哪个用完了、几点恢复、停着的卡怎么办。 */
export function quotaText(cards: readonly CardView[], now: number): string {
  const held = cards.filter((card) => card.phase === 'waiting' && card.quota && !card.paused && !card.missing && !card.permission);
  if (!held.length && cards.some(card => card.missing)) return '原会话失联，当前额度未知';
  if (!held.length) return '智能体没说用完';
  return [...new Set(held.map((card) => card.agent))].sort().map((agent) => {
    const mine = held.filter((card) => card.agent === agent);
    const until = Math.max(...mine.map((card) => card.quota?.until ?? 0));
    const name = agentName(agent);
    const head = until > now ? `${name} 用完，${clock(until, now)} 恢复` : until ? `${name} 已到预计恢复时间，待核实` : `${name} 用完，它没说几点恢复`;
    const auto = mine.filter((card) => card.quota?.resume_at).length;
    const you = mine.length - auto;
    return head + '；' + [auto ? `${auto} 张卡到点自动接着做` : '', you ? `${you} 张卡等你点「让它接着改」` : ''].filter(Boolean).join('，');
  }).join('。');
}

export function agentName(agent: string): string {
  if (agent === 'codex') return 'Codex';
  if (agent === 'claude') return 'Claude';
  return agent ? agent[0].toUpperCase() + agent.slice(1) : '智能体';
}

/** 秒级时间戳离现在多久。 */
export function ago(at: number, now: number): string {
  const seconds = Math.max(0, now - at);
  if (seconds < 60) return '刚刚';
  if (seconds < 3600) return `${Math.floor(seconds / 60)} 分钟前`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)} 小时前`;
  return `${Math.floor(seconds / 86400)} 天前`;
}

/** 新流程能直接开工的卡：交回分支是 handback/<你>/<工作号>。 */
export function isKernelOffer(offer: Offer): boolean {
  return offer.task !== false && offer.branch === `handback/${offer.to_member}/${offer.work_id}`;
}

function openAsks(card: CardView): Ask[] {
  return (card.asks ?? []).filter((ask) => !ask.reply);
}

const HOST_DISKS: Record<string, string> = { data: '数据盘', db: '数据库盘', repos: '仓库盘', shared: '共享盘' };

/** 设备名：舰艇自己那台叫「舰艇主机」，别的写成「设备（成员）」。 */
export function deviceName(device: string, hub: boolean): string {
  if (hub) return '舰艇主机';
  const at = device.indexOf(':');
  return at < 0 ? device : `${device.slice(at + 1)}（${device.slice(0, at)}）`;
}

function diskName(item: string, hub: boolean): string {
  if (hub && Object.hasOwn(HOST_DISKS, item)) return HOST_DISKS[item];
  return /^disk-\d+$/.test(item) ? '磁盘' : item;
}

/** 一条设备告警读成一张卡：标题说哪台怎么了，下面一句说后果、什么时候自己消失。 */
export function alertGate(alert: DeviceAlert, now: number): Gate {
  const where = deviceName(alert.device, alert.hub);
  const critical = alert.level === 'critical';
  const pct = alert.used_pct == null ? '' : ` ${Math.round(alert.used_pct)}%`;
  const text: Record<string, [string, string]> = {
    disk: [`${where}的${diskName(alert.item, alert.hub)}用了${pct}`,
      critical ? '超过 95%，满了会写不进文件。清出空间以后这条自己消失。' : '超过 90% 了。清出空间以后这条自己消失。'],
    offline: [`${where}一刻钟没报到`, '可能关机、断网，或者舰桥没开着。重新报上来以后这条自己消失。'],
    service: [`${where}的服务 ${alert.item} ${critical ? '停了' : '不正常'}`, '恢复以后这条自己消失。'],
  };
  const [title, line] = text[alert.kind] ?? [`${where}报上来的状态不是在线`, '恢复以后这条自己消失。'];
  return {
    key: 'alert:' + alert.id,
    kind: 'alert',
    project: '',
    workId: alert.id,
    ask: 0,
    options: [],
    rec: false,
    title,
    line,
    source: '舰艇 · 设备告警',
    since: ago(alert.since, now),
    act: 'ack',
    label: ACT_LABEL.ack,
    why: WHY.ack,
    other: '看设备',
    risk: null,
    bulk: false,
    error: critical,
  };
}

/** 「等你拍板」：严重设备告警和出错的卡在前，再按卡的新旧：它问你的话、等你的卡、它想出的卡；然后是普通设备提醒、舰艇出给你的卡，最后是清理请求。 */
export function gates(cards: readonly CardView[], offers: readonly Offer[], now: number, cleanups: readonly CleanOffer[] = [],
  alerts: readonly DeviceAlert[] = [], asks: readonly TeamAsk[] = [], tidy: TidyView | null = null): Gate[] {
  const ordered = [...cards];
  ordered.sort((a, b) => Number(b.attention === 'error') - Number(a.attention === 'error') || b.updated_at - a.updated_at);
  const started = new Set(cards.filter(card => card.kind !== 'review').map(card => card.project + '/' + card.work_id));
  const urgent = [...alerts].sort((a,b) => b.since - a.since).map(item => alertGate(item,now));
  const list = urgent.filter(item => item.error);
  for (const card of ordered) {
    if (card.paused) continue;
    const open = openAsks(card);
    for (const ask of open) if (ask.what.kind === 'question') list.push(questionGate(card, ask, ask.what, now));
    const asking = open.some((ask) => ask.what.kind === 'question');
    if (card.permission || ((card.attention === 'error' || card.attention === 'you') && (card.advice || !asking))) list.push(cardGate(card, now));
    for (const ask of open) if (ask.what.kind === 'card') list.push(proposalGate(card, ask, ask.what, now));
  }
  // 等你审查、等你合并（第 4 步）。这次交回已经在本机审着的，看审查卡自己的金卡。
  for (const ask of liveAsks(cards, asks)) list.push(teamGate(ask));
  list.push(...urgent.filter(item => !item.error));
  for (const offer of offers) {
    if (started.has(offer.project_id + '/' + offer.work_id)) continue;
    const kernel = isKernelOffer(offer);
    const act: Act = !kernel ? 'workbench' : offer.accepted ? 'start' : 'accept';
    list.push({
      key: 'offer:' + offer.project_id + '/' + offer.work_id,
      kind: 'offer',
      project: offer.project_id,
      workId: offer.work_id,
      ask: 0,
      options: [],
      rec: true,
      title: offer.goal,
      line: kernel ? '验收命令：' + offer.criteria.join(' ') : '验收条件：' + offer.criteria.join('；'),
      source: '舰艇 · ' + offer.project_id,
      since: '',
      act,
      label: ACT_LABEL[act],
      why: WHY[act],
      other: '',
      risk: null,
      bulk: false,
      error: false,
    });
  }
  for (const cleanup of cleanups) {
    const count = cleanup.targets.length;
    const first = cleanup.targets[0]?.path ?? '';
    list.push({
      key: 'clean:' + cleanup.id,
      kind: 'clean',
      project: '',
      workId: cleanup.id,
      ask: 0,
      options: [],
      rec: true,
      title: `舰艇请你清理 ${count} 个文件`,
      line: count > 1 ? `${first} 等 ${count} 个` : first,
      source: '舰艇 · 清理请求',
      since: '',
      act: 'clean',
      label: ACT_LABEL.clean,
      why: WHY.clean,
      other: '',
      risk: null,
      bulk: false,
      error: false,
    });
  }
  const spent = tidyGate(tidy);
  if (spent) list.push(spent);
  return list;
}

function clip(text: string, limit: number): string {
  const line = text.split('\n').map((item) => item.trim()).find(Boolean) ?? '';
  return line.length > limit ? line.slice(0, limit) + '…' : line;
}

/** 「清理 N 棵用完的工作树」（第 5 步）：卡都合并了、审查都交了。排在「等你拍板」最后，不进「全部按推荐」。 */
export function tidyGate(view: TidyView | null): Gate | null {
  const ready = view?.ready ?? [];
  if (!ready.length) return null;
  const names = ready.slice(0, 2).map((item) => `「${clip(item.goal, 16)}」`).join('');
  return {
    key: 'tidy',
    kind: 'tidy',
    project: '',
    workId: '',
    ask: 0,
    options: [],
    rec: false,
    title: `清理 ${ready.length} 棵用完的工作树`,
    line: `${names}${ready.length > 2 ? ` 等 ${ready.length} 棵` : ''}：卡都合并了、审查都交了`,
    source: '本机 · Orca',
    since: '',
    act: 'tidy',
    label: ACT_LABEL.tidy,
    why: WHY.tidy,
    other: '',
    risk: null,
    bulk: false,
    error: false,
  };
}

/** 本机页「Orca 工作树」那一行。 */
export function tidyText(view: TidyView | null): string {
  if (!view) return '在查';
  const parts = [
    view.ready.length ? `${view.ready.length} 棵用完了，可以清理` : '',
    view.kept.length ? `${view.kept.length} 棵留着：${view.kept[0].kept ?? ''}` : '',
  ].filter(Boolean);
  return parts.length ? parts.join('；') : '没有用完的';
}

/** 清完说什么。 */
export function tidiedText(result: Tidied): string {
  const head = result.removed ? `清理了 ${result.removed} 棵工作树` : '一棵都没清';
  return result.kept.length ? `${head}；${result.kept.length} 棵没动：${result.kept[0]}` : head;
}

export interface RadarRow { key: string; title: string; sub: string; url: string }

/** 「今天」页底下的风向：最多三条，标题、一句摘要、来源和日期。 */
export function radarRows(items: readonly RadarItem[]): RadarRow[] {
  return items.slice(0, 3).map((item) => {
    const when = new Date(item.published_at);
    const date = Number.isNaN(when.getTime()) ? '' : `${when.getMonth() + 1}月${when.getDate()}日`;
    return {
      key: `radar:${item.source}:${item.id}`,
      title: item.title,
      sub: [clip(item.summary, 60), item.source, date].filter(Boolean).join(' · '),
      url: item.url,
    };
  });
}

/** 还要你动手的审查、合并：这次交回已经在本机审着的，不算。 */
export function liveAsks(cards: readonly CardView[], asks: readonly TeamAsk[]): TeamAsk[] {
  return asks.filter((ask) => ask.kind !== 'review'
    || !cards.some((card) => card.kind === 'review' && card.project === ask.project && card.work_id === ask.work_id && card.review?.head_sha === ask.head_sha));
}

/** 等你审查、等你合并的一张卡。 */
function teamGate(ask: TeamAsk): Gate {
  const review = ask.kind === 'review';
  return {
    team: ask,
    key: `team:${ask.kind}:${ask.project}/${ask.work_id}`,
    kind: ask.kind,
    project: ask.project,
    workId: ask.work_id,
    ask: 0,
    options: [],
    rec: review,
    title: ask.goal,
    line: review ? `${ask.worker} 交回了，请你审一次`
      : ask.reviewer ? `${ask.reviewer} 审查过了，测试也过了` : `${ask.worker} 交回了，测试过了`,
    source: review ? '舰艇 · 请你审查' : '舰艇 · 可以合并',
    since: '',
    act: ask.kind,
    label: ACT_LABEL[ask.kind],
    why: WHY[ask.kind],
    other: '',
    risk: null,
    bulk: false,
    error: false,
  };
}

function cardGate(card: CardView, now: number): Gate {
  const act: Act = card.permission ? 'open_orca' : card.advice ?? 'open_orca';
  const risky = card.risk === 'risky';
  const reviewing = card.kind === 'review';
  // 停在额度上、交给你的卡：恢复了再点，不进「全部按推荐」。
  const spent = card.phase === 'waiting' && Boolean(card.quota) && act === 'nudge';
  return {
    local: card,
    key: 'card:' + runKey(card),
    kind: 'card',
    project: card.project,
    workId: card.work_id,
    ask: 0,
    options: [],
    rec: !risky,
    title: cardTitle(card),
    line: card.reason ?? card.note ?? phaseLabel(card.phase),
    source: `Orca · ${agentName(card.agent)}${reviewing ? (card.phase === 'ready' ? ' 审完了' : ' 在审') : ''}`,
    since: ago(card.updated_at, now),
    act,
    label: card.permission ? '去原会话处理许可' : ACT_LABEL[act],
    why: card.permission ? '此处只打开核实过的工作树。回答问题不会同意运行。' : risky ? '先点开看它改了什么，确认没动验收标准再交回。' : spent ? '额度恢复了再点：替你跟它说接着做刚才没做完的事。' : WHY[act],
    other: reviewing ? '看报告' : '看一眼',
    risk: card.risk,
    bulk: !spent && card.risk === 'safe' && (act === 'hand_back' || act === 'nudge'),
    error: card.attention === 'error',
  };
}

/** 它问你的一句话：问题是标题，选项各是一个按钮；回答先记在舰桥，它停手才送。 */
function questionGate(card: CardView, ask: Ask, what: { text: string; options: string[] }, now: number): Gate {
  return {
    local: card,
    key: askKey(card, ask.id),
    kind: 'ask',
    project: card.project,
    workId: card.work_id,
    ask: ask.id,
    options: what.options,
    rec: false,
    title: what.text,
    line: '卡：' + card.goal,
    source: `Orca · ${agentName(card.agent)} 问你`,
    since: ago(ask.at, now),
    act: 'answer',
    label: ACT_LABEL.answer,
    why: WHY.answer,
    other: '',
    risk: null,
    bulk: false,
    error: false,
  };
}

/** 它想出的一张卡：出给别人的进对方的「待接」，出给你的出了就开工。 */
function proposalGate(card: CardView, ask: Ask, what: { goal: string; to: string | null }, now: number): Gate {
  return {
    local: card,
    key: askKey(card, ask.id),
    kind: 'propose',
    project: card.project,
    workId: card.work_id,
    ask: ask.id,
    options: [],
    rec: false,
    title: what.goal,
    line: (what.to ? `它想请 ${what.to} 帮忙` : '它想给你拆一张卡，出了就在 Orca 里开工') + ' · 来自「' + card.goal + '」',
    source: `Orca · ${agentName(card.agent)} 想出卡`,
    since: ago(ask.at, now),
    act: 'propose',
    label: what.to ? `出卡给 ${what.to}` : '出卡，交给 Orca',
    why: what.to ? '出了就进对方的「待接」，对方点了才开工。' : '出了就在 Orca 里起 Codex 来办，用的是你的订阅。',
    other: '不出',
    risk: null,
    bulk: false,
    error: false,
  };
}

export interface Bulk { count: number; skipped: number; summary: string }

/** 「全部按推荐」只批安全的、在这里就能办的：交回和让它接着改。 */
export function bulkPlan(list: readonly Gate[]): Bulk {
  const picked = list.filter((gate) => gate.bulk);
  const skipped = list.filter((gate) => gate.kind === 'card' && gate.risk === 'risky').length;
  const handBack = picked.filter((gate) => gate.act === 'hand_back').length;
  const nudge = picked.length - handBack;
  const parts = [handBack ? `交回 ${handBack} 件` : '', nudge ? `让 ${nudge} 件接着改` : ''].filter(Boolean);
  return { count: picked.length, skipped, summary: parts.join('，') };
}

export interface Stats { gates: number; doing: number; back: number; broken: number; alerts: number; severe: boolean }

export function stats(cards: readonly CardView[], list: readonly Gate[]): Stats {
  const alerts = list.filter((gate) => gate.kind === 'alert');
  return {
    gates: list.length,
    doing: cards.filter((card) => !isDone(card)).length,
    back: cards.filter(isDone).length,
    broken: cards.filter((card) => card.phase === 'broken').length,
    alerts: alerts.length,
    severe: alerts.some((gate) => gate.error),
  };
}

/** 侧栏「今天」的角标：只数等你和出错。 */
export function badge(list: readonly Gate[]): string {
  return list.length ? String(list.length) : '';
}

export function headline(vessel: VesselView | null, numbers: Stats): string {
  if (!vessel?.configured) return '还没连上舰艇。连上后，一句话就能出卡交给 Orca。';
  if (vessel.auth_expired) return '舰艇的设备令牌失效了，去本机页重新连接。';
  const doing = numbers.doing ? `${numbers.doing} 张卡在做` : '没有在做的卡';
  return numbers.gates ? `${numbers.gates} 件事等你拍板，${doing}` : `没有等你拍板的事，${doing}`;
}

export type Tab = 'doing' | 'back' | 'given';
export interface Row {
  local: CardView;
  key: string; workId: string; title: string; sub: string; state: string; tone: Tone;
  unseen: boolean; risky: boolean; act: Advice | null; label: string;
}

export function rows(cards: readonly CardView[], tab: Tab, now: number): Row[] {
  return cards.filter((card) => isDone(card) === (tab === 'back')).map((card) => ({
    local: card,
    key: 'row:' + runKey(card),
    workId: card.work_id,
    title: cardTitle(card),
    sub: [card.project, agentName(card.agent), ago(card.updated_at, now)].join(' · '),
    state: cardState(card).label,
    tone: cardState(card).tone,
    unseen: card.attention === 'unseen',
    risky: card.risk === 'risky',
    act: card.paused ? null : card.advice,
    label: card.advice ? ACT_LABEL[card.advice] : '',
  }));
}

export interface GivenRow {
  team?: TeamAsk;
  key: string; project: string; workId: string; title: string; sub: string; state: string; tone: Tone;
  act: 'review' | 'merge' | null; label: string;
}

const GIVEN: Record<GivenState, { label: string; tone: Tone }> = {
  open: { label: '等对方接', tone: 'muted' },
  doing: { label: '在做', tone: 'green' },
  checking: { label: '在交回', tone: 'blue' },
  review: { label: '等你审查', tone: 'orange' },
  reviewing: { label: '在审查', tone: 'blue' },
  rework: { label: '在改', tone: 'blue' },
  merge: { label: '可以合并', tone: 'orange' },
  merged: { label: '已合并', tone: 'muted' },
};

function firstLine(text: string): string {
  const line = text.split('\n').map((item) => item.trim()).find(Boolean) ?? '';
  return line.length > 40 ? line.slice(0, 40) + '…' : line;
}

/** 「出给别人」：你出给别人的卡走到哪了、最新一句进展；等你审查、等你合并的带上按钮。 */
export function givenRows(given: readonly GivenCard[], asks: readonly TeamAsk[], now: number): GivenRow[] {
  return given.map((card) => {
    const ask = asks.find((item) => item.project === card.project && item.work_id === card.work_id);
    // 能合的才写「可以合并」；在本机审着的写「你在审」。
    const state = card.state === 'merge' && ask?.kind !== 'merge' ? { label: '等合并', tone: 'blue' as const }
      : card.state === 'review' && ask?.kind !== 'review' ? { label: '你在审', tone: 'blue' as const } : GIVEN[card.state];
    // 你点「要改」时补的一句在报告最前面（「审查人说：……」）：这一行就写这一句。
    const latest = card.state === 'rework' && card.review ? `你说要改：${firstLine(card.review.text).replace(/^审查人说：/, '')}`
      : card.progress ? `${firstLine(card.progress.text)} · ${ago(card.progress.at, now)}` : '';
    return {
      team: ask,
      key: 'given:' + card.project + '/' + card.work_id,
      project: card.project,
      workId: card.work_id,
      title: card.goal,
      sub: [card.project, `给 ${card.to_member}`, latest].filter(Boolean).join(' · '),
      state: state.label,
      tone: state.tone,
      act: ask?.kind ?? null,
      label: ask ? ACT_LABEL[ask.kind] : '',
    };
  });
}

export interface SheetLine { text: string; note: string }
export interface SheetFile { path: string; stat: string; risky: boolean }
export interface Check { label: string; note: string; state: 'ok' | 'bad' | 'wait' }
export interface StepView { label: string; state: 'done' | 'now' | 'todo' }
export type DrawerAct = Advice | 'verify' | 'web' | 'hand_back_merge';
/** 抽屉里「它问你、它想出的卡」的一行。 */
export interface AskRow {
  key: string; id: number; kind: 'question' | 'card'; label: string; text: string; options: string[];
  state: string; tone: Tone; reply: string; open: boolean; when: string;
}
export interface Sheet {
  title: string;
  state: string;
  tone: Tone;
  given: SheetLine[];
  /** 它经「取知识」读过的文档和 Skill，新的在前。 */
  used: SheetLine[];
  bounds: SheetLine[];
  actual: string;
  files: SheetFile[];
  more: number;
  risk: string;
  checks: Check[];
  passed: string;
  steps: StepView[];
  said: { text: string; when: string; delivery: string; tone: Tone } | null;
  output: string;
  acts: Array<{ act: DrawerAct; label: string; primary: boolean }>;
  asks: AskRow[];
  notes: Array<{ text: string; when: string }>;
  summary: { text: string; when: string } | null;
  /** 审查：审查卡上是它写的报告；做活的卡上是审查人退回的意见。 */
  review: { title: string; meta: string; text: string } | null;
}

const FILE_LIMIT = 20;

/** 点开一张卡：任务单（给了它什么、它能动什么、它实际动了什么）、验收、交回进度。 */
export function sheet(card: CardView, now: number): Sheet {
  const checked = card.checked;
  const reviewing = card.kind === 'review';
  const given: SheetLine[] = [
    { text: card.goal, note: reviewing ? '卡的目标' : '目标' },
    { text: card.criteria.join(' ') || '没有', note: '验收命令，出卡时锁定' },
  ];
  if (card.prompt) given.push({ text: card.prompt, note: '说明' });
  if (card.round) {
    const stage = card.missing ? '原会话失联' : card.observed_at ? '会话已核实' : card.launched ? '已登记，待核实会话' : card.accepted ? '已接单' : '待接单';
    const seen = card.observed_at ? ' · 最后确认 ' + ago(card.observed_at, now) : '';
    given.push({ text: `${card.device || '设备待核实'} · 第 ${card.round} 轮 · ${stage}${seen}`, note: reviewing ? '审查现场' : '执行现场' });
    if (!card.pin && card.base_sha) given.push({ text: card.base_sha, note: '任务基线' });
  }
  if (card.pin) {
    given.push({ text: `${card.pin.base_sha} → ${card.pin.head_sha}`, note: '本次基线和交回提交' },
      { text: card.pin.command_sha256, note: '验收命令 SHA-256' },
      { text: card.pin.output_sha256, note: '测试输出 SHA-256' });
  }
  if (reviewing) given.push({ text: `${card.worker ?? ''} 交回的提交 ${(card.review?.head_sha ?? '').slice(0, 8)}`, note: '审的是' });
  given.push({ text: `${card.project} · ${card.work_id}`, note: '项目和工作号' });
  const config = new Set(checked?.test_config ?? []);
  const files = (checked?.files ?? []).map((file) => ({
    path: file.path, stat: `+${file.insertions} −${file.deletions}`, risky: config.has(file.path),
  }));
  return {
    title: cardTitle(card),
    state: [cardState(card).label, card.note].filter(Boolean).join(' · '),
    tone: cardState(card).tone,
    given,
    used: [...(card.used ?? [])].reverse().map((item) => item.kind === 'skill'
      ? { text: item.path.replace(/^skills\//, ''), note: `Skill · ${ago(item.at, now)}` }
      : { text: item.title || item.path, note: `${item.title ? item.path + ' · ' : ''}${ago(item.at, now)}` }),
    bounds: reviewing ? [
      { text: '只读：看改动，需要就跑验收命令', note: '不改文件、不提交、不推送' },
      { text: '你点「通过」或「要改」才交', note: '结论和报告进卡的讨论' },
    ] : [
      { text: '这台电脑上的文件和命令', note: 'Orca 默认跳过确认' },
      { text: '能推到舰艇，进不了主线', note: '合并前舰艇复核提交、测试和改动范围' },
    ],
    actual: actual(card),
    files: files.slice(0, FILE_LIMIT),
    more: Math.max(0, files.length - FILE_LIMIT),
    risk: config.size ? `改了验收命令所在的文件：${[...config].join('、')}，标为有风险` : '',
    ...(reviewing ? { checks: [], passed: '' } : verdict(card)),
    steps: reviewing ? [] : steps(card),
    said: said(card.said, now),
    output: checked?.tail ?? '',
    acts: drawerActs(card),
    asks: askRows(card, now),
    notes: (card.progress ?? []).map((note) => ({
      text: note.text, when: noteTime(note, now),
    })).reverse(),
    summary: card.summary && !reviewing ? { text: card.summary.text, when: noteTime(card.summary, now) } : null,
    review: reviewPart(card, now),
  };
}

/** 抽屉里的「审查」：审查卡上是它写的报告和建议；做活的卡上是审查人退回的意见。 */
function reviewPart(card: CardView, now: number): Sheet['review'] {
  const review = card.review;
  if (!review?.text) return null;
  const word = review.verdict === 'pass' ? '通过' : '要改';
  if (card.kind === 'review') {
    return { title: '它写的审查报告', meta: `${review.sent ? '你交的' : '它建议'}：${word} · ${ago(review.at, now)}`, text: review.text };
  }
  return review.verdict === 'fail' ? { title: `${review.reviewer} 说要改`, meta: ago(review.at, now), text: review.text } : null;
}

/** 新的在前。问你的话：等你回答、答了还没送、送过去了；想出的卡：等你点头、出了、没出。 */
function askRows(card: CardView, now: number): AskRow[] {
  return (card.asks ?? []).map((ask): AskRow => {
    const key = askKey(card, ask.id);
    const reply = ask.reply;
    const when = ago(ask.at, now);
    if (ask.what.kind === 'question') {
      return {
        key, id: ask.id, kind: 'question', label: '它问你', text: ask.what.text, options: ask.what.options,
        state: !reply ? '等你回答' : reply.sent ? '送过去了' : reply.delivery?.outcome === 'refused' ? '未收下，去原会话核对'
          : reply.delivery?.outcome === 'unknown' ? '送达未知，未重发' : '答了，它停手就送',
        tone: !reply ? 'orange' : reply.sent ? 'green' : reply.delivery ? 'orange' : 'blue',
        reply: reply ? '你答：' + reply.text : '', open: !reply, when,
      };
    }
    return {
      key, id: ask.id, kind: 'card', label: ask.what.to ? `它想请 ${ask.what.to} 帮忙` : '它想给你拆一张卡',
      text: ask.what.goal, options: [],
      state: !reply ? '等你点头' : reply.work_id ? `出了 · ${reply.work_id}` : '没出',
      tone: !reply ? 'orange' : reply.work_id ? 'green' : 'muted',
      reply: '', open: !reply, when,
    };
  }).reverse();
}

function actual(card: CardView): string {
  if (card.kind === 'review') return card.review?.text ? '报告写好了，见上面的「审查」。' : '还在审。它只读，不改文件。';
  const checked = card.checked;
  if (checked) {
    const add = checked.files.reduce((sum, file) => sum + file.insertions, 0);
    const del = checked.files.reduce((sum, file) => sum + file.deletions, 0);
    return `改了 ${checked.files.length} 个文件，+${add} −${del}，都已提交。`;
  }
  if (card.phase === 'starting') return '还没开工。';
  if (card.phase === 'verifying') return '在验收，跑完就列出改了哪些文件。';
  return '还在做。它停手后，舰桥列出改了哪些文件。';
}

function verdict(card: CardView): { checks: Check[]; passed: string } {
  const checked = card.checked;
  const back = Boolean(card.receipt);
  const pending = card.awaiting ? `等 ${card.awaiting} 审查`
    : card.phase === 'returning' ? '在交回' : card.step === 'return' || isDone(card) ? '待核对本版回执' : '尚未收到';
  const test: Check = !checked
    ? { label: '锁定的验收测试', note: card.phase === 'verifying' ? '在跑' : '停手后自动跑', state: 'wait' }
    : checked.passed
      ? { label: '锁定的验收测试', note: '过了', state: 'ok' }
      : { label: '锁定的验收测试', note: `没过，退出码 ${checked.exit_code ?? '未知'}`, state: 'bad' };
  const checks: Check[] = [
    test,
    checked
      ? { label: '改动', note: `${checked.files.length} 个文件`, state: 'ok' }
      : { label: '改动', note: '验收时列出', state: 'wait' },
    back
      ? { label: '舰艇回执', note: '本版已核实', state: 'ok' }
      : { label: '舰艇回执', note: pending, state: 'wait' },
    card.phase === 'merged'
      ? { label: '合并', note: '已合并', state: 'ok' }
      : { label: '合并', note: back ? '等有合并权限的人' : '复核过了再合并', state: 'wait' },
  ];
  return { checks, passed: `${checks.filter((check) => check.state === 'ok').length} / ${checks.length}` };
}

function steps(card: CardView): StepView[] {
  if (isDone(card) && !card.step) return STEPS.map(([step, label]) => {
    if (step === 'merge') return { label, state: card.phase === 'merged' ? 'done' : 'todo' };
    return { label, state: card.receipt ? 'done' : 'todo' };
  });
  if (card.phase !== 'returning' && !card.step) return [];
  const at = STEPS.findIndex(([step]) => step === (card.step ?? 'push'));
  return STEPS.map(([, label], index) => ({ label, state: index < at ? 'done' : index === at ? 'now' : 'todo' }));
}

function said(value: Said | null, now: number): Sheet['said'] {
  if (!value) return null;
  const text = value.text.length > 300 ? value.text.slice(0, 300) + '…' : value.text;
  const when = ago(value.at, now);
  if (value.delivery.outcome === 'sent') return { text, when, delivery: '已送到', tone: 'green' };
  if (value.delivery.outcome === 'refused') return { text, when, delivery: '没送到', tone: 'red' };
  return { text, when, delivery: '不知道送到没有，去 Orca 看一眼', tone: 'orange' };
}

function drawerActs(card: CardView): Sheet['acts'] {
  const acts: Sheet['acts'] = [];
  if (card.kind === 'review') {
    // 报告写好了：通过、要改都摆出来，照它的建议推荐；舰艇没收报告就只交结论。
    if (card.phase === 'ready') {
      const pass = card.review?.verdict === 'pass';
      const brief = card.review?.refused ? '只交结论：' : '';
      acts.push({ act: 'pass', label: brief + ACT_LABEL.pass, primary: pass }, { act: 'rework', label: brief + ACT_LABEL.rework, primary: !pass });
    } else if (card.advice) {
      acts.push({ act: card.advice, label: ACT_LABEL[card.advice], primary: true });
    }
    if (!isDone(card) && card.phase !== 'starting' && card.advice !== 'open_orca') acts.push({ act: 'open_orca', label: '在 Orca 里打开', primary: false });
    return acts;
  }
  if (card.advice) acts.push({ act: card.advice, label: ACT_LABEL[card.advice], primary: true });
  if (card.advice === 'hand_back' && card.pin && card.risk === 'safe')
    acts.push({ act: 'hand_back_merge', label: '交回并尝试合并本版', primary: false });
  if (card.worktree && ['waiting', 'ready', 'failed'].includes(card.phase)) acts.push({ act: 'verify', label: '重新验收', primary: false });
  if (card.worktree && card.phase === 'returned' && card.receipt) acts.push({ act: 'verify', label: '跟进主线并重验', primary: false });
  if (isDone(card)) acts.push({ act: 'web', label: '在舰艇里看', primary: false });
  else if (card.advice !== 'open_orca' && card.phase !== 'starting') acts.push({ act: 'open_orca', label: '在 Orca 里打开', primary: false });
  return acts;
}

export interface OrcaState { text: string; tone: Tone }

/** 侧栏「干活的地方」里 Orca 的一句话。 */
export function orcaState(items: readonly SetupItem[] | null, doing: number): OrcaState {
  if (!items) return { text: '在查', tone: 'muted' };
  const bad = (key: string) => items.some((item) => item.key === key && !item.ok);
  if (bad('error')) return { text: '查不到', tone: 'orange' };
  if (bad('cli')) return { text: '没装', tone: 'red' };
  if (bad('running')) return { text: '没开', tone: 'orange' };
  if (bad('hooks') || bad('repo')) return { text: '要配一下', tone: 'orange' };
  return { text: doing ? `${doing} 张卡在这里做` : '开着，没有卡', tone: 'green' };
}

const SETUP_LABEL: Record<string, string> = {
  cli: '命令行', running: '在运行', hooks: '状态钩子', repo: '项目仓库', tools: '舰桥的工具', error: '状态',
};

export interface SetupRow { key: string; label: string; text: string; state: 'ok' | 'bad'; fix: boolean }
export interface SetupView { rows: SetupRow[]; summary: string; fixable: boolean }

/** 「一键配好 Orca」：舰桥的工具要改 Codex 的设置，不在一键里，要你点它自己那一行的按钮。 */
export function setupView(items: readonly SetupItem[] | null): SetupView {
  if (!items) return { rows: [], summary: '在查 Orca…', fixable: false };
  const rows: SetupRow[] = items.map((item) => ({
    key: item.key,
    label: SETUP_LABEL[item.key] ?? item.key,
    text: item.text.replace(/^命令行：/, ''),
    state: item.ok ? 'ok' : 'bad',
    fix: !item.ok && Boolean(item.fix),
  }));
  const bad = items.filter((item) => !item.ok);
  const fixable = bad.some((item) => !['cli', 'error', 'tools'].includes(item.key));
  if (bad.some((item) => item.key === 'error')) return { rows, summary: '查不到 Orca 的状态', fixable: false };
  if (bad.some((item) => item.key === 'cli')) return { rows, summary: '这台电脑上没找到 Orca，先装上它', fixable: false };
  return { rows, summary: bad.length ? `${bad.length} 项要配` : '都配好了', fixable };
}

// ---------- 设置抽屉：连接舰艇、清理目录、设备健康、舰艇的清理请求 ----------

/** 抽屉标题下的那句状态。 */
export interface StateLine { text: string; tone: Tone }

/** 舰艇地址只显示主机和端口；认不出来就原样。 */
export function hostOf(endpoint: string): string {
  try {
    return new URL(endpoint).host;
  } catch {
    return endpoint;
  }
}

export function vesselLine(vessel: VesselView | null): StateLine {
  if (!vessel?.configured) return { text: '没连上', tone: 'muted' };
  if (vessel.auth_expired) return { text: '设备令牌失效了，填新的令牌再连一次', tone: 'red' };
  const where = vessel.endpoint ? ' · ' + hostOf(vessel.endpoint) : '';
  return vessel.connected ? { text: '已连上' + where, tone: 'green' } : { text: '连不上' + where, tone: 'orange' };
}

export interface CleanSettings { enabled: boolean; roots: string[] }

export function cleanLine(settings: CleanSettings): StateLine {
  return settings.enabled ? { text: `允许清理 ${settings.roots.length} 个目录`, tone: 'green' } : { text: '没给', tone: 'muted' };
}

export const CLEAN_ROOT_LIMIT = 32;

/** 存之前先在本机查一遍：开着就至少要一个目录，最多 32 个，都得是绝对路径；重复的只留一个。 */
export function cleanPlan(enabled: boolean, text: string): { roots: string[]; error: string } {
  const roots = [...new Set(splitRoots(text))];
  if (enabled && !roots.length) return { roots, error: '至少填一个目录；不想接收，就关掉上面的开关。' };
  if (roots.length > CLEAN_ROOT_LIMIT) return { roots, error: `最多 ${CLEAN_ROOT_LIMIT} 个目录。` };
  const relative = roots.find((root) => !/^(?:\/|[A-Za-z]:[\\/]|\\\\)/.test(root));
  return { roots, error: relative ? `「${relative}」不是绝对路径。` : '' };
}

export function healthLine(view: HealthView): StateLine {
  if (!view.enabled) return { text: '关着 · 现在什么都不报', tone: 'muted' };
  return view.error ? { text: '开着，这次没报上：' + view.error, tone: 'orange' } : { text: '开着 · 连着舰艇时每分钟报一次', tone: 'green' };
}

/** 容量：和舰艇「设备」页一个算法，两边看到的数一样。 */
export function bytes(value: number | null): string {
  if (value === null || !Number.isFinite(value) || value < 0) return '—';
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  let size = value;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size >= 100 || unit === 0 ? Math.round(size) : size.toFixed(1)} ${units[unit]}`;
}

export interface Fact { label: string; value: string }

/** 报给舰艇的那几项，读成一行一项。 */
export function healthRows(view: HealthView): Fact[] {
  const report = healthReport(view);
  const disk = report.disks[0] ?? { used_pct: null, used: null, total: null, free: null };
  return [
    { label: '状态', value: report.status === 'online' ? '在线' : report.status },
    { label: '主盘用了', value: disk.used_pct === null ? '—' : `${Math.round(disk.used_pct)}%` },
    { label: '已用', value: bytes(disk.used) },
    { label: '总共', value: bytes(disk.total) },
    { label: '还剩', value: bytes(disk.free) },
  ];
}

export interface CleanTarget { path: string; blake2b: string }
/** clean_preview：本机核对过的一张清理单，凭 ticket 去清或不清。 */
export interface CleanPreview {
  ticket: string;
  offer: { id: string; targets: CleanTarget[] };
  guard_warnings?: string[];
  requires_guard_confirm?: boolean;
}
export interface SweepView {
  title: string;
  state: string;
  tone: Tone;
  files: string[];
  more: number;
  /** 多步门卫的提醒，一条一行；没有就是空的。 */
  notice: string[];
  /** 点「清理」时要不要带上门卫的二次确认。 */
  confirm: boolean;
  /** 每个文件的路径和 BLAKE2b，原样。 */
  hashes: string;
}

/** 舰艇的清理请求在本机核对过以后：清哪些、门卫怎么说、点「清理」会带上什么。 */
export function sweepView(preview: CleanPreview): SweepView {
  const targets = preview.offer.targets;
  const plan = formatCleanConfirm(targets, preview.guard_warnings, preview.requires_guard_confirm);
  const notice = (preview.guard_warnings ?? []).map((item) => item.trim()).filter(Boolean);
  const flagged = notice.length > 0 || plan.confirmGuard;
  if (plan.confirmGuard) notice.push(notice.length ? '点「清理」就算你确认了上面的提醒。' : '多步门卫要你再确认一次，点「清理」就算确认了。');
  return {
    title: `舰艇请你清理 ${targets.length} 个文件`,
    state: flagged ? '核对过了，多步门卫有提醒' : '核对过了：都在你允许的目录里，校验值对得上',
    tone: flagged ? 'orange' : 'green',
    files: targets.slice(0, FILE_LIMIT).map((target) => target.path),
    more: Math.max(0, targets.length - FILE_LIMIT),
    notice,
    confirm: plan.confirmGuard,
    hashes: plan.target,
  };
}

// ---------- 审查方向防呆、验收/发布分叉确认与弹窗执行锁 ----------

export const CUSTOM_REVIEW_PRESET = '__custom__';
export type ReviewDecisionKind = 'approve' | 'reject';
export type PresetDirection = 'approve' | 'reject' | 'custom';

export interface ReviewPresetOption {
  value: string;
  label: string;
}

export interface ReviewNotePicker {
  selected: string;
  customText: string;
  /** 可选预设列表，按标签前缀 `✕` 判定打回方向，其余判定为通过方向。 */
  presets?: readonly ReviewPresetOption[];
  /** 可选显式方向覆盖。 */
  direction?: PresetDirection;
}

export type ReviewNoteResult =
  | { ok: true; note: string; direction: PresetDirection }
  | { ok: false; reason: string; focus: 'custom' | 'select'; direction: PresetDirection };

/** 从预设选项推断说明方向：`__custom__` 为自定义，`✕` 前缀为打回，其余为通过。 */
export function presetDirection(picker: ReviewNotePicker): PresetDirection {
  if (picker.selected === CUSTOM_REVIEW_PRESET) return 'custom';
  if (picker.direction) return picker.direction;
  const option = picker.presets?.find((item) => item.value === picker.selected);
  const label = option ? option.label : picker.selected;
  return /^\s*✕/.test(label) ? 'reject' : 'approve';
}

/** 方向防呆：选 `✓` 通过预设点打回拒、选 `✕` 打回预设点通过拒、`__custom__` 空文本点打回拒，非空与预设+补充拼接放行。 */
export function reviewNoteFor(
  picker: ReviewNotePicker,
  decision: ReviewDecisionKind,
  fallback = '',
): ReviewNoteResult {
  const direction = presetDirection(picker);
  const extra = picker.customText.trim();
  const base = picker.selected === CUSTOM_REVIEW_PRESET ? '' : picker.selected.trim();
  const note = picker.selected === CUSTOM_REVIEW_PRESET
    ? extra
    : (base && extra ? `${base}（${extra}）` : (base || extra));

  if (decision === 'reject') {
    if (direction === 'reject' || (direction === 'custom' && note.length > 0)) {
      return { ok: true, note, direction };
    }
    return {
      ok: false,
      reason: '打回需选择「✕ 打回」类预设，或在输入框填写打回理由',
      focus: 'custom',
      direction,
    };
  }

  if (direction === 'reject') {
    return {
      ok: false,
      reason: '当前选择的是「✕ 打回」类说明，请改选「✓」通过类预设或自定义说明后再点通过',
      focus: 'select',
      direction,
    };
  }
  return { ok: true, note: note || fallback.trim(), direction };
}

export interface ReleaseTargetInfo {
  repository?: string | null;
  branch?: string | null;
}

export interface ApproveConfirmPlan {
  needsConfirm: boolean;
  title: string;
  desc: string;
  meta: string;
  okLabel: string;
  alternateLabel: string | null;
  cancelLabel: string;
  primaryPayload: { decision: 'approve'; auto_release: boolean };
  alternatePayload: { decision: 'approve'; auto_release: false } | null;
}

/** 验收确认分叉计划：区分「验收并通过/发布（带仅验收不发布备选）」与「仅验收不发布」。 */
export function approveConfirmPlan(
  hasReleaseTarget: boolean,
  target: ReleaseTargetInfo | null = null,
): ApproveConfirmPlan {
  if (hasReleaseTarget) {
    const branch = target?.branch?.trim() || '目标分支';
    const meta = [target?.repository?.trim(), target?.branch?.trim()].filter(Boolean).join(' · ');
    return {
      needsConfirm: true,
      title: '确认验收并发布',
      desc: `验收通过后将合入 ${branch} 并触发发布流程；如需先不发布，请选「仅验收不发布」。`,
      meta,
      okLabel: '验收并通过/发布',
      alternateLabel: '仅验收不发布',
      cancelLabel: '取消',
      primaryPayload: { decision: 'approve', auto_release: true },
      alternatePayload: { decision: 'approve', auto_release: false },
    };
  }
  return {
    needsConfirm: false,
    title: '确认验收通过',
    desc: '仅记录验收通过，不触发合入或发布。',
    meta: '',
    okLabel: '仅验收不发布',
    alternateLabel: null,
    cancelLabel: '取消',
    primaryPayload: { decision: 'approve', auto_release: false },
    alternatePayload: null,
  };
}

export interface ConfirmModalState {
  open: boolean;
  running: boolean;
  activeAction: 'primary' | 'alternate' | null;
  error: string;
}

export type ConfirmModalEvent =
  | { type: 'open' }
  | { type: 'start'; action: 'primary' | 'alternate' }
  | { type: 'succeed' }
  | { type: 'fail'; error: string }
  | { type: 'escape' }
  | { type: 'cancel' }
  | { type: 'close' };

export interface ConfirmModalTransition {
  state: ConfirmModalState;
  blocked: boolean;
  preventDefault: boolean;
  controlsLocked: boolean;
}

export function confirmModalState(): ConfirmModalState {
  return { open: false, running: false, activeAction: null, error: '' };
}

export function canDismissConfirmModal(state: ConfirmModalState): boolean {
  return !state.running;
}

/** 弹窗执行锁纯状态机：执行期禁 Esc / 取消 / 关闭并防重复提交；失败留窗解锁，成功关闭复位。 */
export function confirmModalStep(
  state: ConfirmModalState,
  event: ConfirmModalEvent,
): ConfirmModalTransition {
  switch (event.type) {
    case 'open':
      return {
        state: { open: true, running: false, activeAction: null, error: '' },
        blocked: false,
        preventDefault: false,
        controlsLocked: false,
      };
    case 'start':
      if (!state.open || state.running) {
        return { state, blocked: true, preventDefault: false, controlsLocked: state.running };
      }
      return {
        state: { open: true, running: true, activeAction: event.action, error: '' },
        blocked: false,
        preventDefault: false,
        controlsLocked: true,
      };
    case 'escape':
    case 'cancel':
    case 'close':
      if (state.running) {
        return { state, blocked: true, preventDefault: true, controlsLocked: true };
      }
      return {
        state: { open: false, running: false, activeAction: null, error: '' },
        blocked: false,
        preventDefault: false,
        controlsLocked: false,
      };
    case 'succeed':
      return {
        state: { open: false, running: false, activeAction: null, error: '' },
        blocked: false,
        preventDefault: false,
        controlsLocked: false,
      };
    case 'fail':
      return {
        state: {
          open: state.open,
          running: false,
          activeAction: null,
          error: event.error.trim() || '执行失败',
        },
        blocked: false,
        preventDefault: false,
        controlsLocked: false,
      };
  }
}
